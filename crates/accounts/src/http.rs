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
        let mut response = result.map_err(|e| match reach(&e) {
            Reach::Other => Error::Unexpected(e.to_string()),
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
