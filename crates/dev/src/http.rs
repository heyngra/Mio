use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConnection, StreamOwned};

use crate::pin::{Pin, client_config};

const MAX_LINE: u64 = 8192;
const MAX_HEADERS: usize = 64;

fn read_line(r: &mut impl BufRead) -> io::Result<String> {
    let mut buf = Vec::new();
    r.take(MAX_LINE).read_until(b'\n', &mut buf)?;
    if buf.last() != Some(&b'\n') {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            if buf.is_empty() {
                "connection closed"
            } else {
                "line too long"
            },
        ));
    }
    String::from_utf8(buf)
        .map(|s| s.trim_end_matches(['\r', '\n']).to_owned())
        .map_err(|_| io::Error::new(ErrorKind::InvalidData, "not UTF-8"))
}

fn read_headers(r: &mut impl BufRead) -> io::Result<Vec<(String, String)>> {
    let mut headers = Vec::new();
    loop {
        let line = read_line(r)?;
        if line.is_empty() {
            return Ok(headers);
        }
        if headers.len() >= MAX_HEADERS {
            return Err(io::Error::new(ErrorKind::InvalidData, "too many headers"));
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
        }
    }
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

/// Percent-encodes everything but unreserved characters and `/`, for a query value.
pub fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Reverses `encode`; a malformed escape is kept as written.
pub fn decode(value: &str) -> String {
    let b = value.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        match (b[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
}

impl Request {
    pub fn read(r: &mut impl BufRead) -> io::Result<Self> {
        let line = read_line(r)?;
        let mut parts = line.split_whitespace();
        let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
            return Err(io::Error::new(ErrorKind::InvalidData, "bad request line"));
        };
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        Ok(Self {
            method: method.to_owned(),
            path: path.to_owned(),
            query: query.to_owned(),
            headers: read_headers(r)?,
        })
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }

    pub fn bearer(&self) -> Option<&str> {
        self.header("authorization")?.strip_prefix("Bearer ")
    }

    pub fn length(&self) -> usize {
        self.header("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    pub fn param(&self, name: &str) -> Option<&str> {
        self.query
            .split('&')
            .filter_map(|p| p.split_once('=').or(Some((p, ""))))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v)
    }

    pub fn body(&self, r: &mut impl Read, max: usize) -> io::Result<Vec<u8>> {
        let len = self.length();
        if len > max {
            return Err(io::Error::new(ErrorKind::InvalidData, "body too large"));
        }
        let mut body = vec![0u8; len];
        r.read_exact(&mut body)?;
        Ok(body)
    }
}

pub fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

pub fn respond(w: &mut impl Write, code: u16, content_type: &str, body: &[u8]) -> io::Result<()> {
    write!(
        w,
        "HTTP/1.1 {code} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        reason(code),
        body.len()
    )?;
    w.write_all(body)?;
    w.flush()
}

pub fn respond_json(w: &mut impl Write, code: u16, body: &serde_json::Value) -> io::Result<()> {
    respond(w, code, "application/json", body.to_string().as_bytes())
}

pub fn respond_error(w: &mut impl Write, code: u16, message: &str) -> io::Result<()> {
    respond_json(w, code, &serde_json::json!({ "error": message }))
}

pub fn stream_head(w: &mut impl Write, content_type: &str) -> io::Result<()> {
    write!(
        w,
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    )?;
    w.flush()
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
}

impl Response {
    pub fn read(r: &mut impl BufRead) -> io::Result<Self> {
        let line = read_line(r)?;
        let status = line
            .split_whitespace()
            .nth(1)
            .and_then(|c| c.parse().ok())
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "bad status line"))?;
        Ok(Self {
            status,
            headers: read_headers(r)?,
        })
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }
}

pub type Tls = StreamOwned<ClientConnection, TcpStream>;

pub struct Reply {
    pub response: Response,
    pub body: BufReader<Tls>,
}

impl Reply {
    pub fn bytes(mut self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        match self
            .response
            .header("content-length")
            .and_then(|v| v.parse::<u64>().ok())
        {
            Some(len) => {
                (&mut self.body).take(len).read_to_end(&mut out)?;
            }
            None => match self.body.read_to_end(&mut out) {
                Err(e) if e.kind() != ErrorKind::UnexpectedEof => return Err(e),
                _ => {}
            },
        }
        Ok(out)
    }

    pub fn json(self) -> io::Result<serde_json::Value> {
        let bytes = self.bytes()?;
        if bytes.is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_slice(&bytes).map_err(|e| io::Error::new(ErrorKind::InvalidData, e))
    }
}

pub struct Client {
    pub addr: SocketAddr,
    pub pin: Arc<Pin>,
    pub tokens: Vec<(String, String)>,
    pub timeout: Option<Duration>,
    pub command: String,
}

impl Client {
    pub fn connect(&self) -> io::Result<(Tls, String)> {
        let config = client_config(self.pin.clone()).map_err(io::Error::other)?;
        let name = ServerName::try_from("mio.local").map_err(io::Error::other)?;
        let mut conn = ClientConnection::new(config, name).map_err(io::Error::other)?;
        let mut tcp = TcpStream::connect_timeout(&self.addr, Duration::from_secs(5))?;
        tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
        while conn.is_handshaking() {
            conn.complete_io(&mut tcp)?;
        }
        tcp.set_read_timeout(self.timeout)?;
        let fp = self
            .pin
            .seen()
            .ok_or_else(|| io::Error::other("no certificate"))?;
        Ok((StreamOwned::new(conn, tcp), fp))
    }

    pub fn send(&self, method: &str, path: &str, body: &[u8]) -> io::Result<Reply> {
        let (tls, fp) = self.connect()?;
        self.request(tls, &fp, method, path, body)
    }

    pub fn request(
        &self,
        mut tls: Tls,
        fingerprint: &str,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> io::Result<Reply> {
        let auth = self
            .tokens
            .iter()
            .find(|(f, _)| f == "*" || f == fingerprint)
            .map_or_else(String::new, |(_, t)| {
                format!("Authorization: Bearer {t}\r\n")
            });
        let command = if self.command.is_empty() {
            String::new()
        } else {
            format!("X-Mio-Command: {}\r\n", self.command)
        };
        write!(
            tls,
            "{method} {path} HTTP/1.1\r\nHost: mio.local\r\n{auth}{command}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )?;
        tls.write_all(body)?;
        tls.flush()?;
        let mut reader = BufReader::new(tls);
        let response = Response::read(&mut reader)?;
        Ok(Reply {
            response,
            body: reader,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_round_trip() {
        let path = "/tmp/a b&c#d%e/ż";
        assert_eq!(encode(path), "/tmp/a%20b%26c%23d%25e/%C5%BC");
        assert_eq!(decode(&encode(path)), path);
        assert_eq!(decode("%2Fx%zz%"), "/x%zz%");
    }

    #[test]
    fn parses_a_request() {
        let raw = b"GET /logs/follow?source=app&x HTTP/1.1\r\nAuthorization: Bearer abc\r\nContent-Length: 3\r\n\r\nhey";
        let mut r = BufReader::new(&raw[..]);
        let req = Request::read(&mut r).unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/logs/follow");
        assert_eq!(req.param("source"), Some("app"));
        assert_eq!(req.param("x"), Some(""));
        assert_eq!(req.param("y"), None);
        assert_eq!(req.bearer(), Some("abc"));
        assert_eq!(req.body(&mut r, 10).unwrap(), b"hey");
    }

    #[test]
    fn refuses_huge_lines_and_bodies() {
        let long = format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(9000));
        assert!(Request::read(&mut BufReader::new(long.as_bytes())).is_err());
        let raw = b"POST / HTTP/1.1\r\nContent-Length: 100\r\n\r\n";
        let mut r = BufReader::new(&raw[..]);
        let req = Request::read(&mut r).unwrap();
        assert!(req.body(&mut r, 10).is_err());
    }
}
