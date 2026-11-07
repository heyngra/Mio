use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;

use crate::{Manifest, fetch_manifest};

pub const PORT: u16 = 7879;

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Idle,
    Waiting,
    Declined,
    Expired,
    Installing(u8),
    Failed(String),
    Restarting,
}

impl State {
    pub fn busy(&self) -> bool {
        matches!(
            self,
            State::Waiting | State::Installing(_) | State::Restarting
        )
    }

    pub fn json(&self) -> String {
        let (name, percent, error) = match self {
            State::Idle => ("idle", 0, ""),
            State::Waiting => ("waiting", 0, ""),
            State::Declined => ("declined", 0, ""),
            State::Expired => ("expired", 0, ""),
            State::Installing(p) => ("installing", *p, ""),
            State::Failed(e) => ("failed", 0, e.as_str()),
            State::Restarting => ("restarting", 100, ""),
        };
        serde_json::json!({ "state": name, "percent": percent, "error": error }).to_string()
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub url: String,
    pub code: String,
    pub from: String,
    pub manifest: Manifest,
}

#[derive(Deserialize)]
struct Body {
    url: String,
    code: String,
    #[serde(default)]
    from: String,
}

#[derive(Clone)]
pub struct Status(Arc<Mutex<State>>);

impl Default for Status {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(State::Idle)))
    }
}

impl Status {
    pub fn set(&self, state: State) {
        *self.0.lock().unwrap() = state;
    }

    pub fn get(&self) -> State {
        self.0.lock().unwrap().clone()
    }
}

pub struct Remote {
    status: Status,
    stop: Arc<AtomicBool>,
    addr: SocketAddr,
}

impl Remote {
    pub fn start(
        port: u16,
        on_request: impl Fn(Request) + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        Self::start_on(IpAddr::from([0, 0, 0, 0]), port, on_request)
    }

    pub fn start_on(
        ip: IpAddr,
        port: u16,
        on_request: impl Fn(Request) + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind((ip, port))?;
        let addr = listener.local_addr()?;
        let status = Status(Arc::new(Mutex::new(State::Idle)));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_status, thread_stop) = (status.clone(), stop.clone());
        let on_request = Arc::new(on_request);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if thread_stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let (status, on_request) = (thread_status.clone(), on_request.clone());
                std::thread::spawn(move || handle(stream, &status, &*on_request));
            }
        });
        Ok(Self { status, stop, addr })
    }

    pub fn status(&self) -> Status {
        self.status.clone()
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(
            &(IpAddr::from([127, 0, 0, 1]), self.addr.port()).into(),
            Duration::from_secs(1),
        );
    }
}

fn reply(stream: &mut TcpStream, code: u16, body: &str) {
    let reason = match code {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        _ => "Bad Gateway",
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn error(message: &str) -> String {
    serde_json::json!({ "error": message }).to_string()
}

fn handle(mut stream: TcpStream, status: &Status, on_request: &(dyn Fn(Request) + Send + Sync)) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let peer = stream
        .peer_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
    let Ok(clone) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(clone);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = header.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            length = v.trim().parse().unwrap_or(0);
        }
    }
    let mut parts = line.split_whitespace();
    match (parts.next(), parts.next()) {
        (Some("GET"), Some("/update")) => reply(&mut stream, 200, &status.get().json()),
        (Some("POST"), Some("/update")) => {
            if length > 4096 {
                return reply(&mut stream, 400, &error("request too large"));
            }
            let mut body = vec![0u8; length];
            if reader.read_exact(&mut body).is_err() {
                return reply(&mut stream, 400, &error("incomplete request"));
            }
            let Ok(body) = serde_json::from_slice::<Body>(&body) else {
                return reply(&mut stream, 400, &error("expected {url, code, from}"));
            };
            if body.code.len() != 6 || !body.code.bytes().all(|b| b.is_ascii_digit()) {
                return reply(&mut stream, 400, &error("the code must be 6 digits"));
            }
            if !body.url.starts_with("http://") && !body.url.starts_with("https://") {
                return reply(&mut stream, 400, &error("the url must be http or https"));
            }
            if status.get().busy() {
                return reply(
                    &mut stream,
                    409,
                    &error("another update is waiting or running"),
                );
            }
            let manifest = match fetch_manifest(&body.url) {
                Ok(m) => m,
                Err(e) => return reply(&mut stream, 502, &error(&format!("{e:#}"))),
            };
            {
                let mut state = status.0.lock().unwrap();
                if state.busy() {
                    drop(state);
                    return reply(
                        &mut stream,
                        409,
                        &error("another update is waiting or running"),
                    );
                }
                *state = State::Waiting;
            }
            let from = match body.from.trim() {
                "" => peer,
                name => format!("{name} ({peer})"),
            };
            on_request(Request {
                url: body.url,
                code: body.code,
                from,
                manifest,
            });
            reply(&mut stream, 202, &State::Waiting.json());
        }
        _ => reply(&mut stream, 404, &error("unknown request")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http(port: u16, request: &str) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(request.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let code = out[9..12].parse().unwrap();
        (code, out.split("\r\n\r\n").nth(1).unwrap_or("").to_owned())
    }

    fn post(port: u16, body: &str) -> (u16, String) {
        http(
            port,
            &format!(
                "POST /update HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        )
    }

    #[test]
    fn reports_state_and_rejects_bad_requests() {
        let remote = Remote::start(0, |_| {}).unwrap();
        let port = remote.port();
        assert_eq!(
            http(port, "GET /update HTTP/1.1\r\n\r\n"),
            (200, r#"{"error":"","percent":0,"state":"idle"}"#.into())
        );
        assert_eq!(post(port, r#"{"url":"http://x/","code":"12"}"#).0, 400);
        assert_eq!(
            post(port, r#"{"url":"file:///etc","code":"123456"}"#).0,
            400
        );
        assert_eq!(
            post(port, r#"{"url":"http://127.0.0.1:1/","code":"123456"}"#).0,
            502
        );
        remote.status().set(State::Installing(40));
        assert_eq!(
            post(port, r#"{"url":"http://127.0.0.1:1/","code":"123456"}"#).0,
            409
        );
        assert!(
            http(port, "GET /update HTTP/1.1\r\n\r\n")
                .1
                .contains(r#""percent":40"#)
        );
        assert_eq!(http(port, "GET /other HTTP/1.1\r\n\r\n").0, 404);
    }
}
