use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const DEFAULT_MTU: u16 = 1420;
pub const DEFAULT_KEEPALIVE: u16 = 25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfError {
    pub what: &'static str,
    pub line: usize,
}

impl fmt::Display for ConfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            f.write_str(self.what)
        } else {
            write!(f, "{} (line {})", self.what, self.line)
        }
    }
}

impl std::error::Error for ConfError {}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Key([u8; 32]);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

impl Key {
    pub fn parse(text: &str) -> Option<Key> {
        let text = text.as_bytes();
        if text.len() != 44 || text[43] != b'=' {
            return None;
        }
        let mut bits: u32 = 0;
        let mut held = 0;
        let mut out = Vec::with_capacity(33);
        for &c in &text[..43] {
            let v = ALPHABET.iter().position(|a| *a == c)? as u32;
            bits = (bits << 6) | v;
            held += 6;
            if held >= 8 {
                held -= 8;
                out.push((bits >> held) as u8);
                bits &= (1 << held) - 1;
            }
        }
        if bits != 0 {
            return None;
        }
        Some(Key(out.try_into().ok()?))
    }

    pub fn encode(&self) -> String {
        let mut out = String::with_capacity(44);
        for chunk in self.0.chunks(3) {
            let b = [
                chunk[0],
                chunk.get(1).copied().unwrap_or(0),
                chunk.get(2).copied().unwrap_or(0),
            ];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..=chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            }
        }
        out.push('=');
        out
    }
}

impl Serialize for Key {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.encode())
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        Key::parse(&text).ok_or_else(|| serde::de::Error::custom("bad key"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Net {
    pub addr: IpAddr,
    pub prefix: u8,
}

impl Net {
    fn parse(text: &str) -> Option<Net> {
        let (addr, prefix) = match text.split_once('/') {
            Some((a, p)) => (IpAddr::from_str(a).ok()?, Some(p.parse::<u8>().ok()?)),
            None => (IpAddr::from_str(text).ok()?, None),
        };
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(max);
        (prefix <= max).then_some(Net { addr, prefix })
    }

    pub fn is_default(&self) -> bool {
        self.prefix == 0
    }
}

impl fmt::Display for Net {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.prefix)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
}

impl Endpoint {
    fn parse(text: &str) -> Option<Endpoint> {
        let (host, port) = text.rsplit_once(':')?;
        let host = match host.strip_prefix('[') {
            Some(v6) => v6.strip_suffix(']')?,
            None if host.contains(':') => return None,
            None => host,
        };
        let valid = !host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '_'));
        valid.then_some(Endpoint {
            host: host.to_owned(),
            port: port.parse().ok().filter(|p| *p != 0)?,
        })
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') {
            write!(f, "[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    pub public_key: Key,
    pub preshared_key: Option<Key>,
    pub endpoint: Endpoint,
    pub allowed_ips: Vec<Net>,
    pub keepalive: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conf {
    pub private_key: Key,
    pub addresses: Vec<Net>,
    pub dns: Vec<IpAddr>,
    pub mtu: Option<u16>,
    pub peers: Vec<Peer>,
}

#[derive(Default)]
struct PeerDraft {
    public_key: Option<Key>,
    preshared_key: Option<Key>,
    endpoint: Option<Endpoint>,
    allowed_ips: Vec<Net>,
    keepalive: Option<u16>,
    line: usize,
}

impl PeerDraft {
    fn finish(self) -> Result<Peer, ConfError> {
        let missing = |what| ConfError {
            what,
            line: self.line,
        };
        Ok(Peer {
            public_key: self.public_key.ok_or(missing("Missing public key"))?,
            preshared_key: self.preshared_key,
            endpoint: self.endpoint.ok_or(missing("Missing endpoint"))?,
            allowed_ips: if self.allowed_ips.is_empty() {
                return Err(missing("Missing allowed IPs"));
            } else {
                self.allowed_ips
            },
            keepalive: self.keepalive,
        })
    }
}

#[derive(PartialEq)]
enum Section {
    None,
    Interface,
    Peer,
    Other,
}

fn list<T>(value: &str, parse: impl Fn(&str) -> Option<T>) -> Option<Vec<T>> {
    value
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(parse)
        .collect()
}

impl Conf {
    pub fn parse(text: &str) -> Result<Conf, ConfError> {
        let mut section = Section::None;
        let mut interface_seen = false;
        let mut private_key = None;
        let mut addresses = Vec::new();
        let mut dns = Vec::new();
        let mut mtu = None;
        let mut peers = Vec::new();
        let mut peer: Option<PeerDraft> = None;
        for (i, raw) in text.lines().enumerate() {
            let line = i + 1;
            let bad = |what| ConfError { what, line };
            let content = raw.split('#').next().unwrap_or("").trim();
            if content.is_empty() {
                continue;
            }
            if let Some(name) = content.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
                if let Some(done) = peer.take() {
                    peers.push(done.finish()?);
                }
                section = match name.trim().to_ascii_lowercase().as_str() {
                    "interface" if interface_seen => return Err(bad("Two [Interface] sections")),
                    "interface" => {
                        interface_seen = true;
                        Section::Interface
                    }
                    "peer" => {
                        peer = Some(PeerDraft {
                            line,
                            ..PeerDraft::default()
                        });
                        Section::Peer
                    }
                    _ => Section::Other,
                };
                continue;
            }
            let Some((key, value)) = content.split_once('=') else {
                return Err(bad("Not a WireGuard configuration"));
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            match (&section, peer.as_mut()) {
                (Section::Interface, _) => match key.as_str() {
                    "privatekey" => {
                        private_key = Some(Key::parse(value).ok_or(bad("Bad private key"))?)
                    }
                    "address" => {
                        addresses.extend(list(value, Net::parse).ok_or(bad("Bad address"))?)
                    }
                    "dns" => dns.extend(
                        value
                            .split(',')
                            .filter_map(|v| IpAddr::from_str(v.trim()).ok()),
                    ),
                    "mtu" => {
                        mtu = Some(
                            value
                                .parse::<u16>()
                                .ok()
                                .filter(|m| (576..=9000).contains(m))
                                .ok_or(bad("Bad MTU"))?,
                        )
                    }
                    _ => {}
                },
                (Section::Peer, Some(p)) => match key.as_str() {
                    "publickey" => {
                        p.public_key = Some(Key::parse(value).ok_or(bad("Bad public key"))?)
                    }
                    "presharedkey" => {
                        p.preshared_key = Some(Key::parse(value).ok_or(bad("Bad preshared key"))?)
                    }
                    "endpoint" => {
                        p.endpoint = Some(Endpoint::parse(value).ok_or(bad("Bad endpoint"))?)
                    }
                    "allowedips" => p
                        .allowed_ips
                        .extend(list(value, Net::parse).ok_or(bad("Bad allowed IPs"))?),
                    "persistentkeepalive" => {
                        p.keepalive = match value {
                            "off" => None,
                            v => Some(v.parse::<u16>().map_err(|_| bad("Bad keepalive"))?),
                        }
                        .filter(|k| *k != 0)
                    }
                    _ => {}
                },
                (Section::Other, _) => {}
                _ => return Err(bad("Not a WireGuard configuration")),
            }
        }
        if let Some(done) = peer.take() {
            peers.push(done.finish()?);
        }
        let whole = |what| ConfError { what, line: 0 };
        if !interface_seen {
            return Err(whole("Not a WireGuard configuration"));
        }
        let private_key = private_key.ok_or(whole("Missing private key"))?;
        if addresses.is_empty() {
            return Err(whole("Missing address"));
        }
        if peers.is_empty() {
            return Err(whole("Missing [Peer]"));
        }
        Ok(Conf {
            private_key,
            addresses,
            dns,
            mtu,
            peers,
        })
    }

    pub fn mtu(&self) -> u16 {
        self.mtu.unwrap_or(DEFAULT_MTU)
    }

    pub fn has_v6(&self) -> bool {
        self.addresses.iter().any(|a| a.addr.is_ipv6())
    }

    pub fn has_v4(&self) -> bool {
        self.addresses.iter().any(|a| a.addr.is_ipv4())
    }

    pub fn allowed_ips(&self) -> impl Iterator<Item = &Net> {
        self.peers.iter().flat_map(|p| &p.allowed_ips)
    }

    pub fn first_endpoint(&self) -> &Endpoint {
        &self.peers[0].endpoint
    }

    pub fn device_text(&self, endpoints: &[std::net::SocketAddr], fwmark: Option<u32>) -> String {
        let mut out = format!("[Interface]\nPrivateKey = {}\n", self.private_key.encode());
        if let Some(mark) = fwmark {
            out.push_str(&format!("FwMark = {mark}\n"));
        }
        for (peer, endpoint) in self.peers.iter().zip(endpoints) {
            out.push_str(&format!(
                "\n[Peer]\nPublicKey = {}\n",
                peer.public_key.encode()
            ));
            if let Some(psk) = &peer.preshared_key {
                out.push_str(&format!("PresharedKey = {}\n", psk.encode()));
            }
            let allowed: Vec<String> = peer.allowed_ips.iter().map(Net::to_string).collect();
            out.push_str(&format!(
                "Endpoint = {endpoint}\nAllowedIPs = {}\nPersistentKeepalive = {}\n",
                allowed.join(", "),
                peer.keepalive.unwrap_or(DEFAULT_KEEPALIVE)
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIVATE: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
    const PUBLIC: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";
    const PSK: &str = "/UwcSPg38hW/D9Y3tcS1FOV0K1wuURMbS0sesJEP5ak=";

    fn mullvad() -> String {
        format!(
            "# Mullvad nl-ams-wg-001\n\
             [Interface]\n\
             PrivateKey = {PRIVATE}\n\
             Address = 10.64.12.34/32, fc00:bbbb:bbbb:bb01::1:c22/128\n\
             DNS = 10.64.0.1\n\
             \n\
             [Peer]\n\
             PublicKey = {PUBLIC}\n\
             AllowedIPs = 0.0.0.0/0, ::/0\n\
             Endpoint = 185.65.134.82:51820\n"
        )
    }

    #[test]
    fn keys_round_trip_through_base64() {
        for text in [PRIVATE, PUBLIC, PSK] {
            assert_eq!(Key::parse(text).unwrap().encode(), text);
        }
        assert_eq!(
            Key([0; 32]).encode(),
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
        );
    }

    #[test]
    fn bad_keys_are_rejected() {
        for text in [
            "",
            "short=",
            "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk",
            "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBm!=",
            "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmn=",
            "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk==",
        ] {
            assert_eq!(Key::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_provider_file_with_ipv6_parses() {
        let conf = Conf::parse(&mullvad()).unwrap();
        assert_eq!(conf.addresses.len(), 2);
        assert!(conf.has_v4() && conf.has_v6());
        assert_eq!(
            conf.addresses[1].to_string(),
            "fc00:bbbb:bbbb:bb01::1:c22/128"
        );
        assert_eq!(conf.dns, vec!["10.64.0.1".parse::<IpAddr>().unwrap()]);
        assert_eq!(conf.mtu(), DEFAULT_MTU);
        let peer = &conf.peers[0];
        assert_eq!(peer.endpoint.host, "185.65.134.82");
        assert_eq!(peer.endpoint.port, 51820);
        assert!(peer.allowed_ips.iter().all(Net::is_default));
        assert_eq!(peer.keepalive, None);
    }

    #[test]
    fn several_peers_comments_and_wg_quick_extras_parse() {
        let text = format!(
            "[Interface]\n\
             PrivateKey={PRIVATE}  # inline comment\n\
             Address = 10.0.0.2\n\
             Address = fd00::2/64\n\
             DNS = 1.1.1.1, home.lan, 2606:4700:4700::1111\n\
             MTU = 1380\n\
             PostUp = iptables -A FORWARD -i %i -j ACCEPT\n\
             Table = off\n\
             [peer]\n\
             PublicKey = {PUBLIC}\n\
             PresharedKey = {PSK}\n\
             Endpoint = vpn.example.org:443\n\
             AllowedIPs = 10.0.0.0/24\n\
             PersistentKeepalive = 15\n\
             [Peer]\n\
             PublicKey = {PRIVATE}\n\
             Endpoint = [2001:db8::1]:51820\n\
             AllowedIPs = 0.0.0.0/0\n\
             PersistentKeepalive = off\n"
        );
        let conf = Conf::parse(&text).unwrap();
        assert_eq!(conf.addresses[0].to_string(), "10.0.0.2/32");
        assert_eq!(conf.addresses[1].prefix, 64);
        assert_eq!(conf.dns.len(), 2);
        assert_eq!(conf.mtu(), 1380);
        assert_eq!(conf.peers.len(), 2);
        assert_eq!(conf.peers[0].keepalive, Some(15));
        assert!(conf.peers[0].preshared_key.is_some());
        assert_eq!(conf.peers[1].endpoint.to_string(), "[2001:db8::1]:51820");
        assert_eq!(conf.peers[1].keepalive, None);
        assert_eq!(conf.allowed_ips().count(), 2);
    }

    #[test]
    fn broken_files_name_what_is_wrong() {
        let cases = [
            ("hello world", "Not a WireGuard configuration"),
            ("", "Not a WireGuard configuration"),
            ("[Interface]\nPrivateKey = nope\n", "Bad private key"),
            (
                "[Interface]\nAddress = 10.0.0.2/32\n",
                "Missing private key",
            ),
            (
                &format!("[Interface]\nPrivateKey = {PRIVATE}\n"),
                "Missing address",
            ),
            (
                &format!("[Interface]\nPrivateKey = {PRIVATE}\nAddress = 10.0.0.2/40\n"),
                "Bad address",
            ),
            (
                &format!("[Interface]\nPrivateKey = {PRIVATE}\nAddress = 10.0.0.2\n"),
                "Missing [Peer]",
            ),
            (
                &format!(
                    "[Interface]\nPrivateKey = {PRIVATE}\nAddress = 10.0.0.2\n[Peer]\nPublicKey = {PUBLIC}\nAllowedIPs = 0.0.0.0/0\n"
                ),
                "Missing endpoint",
            ),
            (
                &format!(
                    "[Interface]\nPrivateKey = {PRIVATE}\nAddress = 10.0.0.2\n[Peer]\nPublicKey = {PUBLIC}\nEndpoint = 2001:db8::1:51820\n"
                ),
                "Bad endpoint",
            ),
            (
                &format!(
                    "[Interface]\nPrivateKey = {PRIVATE}\nAddress = 10.0.0.2\n[Peer]\nPublicKey = bad\n"
                ),
                "Bad public key",
            ),
        ];
        for (text, what) in cases {
            assert_eq!(Conf::parse(text).unwrap_err().what, what, "{text}");
        }
    }

    #[test]
    fn device_text_carries_only_wg_keys_with_resolved_endpoints() {
        let conf = Conf::parse(&mullvad()).unwrap();
        let text = conf.device_text(&["185.65.134.82:51820".parse().unwrap()], Some(51820));
        assert!(text.contains(&format!("PrivateKey = {PRIVATE}")));
        assert!(text.contains("FwMark = 51820"));
        assert!(text.contains("Endpoint = 185.65.134.82:51820"));
        assert!(text.contains("AllowedIPs = 0.0.0.0/0, ::/0"));
        assert!(text.contains("PersistentKeepalive = 25"));
        assert!(!text.contains("Address") && !text.contains("DNS"));
    }

    #[test]
    fn debug_output_never_shows_keys() {
        let conf = Conf::parse(&mullvad()).unwrap();
        let shown = format!("{conf:?}");
        assert!(!shown.contains(PRIVATE) && !shown.contains(PUBLIC));
    }
}
