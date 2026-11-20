use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::sync::{LazyLock, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, RustlsConnector, Transport,
};

use crate::Timeouts;
use crate::dns::{self, Cache};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Via {
    #[default]
    Direct,
    Tunnel(&'static str),
    Blocked,
}

pub const PUBLIC_DNS: [IpAddr; 2] = [
    IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)),
    IpAddr::V4(Ipv4Addr::new(9, 9, 9, 9)),
];
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(3);

struct Route {
    via: Via,
    dns: Vec<IpAddr>,
}

static ROUTE: RwLock<Route> = RwLock::new(Route {
    via: Via::Direct,
    dns: Vec::new(),
});

#[derive(Default)]
struct Lookups {
    cache: Cache,
    announced: bool,
}

static LOOKUPS: LazyLock<Mutex<Lookups>> = LazyLock::new(Mutex::default);

pub fn set_via(via: Via, dns: &[IpAddr]) {
    let mut route = ROUTE.write().unwrap_or_else(PoisonError::into_inner);
    if route.via == via && route.dns == dns {
        return;
    }
    *route = Route {
        via,
        dns: dns.to_vec(),
    };
    *LOOKUPS.lock().unwrap_or_else(PoisonError::into_inner) = Lookups::default();
}

pub fn via() -> Via {
    ROUTE.read().unwrap_or_else(PoisonError::into_inner).via
}

pub fn servers(dns: &[IpAddr]) -> &[IpAddr] {
    if dns.is_empty() { &PUBLIC_DNS } else { dns }
}

fn listed(ips: &[IpAddr]) -> String {
    ips.iter()
        .map(IpAddr::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn resolve(iface: &str, host: &str) -> io::Result<Vec<IpAddr>> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse() {
        return Ok(vec![ip]);
    }
    let name = dns::normalized(bare);
    let now = Instant::now();
    let upstream: Vec<SocketAddr> = {
        let route = ROUTE.read().unwrap_or_else(PoisonError::into_inner);
        let servers = servers(&route.dns);
        let mut lookups = LOOKUPS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(ips) = lookups.cache.get(&name, now) {
            return Ok(ips);
        }
        if !std::mem::replace(&mut lookups.announced, true) {
            let whose = if route.dns.is_empty() {
                "public DNS"
            } else {
                "the tunnel's DNS"
            };
            eprintln!(
                "vpn: torrent hosts resolve through {iface} with {whose} {}",
                listed(servers)
            );
        }
        servers.iter().map(|ip| SocketAddr::new(*ip, 53)).collect()
    };
    let open = |addr: SocketAddr, ty: Type| -> io::Result<Socket> {
        let socket = Socket::new(Domain::for_address(addr), ty, None)?;
        bind(&socket, iface)?;
        Ok(socket)
    };
    match dns::lookup(&upstream, &name, LOOKUP_TIMEOUT, &open) {
        Ok(answer) => {
            LOOKUPS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .cache
                .put(name, &answer, now);
            Ok(answer.ips)
        }
        Err(e) => {
            mio_util::throttle::eprint(&format!(
                "vpn: looking up {name} through {iface} failed: {e}"
            ));
            Err(e)
        }
    }
}

#[derive(Debug)]
struct TunnelResolver(&'static str);

impl Resolver for TunnelResolver {
    fn resolve(
        &self,
        uri: &Uri,
        _config: &Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host = uri.host().ok_or(ureq::Error::HostNotFound)?;
        let port = uri
            .port_u16()
            .unwrap_or(if uri.scheme_str() == Some("http") {
                80
            } else {
                443
            });
        let ips = resolve(self.0, host).map_err(|_| ureq::Error::HostNotFound)?;
        let mut out = self.empty();
        for ip in ips.into_iter().take(16) {
            out.push(SocketAddr::new(ip, port));
        }
        Ok(out)
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn bind(socket: &Socket, iface: &str) -> io::Result<()> {
    socket.bind_device(Some(iface.as_bytes()))
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn bind(_socket: &Socket, _iface: &str) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn connect_bound(iface: &str, addr: SocketAddr, limit: Option<Duration>) -> io::Result<TcpStream> {
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    bind(&socket, iface)?;
    match limit {
        Some(limit) => socket.connect_timeout(&addr.into(), limit)?,
        None => socket.connect(&addr.into())?,
    }
    Ok(socket.into())
}

#[derive(Debug)]
struct BoundStream {
    stream: TcpStream,
    buffers: LazyBuffers,
}

fn timed(error: io::Error, timeout: NextTimeout) -> ureq::Error {
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => ureq::Error::Timeout(timeout.reason),
        _ => ureq::Error::Io(error),
    }
}

impl Transport for BoundStream {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        let timeout = timeout.for_write();
        self.stream
            .set_write_timeout(timeout.not_zero().map(|t| *t))?;
        self.stream
            .write_all(&self.buffers.output()[..amount])
            .map_err(|e| timed(e, timeout))
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let timeout = timeout.for_read();
        self.stream
            .set_read_timeout(timeout.not_zero().map(|t| *t))?;
        let amount = self
            .stream
            .read(self.buffers.input_append_buf())
            .map_err(|e| timed(e, timeout))?;
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        if self.stream.set_nonblocking(true).is_err() {
            return false;
        }
        let idle =
            matches!(self.stream.read(&mut [0]), Err(e) if e.kind() == io::ErrorKind::WouldBlock);
        idle && self.stream.set_nonblocking(false).is_ok()
    }
}

#[derive(Debug)]
struct Bound(&'static str);

impl Connector<()> for Bound {
    type Out = BoundStream;

    fn connect(
        &self,
        details: &ConnectionDetails,
        _chained: Option<()>,
    ) -> Result<Option<BoundStream>, ureq::Error> {
        let limit = details.timeout.not_zero().map(|t| *t);
        let mut last = io::Error::from(io::ErrorKind::AddrNotAvailable);
        for addr in details.addrs.iter() {
            match connect_bound(self.0, *addr, limit) {
                Ok(stream) => {
                    stream.set_nodelay(details.config.no_delay())?;
                    let buffers = LazyBuffers::new(
                        details.config.input_buffer_size(),
                        details.config.output_buffer_size(),
                    );
                    return Ok(Some(BoundStream { stream, buffers }));
                }
                Err(e) => last = e,
            }
        }
        Err(ureq::Error::Io(last))
    }
}

pub fn guarded_agent(
    timeouts: Timeouts,
    iface: &'static str,
    gate: std::sync::Arc<dyn crate::guard::Gate>,
) -> ureq::Agent {
    ureq::Agent::with_parts(
        crate::guard::config(timeouts),
        Bound(iface).chain(RustlsConnector::default()),
        crate::guard::Guarded {
            inner: TunnelResolver(iface),
            gate,
        },
    )
}

pub fn agent(timeouts: Timeouts, iface: &'static str) -> ureq::Agent {
    ureq::Agent::with_parts(
        crate::config(timeouts),
        Bound(iface).chain(RustlsConnector::default()),
        TunnelResolver(iface),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_without_dns_uses_public_resolvers_in_the_tunnel() {
        assert_eq!(servers(&[]), PUBLIC_DNS);
        let own = ["10.99.0.1".parse().unwrap()];
        assert_eq!(servers(&own), own);
    }

    #[test]
    fn ip_literals_need_no_lookup_and_names_need_the_interface() {
        assert_eq!(
            resolve("mio-test-absent", "[2001:db8::2]").unwrap(),
            ["2001:db8::2".parse::<IpAddr>().unwrap()]
        );
        assert_eq!(
            resolve("mio-test-absent", "198.51.100.4").unwrap(),
            ["198.51.100.4".parse::<IpAddr>().unwrap()]
        );
        assert!(resolve("mio-test-absent", "tracker.example.org").is_err());
    }

    #[test]
    fn a_tunnel_agent_fails_instead_of_using_the_plain_route() {
        let agent = agent(Timeouts::new(1, 1, 2), "mio-test-absent");
        assert!(agent.get("http://127.0.0.1:9/").call().is_err());
        assert!(matches!(
            agent.get("http://tracker.example.org/").call(),
            Err(ureq::Error::HostNotFound)
        ));
    }
}
