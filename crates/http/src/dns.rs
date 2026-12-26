use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, UdpSocket};
use std::time::{Duration, Instant};

use socket2::{Socket, Type};

const A: u16 = 1;
const CNAME: u16 = 5;
const AAAA: u16 = 28;
const OPT: u16 = 41;
const UDP_SIZE: u16 = 1232;
const MAX_HOPS: usize = 16;
const MIN_TTL: u32 = 60;
const MAX_TTL: u32 = 3600;
const CACHED: usize = 256;

pub type Open<'a> = &'a dyn Fn(SocketAddr, Type) -> io::Result<Socket>;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Answer {
    pub ips: Vec<IpAddr>,
    pub ttl: u32,
}

impl Answer {
    fn absorb(&mut self, other: Answer) {
        if other.ips.is_empty() {
            return;
        }
        self.ttl = if self.ips.is_empty() {
            other.ttl
        } else {
            self.ttl.min(other.ttl)
        };
        self.ips.extend(other.ips);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    Truncated,
    Answer(Answer),
}

fn garbage(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

fn no_such_name() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "no such name")
}

pub fn normalized(name: &str) -> String {
    name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase()
}

pub fn query(id: u16, name: &str, qtype: u16) -> io::Result<Vec<u8>> {
    let bad = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("bad host name {name:?}"),
        )
    };
    let bare = name.strip_suffix('.').unwrap_or(name);
    if bare.is_empty() || bare.len() > 253 {
        return Err(bad());
    }
    let mut out = Vec::with_capacity(bare.len() + 29);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 1]);
    for label in bare.split('.') {
        let len = u8::try_from(label.len())
            .ok()
            .filter(|len| (1..=63).contains(len))
            .ok_or_else(bad)?;
        out.push(len);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out.extend_from_slice(&qtype.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.push(0);
    out.extend_from_slice(&OPT.to_be_bytes());
    out.extend_from_slice(&UDP_SIZE.to_be_bytes());
    out.extend_from_slice(&[0; 6]);
    Ok(out)
}

fn name_at(msg: &[u8], mut pos: usize) -> io::Result<(String, usize)> {
    let mut name = String::new();
    let mut end = None;
    for _ in 0..256 {
        let len = *msg
            .get(pos)
            .ok_or_else(|| garbage("name runs past the end"))?;
        match len & 0xC0 {
            0x00 if len == 0 => return Ok((name, end.unwrap_or(pos + 1))),
            0x00 => {
                let label = msg
                    .get(pos + 1..pos + 1 + usize::from(len))
                    .ok_or_else(|| garbage("label runs past the end"))?;
                if !name.is_empty() {
                    name.push('.');
                }
                name.extend(label.iter().map(|b| char::from(b.to_ascii_lowercase())));
                if name.len() > 255 {
                    return Err(garbage("name too long"));
                }
                pos += 1 + usize::from(len);
            }
            0xC0 => {
                let low = *msg.get(pos + 1).ok_or_else(|| garbage("cut pointer"))?;
                end.get_or_insert(pos + 2);
                pos = usize::from(u16::from_be_bytes([len & 0x3F, low]));
            }
            _ => return Err(garbage("bad label type")),
        }
    }
    Err(garbage("name pointers loop"))
}

struct Reader<'a> {
    msg: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let out = self
            .msg
            .get(self.pos..self.pos + n)
            .ok_or_else(|| garbage("reply cut short"))?;
        self.pos += n;
        Ok(out)
    }

    fn u16(&mut self) -> io::Result<u16> {
        let b = self.bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> io::Result<u32> {
        let b = self.bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn name(&mut self) -> io::Result<String> {
        let (name, next) = name_at(self.msg, self.pos)?;
        self.pos = next;
        Ok(name)
    }
}

pub fn parse(msg: &[u8], id: u16, name: &str) -> io::Result<Reply> {
    let mut r = Reader { msg, pos: 0 };
    if r.u16()? != id {
        return Err(garbage("reply to another query"));
    }
    let flags = r.u16()?;
    if flags & 0x8000 == 0 {
        return Err(garbage("not a reply"));
    }
    match flags & 0x000F {
        0 => {}
        3 => return Err(no_such_name()),
        code => return Err(io::Error::other(format!("server error {code}"))),
    }
    if flags & 0x0200 != 0 {
        return Ok(Reply::Truncated);
    }
    let questions = r.u16()?;
    let answers = r.u16()?;
    r.bytes(4)?;
    for _ in 0..questions {
        r.name()?;
        r.bytes(4)?;
    }
    let mut aliases = HashMap::new();
    let mut found = Vec::new();
    for _ in 0..answers {
        let owner = r.name()?;
        let kind = r.u16()?;
        r.bytes(2)?;
        let ttl = r.u32()?;
        let len = usize::from(r.u16()?);
        let start = r.pos;
        let data = r.bytes(len)?;
        let ip = match kind {
            A => <[u8; 4]>::try_from(data).ok().map(IpAddr::from),
            AAAA => <[u8; 16]>::try_from(data).ok().map(IpAddr::from),
            CNAME => {
                aliases.insert(owner, (name_at(msg, start)?.0, ttl));
                continue;
            }
            _ => None,
        };
        if let Some(ip) = ip {
            found.push((owner, ip, ttl));
        }
    }
    let mut chain = vec![normalized(name)];
    let mut ttl = u32::MAX;
    while let Some((target, hop)) = chain.last().and_then(|n| aliases.get(n)) {
        if chain.len() > MAX_HOPS || chain.contains(target) {
            break;
        }
        ttl = ttl.min(*hop);
        chain.push(target.clone());
    }
    let mut answer = Answer::default();
    for (owner, ip, hop) in found {
        if chain.contains(&owner) {
            answer.ips.push(ip);
            ttl = ttl.min(hop);
        }
    }
    if !answer.ips.is_empty() {
        answer.ttl = ttl;
    }
    Ok(Reply::Answer(answer))
}

fn ids() -> io::Result<[u16; 2]> {
    let b = mio_util::random::random_bytes(2).map_err(io::Error::other)?;
    let id = u16::from_be_bytes([b[0], b[1]]);
    Ok([id, id ^ 1])
}

fn over_tcp(
    server: SocketAddr,
    query: &[u8],
    id: u16,
    name: &str,
    timeout: Duration,
    open: Open<'_>,
) -> io::Result<Answer> {
    let socket = open(server, Type::STREAM)?;
    socket.connect_timeout(&server.into(), timeout)?;
    let mut stream: TcpStream = socket.into();
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let len = u16::try_from(query.len()).map_err(io::Error::other)?;
    let mut framed = len.to_be_bytes().to_vec();
    framed.extend_from_slice(query);
    stream.write_all(&framed)?;
    let mut len = [0; 2];
    stream.read_exact(&mut len)?;
    let mut msg = vec![0; usize::from(u16::from_be_bytes(len))];
    stream.read_exact(&mut msg)?;
    match parse(&msg, id, name)? {
        Reply::Answer(answer) => Ok(answer),
        Reply::Truncated => Err(garbage("truncated over TCP")),
    }
}

fn ask(server: SocketAddr, name: &str, timeout: Duration, open: Open<'_>) -> io::Result<Answer> {
    let [a, aaaa] = ids()?;
    let queries = [(a, query(a, name, A)?), (aaaa, query(aaaa, name, AAAA)?)];
    let socket: UdpSocket = open(server, Type::DGRAM)?.into();
    socket.connect(server)?;
    for (_, q) in &queries {
        socket.send(q)?;
    }
    let deadline = Instant::now() + timeout;
    let mut replies: [Option<io::Result<Answer>>; 2] = [None, None];
    let mut buf = [0u8; 4096];
    while replies.iter().any(Option::is_none) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        socket.set_read_timeout(Some(left))?;
        let len = match socket.recv(&mut buf) {
            Ok(len) => len,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(e) => return Err(e),
        };
        let got = &buf[..len];
        let Some(slot) = got
            .get(..2)
            .and_then(|id| queries.iter().position(|(q, _)| q.to_be_bytes() == id))
        else {
            continue;
        };
        if replies[slot].is_some() {
            continue;
        }
        let (id, q) = &queries[slot];
        replies[slot] = Some(match parse(got, *id, name) {
            Ok(Reply::Truncated) => over_tcp(server, q, *id, name, timeout, open),
            Ok(Reply::Answer(answer)) => Ok(answer),
            Err(e) => Err(e),
        });
    }
    merge(replies)
}

fn merge(replies: [Option<io::Result<Answer>>; 2]) -> io::Result<Answer> {
    let mut answer: Option<Answer> = None;
    let mut error = None;
    for reply in replies.into_iter().flatten() {
        match reply {
            Ok(got) => answer.get_or_insert_with(Answer::default).absorb(got),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(e),
            Err(e) => {
                error.get_or_insert(e);
            }
        }
    }
    answer.ok_or_else(|| {
        error.unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "no answer"))
    })
}

pub fn lookup(
    servers: &[SocketAddr],
    name: &str,
    timeout: Duration,
    open: Open<'_>,
) -> io::Result<Answer> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no DNS servers");
    for server in servers {
        match ask(*server, name, timeout, open) {
            Ok(answer) if answer.ips.is_empty() => {
                return Err(io::Error::new(io::ErrorKind::NotFound, "no addresses"));
            }
            Ok(answer) => return Ok(answer),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(e),
            Err(e) => last = io::Error::new(e.kind(), format!("{server}: {e}")),
        }
    }
    Err(last)
}

#[derive(Default)]
pub struct Cache {
    names: HashMap<String, (Vec<IpAddr>, Instant)>,
}

impl Cache {
    pub fn get(&mut self, name: &str, now: Instant) -> Option<Vec<IpAddr>> {
        let (ips, until) = self.names.get(name)?;
        if *until > now {
            return Some(ips.clone());
        }
        self.names.remove(name);
        None
    }

    pub fn put(&mut self, name: String, answer: &Answer, now: Instant) {
        if self.names.len() >= CACHED {
            self.names.retain(|_, (_, until)| *until > now);
        }
        if self.names.len() >= CACHED
            && let Some(oldest) = self
                .names
                .iter()
                .min_by_key(|(_, (_, until))| *until)
                .map(|(n, _)| n.clone())
        {
            self.names.remove(&oldest);
        }
        let ttl = Duration::from_secs(u64::from(answer.ttl.clamp(MIN_TTL, MAX_TTL)));
        self.names.insert(name, (answer.ips.clone(), now + ttl));
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::sync::mpsc;
    use std::thread;

    use socket2::Domain;

    use super::*;

    fn header(id: u16, flags: u16, answers: u16) -> Vec<u8> {
        let mut m = id.to_be_bytes().to_vec();
        m.extend_from_slice(&flags.to_be_bytes());
        m.extend_from_slice(&[0, 1]);
        m.extend_from_slice(&answers.to_be_bytes());
        m.extend_from_slice(&[0, 0, 0, 0]);
        m
    }

    fn encoded(name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for label in name.split('.') {
            out.push(label.len() as u8);
            out.extend_from_slice(label.as_bytes());
        }
        out.push(0);
        out
    }

    fn record(owner: &[u8], kind: u16, ttl: u32, data: &[u8]) -> Vec<u8> {
        let mut r = owner.to_vec();
        r.extend_from_slice(&kind.to_be_bytes());
        r.extend_from_slice(&1u16.to_be_bytes());
        r.extend_from_slice(&ttl.to_be_bytes());
        r.extend_from_slice(&(data.len() as u16).to_be_bytes());
        r.extend_from_slice(data);
        r
    }

    fn reply(id: u16, name: &str, qtype: u16, records: &[Vec<u8>]) -> Vec<u8> {
        let mut m = header(id, 0x8180, records.len() as u16);
        m.extend(encoded(name));
        m.extend_from_slice(&qtype.to_be_bytes());
        m.extend_from_slice(&[0, 1]);
        for r in records {
            m.extend_from_slice(r);
        }
        m
    }

    const QNAME: [u8; 2] = [0xC0, 12];

    fn v4(s: &str) -> IpAddr {
        IpAddr::V4(s.parse::<Ipv4Addr>().unwrap())
    }

    fn v6(s: &str) -> IpAddr {
        IpAddr::V6(s.parse::<Ipv6Addr>().unwrap())
    }

    #[test]
    fn a_query_asks_recursively_for_one_name_with_edns() {
        let q = query(0xBEEF, "Host.example.", AAAA).unwrap();
        let mut want = vec![0xBE, 0xEF, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 1];
        want.extend(b"\x04Host\x07example\x00");
        want.extend([0, 28, 0, 1]);
        want.extend([0, 0, 41, 0x04, 0xD0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(q, want);
        assert!(query(1, "", A).is_err());
        assert!(query(1, "a..b", A).is_err());
        assert!(query(1, &format!("{}.org", "x".repeat(64)), A).is_err());
        assert!(query(1, &"a.".repeat(130), A).is_err());
    }

    #[test]
    fn answers_give_their_addresses_and_the_shortest_ttl() {
        let m = reply(
            7,
            "host.example",
            A,
            &[
                record(&QNAME, A, 300, &[203, 0, 113, 9]),
                record(&QNAME, A, 120, &[203, 0, 113, 10]),
                record(&QNAME, 16, 5, b"\x03txt"),
            ],
        );
        assert_eq!(
            parse(&m, 7, "HOST.example.").unwrap(),
            Reply::Answer(Answer {
                ips: vec![v4("203.0.113.9"), v4("203.0.113.10")],
                ttl: 120
            })
        );
        let m = reply(
            8,
            "host.example",
            AAAA,
            &[record(&QNAME, AAAA, 60, &v6_bytes("2001:db8::7"))],
        );
        assert_eq!(
            parse(&m, 8, "host.example").unwrap(),
            Reply::Answer(Answer {
                ips: vec![v6("2001:db8::7")],
                ttl: 60
            })
        );
    }

    fn v6_bytes(s: &str) -> [u8; 16] {
        s.parse::<Ipv6Addr>().unwrap().octets()
    }

    #[test]
    fn cname_chains_with_compressed_names_lead_to_the_addresses() {
        let mut m = reply(9, "tracker.example.org", A, &[]);
        let alias_at = m.len() + 12;
        let mut alias = encoded("edge");
        alias.pop();
        alias.extend_from_slice(&[0xC0, 12 + 8]);
        m.extend(record(&QNAME, CNAME, 900, &alias));
        let cdn_at = m.len() + 12;
        m.extend(record(
            &[0xC0, alias_at as u8],
            CNAME,
            200,
            &encoded("cdn.example.net"),
        ));
        m.extend(record(&[0xC0, cdn_at as u8], A, 600, &[198, 51, 100, 4]));
        m.extend(record(&encoded("other.example"), A, 1, &[192, 0, 2, 1]));
        m[7] = 4;
        assert_eq!(
            parse(&m, 9, "tracker.example.org").unwrap(),
            Reply::Answer(Answer {
                ips: vec![v4("198.51.100.4")],
                ttl: 200
            })
        );
    }

    #[test]
    fn truncation_missing_names_and_garbage_are_told_apart() {
        let mut cut = reply(3, "big.example", A, &[]);
        cut[2] |= 0x02;
        assert_eq!(parse(&cut, 3, "big.example").unwrap(), Reply::Truncated);

        let mut nx = reply(4, "gone.example", A, &[]);
        nx[3] = 0x83;
        assert_eq!(
            parse(&nx, 4, "gone.example").unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let mut fail = reply(4, "x.example", A, &[]);
        fail[3] = 0x82;
        assert_eq!(
            parse(&fail, 4, "x.example").unwrap_err().to_string(),
            "server error 2"
        );

        let ok = reply(5, "x.example", A, &[record(&QNAME, A, 60, &[1, 2, 3, 4])]);
        assert!(parse(&ok, 6, "x.example").is_err());
        assert!(parse(&ok[..ok.len() - 2], 5, "x.example").is_err());
        assert!(parse(&[0, 5, 0x81], 5, "x.example").is_err());
        assert!(parse(&query(5, "x.example", A).unwrap(), 5, "x.example").is_err());
        let mut looped = header(5, 0x8180, 0);
        looped.extend_from_slice(&[0xC0, 12]);
        assert!(parse(&looped, 5, "x.example").is_err());
        let mut odd = header(5, 0x8180, 0);
        odd.push(0x80);
        assert!(parse(&odd, 5, "x.example").is_err());
    }

    #[test]
    fn cached_names_expire_after_their_ttl_clamped_to_a_minute_and_an_hour() {
        let mut cache = Cache::default();
        let now = Instant::now();
        let short = Answer {
            ips: vec![v4("192.0.2.1")],
            ttl: 5,
        };
        let long = Answer {
            ips: vec![v4("192.0.2.2")],
            ttl: 86_400,
        };
        cache.put("short.example".into(), &short, now);
        cache.put("long.example".into(), &long, now);
        let at = |s: u64| now + Duration::from_secs(s);
        assert_eq!(cache.get("short.example", at(59)), Some(short.ips.clone()));
        assert_eq!(cache.get("short.example", at(60)), None);
        assert_eq!(cache.get("long.example", at(3599)), Some(long.ips.clone()));
        assert_eq!(cache.get("long.example", at(3600)), None);
        for i in 0..CACHED + 10 {
            cache.put(
                format!("n{i}.example"),
                &short,
                now + Duration::from_millis(i as u64),
            );
        }
        assert_eq!(cache.names.len(), CACHED);
        assert_eq!(cache.get("n0.example", now), None);
        assert!(
            cache
                .get(&format!("n{}.example", CACHED + 9), now)
                .is_some()
        );
    }

    fn plain(addr: SocketAddr, ty: Type) -> io::Result<Socket> {
        Socket::new(Domain::for_address(addr), ty, None)
    }

    fn fake_server(answer: impl Fn(u16, u16) -> Option<Vec<u8>> + Send + 'static) -> SocketAddr {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        thread::spawn(move || {
            let mut buf = [0u8; 512];
            while let Ok((len, from)) = socket.recv_from(&mut buf) {
                let id = u16::from_be_bytes([buf[0], buf[1]]);
                let mut r = Reader {
                    msg: &buf[..len],
                    pos: 12,
                };
                r.name().unwrap();
                let qtype = r.u16().unwrap();
                if let Some(reply) = answer(id, qtype) {
                    socket.send_to(&reply, from).unwrap();
                }
            }
        });
        addr
    }

    #[test]
    fn lookups_try_each_server_in_order_and_ask_for_both_families() {
        let (asked, heard) = mpsc::channel();
        let failing = {
            let asked = asked.clone();
            fake_server(move |id, qtype| {
                asked.send(("first", qtype)).unwrap();
                let mut m = reply(id, "tracker.example.org", qtype, &[]);
                m[3] = 0x82;
                Some(m)
            })
        };
        let working = fake_server(move |id, qtype| {
            asked.send(("second", qtype)).unwrap();
            Some(match qtype {
                A => reply(
                    id,
                    "tracker.example.org",
                    A,
                    &[record(&QNAME, A, 300, &[203, 0, 113, 5])],
                ),
                _ => reply(
                    id,
                    "tracker.example.org",
                    AAAA,
                    &[record(&QNAME, AAAA, 90, &v6_bytes("2001:db8::5"))],
                ),
            })
        });
        let answer = lookup(
            &[failing, working],
            "tracker.example.org",
            Duration::from_secs(2),
            &plain,
        )
        .unwrap();
        assert_eq!(answer.ips, [v4("203.0.113.5"), v6("2001:db8::5")]);
        assert_eq!(answer.ttl, 90);
        let mut order: Vec<_> = heard.try_iter().collect();
        assert_eq!(order[0].0, "first");
        order.sort();
        assert_eq!(
            order,
            [
                ("first", A),
                ("first", AAAA),
                ("second", A),
                ("second", AAAA)
            ]
        );
    }

    #[test]
    fn a_missing_name_stops_the_lookup_and_silence_times_out() {
        let nx = fake_server(|id, qtype| {
            let mut m = reply(id, "gone.example", qtype, &[]);
            m[3] = 0x83;
            Some(m)
        });
        let silent = fake_server(|_, _| None);
        let (asked, heard) = mpsc::channel();
        let never = fake_server(move |_, _| {
            asked.send(()).unwrap();
            None
        });
        let err = lookup(&[nx, never], "gone.example", Duration::from_secs(2), &plain).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(heard.try_recv().is_err());
        let started = Instant::now();
        let err = lookup(&[silent], "x.example", Duration::from_millis(300), &plain).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));
        let unbound = lookup(&[silent], "x.example", Duration::from_secs(1), &|_, _| {
            Err(io::Error::other("no such device"))
        })
        .unwrap_err();
        assert!(unbound.to_string().ends_with("no such device"));
    }
}
