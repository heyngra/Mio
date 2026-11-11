use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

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

#[derive(Clone)]
pub struct Http {
    agent: ureq::Agent,
}

impl Default for Http {
    fn default() -> Self {
        Self::new(REQUEST_TIMEOUT)
    }
}

impl Http {
    pub fn new(timeout: Duration) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_resolve(Some(Duration::from_secs(5)))
            .timeout_connect(Some(Duration::from_secs(8)))
            .timeout_global(Some(timeout))
            .http_status_as_error(false)
            .user_agent(concat!("Mio/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self { agent }
    }

    pub fn send(&self, request: Request) -> Result<Response> {
        let method = ureq::http::Method::from_bytes(request.method.to_ascii_uppercase().as_bytes())
            .map_err(|_| anyhow!("bad method {:?}", request.method))?;
        let mut builder = ureq::http::Request::builder()
            .method(method)
            .uri(&request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        let mut response = if request.body.is_empty() {
            self.agent.run(builder.body(()).context("bad request")?)
        } else {
            self.agent
                .run(builder.body(request.body).context("bad request")?)
        }
        .map_err(|e| anyhow!("network error: {e}"))?;

        let status = response.status();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
            .collect();
        let url = ureq::ResponseExt::get_uri(&response).to_string();
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_vec()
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
