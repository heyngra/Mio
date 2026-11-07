use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const PORT: u16 = 7879;
pub(crate) const FILES: [&str; 4] = ["manifest.json", "root.img", "vmlinuz", "initrd.img"];

pub fn run(args: &[String]) -> Result<(), String> {
    let mut host = "mio.local".to_owned();
    let mut advertise = None;
    let mut bundle = crate::root().join("dist").join("update");
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bundle" => bundle = PathBuf::from(it.next().ok_or("--bundle needs a folder")?),
            "--advertise" => advertise = Some(it.next().ok_or("--advertise needs a host")?.clone()),
            other if other.starts_with('-') => return Err(format!("unknown argument {other}")),
            other => host = other.to_owned(),
        }
    }
    for name in FILES {
        if !bundle.join(name).is_file() {
            return Err(format!(
                "{} has no {name}: run `cargo x image` first",
                bundle.display()
            ));
        }
    }
    let device = resolve(&host)?;
    let local = UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect(device).and_then(|()| s.local_addr()))
        .map_err(|e| format!("no route to {host}: {e}"))?
        .ip();
    let served = Arc::new(AtomicU64::new(0));
    let port = serve(&bundle, served.clone())?;
    let code = code()?;
    let from = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default();
    let local = advertise.unwrap_or_else(|| local.to_string());
    let url = format!("http://{local}:{port}/");
    let body = format!(
        r#"{{"url":"{url}","code":"{code}","from":"{}"}}"#,
        from.replace(['"', '\\'], "")
    );
    println!("push: serving {} at {url}", bundle.display());
    let (status, reply) = http(device, "POST", &body)?;
    if status != 202 {
        let error = field(&reply, "error");
        let hint = if status == 502 && error.contains(&url) && cfg!(windows) {
            format!(
                "\nthe stick cannot connect back to this PC. Allow it once, in an administrator PowerShell:\n  New-NetFirewallRule -DisplayName \"Mio push (xtask)\" -Direction Inbound -Action Allow -Profile Private -Program \"{}\"",
                std::env::current_exe()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            )
        } else {
            String::new()
        };
        return Err(format!(
            "{host} refused the update ({status}): {error}{hint}"
        ));
    }
    println!("push: confirm on the stick, the code is {code}");
    follow(device, &served)
}

fn resolve(host: &str) -> Result<SocketAddr, String> {
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (
            name,
            port.parse().map_err(|_| format!("bad port in {host}"))?,
        ),
        None => (host, PORT),
    };
    (name, port)
        .to_socket_addrs()
        .map_err(|e| {
            format!("cannot find {host}: {e}. Is developer mode on? Pass the stick's IP instead")
        })?
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| format!("{host} has no IPv4 address"))
}

fn code() -> Result<String, String> {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b).map_err(|e| e.to_string())?;
    Ok(format!("{:06}", u32::from_le_bytes(b) % 1_000_000))
}

pub(crate) fn serve(bundle: &Path, served: Arc<AtomicU64>) -> Result<u16, String> {
    let listener =
        TcpListener::bind("0.0.0.0:0").map_err(|e| format!("cannot serve the bundle: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let bundle = bundle.to_path_buf();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (bundle, served) = (bundle.clone(), served.clone());
            std::thread::spawn(move || send_file(stream, &bundle, &served));
        }
    });
    Ok(port)
}

fn send_file(mut stream: TcpStream, bundle: &Path, served: &AtomicU64) {
    let mut line = String::new();
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    if reader.read_line(&mut line).is_err() {
        return;
    }
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
            break;
        }
    }
    let name = line
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .trim_start_matches('/');
    let file = FILES
        .contains(&name)
        .then(|| File::open(bundle.join(name)).ok())
        .flatten();
    let Some(mut file) = file else {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
    )
    .is_err()
    {
        return;
    }
    let mut buf = vec![0u8; 1 << 20];
    while let Ok(n) = file.read(&mut buf) {
        if n == 0 || stream.write_all(&buf[..n]).is_err() {
            break;
        }
        if name == "root.img" {
            served.fetch_add(n as u64, Ordering::Relaxed);
        }
    }
}

fn http(device: SocketAddr, method: &str, body: &str) -> Result<(u16, String), String> {
    let mut s = TcpStream::connect_timeout(&device, Duration::from_secs(5))
        .map_err(|e| format!("cannot reach the stick at {device}: {e}. Is developer mode on?"))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
    write!(s, "{method} /update HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", device.ip(), body.len())
        .map_err(|e| e.to_string())?;
    let mut out = String::new();
    s.read_to_string(&mut out).map_err(|e| e.to_string())?;
    let status = out
        .get(9..12)
        .and_then(|c| c.parse().ok())
        .ok_or("the stick sent a malformed reply")?;
    Ok((
        status,
        out.split("\r\n\r\n").nth(1).unwrap_or("").to_owned(),
    ))
}

fn field(json: &str, key: &str) -> String {
    let Some(at) = json.find(&format!("\"{key}\":")) else {
        return String::new();
    };
    let rest = json[at + key.len() + 3..].trim_start();
    match rest.strip_prefix('"') {
        Some(s) => s.split('"').next().unwrap_or("").to_owned(),
        None => rest
            .split([',', '}'])
            .next()
            .unwrap_or("")
            .trim()
            .to_owned(),
    }
}

fn follow(device: SocketAddr, served: &AtomicU64) -> Result<(), String> {
    let started = Instant::now();
    let mut shown = String::new();
    let mut misses = 0;
    while started.elapsed() < Duration::from_secs(30 * 60) {
        std::thread::sleep(Duration::from_secs(1));
        let reply = match http(device, "GET", "") {
            Ok((_, reply)) => {
                misses = 0;
                reply
            }
            Err(e) => {
                misses += 1;
                if misses >= 10 {
                    return Err(format!("lost the stick: {e}"));
                }
                continue;
            }
        };
        let state = field(&reply, "state");
        let line = match state.as_str() {
            "waiting" => "waiting for confirmation on the stick".to_owned(),
            "installing" => format!(
                "installing {}% ({} MiB sent)",
                field(&reply, "percent").parse::<u32>().unwrap_or(0) / 10 * 10,
                served.load(Ordering::Relaxed) >> 20 >> 6 << 6
            ),
            "restarting" => {
                println!("push: installed, the stick restarts into the new system");
                return Ok(());
            }
            "declined" => return Err("cancelled on the stick".into()),
            "expired" => return Err("not confirmed on the stick within a minute".into()),
            "failed" => {
                return Err(format!(
                    "the stick could not install it: {}",
                    field(&reply, "error")
                ));
            }
            other => format!("state {other}"),
        };
        if line != shown {
            println!("push: {line}");
            shown = line;
        }
    }
    Err("gave up after 30 minutes".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    #[test]
    fn reads_fields_of_the_status_reply() {
        let reply = r#"{"error":"no room","percent":42,"state":"failed"}"#;
        assert_eq!(field(reply, "state"), "failed");
        assert_eq!(field(reply, "percent"), "42");
        assert_eq!(field(reply, "error"), "no room");
        assert_eq!(field(reply, "missing"), "");
    }

    #[test]
    fn codes_are_six_digits() {
        let c = code().unwrap();
        assert_eq!(c.len(), 6);
        assert!(c.bytes().all(|b| b.is_ascii_digit()));
    }

    #[test]
    fn a_wildcard_bind_still_has_a_route_address() {
        let ip: IpAddr = UdpSocket::bind("0.0.0.0:0")
            .and_then(|s| s.connect("127.0.0.1:9").and_then(|()| s.local_addr()))
            .unwrap()
            .ip();
        assert!(ip.is_loopback());
    }
}
