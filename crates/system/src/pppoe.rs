use std::net::Ipv4Addr;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

pub const SETTING_KEY: &str = "network.pppoe";
pub const IFACE: &str = "ppp0";
pub const RUNTIME_DIR: &str = "/run/mio/ppp";
pub const NFT_TABLE: &str = "mio_pppoe";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub service: String,
    #[serde(default)]
    pub vlan: Option<u16>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub connected: bool,
    pub iface: Option<String>,
    pub ipv4: Option<Ipv4Addr>,
}

impl Config {
    pub fn validate(&self) -> std::result::Result<(), &'static str> {
        let user = self.username.trim();
        if user.is_empty() {
            return Err("Enter your ISP username.");
        }
        if user.len() > 255 || user.chars().any(char::is_control) {
            return Err("Username contains invalid characters.");
        }
        if self.password.len() > 255 || self.password.chars().any(char::is_control) {
            return Err("Password contains invalid characters.");
        }
        let service = self.service.trim();
        if service.len() > 128 || service.chars().any(char::is_control) {
            return Err("Service name contains invalid characters.");
        }
        if let Some(vlan) = self.vlan
            && !(1..=4094).contains(&vlan)
        {
            return Err("VLAN ID must be between 1 and 4094.");
        }
        Ok(())
    }

    pub fn options_text(&self, iface: &str) -> String {
        let mut lines = vec![
            "plugin rp-pppoe.so".to_string(),
            iface.to_string(),
            format!("user {}", pppd_quote(self.username.trim())),
            format!("password {}", pppd_quote(&self.password)),
        ];
        let service = self.service.trim();
        if !service.is_empty() {
            lines.push(format!("rp_pppoe_service {}", pppd_quote(service)));
        }
        lines.extend(
            [
                "noauth",
                "defaultroute",
                "replacedefaultroute",
                "usepeerdns",
                "mtu 1492",
                "mru 1492",
                "lcp-echo-interval 20",
                "lcp-echo-failure 3",
                "persist",
                "maxfail 0",
                "holdoff 5",
                "nodetach",
                "logfd 2",
                "unit 0",
                "ifname ppp0",
            ]
            .into_iter()
            .map(str::to_string),
        );
        lines.join("\n") + "\n"
    }
}

pub fn parse_vlan(raw: &str) -> std::result::Result<Option<u16>, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let id: u16 = trimmed
        .parse()
        .map_err(|_| "VLAN ID must be a number from 1 to 4094.")?;
    if !(1..=4094).contains(&id) {
        return Err("VLAN ID must be between 1 and 4094.");
    }
    Ok(Some(id))
}

pub fn pppd_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn mss_clamp_rules() -> String {
    format!(
        "table inet {NFT_TABLE}\ndelete table inet {NFT_TABLE}\ntable inet {NFT_TABLE} {{\n\
         \tchain postrouting {{\n\
         \t\ttype filter hook postrouting priority mangle; policy accept;\n\
         \t\toifname \"{IFACE}\" tcp flags syn / syn,rst tcp option maxseg size set rt mtu\n\
         \t}}\n}}\n"
    )
}

pub fn friendly_error(line: &str) -> Option<&'static str> {
    let lower = line.to_ascii_lowercase();
    if lower.contains("pap authentication failed")
        || lower.contains("chap authentication failed")
        || lower.contains("authentication failed")
    {
        Some("Authentication failed. Check your username and password.")
    } else if lower.contains("timeout waiting for pado") {
        Some("No response from ISP. Check the Ethernet cable or VLAN ID.")
    } else if lower.contains("unable to complete pppoe discovery") {
        Some("PPPoE discovery failed. Check the Ethernet cable, service name, or VLAN ID.")
    } else if lower.contains("no such device") {
        Some("Ethernet interface is not available.")
    } else {
        None
    }
}

pub fn connect(config: &Config) -> Result<Status> {
    if let Err(msg) = config.validate() {
        bail!("{msg}");
    }
    if mio_helper::remote() {
        return mio_helper::call(crate::privileged::PPPOE_CONNECT, config);
    }
    connect_here(config)
}

pub fn disconnect() -> Result<()> {
    if mio_helper::remote() {
        return mio_helper::call(crate::privileged::PPPOE_DISCONNECT, &());
    }
    disconnect_here()
}

pub fn status() -> Status {
    if mio_helper::remote() {
        return mio_helper::call(crate::privileged::PPPOE_STATUS, &()).unwrap_or_default();
    }
    status_here()
}

#[cfg(target_os = "linux")]
pub fn connect_here(config: &Config) -> Result<Status> {
    linux::connect_here(config)
}

#[cfg(target_os = "linux")]
pub fn disconnect_here() -> Result<()> {
    linux::disconnect_here()
}

#[cfg(target_os = "linux")]
pub fn status_here() -> Status {
    linux::status_here()
}

#[cfg(not(target_os = "linux"))]
pub fn connect_here(_config: &Config) -> Result<Status> {
    bail!("PPPoE is only available on the Mio image")
}

#[cfg(not(target_os = "linux"))]
pub fn disconnect_here() -> Result<()> {
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn status_here() -> Status {
    Status::default()
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result, bail};

    use super::{Config, IFACE, NFT_TABLE, RUNTIME_DIR, Status, friendly_error, mss_clamp_rules};

    struct Session {
        child: Child,
        vlan_iface: Option<String>,
    }

    static SESSION: Mutex<Option<Session>> = Mutex::new(None);

    fn lock_session() -> std::sync::MutexGuard<'static, Option<Session>> {
        SESSION
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn options_path() -> PathBuf {
        Path::new(RUNTIME_DIR).join("options")
    }

    fn run_quiet(program: &str, args: &[&str]) -> bool {
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    fn run_checked(program: &str, args: &[&str], context: &str) -> Result<()> {
        let out = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .with_context(|| format!("{program} is missing"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let line = err.lines().next().unwrap_or("failed").trim();
            bail!("{context}: {line}");
        }
        Ok(())
    }

    fn apply_mss_clamp() {
        let Ok(mut child) = Command::new("nft")
            .args(["-f", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(mss_clamp_rules().as_bytes());
        }
        let _ = child.wait();
    }

    fn clear_mss_clamp() {
        let _ = run_quiet("nft", &["delete", "table", "inet", NFT_TABLE]);
    }

    fn stop_session(session: &mut Option<Session>) {
        if let Some(mut s) = session.take() {
            unsafe {
                libc::kill(s.child.id() as libc::pid_t, libc::SIGTERM);
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match s.child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    _ => {
                        let _ = s.child.kill();
                        let _ = s.child.wait();
                        break;
                    }
                }
            }
            if let Some(vlan_iface) = s.vlan_iface {
                let _ = run_quiet("ip", &["link", "del", &vlan_iface]);
            }
        }
        clear_mss_clamp();
        let _ = run_quiet("resolvectl", &["revert", IFACE]);
        let _ = std::fs::remove_file(options_path());
    }

    pub fn connect_here(config: &Config) -> Result<Status> {
        if let Err(msg) = config.validate() {
            bail!("{msg}");
        }
        let mut guard = lock_session();
        stop_session(&mut guard);

        let Some(base_iface) = crate::net::wired_iface() else {
            bail!("No Ethernet adapter found.");
        };

        let _ = run_quiet("ip", &["link", "set", &base_iface, "up"]);

        let (dial_iface, vlan_iface) = if let Some(vlan) = config.vlan {
            let name = format!("{base_iface}.{vlan}");
            let _ = run_quiet("ip", &["link", "del", &name]);
            let vlan_str = vlan.to_string();
            run_checked(
                "ip",
                &[
                    "link",
                    "add",
                    "link",
                    &base_iface,
                    "name",
                    &name,
                    "type",
                    "vlan",
                    "id",
                    &vlan_str,
                ],
                "Could not create VLAN interface",
            )?;
            if let Err(e) = run_checked(
                "ip",
                &["link", "set", &name, "up"],
                "Could not bring VLAN interface up",
            ) {
                let _ = run_quiet("ip", &["link", "del", &name]);
                return Err(e);
            }
            (name.clone(), Some(name))
        } else {
            (base_iface, None)
        };

        let dir = Path::new(RUNTIME_DIR);
        std::fs::create_dir_all(dir).context("Could not create PPPoE runtime directory")?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .context("Could not set PPPoE directory permissions")?;
        let opts = options_path();
        if let Err(e) =
            crate::wifi::write_private(&opts, config.options_text(&dial_iface).as_bytes())
        {
            if let Some(v) = &vlan_iface {
                let _ = run_quiet("ip", &["link", "del", v]);
            }
            return Err(e).context("Could not write PPPoE options");
        }

        let mut child = match Command::new("pppd")
            .args(["file", &opts.to_string_lossy()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(e) => {
                let _ = std::fs::remove_file(&opts);
                if let Some(v) = &vlan_iface {
                    let _ = run_quiet("ip", &["link", "del", v]);
                }
                if e.kind() == std::io::ErrorKind::NotFound {
                    bail!("PPPoE support (pppd) is not installed in this image.");
                }
                return Err(e).context("Could not start pppd");
            }
        };

        let last_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        if let Some(stderr) = child.stderr.take() {
            let slot = Arc::clone(&last_error);
            let _ = std::thread::Builder::new()
                .name("pppd-log".into())
                .spawn(move || {
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        if let Some(msg) = friendly_error(&line) {
                            let mut err = slot
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            *err = Some(msg.to_string());
                        }
                    }
                });
        }

        *guard = Some(Session { child, vlan_iface });

        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if crate::net::ppp_up() {
                apply_mss_clamp();
                return Ok(status_here());
            }
            if let Some(msg) = last_error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
            {
                stop_session(&mut guard);
                bail!("{msg}");
            }
            if let Some(s) = guard.as_mut()
                && let Ok(Some(exit)) = s.child.try_wait()
            {
                let msg = match exit.code() {
                    Some(19) => "Authentication failed. Check your username and password.",
                    _ => "PPPoE connection failed.",
                };
                stop_session(&mut guard);
                bail!("{msg}");
            }
            if Instant::now() >= deadline {
                stop_session(&mut guard);
                bail!("Timed out waiting for PPPoE connection.");
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    pub fn disconnect_here() -> Result<()> {
        let mut guard = lock_session();
        stop_session(&mut guard);
        Ok(())
    }

    pub fn status_here() -> Status {
        let connected = crate::net::ppp_up();
        Status {
            connected,
            iface: connected.then(|| IFACE.to_string()),
            ipv4: if connected {
                crate::net::ipv4_of(IFACE)
            } else {
                None
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_config_fields() {
        let ok = Config {
            username: "user@isp.example".into(),
            password: "secret".into(),
            service: "fiber".into(),
            vlan: Some(35),
        };
        assert!(ok.validate().is_ok());

        assert!(Config::default().validate().is_err());
        assert!(
            Config {
                username: "a\nb".into(),
                ..ok.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            Config {
                password: "p\rw".into(),
                ..ok.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            Config {
                vlan: Some(0),
                ..ok.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            Config {
                vlan: Some(4095),
                ..ok
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn parses_optional_vlan_id() {
        assert_eq!(parse_vlan(""), Ok(None));
        assert_eq!(parse_vlan("   "), Ok(None));
        assert_eq!(parse_vlan("7"), Ok(Some(7)));
        assert_eq!(parse_vlan("4094"), Ok(Some(4094)));
        assert!(parse_vlan("0").is_err());
        assert!(parse_vlan("4095").is_err());
        assert!(parse_vlan("abc").is_err());
    }

    #[test]
    fn quotes_and_formats_pppd_options() {
        let cfg = Config {
            username: r#"isp\user"1"#.into(),
            password: r#"p"a\ss word"#.into(),
            service: "Fiber Home".into(),
            vlan: Some(35),
        };
        let text = cfg.options_text("enp3s0.35");
        assert!(text.contains("plugin rp-pppoe.so\nenp3s0.35\n"));
        assert!(text.contains("user \"isp\\\\user\\\"1\"\n"));
        assert!(text.contains("password \"p\\\"a\\\\ss word\"\n"));
        assert!(text.contains("rp_pppoe_service \"Fiber Home\"\n"));
        assert!(text.contains("usepeerdns\n"));
        assert!(text.contains("mtu 1492\n"));
    }

    #[test]
    fn omits_empty_service_name() {
        let cfg = Config {
            username: "alice".into(),
            password: "pw".into(),
            service: "   ".into(),
            vlan: None,
        };
        assert!(!cfg.options_text("eth0").contains("rp_pppoe_service"));
    }

    #[test]
    fn recognizes_pppd_error_lines() {
        assert!(friendly_error("PAP authentication failed").is_some());
        assert!(friendly_error("CHAP authentication failed").is_some());
        assert!(friendly_error("Timeout waiting for PADO packets").is_some());
        assert!(friendly_error("Connected to 10.0.0.1").is_none());
    }
}
