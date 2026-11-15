use super::*;

pub(super) fn command_id() -> String {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| mio_util::random::random_hex(8).unwrap_or_default())
        .clone()
}

const RESOLVE_RETRY: Duration = Duration::from_millis(500);

fn system_lookup(name: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
    (name, port).to_socket_addrs().map(Iterator::collect)
}

pub(super) fn resolve(host: &str) -> Result<SocketAddr, String> {
    resolve_within(host, Duration::ZERO, system_lookup)
}

fn resolve_within(
    host: &str,
    patience: Duration,
    mut lookup: impl FnMut(&str, u16) -> std::io::Result<Vec<SocketAddr>>,
) -> Result<SocketAddr, String> {
    let host = alias(host);
    let host = host.as_str();
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (
            name,
            port.parse().map_err(|_| format!("bad port in {host}"))?,
        ),
        None => (host, mio_dev::PORT),
    };
    let started = std::time::Instant::now();
    loop {
        let found = lookup(name, port)
            .map_err(|e| {
                format!(
                    "cannot find {host}: {e}. Is developer mode on? Pass --host with the machine's IP"
                )
            })
            .and_then(|addrs| {
                addrs
                    .into_iter()
                    .find(SocketAddr::is_ipv4)
                    .ok_or_else(|| format!("{host} has no IPv4 address"))
            });
        let left = patience.saturating_sub(started.elapsed());
        if found.is_ok() || left.is_zero() {
            return found;
        }
        std::thread::sleep(left.min(RESOLVE_RETRY));
    }
}

pub(super) fn io_error(host: &str, e: std::io::Error) -> String {
    format!("{host}: {e}")
}

pub(super) fn error_of(reply: Reply) -> String {
    let status = reply.response.status;
    let message = reply
        .json()
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_owned))
        .unwrap_or_default();
    match status {
        401 => format!("{message}: run `cargo x dev pair`"),
        _ => format!("{message} ({status})"),
    }
}

pub(super) struct Session {
    pub(super) client: Client,
    pub(super) host: String,
}

impl Session {
    pub(super) fn open(host: Option<String>, timeout: Option<Duration>) -> Result<Self, String> {
        Self::open_within(host, timeout, Duration::ZERO)
    }

    fn open_within(
        host: Option<String>,
        timeout: Option<Duration>,
        patience: Duration,
    ) -> Result<Self, String> {
        let machines = load();
        if machines.is_empty() {
            return Err("this PC is not paired yet: run `cargo x dev pair [--host HOST]`".into());
        }
        let host = alias(&host.unwrap_or_else(|| default_host(&machines)));
        let client = Client {
            addr: resolve_within(&host, patience, system_lookup)?,
            pin: Pin::only(machines.iter().map(|m| m.fingerprint.clone()).collect()),
            tokens: machines
                .iter()
                .map(|m| (m.fingerprint.clone(), m.token.clone()))
                .collect(),
            timeout,
            command: command_id(),
        };
        Ok(Self { client, host })
    }

    pub(super) fn get(&self, path: &str) -> Result<Reply, String> {
        let reply = self
            .client
            .send("GET", path, b"")
            .map_err(|e| io_error(&self.host, e))?;
        if reply.response.status != 200 {
            return Err(error_of(reply));
        }
        if let Some(fp) = self.client.pin.seen() {
            remember(&fp, None, &self.host)?;
        }
        Ok(reply)
    }
}

pub(super) fn json_of(s: &Session, path: &str) -> Result<serde_json::Value, String> {
    s.get(path)?.json().map_err(|e| io_error(&s.host, e))
}

impl Session {
    pub(super) fn send(&self, method: &str, path: &str, body: &[u8]) -> Result<Reply, String> {
        let reply = self
            .client
            .send(method, path, body)
            .map_err(|e| io_error(&self.host, e))?;
        if reply.response.status != 200 {
            return Err(error_of(reply));
        }
        Ok(reply)
    }

    pub(super) fn send_json(
        &self,
        method: &str,
        path: &str,
        body: &str,
    ) -> Result<serde_json::Value, String> {
        self.send(method, path, body.as_bytes())?
            .json()
            .map_err(|e| io_error(&self.host, e))
    }
}

pub(super) fn session(host: Option<String>, secs: u64) -> Result<Session, String> {
    Session::open(host, Some(Duration::from_secs(secs)))
}

pub(super) fn session_after_restart(
    host: Option<String>,
    secs: u64,
    patience: Duration,
) -> Result<Session, String> {
    Session::open_within(host, Some(Duration::from_secs(secs)), patience)
}

pub(super) fn send_json(
    host: Option<String>,
    method: &str,
    path: &str,
    body: &str,
    secs: u64,
) -> Result<(), String> {
    let v = session(host, secs)?.send_json(method, path, body)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v4() -> SocketAddr {
        "192.168.1.20:7878".parse().unwrap()
    }

    fn v6() -> SocketAddr {
        "[fe80::1]:7878".parse().unwrap()
    }

    #[test]
    fn a_one_shot_lookup_fails_on_the_first_empty_answer() {
        let mut calls = 0;
        let err = resolve_within("mio.local", Duration::ZERO, |_, _| {
            calls += 1;
            Ok(vec![v6()])
        })
        .unwrap_err();
        assert_eq!(err, "mio.local has no IPv4 address");
        assert_eq!(calls, 1);
    }

    #[test]
    fn a_waiting_lookup_retries_until_mdns_answers() {
        let mut calls = 0;
        let addr = resolve_within("mio.local", Duration::from_secs(10), |name, port| {
            calls += 1;
            assert_eq!((name, port), ("mio.local", mio_dev::PORT));
            match calls {
                1 => Err(std::io::Error::other("no such host")),
                2 => Ok(Vec::new()),
                _ => Ok(vec![v6(), v4()]),
            }
        })
        .unwrap();
        assert_eq!(addr, v4());
        assert_eq!(calls, 3);
    }

    #[test]
    fn a_waiting_lookup_gives_up_with_the_last_reason() {
        let err = resolve_within("mio.local:9000", Duration::from_millis(600), |_, port| {
            assert_eq!(port, 9000);
            Ok(Vec::new())
        })
        .unwrap_err();
        assert_eq!(err, "mio.local:9000 has no IPv4 address");
    }
}
