use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use ureq;

pub type Response = ureq::http::Response<ureq::Body>;

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub resolve: Duration,
    pub connect: Duration,
    pub global: Duration,
}

impl Timeouts {
    pub const fn new(resolve: u64, connect: u64, global: u64) -> Self {
        Self {
            resolve: Duration::from_secs(resolve),
            connect: Duration::from_secs(connect),
            global: Duration::from_secs(global),
        }
    }
}

pub fn agent(timeouts: Timeouts) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_resolve(Some(timeouts.resolve))
        .timeout_connect(Some(timeouts.connect))
        .timeout_global(Some(timeouts.global))
        .http_status_as_error(false)
        .user_agent(concat!("Mio/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Offline,
    Dropped,
    Other,
}

pub fn reach(error: &ureq::Error) -> Reach {
    use std::io::ErrorKind;
    match error {
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => Reach::Offline,
        ureq::Error::Timeout(timeout) => {
            if matches!(timeout, ureq::Timeout::Resolve | ureq::Timeout::Connect) {
                Reach::Offline
            } else {
                Reach::Dropped
            }
        }
        ureq::Error::Io(e) => {
            if matches!(
                e.kind(),
                ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::BrokenPipe
                    | ErrorKind::UnexpectedEof
                    | ErrorKind::TimedOut
                    | ErrorKind::Interrupted
                    | ErrorKind::WouldBlock
            ) {
                Reach::Dropped
            } else {
                Reach::Offline
            }
        }
        _ => Reach::Other,
    }
}

pub fn header_u64(response: &Response, name: &str) -> Option<u64> {
    response
        .headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
}

pub fn anilist_url() -> &'static str {
    static URL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        std::env::var("MIO_ANILIST_URL").unwrap_or_else(|_| "https://graphql.anilist.co".into())
    });
    &URL
}

pub fn backoff(first: Duration, longest: Duration, failures: u32) -> Duration {
    first.saturating_mul(1 << failures.min(16)).min(longest)
}

pub fn retry_after(response: &Response) -> Option<Duration> {
    header_u64(response, "retry-after")
        .map(Duration::from_secs)
        .or_else(|| reset_wait(response))
}

pub fn reset_wait(response: &Response) -> Option<Duration> {
    let reset = header_u64(response, "x-ratelimit-reset")?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(Duration::from_secs(reset.saturating_sub(now) + 1))
}

pub fn read_body(response: &mut Response, limit: u64) -> Result<Vec<u8>, ureq::Error> {
    response.body_mut().with_config().limit(limit).read_to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(headers: &[(&str, &str)]) -> Response {
        let mut builder = ureq::http::Response::builder().status(429);
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        builder
            .body(ureq::Body::builder().data(Vec::new()))
            .unwrap()
    }

    #[test]
    fn retry_after_wins_over_the_reset_time() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let both = reply(&[
            ("retry-after", "7"),
            ("x-ratelimit-reset", &(now + 30).to_string()),
        ]);
        assert_eq!(retry_after(&both), Some(Duration::from_secs(7)));
        let reset = reply(&[("x-ratelimit-reset", &(now + 30).to_string())]);
        let wait = retry_after(&reset).unwrap().as_secs();
        assert!((30..=31).contains(&wait), "{wait}");
        assert_eq!(retry_after(&reply(&[])), None);
    }

    #[test]
    fn unreachable_hosts_are_told_from_dropped_connections() {
        assert_eq!(reach(&ureq::Error::HostNotFound), Reach::Offline);
        assert_eq!(
            reach(&ureq::Error::Timeout(ureq::Timeout::Connect)),
            Reach::Offline
        );
        assert_eq!(
            reach(&ureq::Error::Timeout(ureq::Timeout::Global)),
            Reach::Dropped
        );
        let reset = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
        assert_eq!(reach(&ureq::Error::Io(reset)), Reach::Dropped);
        let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        assert_eq!(reach(&ureq::Error::Io(refused)), Reach::Offline);
        assert_eq!(reach(&ureq::Error::BadUri("x".into())), Reach::Other);
    }
}

#[cfg(test)]
mod backoff_tests {
    use super::*;

    #[test]
    fn backoff_doubles_up_to_the_cap() {
        let (first, longest) = (Duration::from_secs(3), Duration::from_secs(45));
        assert_eq!(backoff(first, longest, 0), first);
        assert_eq!(backoff(first, longest, 2), Duration::from_secs(12));
        assert_eq!(backoff(first, longest, 30), longest);
    }
}
