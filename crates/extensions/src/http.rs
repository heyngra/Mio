use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use mio_http::tunnel::{self, Via};
use mio_http::{Timeouts, read_body, ureq};

pub const MAX_BODY: u64 = 8 << 20;
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub status_text: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

const TIMEOUTS: Timeouts = Timeouts::new(5, 8, 15);

static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
static TUNNEL: OnceLock<ureq::Agent> = OnceLock::new();

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reach {
    reached: u64,
    failed: u64,
}

struct Tally {
    reach: Reach,
    last: String,
}

static TALLY: Mutex<Tally> = Mutex::new(Tally {
    reach: Reach {
        reached: 0,
        failed: 0,
    },
    last: String::new(),
});

fn tally() -> std::sync::MutexGuard<'static, Tally> {
    TALLY.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn reach() -> Reach {
    tally().reach
}

pub fn unreachable_since(before: Reach) -> Option<String> {
    let t = tally();
    (t.reach.failed > before.failed && t.reach.reached == before.reached).then(|| t.last.clone())
}

fn unreachable(error: anyhow::Error) -> anyhow::Error {
    let mut t = tally();
    t.reach.failed += 1;
    t.last = error.to_string();
    error
}

#[derive(Clone)]
pub struct Http {
    agent: ureq::Agent,
    timeout: Duration,
}

impl Default for Http {
    fn default() -> Self {
        Self::new(REQUEST_TIMEOUT)
    }
}

impl Http {
    pub fn new(timeout: Duration) -> Self {
        let agent = AGENT.get_or_init(|| mio_http::agent(TIMEOUTS)).clone();
        Self { agent, timeout }
    }

    fn agent(&self) -> Result<&ureq::Agent> {
        match tunnel::via() {
            Via::Direct => Ok(&self.agent),
            Via::Tunnel(iface) => Ok(TUNNEL.get_or_init(|| tunnel::agent(TIMEOUTS, iface))),
            Via::Blocked => Err(unreachable(anyhow!("VPN not connected"))),
        }
    }

    pub fn send(&self, request: Request) -> Result<Response> {
        let method = ureq::http::Method::from_bytes(request.method.to_ascii_uppercase().as_bytes())
            .map_err(|_| anyhow!("bad method {:?}", request.method))?;
        let agent = self.agent()?;
        let mut builder = ureq::http::Request::builder()
            .method(method)
            .uri(&request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        let mut response = if request.body.is_empty() {
            let request = builder.body(()).context("bad request")?;
            let request = agent
                .configure_request(request)
                .timeout_global(Some(self.timeout))
                .build();
            agent.run(request)
        } else {
            let request = builder.body(request.body).context("bad request")?;
            let request = agent
                .configure_request(request)
                .timeout_global(Some(self.timeout))
                .build();
            agent.run(request)
        }
        .map_err(|e| unreachable(anyhow!("network error: {e}")))?;
        tally().reach.reached += 1;

        let status = response.status();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
            .collect();
        let url = ureq::ResponseExt::get_uri(&response).to_string();
        let body = read_body(&mut response, MAX_BODY)
            .map_err(|e| anyhow!("reading the response failed: {e}"))?;
        Ok(Response {
            status: status.as_u16(),
            status_text: status.canonical_reason().unwrap_or("").to_string(),
            url,
            headers,
            body,
        })
    }

    pub fn get_text(&self, url: &str) -> Result<Option<String>> {
        let response = self.send(Request {
            method: "GET".into(),
            url: url.into(),
            ..Request::default()
        })?;
        match response.status {
            200 => Ok(Some(
                String::from_utf8(response.body).context("the answer is not UTF-8 text")?,
            )),
            404 | 410 => Ok(None),
            status => bail!("{url} answered {status}"),
        }
    }
}
