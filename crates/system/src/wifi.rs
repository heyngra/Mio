use std::net::Ipv4Addr;
use std::path::Path;

pub const IWD_DIR: &str = "/var/lib/iwd";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub ssid: String,
    pub secured: bool,
    pub enterprise: bool,
    pub bars: u8,
    pub known: bool,
    pub connected: bool,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Link {
    pub frequency: Option<u32>,
    pub ipv4: Option<Ipv4Addr>,
}

pub fn bars(centi_dbm: i16) -> u8 {
    match centi_dbm {
        s if s >= -5500 => 4,
        s if s >= -6500 => 3,
        s if s >= -7500 => 2,
        s if s >= -8500 => 1,
        _ => 0,
    }
}

pub fn profile_file_name(ssid: &str, kind: &str) -> String {
    let plain = !ssid.is_empty()
        && ssid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_'));
    if plain {
        format!("{ssid}.{kind}")
    } else {
        let hex: String = ssid.bytes().map(|b| format!("{b:02x}")).collect();
        format!("={hex}.{kind}")
    }
}

pub fn valid_passphrase(passphrase: &str) -> bool {
    (8..=63).contains(&passphrase.len()) && passphrase.bytes().all(|b| (0x20..0x7f).contains(&b))
}

pub fn setting_name(ssid: &str) -> String {
    let hex: String = ssid.bytes().map(|b| format!("{b:02x}")).collect();
    format!("wifi.{hex}")
}

pub fn hidden_setting_name(ssid: &str) -> String {
    format!("wifi-hidden.{}", &setting_name(ssid)["wifi.".len()..])
}

pub fn ssid_from_setting(name: &str) -> Option<String> {
    let hex = name.strip_prefix("wifi.")?;
    if hex.is_empty() || hex.len() % 2 != 0 {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect();
    String::from_utf8(bytes?).ok()
}

pub fn profile_text(passphrase: &str, hidden: bool) -> String {
    let mut text = if passphrase.is_empty() {
        "[Settings]\nAutoConnect=true\n".to_string()
    } else {
        format!(
            "[Security]\nPassphrase={}\n",
            crate::eap::ell_escaped(passphrase)
        )
    };
    if hidden {
        text.push_str(if passphrase.is_empty() {
            "Hidden=true\n"
        } else {
            "[Settings]\nHidden=true\n"
        });
    }
    text
}

pub fn write_profile(
    dir: &Path,
    ssid: &str,
    passphrase: &str,
    hidden: bool,
) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let kind = if passphrase.is_empty() { "open" } else { "psk" };
    let text = profile_text(passphrase, hidden);
    let path = dir.join(profile_file_name(ssid, kind));
    write_private(&path, text.as_bytes())
}

pub fn remove_profile(dir: &Path, ssid: &str) {
    for kind in ["psk", "open", "8021x"] {
        let _ = std::fs::remove_file(dir.join(profile_file_name(ssid, kind)));
    }
    let _ = std::fs::remove_file(container_path(dir, ssid));
}

pub fn ssid_from_any_setting(name: &str) -> Option<String> {
    ["wifi.", "wifi-8021x.", "wifi-hidden."]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .and_then(|hex| ssid_from_setting(&format!("wifi.{hex}")))
}

pub fn enterprise_setting_name(ssid: &str) -> String {
    format!("wifi-8021x.{}", &setting_name(ssid)["wifi.".len()..])
}

pub fn ssid_from_enterprise_setting(name: &str) -> Option<String> {
    ssid_from_setting(&format!("wifi.{}", name.strip_prefix("wifi-8021x.")?))
}

pub fn container_path(dir: &Path, ssid: &str) -> std::path::PathBuf {
    let hex = &setting_name(ssid)["wifi.".len()..];
    dir.join(crate::eap::CERT_DIR).join(format!("{hex}.p12"))
}

pub fn write_enterprise(
    dir: &Path,
    ssid: &str,
    enterprise: &crate::eap::Enterprise,
) -> anyhow::Result<()> {
    let container = container_path(dir, ssid);
    let profile = crate::eap::profile(enterprise, &container)
        .map_err(|problem| anyhow::anyhow!("{problem}"))?;
    std::fs::create_dir_all(dir)?;
    match &profile.container {
        Some((path, bytes)) => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
                }
            }
            write_private(path, bytes)?;
        }
        None => {
            let _ = std::fs::remove_file(&container);
        }
    }
    let written = write_private(
        &dir.join(profile_file_name(ssid, "8021x")),
        profile.text.as_bytes(),
    );
    if written.is_err()
        && let Some((path, _)) = &profile.container
    {
        let _ = std::fs::remove_file(path);
    }
    written?;
    Ok(())
}

pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut temp_name = std::ffi::OsString::from(".");
    temp_name.push(path.file_name().unwrap_or_default());
    temp_name.push(".tmp");
    let temp = path.with_file_name(temp_name);
    let _ = std::fs::remove_file(&temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = options.open(&temp).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    match written.and_then(|()| std::fs::rename(&temp, path)) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&temp);
            Err(e)
        }
    }
}

pub fn save_enterprise(
    ssid: &str,
    enterprise: &crate::eap::Enterprise,
    only_missing: bool,
) -> anyhow::Result<()> {
    if mio_helper::remote() {
        let asked = crate::privileged::EnterpriseProfile {
            ssid: ssid.to_owned(),
            enterprise: enterprise.clone(),
            only_missing,
        };
        return mio_helper::call(crate::privileged::WIFI_SAVE_EAP, &asked);
    }
    save_enterprise_here(ssid, enterprise, only_missing)
}

pub fn save_enterprise_here(
    ssid: &str,
    enterprise: &crate::eap::Enterprise,
    only_missing: bool,
) -> anyhow::Result<()> {
    let dir = Path::new(IWD_DIR);
    if only_missing && dir.join(profile_file_name(ssid, "8021x")).exists() {
        return Ok(());
    }
    write_enterprise(dir, ssid, enterprise)
}

pub fn save_profile(
    ssid: &str,
    passphrase: &str,
    hidden: bool,
    only_missing: bool,
) -> anyhow::Result<()> {
    if mio_helper::remote() {
        let profile = crate::privileged::WifiProfile {
            ssid: ssid.to_owned(),
            passphrase: passphrase.to_owned(),
            hidden,
            only_missing,
        };
        return mio_helper::call(crate::privileged::WIFI_SAVE, &profile);
    }
    save_profile_here(ssid, passphrase, hidden, only_missing)
}

pub fn save_profile_here(
    ssid: &str,
    passphrase: &str,
    hidden: bool,
    only_missing: bool,
) -> anyhow::Result<()> {
    let dir = Path::new(IWD_DIR);
    let kind = if passphrase.is_empty() { "open" } else { "psk" };
    if only_missing && dir.join(profile_file_name(ssid, kind)).exists() {
        return Ok(());
    }
    Ok(write_profile(dir, ssid, passphrase, hidden)?)
}

pub fn forget_profile(ssid: &str) {
    if mio_helper::remote() {
        if let Err(e) = mio_helper::call::<_, ()>(crate::privileged::WIFI_FORGET, &ssid) {
            eprintln!("mio: cannot forget the Wi-Fi profile for {ssid}: {e:#}");
        }
        return;
    }
    forget_profile_here(ssid);
}

pub fn forget_profile_here(ssid: &str) {
    remove_profile(Path::new(IWD_DIR), ssid);
}

pub fn wait<T>(
    cancel: &crate::Cancel,
    timeout: std::time::Duration,
    tick: std::time::Duration,
    check: impl FnMut() -> Option<T>,
) -> Option<T> {
    let waiter = cancel.waiter();
    #[cfg(target_os = "linux")]
    let _subscription = crate::dbus::subscribe(iwd::SERVICE, &waiter);
    waiter.until(timeout, tick, check)
}

#[cfg(target_os = "linux")]
pub use iwd::Wifi;
#[cfg(not(target_os = "linux"))]
pub use other::Wifi;

#[cfg(target_os = "linux")]
mod iwd {
    use std::collections::HashMap;
    use std::time::Duration;

    use anyhow::{Context, Result, anyhow, bail};
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{OwnedObjectPath, OwnedValue};

    use super::{Link, Network, bars};
    use crate::Cancel;
    use crate::dbus::{Managed, flag, string};

    pub(super) const SERVICE: &str = "net.connman.iwd";
    const DEVICE: &str = "net.connman.iwd.Device";
    const STATION: &str = "net.connman.iwd.Station";
    const NETWORK: &str = "net.connman.iwd.Network";
    const KNOWN: &str = "net.connman.iwd.KnownNetwork";
    const DIAGNOSTIC: &str = "net.connman.iwd.StationDiagnostic";

    #[derive(Clone)]
    pub struct Wifi {
        conn: Connection,
        station: OwnedObjectPath,
    }

    impl Wifi {
        pub fn set_powered(on: bool) -> Result<()> {
            if on {
                crate::rfkill::unblock()?;
            }
            let conn = Connection::system().context("the system bus is not available")?;
            let managed = managed(&conn)?;
            let (path, _) = managed
                .iter()
                .find(|(_, ifaces)| ifaces.contains_key(DEVICE))
                .ok_or_else(|| anyhow!("no Wi-Fi adapter"))?;
            Proxy::new(&conn, SERVICE, path.clone(), DEVICE)?
                .set_property("Powered", on)
                .map_err(|e| anyhow!("cannot switch Wi-Fi: {e}"))
        }

        pub fn open() -> Result<Self> {
            Self::open_until(&Cancel::new())
        }

        pub fn open_until(cancel: &Cancel) -> Result<Self> {
            let conn = Connection::system().context("the system bus is not available")?;
            let mut adapter = false;
            let mut checked_rfkill = false;
            let opened = super::wait(
                cancel,
                Duration::from_secs(5),
                Duration::from_millis(250),
                || {
                    let managed = match managed(&conn) {
                        Ok(managed) => managed,
                        Err(e) => return Some(Err(e)),
                    };
                    if let Some((path, _)) = managed
                        .iter()
                        .find(|(_, ifaces)| ifaces.contains_key(STATION))
                    {
                        return Some(Ok(path.clone()));
                    }
                    if !checked_rfkill {
                        checked_rfkill = true;
                        match crate::rfkill::unblock() {
                            Ok(true) => return None,
                            Ok(false) => {}
                            Err(e) => return Some(Err(e)),
                        }
                    }
                    adapter = false;
                    if let Some((path, ifaces)) = managed
                        .iter()
                        .find(|(_, ifaces)| ifaces.contains_key(DEVICE))
                    {
                        adapter = true;
                        if !flag(&ifaces[DEVICE], "Powered") {
                            let powered = Proxy::new(&conn, SERVICE, path.clone(), DEVICE)
                                .map_err(anyhow::Error::from)
                                .and_then(|proxy| {
                                    proxy
                                        .set_property("Powered", true)
                                        .map_err(anyhow::Error::from)
                                });
                            if let Err(e) = powered {
                                return Some(Err(anyhow!("cannot switch Wi-Fi on: {e:#}")));
                            }
                        }
                    }
                    None
                },
            );
            match opened {
                Some(station) => Ok(Self {
                    conn,
                    station: station?,
                }),
                None if cancel.is_cancelled() => bail!("cancelled"),
                None if adapter => bail!("the Wi-Fi adapter did not come up"),
                None => bail!("no Wi-Fi adapter"),
            }
        }

        fn station(&self) -> Result<Proxy<'_>> {
            Ok(Proxy::new(
                &self.conn,
                SERVICE,
                self.station.clone(),
                STATION,
            )?)
        }

        pub fn scan(&self) -> Result<()> {
            match self.station()?.call_method("Scan", &()) {
                Ok(_) => Ok(()),
                Err(e) if e.to_string().contains("Busy") => Ok(()),
                Err(e) => Err(anyhow!("scan failed: {e}")),
            }
        }

        pub fn networks(&self) -> Result<Vec<Network>> {
            let ordered: Vec<(OwnedObjectPath, i16)> =
                self.station()?.call("GetOrderedNetworks", &())?;
            let managed = managed(&self.conn)?;
            let mut out: Vec<Network> = Vec::new();
            for (path, signal) in ordered {
                let Some(props) = managed.get(&path).and_then(|i| i.get(NETWORK)) else {
                    continue;
                };
                let kind = string(props, "Type").unwrap_or_default();
                if !matches!(kind.as_str(), "open" | "psk" | "8021x") {
                    continue;
                }
                let Some(ssid) = string(props, "Name").filter(|n| !n.is_empty()) else {
                    continue;
                };
                if out.iter().any(|n| n.ssid == ssid) {
                    continue;
                }
                out.push(Network {
                    ssid,
                    secured: kind != "open",
                    enterprise: kind == "8021x",
                    bars: bars(signal),
                    known: props.contains_key("KnownNetwork"),
                    connected: flag(props, "Connected"),
                    path: path.to_string(),
                });
            }
            Ok(out)
        }

        pub fn connect(&self, network: &Network) -> Result<()> {
            let path = OwnedObjectPath::try_from(network.path.as_str())?;
            let proxy = Proxy::new(&self.conn, SERVICE, path, NETWORK)?;
            proxy
                .call_method("Connect", &())
                .map(|_| ())
                .map_err(|e| anyhow!("{}", friendly(&e.to_string())))
        }

        pub fn connect_hidden(&self, ssid: &str) -> Result<()> {
            self.station()?
                .call_method("ConnectHiddenNetwork", &(ssid,))
                .map(|_| ())
                .map_err(|e| anyhow!("{}", friendly(&e.to_string())))
        }

        pub fn link(&self) -> Result<Link> {
            let frequency = Proxy::new(&self.conn, SERVICE, self.station.clone(), DIAGNOSTIC)?
                .call::<_, _, HashMap<String, OwnedValue>>("GetDiagnostics", &())
                .ok()
                .and_then(|d| u32::try_from(d.get("Frequency")?.clone()).ok());
            let managed = managed(&self.conn)?;
            let ipv4 = managed
                .get(&self.station)
                .and_then(|i| i.get(DEVICE))
                .and_then(|p| string(p, "Name"))
                .and_then(|name| crate::net::ipv4_of(&name));
            Ok(Link { frequency, ipv4 })
        }

        pub fn disconnect(&self) -> Result<()> {
            self.station()?
                .call_method("Disconnect", &())
                .map(|_| ())
                .map_err(|e| anyhow!("{e}"))
        }

        pub fn forget(&self, network: &Network) -> Result<()> {
            let managed = managed(&self.conn)?;
            let known = managed
                .get(&OwnedObjectPath::try_from(network.path.as_str())?)
                .and_then(|i| i.get(NETWORK))
                .and_then(|p| p.get("KnownNetwork"))
                .and_then(|v| OwnedObjectPath::try_from(v.clone()).ok());
            let Some(known) = known else { return Ok(()) };
            let proxy = Proxy::new(&self.conn, SERVICE, known, KNOWN)?;
            proxy
                .call_method("Forget", &())
                .map(|_| ())
                .map_err(|e| anyhow!("{e}"))
        }

        pub fn connected_ssid(&self) -> Result<Option<String>> {
            let managed = managed(&self.conn)?;
            let station = managed.get(&self.station).and_then(|i| i.get(STATION));
            let Some(path) = station
                .and_then(|p| p.get("ConnectedNetwork"))
                .and_then(|v| OwnedObjectPath::try_from(v.clone()).ok())
            else {
                return Ok(None);
            };
            Ok(managed
                .get(&path)
                .and_then(|i| i.get(NETWORK))
                .and_then(|p| string(p, "Name")))
        }
    }

    fn managed(conn: &Connection) -> Result<Managed> {
        crate::dbus::managed(conn, SERVICE).map_err(|e| anyhow!("iwd is not running: {e}"))
    }

    fn friendly(error: &str) -> &'static str {
        if error.contains("Aborted") {
            "the connection was cancelled"
        } else if error.contains("NotConfigured") || error.contains("NotSupported") {
            "not supported"
        } else if error.contains("NotFound") {
            "network not found"
        } else if error.contains("InvalidFormat") {
            "iwd has no settings for this network"
        } else if error.contains("Failed") || error.contains("OperationFailed") {
            "could not connect: wrong password, or the network is out of reach"
        } else if error.contains("InProgress") || error.contains("Busy") {
            "already busy connecting"
        } else {
            "could not connect"
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod other {
    use anyhow::{Result, bail};

    use super::{Link, Network};

    #[derive(Clone)]
    pub struct Wifi;

    impl Wifi {
        pub fn set_powered(_on: bool) -> Result<()> {
            Ok(())
        }

        pub fn open() -> Result<Self> {
            bail!("Wi-Fi is only available on the Mio image")
        }

        pub fn open_until(_cancel: &crate::Cancel) -> Result<Self> {
            Self::open()
        }

        pub fn scan(&self) -> Result<()> {
            Ok(())
        }

        pub fn networks(&self) -> Result<Vec<Network>> {
            Ok(Vec::new())
        }

        pub fn connect(&self, _network: &Network) -> Result<()> {
            bail!("Wi-Fi is only available on the Mio image")
        }

        pub fn connect_hidden(&self, _ssid: &str) -> Result<()> {
            bail!("Wi-Fi is only available on the Mio image")
        }

        pub fn link(&self) -> Result<Link> {
            Ok(Link::default())
        }

        pub fn disconnect(&self) -> Result<()> {
            Ok(())
        }

        pub fn forget(&self, _network: &Network) -> Result<()> {
            Ok(())
        }

        pub fn connected_ssid(&self) -> Result<Option<String>> {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_enterprise_profile_is_replaced_in_one_step() {
        let dir = std::env::temp_dir().join(format!("mio-eap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let enterprise = crate::eap::Enterprise {
            method: crate::eap::Method::Ttls,
            identity: "bob".into(),
            password: "one".into(),
            skip_server_check: true,
            ..crate::eap::Enterprise::default()
        };
        write_enterprise(&dir, "Campus", &enterprise).unwrap();
        let again = crate::eap::Enterprise {
            password: "two".into(),
            ..enterprise
        };
        write_enterprise(&dir, "Campus", &again).unwrap();
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["Campus.8021x"]);
        let text = std::fs::read_to_string(dir.join("Campus.8021x")).unwrap();
        assert!(text.contains("two"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signal_maps_to_bars() {
        assert_eq!(bars(-3000), 4);
        assert_eq!(bars(-6000), 3);
        assert_eq!(bars(-7000), 2);
        assert_eq!(bars(-8000), 1);
        assert_eq!(bars(-9500), 0);
    }

    #[test]
    fn profile_names_follow_iwd() {
        assert_eq!(
            profile_file_name("Home WiFi_5-G", "psk"),
            "Home WiFi_5-G.psk"
        );
        assert_eq!(profile_file_name("caf\u{e9}", "psk"), "=636166c3a9.psk");
        assert_eq!(profile_file_name("a/b", "open"), "=612f62.open");
        assert_eq!(profile_file_name("", "psk"), "=.psk");
    }

    #[test]
    fn settings_names_round_trip() {
        let name = setting_name("caf\u{e9} Wi-Fi");
        assert_eq!(name, "wifi.636166c3a92057692d4669");
        assert_eq!(ssid_from_setting(&name).as_deref(), Some("caf\u{e9} Wi-Fi"));
        assert_eq!(ssid_from_setting("wifi."), None);
        assert_eq!(ssid_from_setting("wifi.zz"), None);
        assert_eq!(ssid_from_setting("volume"), None);
        assert_eq!(hidden_setting_name("ab"), "wifi-hidden.6162");
        for name in ["wifi.6162", "wifi-8021x.6162", "wifi-hidden.6162"] {
            assert_eq!(ssid_from_any_setting(name).as_deref(), Some("ab"));
        }
        assert_eq!(ssid_from_any_setting("wifi-other.6162"), None);
        assert_eq!(
            profile_text("a b\\c", false),
            "[Security]\nPassphrase=a\\sb\\\\c\n"
        );
        assert_eq!(ssid_from_setting(&hidden_setting_name("ab")), None);
    }

    #[test]
    fn passphrases_are_checked_before_they_reach_iwd() {
        assert!(valid_passphrase("12345678"));
        assert!(!valid_passphrase("short"));
        assert!(!valid_passphrase(&"x".repeat(64)));
        assert!(!valid_passphrase("pass\nword!"));
        assert!(!valid_passphrase("passw\u{f6}rd1"));
    }

    #[test]
    fn profiles_are_written_and_removed() {
        let dir = std::env::temp_dir().join(format!("mio-iwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_profile(&dir, "Home", "hunter2hunter2", false).unwrap();
        let text = std::fs::read_to_string(dir.join("Home.psk")).unwrap();
        assert_eq!(text, "[Security]\nPassphrase=hunter2hunter2\n");
        remove_profile(&dir, "Home");
        assert!(!dir.join("Home.psk").exists());
        write_profile(&dir, "Attic", "hunter2hunter2", true).unwrap();
        let text = std::fs::read_to_string(dir.join("Attic.psk")).unwrap();
        assert_eq!(
            text,
            "[Security]\nPassphrase=hunter2hunter2\n[Settings]\nHidden=true\n"
        );
        write_profile(&dir, "Shed", "", true).unwrap();
        let text = std::fs::read_to_string(dir.join("Shed.open")).unwrap();
        assert_eq!(text, "[Settings]\nAutoConnect=true\nHidden=true\n");
        std::fs::remove_dir_all(&dir).ok();
    }
}
