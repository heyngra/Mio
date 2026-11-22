use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use mio_http::ureq;
use mio_http::{Reach, Response, Timeouts, header_u64, reach, read_body, reset_wait};
use serde_json::{Value, json};

use crate::pace::{Pacer, Priority};

pub(crate) static ANILIST_PACE: Pacer = Pacer::new(Duration::from_millis(2300), 4);

pub fn pace_anilist(priority: Priority) -> bool {
    if let Some(until) = ANILIST_PACE.blocked_until()
        && until.saturating_duration_since(Instant::now()) > SHORT_WAIT
    {
        return false;
    }
    ANILIST_PACE.take(priority);
    true
}

pub fn anilist_blocked_for() -> Duration {
    ANILIST_PACE
        .blocked_until()
        .map_or(Duration::ZERO, |until| {
            until.saturating_duration_since(Instant::now())
        })
}

pub fn anilist_limited(wait: Duration) {
    ANILIST_PACE.block_until(Instant::now() + wait.min(LONGEST_WAIT));
}
pub(crate) const SHORT_WAIT: Duration = Duration::from_secs(3);
pub(crate) const LIMIT_WINDOW: Duration = Duration::from_secs(60);
pub(crate) const LONGEST_WAIT: Duration = Duration::from_secs(65);
pub(crate) const MAX_JSON: u64 = 32 << 20;
pub(crate) const MAX_IMAGE: u64 = 12 << 20;

#[derive(Debug)]
pub struct Offline;

impl std::fmt::Display for Offline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("offline")
    }
}

impl std::error::Error for Offline {}

pub fn is_offline(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Offline>().is_some()
}

#[derive(Debug)]
pub struct Transient;

impl std::fmt::Display for Transient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("connection dropped")
    }
}

impl std::error::Error for Transient {}

pub fn is_transient(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Transient>().is_some()
}

fn transport(error: ureq::Error) -> anyhow::Error {
    if mio_http::guard::blocked(&error).is_some() {
        anyhow!(error).context(Refused)
    } else if reach(&error) == Reach::Offline {
        anyhow!(error).context(Offline)
    } else {
        anyhow!(error).context(Transient)
    }
}

#[derive(Debug)]
pub struct Limited {
    pub until: Instant,
}

impl std::fmt::Display for Limited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("rate-limited")
    }
}

impl std::error::Error for Limited {}

pub fn limited_until(error: &anyhow::Error) -> Option<Instant> {
    error.downcast_ref::<Limited>().map(|limited| limited.until)
}

fn retry_after(response: &Response) -> Duration {
    mio_http::retry_after(response)
        .unwrap_or(LIMIT_WINDOW)
        .clamp(Duration::from_secs(1), LONGEST_WAIT)
}

fn answer(mut value: Value) -> Result<Value> {
    let data = value["data"].take();
    let whole = data
        .as_object()
        .is_some_and(|fields| fields.values().all(|field| !field.is_null()));
    match value["errors"]
        .as_array()
        .filter(|errors| !errors.is_empty())
    {
        Some(errors) if !whole => bail!("GraphQL errors {}", Value::from(errors.clone())),
        _ if data.is_null() => bail!("AniList answered without data"),
        _ => Ok(data),
    }
}

#[derive(Clone)]
pub struct Http {
    agent: ureq::Agent,
    pub priority: Priority,
}

pub fn agent() -> ureq::Agent {
    mio_http::agent(Timeouts::new(4, 5, 25))
}

pub fn art_agent() -> ureq::Agent {
    mio_http::guard::agent(
        Timeouts::new(4, 5, 25),
        std::sync::Arc::new(mio_http::guard::Public),
    )
}

#[derive(Debug)]
pub struct Refused;

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("refused")
    }
}

pub fn is_refused(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Refused>().is_some()
}

impl Http {
    pub fn new(agent: ureq::Agent) -> Self {
        Self {
            agent,
            priority: Priority::default(),
        }
    }

    fn read(response: &mut Response, limit: u64) -> Result<Vec<u8>> {
        read_body(response, limit).map_err(|e| anyhow!(e).context(Transient))
    }

    pub fn get(&mut self, url: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let mut response = self.agent.get(url).call().map_err(transport)?;
        match response.status().as_u16() {
            200 => Self::read(&mut response, limit).map(Some),
            404 | 410 => Ok(None),
            429 => Err(anyhow::Error::new(Limited {
                until: Instant::now() + retry_after(&response),
            })),
            status => bail!("GET {url}: HTTP {status}"),
        }
    }

    pub fn image(&mut self, url: &str) -> Result<Option<Vec<u8>>> {
        self.get(url, MAX_IMAGE)
    }

    pub fn anilist(&mut self, query: &str, variables: Value) -> Result<Value> {
        let body = serde_json::to_vec(&json!({ "query": query, "variables": variables }))?;
        let mut retried = false;
        loop {
            if let Some(until) = ANILIST_PACE.blocked_until()
                && until.saturating_duration_since(Instant::now()) > SHORT_WAIT
            {
                return Err(anyhow::Error::new(Limited { until }));
            }
            ANILIST_PACE.take(self.priority);
            let url = mio_http::anilist_url();
            let mut response = self
                .agent
                .post(url)
                .header("Accept", "application/json")
                .header("Content-Type", "application/json")
                .send(&body[..])
                .map_err(transport)?;
            let status = response.status().as_u16();
            if status == 429 {
                let until = Instant::now() + retry_after(&response);
                ANILIST_PACE.block_until(until);
                if !retried && until.saturating_duration_since(Instant::now()) <= SHORT_WAIT {
                    retried = true;
                    continue;
                }
                return Err(anyhow::Error::new(Limited { until }));
            }
            if header_u64(&response, "x-ratelimit-remaining") == Some(0) {
                let wait = reset_wait(&response)
                    .unwrap_or(LIMIT_WINDOW)
                    .min(LONGEST_WAIT);
                ANILIST_PACE.block_until(Instant::now() + wait);
            }
            let bytes = Self::read(&mut response, MAX_JSON)?;
            let value: Value = serde_json::from_slice(&bytes)
                .context("AniList answered with something else than JSON")?;
            if status != 200 {
                bail!("AniList: HTTP {status}: {}", value["errors"]);
            }
            return answer(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_with_errors_and_missing_parts_is_not_taken() {
        let whole = json!({"data": {"q0": {"media": []}, "q1": {"media": [{"id": 1}]}}});
        assert_eq!(answer(whole).unwrap()["q1"]["media"][0]["id"], 1);
        let partial = json!({"data": {"q0": {"media": []}, "q1": null}, "errors": [{"message": "Internal Server Error"}]});
        assert!(answer(partial).is_err());
        let none =
            json!({"data": null, "errors": [{"message": "Too Many Requests.", "status": 429}]});
        assert!(answer(none).is_err());
        let warned =
            json!({"data": {"Page": {"media": []}}, "errors": [{"message": "deprecated"}]});
        assert!(answer(warned).is_ok());
        assert!(answer(json!({})).is_err());
    }

    #[test]
    fn a_refusal_for_now_says_when_to_ask_again() {
        let until = Instant::now() + Duration::from_secs(9);
        assert_eq!(
            limited_until(&anyhow::Error::new(Limited { until })),
            Some(until)
        );
        assert_eq!(limited_until(&anyhow!("HTTP 500")), None);
    }
}
