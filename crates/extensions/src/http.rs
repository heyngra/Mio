use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use mio_http::guard;
use mio_http::tunnel::{self, Via};
use mio_http::{Timeouts, read_body, ureq};

use crate::hosts::{ExtensionGate, Policies};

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
static TUNNEL: Mutex<Option<(&'static str, ureq::Agent)>> = Mutex::new(None);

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

#[derive(Debug, Default)]
pub struct Guards {
    pub policies: Arc<Policies>,
    agents: Mutex<HashMap<String, (u64, Via, ureq::Agent)>>,
}

impl Guards {
    pub fn new(policies: Arc<Policies>) -> Self {
        Self {
            policies,
            agents: Mutex::default(),
        }
    }

    pub(crate) fn forget(&self, id: &str) {
        self.policies.forget(id);
        self.agents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }

    fn agent(&self, id: &str) -> Result<ureq::Agent> {
        let via = tunnel::via();
        if via == Via::Blocked {
            return Err(unreachable(anyhow!("VPN not connected")));
        }
        let version = self.policies.version(id);
        let mut agents = self.agents.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((v, w, agent)) = agents.get(id)
            && *v == version
            && *w == via
        {
            return Ok(agent.clone());
        }
        let gate = Arc::new(ExtensionGate {
            policies: self.policies.clone(),
            id: id.to_owned(),
        });
        let agent = match via {
            Via::Tunnel(iface) => tunnel::guarded_agent(TIMEOUTS, iface, gate),
            _ => guard::agent(TIMEOUTS, gate),
        };
        agents.insert(id.to_owned(), (version, via, agent.clone()));
        Ok(agent)
    }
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

    fn agent(&self) -> Result<ureq::Agent> {
        match tunnel::via() {
            Via::Direct => Ok(self.agent.clone()),
            Via::Tunnel(iface) => {
                let mut slot = TUNNEL.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some((prev, agent)) = slot.as_ref()
                    && *prev == iface
                {
                    return Ok(agent.clone());
                }
                let agent = tunnel::agent(TIMEOUTS, iface);
                *slot = Some((iface, agent.clone()));
                Ok(agent)
            }
            Via::Blocked => Err(unreachable(anyhow!("VPN not connected"))),
        }
    }

    pub fn send(&self, request: Request) -> Result<Response> {
        let agent = self.agent()?;
        self.run(&agent, request, |_| {})
    }

    pub fn send_as(&self, guards: &Guards, id: &str, request: Request) -> Result<Response> {
        let agent = guards.agent(id)?;
        self.run(&agent, request, |host| {
            guards.policies.note_blocked(id, host)
        })
    }

    fn run(
        &self,
        agent: &ureq::Agent,
        request: Request,
        refused: impl Fn(&str),
    ) -> Result<Response> {
        let method = ureq::http::Method::from_bytes(request.method.to_ascii_uppercase().as_bytes())
            .map_err(|_| anyhow!("bad method {:?}", request.method))?;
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
        .map_err(|e| match guard::blocked(&e) {
            Some(blocked) => {
                refused(&blocked.host);
                anyhow!("blocked: {blocked}")
            }
            None => unreachable(anyhow!("network error: {e}")),
        })?;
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
        text_of(url, response)
    }

    pub fn get_public_text(&self, url: &str, local: &[String]) -> Result<Option<String>> {
        let gate = Arc::new(PublicExcept(local.to_vec()));
        let agent = match tunnel::via() {
            Via::Blocked => return Err(unreachable(anyhow!("VPN not connected"))),
            Via::Tunnel(iface) => tunnel::guarded_agent(TIMEOUTS, iface, gate),
            Via::Direct => guard::agent(TIMEOUTS, gate),
        };
        let response = self.run(
            &agent,
            Request {
                method: "GET".into(),
                url: url.into(),
                ..Request::default()
            },
            |_| {},
        )?;
        text_of(url, response)
    }
}

#[derive(Debug)]
struct PublicExcept(Vec<String>);

impl guard::Gate for PublicExcept {
    fn local(&self, host: &str) -> Option<bool> {
        Some(self.0.iter().any(|h| h == host))
    }
}

fn text_of(url: &str, response: Response) -> Result<Option<String>> {
    match response.status {
        200 => Ok(Some(
            String::from_utf8(response.body).context("the answer is not UTF-8 text")?,
        )),
        404 | 410 => Ok(None),
        status => bail!("{url} answered {status}"),
    }
}
