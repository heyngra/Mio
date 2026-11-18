use std::fmt;
use std::sync::OnceLock;
use std::time::Duration;

use mio_http::{Reach, Timeouts, reach, read_body, retry_after};
use mio_util::percent;
use serde::de::DeserializeOwned;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Unreachable,
    Expired,
    Rejected,
    Limited(u64),
    Server(u16),
    Unexpected(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unreachable => f.write_str("server unreachable"),
            Error::Expired => f.write_str("sign-in expired"),
            Error::Rejected => f.write_str("credentials rejected"),
            Error::Limited(secs) => write!(f, "rate limited for {secs} s"),
            Error::Server(status) => write!(f, "server error {status}"),
            Error::Unexpected(why) => write!(f, "unexpected answer: {why}"),
        }
    }
}

impl std::error::Error for Error {}

pub(crate) struct Reply {
    pub status: u16,
    pub retry_after: Option<u64>,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, Error> {
        serde_json::from_slice(&self.body).map_err(|e| {
            if self.body.trim_ascii_start().starts_with(b"<") {
                Error::Unreachable
            } else {
                Error::Unexpected(format!("status {}: {e}", self.status))
            }
        })
    }

    pub fn ok(self) -> Result<Self, Error> {
        if invalid_token(&self.body) {
            return Err(Error::Rejected);
        }
        match self.status {
            200..=299 => Ok(self),
            401 => Err(Error::Rejected),
            429 => Err(Error::Limited(self.retry_after.unwrap_or(60))),
            status @ (408 | 500..=599) => Err(Error::Server(status)),
            status => Err(Error::Unexpected(format!("status {status}"))),
        }
    }
}

fn invalid_token(body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Errors {
        errors: Vec<Message>,
    }
    #[derive(serde::Deserialize)]
    struct Message {
        message: String,
    }
    body.windows(13).any(|w| w == b"Invalid token")
        && serde_json::from_slice::<Errors>(body)
            .is_ok_and(|e| e.errors.iter().any(|m| m.message == "Invalid token"))
}

static AGENT: OnceLock<mio_http::ureq::Agent> = OnceLock::new();

#[derive(Clone)]
pub(crate) struct Http {
    agent: mio_http::ureq::Agent,
    global: Duration,
}

impl Http {
    pub fn new(global: Duration) -> Self {
        let agent = AGENT
            .get_or_init(|| mio_http::agent(Timeouts::new(4, 5, 60)))
            .clone();
        Self { agent, global }
    }

    pub fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
        bearer: Option<&str>,
    ) -> Result<Reply, Error> {
        let mut request = self
            .agent
            .post(url)
            .config()
            .timeout_global(Some(self.global))
            .build()
            .header("accept", "application/json")
            .header("content-type", "application/json");
        if let Some(token) = bearer {
            request = request.header("authorization", &format!("Bearer {token}"));
        }
        Self::finish(request.send(&serde_json::to_vec(body).unwrap_or_default()))
    }

    pub fn patch_form(
        &self,
        url: &str,
        form: &[(&str, String)],
        bearer: &str,
    ) -> Result<Reply, Error> {
        let body = form
            .iter()
            .map(|(k, v)| format!("{}={}", percent::encode(k), percent::encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let request = self
            .agent
            .patch(url)
            .config()
            .timeout_global(Some(self.global))
            .build()
            .header("accept", "application/json")
            .header("content-type", "application/x-www-form-urlencoded")
            .header("authorization", &format!("Bearer {bearer}"));
        Self::finish(request.send(body.as_bytes()))
    }

    pub fn delete(&self, url: &str, bearer: &str) -> Result<Reply, Error> {
        let request = self
            .agent
            .delete(url)
            .config()
            .timeout_global(Some(self.global))
            .build()
            .header("accept", "application/json")
            .header("authorization", &format!("Bearer {bearer}"));
        Self::finish(request.call())
    }

    pub fn get(&self, url: &str, bearer: Option<&str>) -> Result<Reply, Error> {
        let mut request = self
            .agent
            .get(url)
            .config()
            .timeout_global(Some(self.global))
            .build()
            .header("accept", "application/json");
        if let Some(token) = bearer {
            request = request.header("authorization", &format!("Bearer {token}"));
        }
        Self::finish(request.call())
    }

    fn finish(result: Result<mio_http::Response, mio_http::ureq::Error>) -> Result<Reply, Error> {
        let mut response = result.map_err(|e| match (&e, reach(&e)) {
            (
                mio_http::ureq::Error::Tls(_)
                | mio_http::ureq::Error::Rustls(_)
                | mio_http::ureq::Error::Protocol(_),
                _,
            ) => Error::Unreachable,
            (_, Reach::Other) => Error::Unexpected(e.to_string()),
            _ => Error::Unreachable,
        })?;
        let status = response.status().as_u16();
        let retry_after = retry_after(&response).map(|wait| wait.as_secs());
        let body = read_body(&mut response, 16 << 20).map_err(|_| Error::Unreachable)?;
        Ok(Reply {
            status,
            retry_after,
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: &str) -> Reply {
        Reply {
            status,
            retry_after: None,
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn anilist_invalid_token_is_rejected_at_any_status() {
        let body = r#"{"errors":[{"message":"Invalid token","status":400}],"data":null}"#;
        assert_eq!(reply(400, body).ok().err(), Some(Error::Rejected));
        assert_eq!(reply(200, body).ok().err(), Some(Error::Rejected));
        let notes = r#"{"data":{"MediaList":{"notes":"Invalid token"}}}"#;
        assert!(reply(200, notes).ok().is_ok());
    }

    #[test]
    fn server_trouble_is_told_apart_from_real_errors() {
        assert_eq!(reply(503, "").ok().err(), Some(Error::Server(503)));
        assert_eq!(reply(408, "").ok().err(), Some(Error::Server(408)));
        assert!(matches!(
            reply(404, "").ok().err(),
            Some(Error::Unexpected(_))
        ));
    }

    #[test]
    fn a_portal_page_or_a_broken_tls_link_is_retried() {
        let portal = reply(200, "<html><body>Sign in to the Wi-Fi</body></html>");
        assert_eq!(
            portal.json::<serde_json::Value>().err(),
            Some(Error::Unreachable)
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
            }
        });
        let http = Http::new(Duration::from_secs(5));
        assert_eq!(
            http.get(&format!("https://127.0.0.1:{port}/"), None).err(),
            Some(Error::Unreachable)
        );
    }
}
