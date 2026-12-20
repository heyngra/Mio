use std::io::{self, Read};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mio_http::ureq;
use quick_xml::events::Event;

use super::{Item, Meta, Remote, civil, usable};
use crate::net::{Failure, Share};

pub const DEFAULT_PORT: u16 = 443;
const LISTING_LIMIT: u64 = 16 * 1024 * 1024;
const PROPFIND: &str = r#"<?xml version="1.0" encoding="utf-8"?><D:propfind xmlns:D="DAV:"><D:prop><D:resourcetype/><D:getcontentlength/><D:getlastmodified/></D:prop></D:propfind>"#;

pub fn encode(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/!$&'()*+,;=:@".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = text
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn href_path(href: &str) -> String {
    let path = match href.find("://") {
        Some(at) => {
            let rest = &href[at + 3..];
            rest.find('/').map_or("/", |slash| &rest[slash..])
        }
        None => href,
    };
    decode(path)
}

fn range_start(value: &str) -> Option<u64> {
    let rest = value.trim().strip_prefix("bytes")?.trim_start();
    rest.split('-').next()?.trim().parse().ok()
}

fn same_path(a: &str, b: &str) -> bool {
    let parts = |p: &str| {
        p.split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
    };
    a == b || parts(a) == parts(b)
}

fn http_date(text: &str) -> Option<std::time::SystemTime> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    let [_, day, month, year, time, ..] = parts.as_slice() else {
        return None;
    };
    let month = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ]
    .iter()
    .position(|m| month.to_ascii_lowercase().starts_with(m))? as u32
        + 1;
    let mut clock = time.split(':').map(|n| n.parse::<u32>().ok());
    civil(
        year.parse().ok()?,
        month,
        day.parse().ok()?,
        clock.next()??,
        clock.next()??,
        clock.next()??,
    )
}

pub fn parse_multistatus(xml: &str, asked: &str) -> Vec<Item> {
    #[derive(Default)]
    struct Response {
        href: String,
        dir: bool,
        size: u64,
        modified: Option<std::time::SystemTime>,
        good: bool,
        seen_status: bool,
    }
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut items = Vec::new();
    let mut current: Option<Response> = None;
    let mut field = String::new();
    let mut text = String::new();
    let asked = asked.trim_end_matches('/');
    while let Ok(event) = reader.read_event() {
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let name = tag.local_name().as_ref().to_ascii_lowercase();
                match name.as_str() {
                    "response" => current = Some(Response::default()),
                    "collection" => {
                        if let Some(r) = current.as_mut() {
                            r.dir = true;
                        }
                    }
                    _ => {}
                }
                field = name;
                text.clear();
            }
            Event::Text(t) => {
                text.push_str(&t.xml10_content());
            }
            Event::GeneralRef(r) => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    text.push(c);
                } else {
                    text.push_str(match r.as_ref() {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => "",
                    });
                }
            }
            Event::End(tag) => {
                let name = tag.local_name().as_ref().to_ascii_lowercase();
                if let Some(r) = current.as_mut() {
                    let value = text.trim();
                    match name.as_str() {
                        "href" if field == "href" => r.href = value.to_string(),
                        "getcontentlength" => r.size = value.parse().unwrap_or(0),
                        "getlastmodified" => r.modified = http_date(value),
                        "status" => {
                            if !r.seen_status || value.contains(" 200") {
                                r.good |= value.contains(" 200");
                            }
                            r.seen_status = true;
                        }
                        _ => {}
                    }
                }
                if name == "response"
                    && let Some(r) = current.take()
                {
                    let path = href_path(&r.href);
                    let path = path.trim_end_matches('/');
                    let name = path.rsplit('/').next().unwrap_or("");
                    if (r.good || !r.seen_status) && !same_path(path, asked) && usable(name) {
                        items.push(Item {
                            name: name.to_string(),
                            meta: Meta {
                                dir: r.dir,
                                size: if r.dir { 0 } else { r.size },
                                modified: r.modified,
                            },
                        });
                    }
                }
                text.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    items
}

pub struct Dav {
    agent: ureq::Agent,
    origin: String,
    base: String,
    auth: Option<String>,
    initial_root: Mutex<Option<(Instant, String)>>,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_resolve(Some(Duration::from_secs(8)))
        .timeout_connect(Some(Duration::from_secs(8)))
        .timeout_recv_response(Some(Duration::from_secs(20)))
        .timeout_per_read(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .allow_non_standard_methods(true)
        .max_redirects(4)
        .user_agent(concat!("Mio/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn authority(host: &str) -> &str {
    let rest = host.split_once("://").map_or(host, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

pub fn address_port(host: &str) -> Option<u16> {
    let authority = authority(host.trim());
    let after = if authority.starts_with('[') {
        authority.split_once(']')?.1.strip_prefix(':')?
    } else if authority.matches(':').count() == 1 {
        authority.split_once(':')?.1
    } else {
        return None;
    };
    after.parse().ok().filter(|p| *p > 0)
}

pub fn split_address(host: &str, port: u16) -> (Option<&'static str>, String) {
    let port = address_port(host).unwrap_or(port);
    let lower = host.to_ascii_lowercase();
    let (scheme, rest) = if lower.starts_with("https://") {
        (Some("https"), &host[8..])
    } else if lower.starts_with("http://") {
        (Some("http"), &host[7..])
    } else {
        (None, host)
    };
    let rest = rest.split('/').next().unwrap_or(rest);
    let scheme = scheme.or(match port {
        80 | 8080 | 5005 => Some("http"),
        443 | 5006 => Some("https"),
        _ => None,
    });
    let host_only = if rest.starts_with('[') {
        rest.split_once(']')
            .map_or(rest.to_string(), |(inner, _)| format!("{inner}]"))
    } else if rest.matches(':').count() > 1 {
        format!("[{rest}]")
    } else {
        rest.split(':').next().unwrap_or(rest).to_string()
    };
    (scheme, host_only)
}

pub fn address_path(host: &str) -> &str {
    let rest = host.split_once("://").map_or("", |(_, rest)| rest);
    rest.find('/').map_or("", |at| &rest[at..])
}

fn status_failure(status: u16) -> Option<Failure> {
    match status {
        200..=299 => None,
        401 => Some(Failure::WrongLogin),
        403 => Some(Failure::Denied),
        404 | 405 | 409 | 410 => Some(Failure::FolderNotFound),
        501 => Some(Failure::Unsupported),
        _ => Some(Failure::Unknown),
    }
}

pub fn classify(error: &ureq::Error) -> Failure {
    let text = error.to_string();
    match error {
        _ if text.contains("invalid peer certificate") => Failure::Untrusted,
        _ if text.contains("corrupt message") => Failure::Unsupported,
        ureq::Error::HostNotFound => Failure::NotFound,
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) | ureq::Error::Protocol(_) => {
            Failure::Unsupported
        }
        _ => match mio_http::reach(error) {
            mio_http::Reach::Offline | mio_http::Reach::Dropped => Failure::NoAnswer,
            mio_http::Reach::Other => Failure::Unknown,
        },
    }
}

fn io_error(error: ureq::Error) -> io::Error {
    match error {
        ureq::Error::Io(e) => e,
        other => io::Error::other(other.to_string()),
    }
}

impl Dav {
    pub fn connect(share: &Share) -> Result<Dav, Failure> {
        let (scheme, host) = split_address(share.host.trim(), share.port);
        let mut folder = address_path(share.host.trim())
            .trim_end_matches('/')
            .to_string();
        let extra = share.folder.trim().trim_matches('/');
        if !extra.is_empty() {
            folder.push('/');
            folder.push_str(extra);
        }
        let base = if folder.starts_with('/') || folder.is_empty() {
            folder
        } else {
            format!("/{folder}")
        };
        let user = share.user.trim();
        let auth = (!user.is_empty()).then(|| {
            format!(
                "Basic {}",
                STANDARD.encode(format!("{user}:{}", share.password()))
            )
        });
        let schemes: &[&str] = match scheme {
            Some("http") => &["http"],
            Some(_) => &["https"],
            None => &["https", "http"],
        };
        let typed_http = share
            .host
            .trim()
            .to_ascii_lowercase()
            .starts_with("http://");
        for (at, scheme) in schemes.iter().enumerate() {
            let plain_login = *scheme == "http" && !typed_http && auth.is_some();
            let dav = Dav {
                agent: agent(),
                origin: format!("{scheme}://{host}:{}", share.effective_port()),
                base: base.clone(),
                auth: if plain_login { None } else { auth.clone() },
                initial_root: Mutex::new(None),
            };
            match dav.probe() {
                Ok(()) => return Ok(dav),
                Err(Failure::WrongLogin) if plain_login => return Err(Failure::PlainLogin),
                Err(Failure::Unsupported) if at + 1 < schemes.len() => {}
                Err(failure) => return Err(failure),
            }
        }
        Err(Failure::Unknown)
    }

    fn url(&self, path: &str, dir: bool) -> String {
        let full = super::join(&self.base, path);
        let slash = if dir && !full.ends_with('/') { "/" } else { "" };
        format!("{}{}{slash}", self.origin, encode(&full))
    }

    fn request(&self, method: &str, url: &str) -> ureq::http::request::Builder {
        let mut builder = ureq::http::Request::builder().method(method).uri(url);
        if let Some(auth) = &self.auth {
            builder = builder.header("Authorization", auth);
        }
        builder
    }

    fn propfind(&self, path: &str) -> Result<Result<String, Failure>, ureq::Error> {
        let request = self
            .request("PROPFIND", &self.url(path, true))
            .header("Depth", "1")
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(PROPFIND)
            .map_err(ureq::Error::Http)?;
        let mut response = self.agent.run(request)?;
        let status = response.status().as_u16();
        if status != 207 {
            return Ok(Err(status_failure(status).unwrap_or(Failure::Unsupported)));
        }
        let body = mio_http::read_body(&mut response, LISTING_LIMIT)?;
        Ok(Ok(String::from_utf8_lossy(&body).into_owned()))
    }

    fn probe(&self) -> Result<(), Failure> {
        match self.propfind("") {
            Ok(Ok(xml)) => {
                if let Ok(mut cached) = self.initial_root.lock() {
                    *cached = Some((Instant::now(), xml));
                }
                Ok(())
            }
            Ok(Err(failure)) => Err(failure),
            Err(e) => {
                eprintln!("mio share-fs: {}: {e}", self.origin);
                Err(classify(&e))
            }
        }
    }
}

impl Remote for Dav {
    fn list(&self, path: &str) -> io::Result<Vec<Item>> {
        if path.is_empty()
            && let Some((at, xml)) = self.initial_root.lock().ok().and_then(|mut g| g.take())
            && at.elapsed() < Duration::from_secs(30)
        {
            let asked = super::join(&self.base, path);
            return Ok(parse_multistatus(&xml, &asked));
        }
        match self.propfind(path).map_err(io_error)? {
            Ok(xml) => {
                let asked = super::join(&self.base, path);
                Ok(parse_multistatus(&xml, &asked))
            }
            Err(Failure::FolderNotFound) => Err(io::ErrorKind::NotFound.into()),
            Err(Failure::WrongLogin | Failure::Denied) => {
                Err(io::ErrorKind::PermissionDenied.into())
            }
            Err(_) => Err(io::Error::other("listing failed")),
        }
    }

    fn open(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let mut builder = self.request("GET", &self.url(path, false));
        if offset > 0 {
            builder = builder.header("Range", format!("bytes={offset}-"));
        }
        let request = builder
            .body(())
            .map_err(|e| io::Error::other(e.to_string()))?;
        let response = self.agent.run(request).map_err(io_error)?;
        let status = response.status().as_u16();
        let range_start = response
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .and_then(range_start);
        let reader = response.into_body().into_reader();
        match status {
            206 if range_start == Some(offset) => Ok(Box::new(reader)),
            206 => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the server sent another part of the file",
            )),
            200 if offset == 0 => Ok(Box::new(reader)),
            200 if offset <= 1024 * 1024 => {
                let mut reader = reader;
                io::copy(&mut (&mut reader).take(offset), &mut io::sink())?;
                Ok(Box::new(reader))
            }
            200 => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the server does not support byte-range seeks",
            )),
            416 => Ok(Box::new(io::empty())),
            404 | 410 => Err(io::ErrorKind::NotFound.into()),
            401 | 403 => Err(io::ErrorKind::PermissionDenied.into()),
            _ => Err(io::Error::other(format!("HTTP {status}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:">
 <d:response><d:href>/dav/Anime/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
 <d:response><d:href>/dav/Anime/Sousou%20no%20Frieren/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype><d:getlastmodified>Fri, 01 Mar 2024 12:30:05 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat><d:propstat><d:prop><d:getcontentlength/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat></d:response>
 <D:response xmlns:D="DAV:"><D:href>http://nas:8080/dav/Anime/Ep%2001%20%5B1080p%5D.mkv</D:href><D:propstat><D:prop><D:resourcetype/><D:getcontentlength>734003200</D:getcontentlength></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>
 <d:response><d:href>/dav/Anime/Tom &amp; Jerry.mp4</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>5</d:getcontentlength></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
</d:multistatus>"#;

    #[test]
    fn a_listing_skips_the_folder_itself() {
        let items = parse_multistatus(LISTING, "/dav/Anime");
        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(
            names,
            ["Sousou no Frieren", "Ep 01 [1080p].mkv", "Tom & Jerry.mp4"]
        );
        assert!(items[0].meta.dir);
        assert_eq!(items[0].meta.modified, civil(2024, 3, 1, 12, 30, 5));
        assert!(!items[1].meta.dir);
        assert_eq!(items[1].meta.size, 734_003_200);
        assert_eq!(parse_multistatus(LISTING, "/DAV//anime/").len(), 3);
    }

    #[test]
    fn paths_are_percent_encoded_both_ways() {
        assert_eq!(encode("/a b/[x]#1.mkv"), "/a%20b/%5Bx%5D%231.mkv");
        assert_eq!(decode("/a%20b/%E3%83%95"), "/a b/\u{30d5}");
        assert_eq!(decode("100%"), "100%");
    }

    #[test]
    fn the_address_may_carry_a_scheme_and_a_path() {
        assert_eq!(
            split_address("https://cloud.example.org/remote.php/dav", 443),
            (Some("https"), "cloud.example.org".into())
        );
        assert_eq!(
            split_address("nas.local", 5005),
            (Some("http"), "nas.local".into())
        );
        assert_eq!(split_address("nas.local", 9000), (None, "nas.local".into()));
        assert_eq!(split_address("[fe80::1]", 9000), (None, "[fe80::1]".into()));
        assert_eq!(
            split_address("[fe80::1]:5006", 9000),
            (Some("https"), "[fe80::1]".into())
        );
        assert_eq!(
            split_address("http://nas.local:8443/dav", 443),
            (Some("http"), "nas.local".into())
        );
        assert_eq!(address_port("http://nas.local:8443/dav"), Some(8443));
        assert_eq!(address_port("[fe80::1]:5006"), Some(5006));
        assert_eq!(address_port("[fe80::1]"), None);
        assert_eq!(address_port("fe80::1"), None);
        assert_eq!(address_port("nas.local"), None);
        assert_eq!(
            address_path("https://c.org/remote.php/dav"),
            "/remote.php/dav"
        );
        assert_eq!(address_path("nas.local"), "");
    }

    fn plain_server() -> (u16, std::sync::mpsc::Receiver<bool>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut request = BufReader::new(&mut stream);
                match request.fill_buf().ok().and_then(|buf| buf.first().copied()) {
                    None => continue,
                    Some(0x16) => {
                        let mut header = [0u8; 5];
                        request.read_exact(&mut header).unwrap();
                        let len = u16::from_be_bytes([header[3], header[4]]);
                        io::copy(&mut request.take(u64::from(len)), &mut io::sink()).unwrap();
                        let _ = stream
                            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
                        continue;
                    }
                    _ => {}
                }
                let mut headers = String::new();
                loop {
                    let old_len = headers.len();
                    if request.read_line(&mut headers).unwrap_or(0) == 0
                        || &headers[old_len..] == "\r\n"
                    {
                        break;
                    }
                }
                let headers = headers.to_ascii_lowercase();
                if let Some(len) = headers.lines().find_map(|line| {
                    line.strip_prefix("content-length:")?
                        .trim()
                        .parse::<u64>()
                        .ok()
                }) {
                    io::copy(&mut request.take(len), &mut io::sink()).unwrap();
                }
                let auth = headers.contains("\r\nauthorization:");
                if tx.send(auth).is_err() {
                    break;
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                if auth {
                    break;
                }
            }
        });
        (port, rx)
    }

    fn share(host: &str, port: u16) -> Share {
        Share {
            id: "t".into(),
            protocol: crate::net::Protocol::Webdav,
            host: host.into(),
            port,
            user: "u".into(),
            folder: String::new(),
            auth: crate::net::Auth::Password("secret".into()),
            host_keys: Vec::new(),
        }
    }

    #[test]
    fn a_login_goes_over_plain_http_only_when_typed_with_http() {
        let (port, seen) = plain_server();
        assert_eq!(
            Dav::connect(&share("127.0.0.1", port)).err(),
            Some(Failure::PlainLogin)
        );
        assert!(seen.try_iter().all(|auth| !auth));
        assert_eq!(
            Dav::connect(&share("http://127.0.0.1", port)).err(),
            Some(Failure::WrongLogin)
        );
        assert!(seen.try_iter().any(|auth| auth));
    }

    #[test]
    fn a_partial_reply_must_start_where_it_was_asked() {
        assert_eq!(range_start("bytes 100-199/1000"), Some(100));
        assert_eq!(range_start("bytes */1000"), None);
        assert_eq!(range_start("items 1-2"), None);
    }

    #[test]
    fn statuses_map_to_failures() {
        assert_eq!(status_failure(207), None);
        assert_eq!(status_failure(401), Some(Failure::WrongLogin));
        assert_eq!(status_failure(404), Some(Failure::FolderNotFound));
        assert_eq!(status_failure(405), Some(Failure::FolderNotFound));
        assert_eq!(status_failure(501), Some(Failure::Unsupported));
    }
}
