use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

use crate::Timeouts;

pub trait Gate: fmt::Debug + Send + Sync + 'static {
    fn local(&self, host: &str) -> Option<bool>;
}

#[derive(Debug)]
pub struct Public;

impl Gate for Public {
    fn local(&self, _host: &str) -> Option<bool> {
        Some(false)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    NotListed,
    Private,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocked {
    pub host: String,
    pub why: Why,
}

impl fmt::Display for Blocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.why {
            Why::NotListed => write!(f, "{} is not an allowed host", self.host),
            Why::Private => write!(f, "{} points to a local address", self.host),
        }
    }
}

impl std::error::Error for Blocked {}

pub fn blocked(error: &ureq::Error) -> Option<&Blocked> {
    match error {
        ureq::Error::Other(inner) => inner.downcast_ref::<Blocked>(),
        _ => None,
    }
}

pub fn host_of(uri: &Uri) -> Option<String> {
    let host = uri.host()?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    Some(crate::dns::normalized(bare))
}

pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => public_v4(v4),
            None => public_v6(v6),
        },
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..20).contains(&b)))
}

fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = ip.segments();
    let tail = Ipv4Addr::new(
        (s[6] >> 8) as u8,
        s[6] as u8,
        (s[7] >> 8) as u8,
        s[7] as u8,
    );
    let nat64 = s[..6] == [0x0064, 0xff9b, 0, 0, 0, 0];
    let translated = s[..6] == [0, 0, 0, 0, 0xffff, 0];
    (nat64 || translated).then_some(tail)
}

fn public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = embedded_v4(ip) {
        return public_v4(v4);
    }
    let first = ip.segments()[0];
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || (first & 0xfe00) == 0xfc00
        || (first & 0xffc0) == 0xfe80
        || (first & 0xffc0) == 0xfec0
        || first == 0x2001 && ip.segments()[1] == 0x0db8
        || first == 0x0064 && ip.segments()[1] == 0xff9b
        || first == 0x0100 && ip.segments()[1..4] == [0, 0, 0]
        || ip.segments()[..6] == [0, 0, 0, 0, 0, 0])
}

pub fn check(gate: &dyn Gate, host: &str, ips: &[IpAddr]) -> Result<Vec<IpAddr>, Blocked> {
    let refuse = |why| Blocked {
        host: host.to_owned(),
        why,
    };
    let local = gate.local(host).ok_or_else(|| refuse(Why::NotListed))?;
    if local {
        return Ok(ips.to_vec());
    }
    let public: Vec<IpAddr> = ips.iter().copied().filter(|ip| is_public(*ip)).collect();
    if public.is_empty() && !ips.is_empty() {
        return Err(refuse(Why::Private));
    }
    Ok(public)
}

#[derive(Debug)]
pub(crate) struct Guarded<R> {
    pub(crate) inner: R,
    pub(crate) gate: Arc<dyn Gate>,
}

impl<R: Resolver> Resolver for Guarded<R> {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host = host_of(uri).ok_or(ureq::Error::HostNotFound)?;
        if self.gate.local(&host).is_none() {
            return Err(ureq::Error::Other(Box::new(Blocked {
                host,
                why: Why::NotListed,
            })));
        }
        let resolved = self.inner.resolve(uri, config, timeout)?;
        let ips: Vec<IpAddr> = resolved.iter().map(|a| a.ip()).collect();
        let kept = check(&*self.gate, &host, &ips).map_err(|b| ureq::Error::Other(Box::new(b)))?;
        let mut out = self.empty();
        for addr in resolved.iter().filter(|a| kept.contains(&a.ip())) {
            out.push(*addr);
        }
        Ok(out)
    }
}

pub(crate) fn config(timeouts: Timeouts) -> Config {
    crate::config_builder(timeouts).proxy(None).build()
}

pub fn agent(timeouts: Timeouts, gate: Arc<dyn Gate>) -> ureq::Agent {
    ureq::Agent::with_parts(
        config(timeouts),
        DefaultConnector::new(),
        Guarded {
            inner: DefaultResolver::default(),
            gate,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct List(Vec<(&'static str, bool)>);

    impl Gate for List {
        fn local(&self, host: &str) -> Option<bool> {
            self.0.iter().find(|(h, _)| *h == host).map(|(_, l)| *l)
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn local_and_reserved_ranges_are_not_public() {
        for s in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "::1",
            "::",
            "fe80::1",
            "fd00::1",
            "::ffff:192.168.1.1",
            "::ffff:127.0.0.1",
            "::127.0.0.1",
            "64:ff9b::192.168.1.1",
            "64:ff9b::7f00:1",
            "64:ff9b:1::1.1.1.1",
            "::ffff:0:10.0.0.1",
            "100::1",
        ] {
            assert!(!is_public(ip(s)), "{s}");
        }
        for s in ["64:ff9b::1.1.1.1", "::ffff:0:8.8.8.8", "2606:4700::1111"] {
            assert!(is_public(ip(s)), "{s}");
        }
        for s in ["1.1.1.1", "104.16.0.1", "2606:4700::1111", "::ffff:8.8.8.8"] {
            assert!(is_public(ip(s)), "{s}");
        }
    }

    #[test]
    fn listed_names_reach_only_public_addresses_unless_local() {
        let gate = List(vec![("nyaa.example", false), ("nas.lan", true)]);
        assert_eq!(
            check(&gate, "nyaa.example", &[ip("1.2.3.4"), ip("10.0.0.2")]).unwrap(),
            [ip("1.2.3.4")]
        );
        assert_eq!(
            check(&gate, "nyaa.example", &[ip("127.0.0.1")])
                .unwrap_err()
                .why,
            Why::Private
        );
        assert_eq!(
            check(&gate, "other.example", &[ip("1.2.3.4")])
                .unwrap_err()
                .why,
            Why::NotListed
        );
        assert_eq!(
            check(&gate, "nas.lan", &[ip("192.168.1.5")]).unwrap(),
            [ip("192.168.1.5")]
        );
    }

    fn serve_once() -> (u16, std::thread::JoinHandle<bool>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while std::time::Instant::now() < until {
                if let Ok((mut socket, _)) = listener.accept() {
                    socket.set_nonblocking(false).unwrap();
                    let _ = socket.read(&mut [0u8; 1024]);
                    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            false
        });
        (port, handle)
    }

    #[test]
    fn a_guarded_agent_never_connects_to_a_refused_address() {
        let (port, served) = serve_once();
        let agent = agent(
            Timeouts::new(2, 2, 3),
            Arc::new(List(vec![("localhost", false)])),
        );
        let error = agent
            .get(format!("http://localhost:{port}/"))
            .call()
            .unwrap_err();
        assert_eq!(blocked(&error).unwrap().why, Why::Private);
        let error = agent
            .get(format!("http://127.0.0.1:{port}/"))
            .call()
            .unwrap_err();
        assert_eq!(blocked(&error).unwrap().why, Why::NotListed);
        assert!(!served.join().unwrap());
    }

    #[test]
    fn a_redirect_to_an_unlisted_host_is_refused() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = socket.read(&mut [0u8; 1024]);
            let _ = socket.write_all(
                b"HTTP/1.1 302 Found\r\nLocation: http://localhost:9/\r\nContent-Length: 0\r\n\r\n",
            );
        });
        let agent = agent(
            Timeouts::new(2, 2, 3),
            Arc::new(List(vec![("127.0.0.1", true)])),
        );
        let error = agent
            .get(format!("http://127.0.0.1:{port}/"))
            .call()
            .unwrap_err();
        let refused = blocked(&error).unwrap();
        assert_eq!(refused.host, "localhost");
        assert_eq!(refused.why, Why::NotListed);
    }

    #[test]
    fn a_local_entry_reaches_the_lan() {
        let (port, served) = serve_once();
        let agent = agent(
            Timeouts::new(2, 2, 3),
            Arc::new(List(vec![("127.0.0.1", true)])),
        );
        let response = agent.get(format!("http://127.0.0.1:{port}/")).call();
        assert_eq!(response.unwrap().status(), 200);
        assert!(served.join().unwrap());
    }
}
