use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod dns;
pub mod guard;
pub mod tunnel;

pub use ureq;

pub type Response = ureq::http::Response<ureq::Body>;

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub resolve: Duration,
    pub connect: Duration,
    pub global: Duration,
    pub per_read: Option<Duration>,
}

impl Timeouts {
    pub const fn new(resolve: u64, connect: u64, global: u64) -> Self {
        Self {
            resolve: Duration::from_secs(resolve),
            connect: Duration::from_secs(connect),
            global: Duration::from_secs(global),
            per_read: None,
        }
    }

    pub const fn per_read(self, secs: u64) -> Self {
        Self {
            per_read: Some(Duration::from_secs(secs)),
            ..self
        }
    }
}

fn config(timeouts: Timeouts) -> ureq::config::Config {
    config_builder(timeouts).build()
}

fn config_builder(timeouts: Timeouts) -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    ureq::Agent::config_builder()
        .timeout_resolve(Some(timeouts.resolve))
        .timeout_connect(Some(timeouts.connect))
        .timeout_global(Some(timeouts.global))
        .timeout_per_read(timeouts.per_read)
        .http_status_as_error(false)
        .user_agent(concat!("Mio/", env!("CARGO_PKG_VERSION")))
}

pub fn agent(timeouts: Timeouts) -> ureq::Agent {
    config(timeouts).into()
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
    fn a_server_that_stops_sending_fails_after_the_read_limit() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = socket.read(&mut request);
            socket
                .write_all(
                    b"HTTP/1.1 200 OK
Content-Length: 100

abc",
                )
                .unwrap();
            std::thread::sleep(Duration::from_secs(5));
        });
        let started = std::time::Instant::now();
        let mut response = agent(Timeouts::new(5, 5, 60).per_read(1))
            .get(format!("http://127.0.0.1:{port}/"))
            .call()
            .unwrap();
        let error = read_body(&mut response, 1 << 20).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(4), "{error}");
        assert_eq!(reach(&error), Reach::Dropped);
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
