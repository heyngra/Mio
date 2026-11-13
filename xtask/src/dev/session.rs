use super::*;

pub(super) fn command_id() -> String {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| mio_util::random::random_hex(8).unwrap_or_default())
        .clone()
}

pub(super) fn resolve(host: &str) -> Result<SocketAddr, String> {
    let host = alias(host);
    let host = host.as_str();
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (
            name,
            port.parse().map_err(|_| format!("bad port in {host}"))?,
        ),
        None => (host, mio_dev::PORT),
    };
    (name, port)
        .to_socket_addrs()
        .map_err(|e| {
            format!(
                "cannot find {host}: {e}. Is developer mode on? Pass --host with the machine's IP"
            )
        })?
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| format!("{host} has no IPv4 address"))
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
        let machines = load();
        if machines.is_empty() {
            return Err("this PC is not paired yet: run `cargo x dev pair [--host HOST]`".into());
        }
        let host = alias(&host.unwrap_or_else(|| default_host(&machines)));
        let client = Client {
            addr: resolve(&host)?,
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
