use std::io::Write;
use std::net::{SocketAddr, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::sync::mpsc;

use anyhow::{Context, Result, anyhow, bail};

use crate::conf::{Conf, Endpoint};
use crate::plan::{self, Cmd, PRIORITIES};
use crate::profiles::Scope;

pub trait Runner: Send + 'static {
    fn run(&mut self, cmd: &Cmd) -> Result<String>;
    fn resolve(&mut self, endpoint: &Endpoint) -> Result<SocketAddr>;
}

pub struct System;

impl Runner for System {
    fn run(&mut self, cmd: &Cmd) -> Result<String> {
        let mut child = Command::new(cmd.program)
            .args(&cmd.args)
            .stdin(if cmd.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("{} is missing", cmd.program))?;
        if let (Some(text), Some(mut stdin)) = (&cmd.stdin, child.stdin.take()) {
            if let Err(e) = stdin.write_all(text.as_bytes())
                && e.kind() != std::io::ErrorKind::BrokenPipe
            {
                drop(stdin);
                let _ = child.wait_with_output();
                return Err(e.into());
            }
            drop(stdin);
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!(
                "{} {}: {}",
                cmd.program,
                cmd.args.first().map_or("", String::as_str),
                err.lines().next().unwrap_or("failed").trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn resolve(&mut self, endpoint: &Endpoint) -> Result<SocketAddr> {
        let mut found: Vec<SocketAddr> = (endpoint.host.as_str(), endpoint.port)
            .to_socket_addrs()
            .map_err(|_| anyhow!("Can't find {}", endpoint.host))?
            .collect();
        found.sort_by_key(SocketAddr::is_ipv6);
        found
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("Can't find {}", endpoint.host))
    }
}

pub fn leftover() -> bool {
    std::path::Path::new("/sys/class/net")
        .join(plan::IFACE)
        .exists()
}

pub struct Tunnel<R> {
    runner: R,
    resolved: std::collections::HashMap<(String, u16), SocketAddr>,
    guarded: Option<Vec<SocketAddr>>,
}

impl<R: Runner> Tunnel<R> {
    pub fn new(runner: R) -> Self {
        Self {
            runner,
            resolved: Default::default(),
            guarded: None,
        }
    }

    fn resolve(&mut self, conf: &Conf) -> Result<Vec<SocketAddr>> {
        conf.peers
            .iter()
            .map(|p| {
                let key = (p.endpoint.host.clone(), p.endpoint.port);
                match self.runner.resolve(&p.endpoint) {
                    Ok(addr) => {
                        self.resolved.insert(key, addr);
                        Ok(addr)
                    }
                    Err(e) => {
                        let cached = self.resolved.get(&key).copied().ok_or(e)?;
                        eprintln!(
                            "mio-vpn: cannot resolve {}, using {cached} from before",
                            p.endpoint.host
                        );
                        Ok(cached)
                    }
                }
            })
            .collect()
    }

    pub fn connect(&mut self, conf: &Conf, scope: Scope, kill_switch: bool) -> Result<()> {
        let guarded = scope == Scope::All && kill_switch;
        let was_guarded = self.guarded.is_some();
        let endpoints = self.resolve(conf).with_context(|| {
            if guarded && was_guarded {
                "VPN endpoint unavailable while the kill switch is active; check DNS or use an IP endpoint"
            } else {
                "VPN endpoint unavailable"
            }
        })?;
        if guarded && !was_guarded {
            self.runner
                .run(&plan::kill_switch_cmd(&endpoints))
                .context("could not install the VPN kill switch")?;
            self.guarded = Some(endpoints.clone());
        }
        self.tear_down(guarded);
        if !guarded {
            self.guarded = None;
        }
        for cmd in plan::up(conf, &endpoints, scope, kill_switch) {
            if let Err(e) = self.runner.run(&cmd) {
                self.tear_down(guarded);
                return Err(e);
            }
        }
        if guarded {
            self.guarded = Some(endpoints);
        }
        Ok(())
    }

    pub fn disconnect(&mut self) {
        self.guarded = None;
        self.tear_down(false);
    }

    fn tear_down(&mut self, keep_firewall: bool) {
        if !keep_firewall {
            let _ = self.runner.run(&plan::nft_delete());
        }
        for v6 in [false, true] {
            for priority in PRIORITIES {
                for _ in 0..8 {
                    if self.runner.run(&plan::rule_delete(v6, priority)).is_err() {
                        break;
                    }
                }
            }
        }
        for cmd in plan::down_tail() {
            let _ = self.runner.run(&cmd);
        }
    }

    pub fn latest_handshake(&mut self) -> Result<Option<u64>> {
        Ok(plan::latest_handshake(
            &self.runner.run(&plan::handshakes())?,
        ))
    }

    pub fn refresh_endpoints(&mut self, conf: &Conf) -> Result<()> {
        let endpoints = self.resolve(conf)?;
        if self.guarded.as_ref().is_some_and(|old| *old != endpoints) {
            self.runner.run(&plan::kill_switch_cmd(&endpoints))?;
            self.guarded = Some(endpoints.clone());
        }
        for cmd in plan::set_endpoints(conf, &endpoints) {
            self.runner.run(&cmd)?;
        }
        Ok(())
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub enum Job {
    Connect {
        conf: Box<Conf>,
        scope: Scope,
        kill_switch: bool,
    },
    Check {
        conf: Box<Conf>,
        refresh: bool,
    },
    Disconnect,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Event {
    Up,
    Failed(String),
    Down,
    Handshake(Option<u64>),
}

pub fn spawn<R: Runner>(
    runner: R,
    on_event: impl Fn(u64, Event) + Send + 'static,
) -> mpsc::Sender<(u64, Job)> {
    let (tx, rx) = mpsc::channel::<(u64, Job)>();
    std::thread::Builder::new()
        .name("vpn".into())
        .spawn(move || {
            let mut tunnel = Tunnel::new(runner);
            for (generation, job) in rx {
                on_event(generation, tunnel.handle(job));
            }
        })
        .expect("vpn thread");
    tx
}

pub const JOB: &str = "vpn.job";

pub fn spawn_system(on_event: impl Fn(u64, Event) + Send + 'static) -> mpsc::Sender<(u64, Job)> {
    if !mio_helper::remote() {
        return spawn(System, on_event);
    }
    let (tx, rx) = mpsc::channel::<(u64, Job)>();
    std::thread::Builder::new()
        .name("vpn".into())
        .spawn(move || {
            for (generation, job) in rx {
                let event =
                    mio_helper::call(JOB, &job).unwrap_or_else(|e| Event::Failed(format!("{e:#}")));
                on_event(generation, event);
            }
        })
        .expect("vpn thread");
    tx
}

pub fn serve(op: &str, args: serde_json::Value) -> Option<Result<serde_json::Value>> {
    static TUNNEL: std::sync::Mutex<Option<Tunnel<System>>> = std::sync::Mutex::new(None);
    if op != JOB {
        return None;
    }
    Some(mio_helper::args::<Job>(args).and_then(|job| {
        let mut tunnel = TUNNEL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let event = tunnel
            .get_or_insert_with(|| Tunnel::new(System))
            .handle(job);
        mio_helper::reply(event)
    }))
}

impl<R: Runner> Tunnel<R> {
    pub fn handle(&mut self, job: Job) -> Event {
        match job {
            Job::Connect {
                conf,
                scope,
                kill_switch,
            } => match self.connect(&conf, scope, kill_switch) {
                Ok(()) => Event::Up,
                Err(e) => Event::Failed(format!("{e:#}")),
            },
            Job::Check { conf, refresh } => {
                if refresh {
                    let _ = self.refresh_endpoints(&conf);
                }
                match self.latest_handshake() {
                    Ok(latest) => Event::Handshake(latest),
                    Err(_) => Event::Failed("Reconnecting".to_owned()),
                }
            }
            Job::Disconnect => {
                self.disconnect();
                Event::Down
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashSet;

    #[derive(Default)]
    pub struct Fake {
        pub log: Vec<String>,
        pub fail_on: Option<&'static str>,
        pub rules: HashSet<String>,
        pub dns_down: bool,
        pub handshakes: String,
        pub moved: bool,
    }

    impl Runner for Fake {
        fn run(&mut self, cmd: &Cmd) -> Result<String> {
            let line = format!("{cmd:?}");
            self.log.push(line.clone());
            if self.fail_on.is_some_and(|f| line.starts_with(f)) {
                bail!("{line}: failed");
            }
            if line.contains(" rule add ") {
                let family = &cmd.args[0];
                let priority = cmd.args.last().unwrap();
                self.rules.insert(format!("{family} {priority}"));
            }
            if line.contains(" rule del ") {
                let key = format!("{} {}", cmd.args[0], cmd.args.last().unwrap());
                if !self.rules.remove(&key) {
                    bail!("no such rule");
                }
            }
            if line.starts_with("wg show") {
                return Ok(self.handshakes.clone());
            }
            Ok(String::new())
        }

        fn resolve(&mut self, endpoint: &Endpoint) -> Result<SocketAddr> {
            if self.dns_down {
                bail!("Can't find {}", endpoint.host);
            }
            if self.moved {
                return Ok("198.51.100.9:51820".parse()?);
            }
            Ok("203.0.113.7:51820".parse()?)
        }
    }

    pub fn conf() -> Conf {
        Conf::parse(
            "[Interface]\nPrivateKey = yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=\nAddress = 10.64.0.2/32, fd00::2/128\n\
             [Peer]\nPublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\nEndpoint = vpn.example.org:51820\nAllowedIPs = 0.0.0.0/0, ::/0\n",
        )
        .unwrap()
    }

    #[test]
    fn a_moved_endpoint_opens_the_kill_switch_for_the_new_address() {
        let mut tunnel = Tunnel::new(Fake::default());
        tunnel.connect(&conf(), Scope::All, true).unwrap();
        tunnel.runner.log.clear();
        tunnel.refresh_endpoints(&conf()).unwrap();
        assert!(tunnel.runner.log.iter().all(|l| !l.starts_with("nft")));
        tunnel.runner.moved = true;
        tunnel.refresh_endpoints(&conf()).unwrap();
        assert!(tunnel.runner.log.iter().any(|l| l.starts_with("nft -f")));
        assert_eq!(
            tunnel.guarded,
            Some(vec!["198.51.100.9:51820".parse().unwrap()])
        );
    }

    #[test]
    fn a_failed_step_tears_everything_down() {
        let mut tunnel = Tunnel::new(Fake {
            fail_on: Some("ip -4 rule add from"),
            ..Fake::default()
        });
        let event = tunnel.handle(Job::Connect {
            conf: Box::new(conf()),
            scope: Scope::Torrents,
            kill_switch: true,
        });
        assert!(matches!(event, Event::Failed(e) if e.contains("rule add from")));
        assert!(tunnel.runner.rules.is_empty());
        assert_eq!(tunnel.runner.log.last().unwrap(), "ip link del mio-wg");
    }

    #[test]
    fn disconnect_removes_every_rule_it_added_and_the_interface_last() {
        for scope in [Scope::Torrents, Scope::All] {
            let mut tunnel = Tunnel::new(Fake::default());
            assert_eq!(
                tunnel.handle(Job::Connect {
                    conf: Box::new(conf()),
                    scope,
                    kill_switch: true,
                }),
                Event::Up
            );
            assert!(!tunnel.runner.rules.is_empty());
            tunnel.runner.log.clear();
            assert_eq!(tunnel.handle(Job::Disconnect), Event::Down);
            assert!(tunnel.runner.rules.is_empty(), "{scope:?}");
            assert_eq!(tunnel.runner.log[0], "nft delete table inet mio_vpn");
            assert_eq!(tunnel.runner.log.last().unwrap(), "ip link del mio-wg");
        }
    }

    #[test]
    fn a_failed_reconnect_keeps_the_all_traffic_kill_switch_up() {
        let mut tunnel = Tunnel::new(Fake {
            fail_on: Some("wg setconf"),
            ..Fake::default()
        });
        let event = tunnel.handle(Job::Connect {
            conf: Box::new(conf()),
            scope: Scope::All,
            kill_switch: true,
        });
        assert!(matches!(event, Event::Failed(_)));
        assert!(tunnel.runner.log.iter().any(|l| l.starts_with("nft -f -")));
        assert!(
            !tunnel
                .runner
                .log
                .iter()
                .any(|l| l.starts_with("nft delete"))
        );
        assert_eq!(tunnel.runner.log.last().unwrap(), "ip link del mio-wg");
        tunnel.handle(Job::Disconnect);
        assert!(
            tunnel
                .runner
                .log
                .iter()
                .any(|l| l.starts_with("nft delete"))
        );
    }

    #[test]
    fn an_unresolvable_endpoint_fails_before_touching_routes() {
        let mut tunnel = Tunnel::new(Fake {
            dns_down: true,
            ..Fake::default()
        });
        let event = tunnel.handle(Job::Connect {
            conf: Box::new(conf()),
            scope: Scope::All,
            kill_switch: true,
        });
        assert!(matches!(event, Event::Failed(e) if e.contains("VPN endpoint unavailable")));
        assert!(tunnel.runner.log.is_empty());
        assert!(tunnel.guarded.is_none());
    }

    #[test]
    fn a_reconnect_without_dns_uses_the_last_resolved_address() {
        let mut tunnel = Tunnel::new(Fake::default());
        let connect = || Job::Connect {
            conf: Box::new(conf()),
            scope: Scope::All,
            kill_switch: true,
        };
        assert_eq!(tunnel.handle(connect()), Event::Up);
        tunnel.runner.dns_down = true;
        assert_eq!(tunnel.handle(connect()), Event::Up);
    }

    #[test]
    fn a_check_reresolves_the_endpoint_only_when_asked() {
        let mut tunnel = Tunnel::new(Fake {
            handshakes: "k=\t1700000000\n".into(),
            ..Fake::default()
        });
        let event = tunnel.handle(Job::Check {
            conf: Box::new(conf()),
            refresh: false,
        });
        assert_eq!(event, Event::Handshake(Some(1_700_000_000)));
        assert_eq!(tunnel.runner.log, ["wg show mio-wg latest-handshakes"]);
        tunnel.handle(Job::Check {
            conf: Box::new(conf()),
            refresh: true,
        });
        assert!(
            tunnel.runner.log[1].starts_with("wg set mio-wg peer ")
                && tunnel.runner.log[1].ends_with(" endpoint 203.0.113.7:51820")
        );
    }

    #[test]
    fn a_vanished_interface_fails_the_check_so_it_reconnects() {
        let mut tunnel = Tunnel::new(Fake {
            fail_on: Some("wg show"),
            ..Fake::default()
        });
        let event = tunnel.handle(Job::Check {
            conf: Box::new(conf()),
            refresh: true,
        });
        assert_eq!(event, Event::Failed("Reconnecting".to_owned()));
    }
}
