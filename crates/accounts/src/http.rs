use std::fmt;
use std::time::Duration;

use serde::de::DeserializeOwned;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Unreachable,
    Expired,
    Rejected,
    Limited(u64),
    Unexpected(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unreachable => f.write_str("server unreachable"),
            Error::Expired => f.write_str("sign-in expired"),
            Error::Rejected => f.write_str("credentials rejected"),
            Error::Limited(secs) => write!(f, "rate limited for {secs} s"),
            Error::Unexpected(why) => write!(f, "unexpected answer: {why}"),
        }
    }
}

impl std::error::Error for Error {}

fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub(crate) struct Reply {
    pub status: u16,
    pub retry_after: Option<u64>,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, Error> {
        serde_json::from_slice(&self.body)
            .map_err(|e| Error::Unexpected(format!("status {}: {e}", self.status)))
    }

    pub fn ok(self) -> Result<Self, Error> {
        match self.status {
            200..=299 => Ok(self),
            401 => Err(Error::Rejected),
            429 => Err(Error::Limited(self.retry_after.unwrap_or(60))),
            status => Err(Error::Unexpected(format!("status {status}"))),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Http {
    agent: ureq::Agent,
}

impl Http {
    pub fn new(global: Duration) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_resolve(Some(Duration::from_secs(4)))
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(global))
            .http_status_as_error(false)
            .user_agent(concat!("Mio/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self { agent }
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
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let request = self
            .agent
            .patch(url)
            .header("accept", "application/json")
            .header("content-type", "application/x-www-form-urlencoded")
            .header("authorization", &format!("Bearer {bearer}"));
        Self::finish(request.send(body.as_bytes()))
    }

    pub fn delete(&self, url: &str, bearer: &str) -> Result<Reply, Error> {
        let request = self
            .agent
            .delete(url)
            .header("accept", "application/json")
            .header("authorization", &format!("Bearer {bearer}"));
        Self::finish(request.call())
    }

    pub fn get(&self, url: &str, bearer: Option<&str>) -> Result<Reply, Error> {
        let mut request = self.agent.get(url).header("accept", "application/json");
        if let Some(token) = bearer {
            request = request.header("authorization", &format!("Bearer {token}"));
        }
        Self::finish(request.call())
    }

    fn finish(
        result: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<Reply, Error> {
        let mut response = result.map_err(|e| match e {
            ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::Timeout(_)
            | ureq::Error::Io(_) => Error::Unreachable,
            other => Error::Unexpected(other.to_string()),
        })?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok());
        let body = response
            .body_mut()
            .with_config()
            .limit(16 << 20)
            .read_to_vec()
            .map_err(|_| Error::Unreachable)?;
        Ok(Reply {
            status,
            retry_after,
            body,
        })
    }
}
