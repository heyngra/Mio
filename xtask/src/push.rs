use crate::dev::PushOpts;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const FILES: [&str; 4] = ["manifest.json", "root.img", "vmlinuz", "initrd.img"];
pub(crate) const OPTIONAL: [&str; 1] = ["root.chunks"];

pub fn run(args: &[String]) -> Result<(), String> {
    let mut host = None;
    let mut opts = PushOpts::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bundle" | "--advertise" => {
                let value = it.next().ok_or(format!("{a} needs a value"))?;
                opts.set(a, value);
            }
            other if other.starts_with('-') => return Err(format!("unknown argument {other}")),
            other => host = Some(other.to_owned()),
        }
    }
    crate::dev::push(host, opts)
}

pub(crate) fn serve(bundle: &Path, served: Arc<AtomicU64>) -> Result<u16, String> {
    serve_on("0.0.0.0:0", bundle, served, None)
}

pub(crate) fn serve_on(
    addr: &str,
    bundle: &Path,
    served: Arc<AtomicU64>,
    feed: Option<Arc<crate::feed::Release>>,
) -> Result<u16, String> {
    let listener =
        TcpListener::bind(addr).map_err(|e| format!("cannot serve the bundle on {addr}: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let bundle = bundle.to_path_buf();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (bundle, served, feed) = (bundle.clone(), served.clone(), feed.clone());
            std::thread::spawn(move || send_file(stream, &bundle, &served, feed.as_deref()));
        }
    });
    Ok(port)
}

fn reply(stream: &mut TcpStream, status: &str, extra: &str, body: &[u8]) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}
Content-Length: {}
{extra}Connection: close

",
        body.len()
    );
    let _ = stream.write_all(body);
}

fn send_file(
    mut stream: TcpStream,
    bundle: &Path,
    served: &AtomicU64,
    feed: Option<&crate::feed::Release>,
) {
    let mut line = String::new();
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut host = String::new();
    let mut range: Option<(u64, Option<u64>)> = None;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
            break;
        }
        let (key, value) = h.split_once(':').unwrap_or_default();
        match key.trim().to_ascii_lowercase().as_str() {
            "host" => host = value.trim().to_owned(),
            "range" => {
                range = value
                    .trim()
                    .strip_prefix("bytes=")
                    .and_then(|r| r.split_once('-'))
                    .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok())));
            }
            _ => {}
        }
    }
    let name = line
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .trim_start_matches('/');
    if let Some(feed) = feed {
        match name.split('?').next().unwrap_or_default() {
            "releases/latest" => {
                let json = feed.json(&format!("http://{host}"));
                return reply(
                    &mut stream,
                    "200 OK",
                    "Content-Type: application/json
",
                    json.as_bytes(),
                );
            }
            "releases" => {
                let json = format!("[{}]", feed.json(&format!("http://{host}")));
                return reply(
                    &mut stream,
                    "200 OK",
                    "Content-Type: application/json
",
                    json.as_bytes(),
                );
            }
            "manifest.json" => {
                return reply(
                    &mut stream,
                    "200 OK",
                    "Content-Type: application/json
",
                    &feed.manifest,
                );
            }
            "manifest.sig" => {
                return match &feed.signature {
                    Some(signature) => reply(&mut stream, "200 OK", "", signature),
                    None => reply(&mut stream, "404 Not Found", "", b""),
                };
            }
            _ => {}
        }
    }
    let file = (FILES.contains(&name) || OPTIONAL.contains(&name))
        .then(|| File::open(bundle.join(name)).ok())
        .flatten();
    let Some(mut file) = file else {
        return reply(&mut stream, "404 Not Found", "", b"");
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let from = range.map_or(0, |(from, _)| from.min(len));
    let end = range
        .and_then(|(_, to)| to)
        .map_or(len, |to| to.saturating_add(1).min(len))
        .max(from);
    let mut left = len;
    let head = if range.is_some() && file.seek(SeekFrom::Start(from)).is_ok() {
        left = end - from;
        format!(
            "HTTP/1.1 206 Partial Content
Content-Length: {}
Content-Range: bytes {from}-{}/{len}
Connection: close

",
            end - from,
            end.saturating_sub(1)
        )
    } else {
        format!(
            "HTTP/1.1 200 OK
Content-Length: {len}
Connection: close

"
        )
    };
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let mut buf = vec![0u8; 1 << 20];
    while left > 0
        && let Ok(n) = file.read(&mut buf[..(left as usize).min(1 << 20)])
    {
        if n == 0 || stream.write_all(&buf[..n]).is_err() {
            break;
        }
        left -= n as u64;
        if name == "root.img" {
            served.fetch_add(n as u64, Ordering::Relaxed);
        }
    }
}
