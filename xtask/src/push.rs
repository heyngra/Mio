use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const FILES: [&str; 4] = ["manifest.json", "root.img", "vmlinuz", "initrd.img"];

pub fn run(args: &[String]) -> Result<(), String> {
    let mut host = None;
    let mut opts = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bundle" | "--advertise" => {
                opts.push(a.as_str());
                opts.push(it.next().ok_or(format!("{a} needs a value"))?.as_str());
            }
            other if other.starts_with('-') => return Err(format!("unknown argument {other}")),
            other => host = Some(other.to_owned()),
        }
    }
    crate::dev::push(host, &opts)
}

pub(crate) fn code() -> Result<String, String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_six_digits() {
        let c = code().unwrap();
        assert_eq!(c.len(), 6);
        assert!(c.bytes().all(|b| b.is_ascii_digit()));
    }
}
