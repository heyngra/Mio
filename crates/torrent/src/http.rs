use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use librqbit::{Lookahead, ManagedTorrent};

use crate::playhead::Playhead;
use crate::ram::RamStore;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

pub const RAM_PATH: &str = "ram";
const HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CONNECTIONS: usize = 16;

pub struct Source {
    pub torrent: Arc<ManagedTorrent>,
    pub store: Arc<RamStore>,
    pub file_id: usize,
    pub file_len: u64,
    pub file_abs_offset: u64,
    pub content_type: &'static str,
    pub playhead: Arc<Playhead>,
    pub lookahead: Lookahead,
}

pub fn content_type(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mkv") => "video/x-matroska",
        Some("mp4" | "m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("avi") => "video/x-msvideo",
        Some("ts" | "m2ts") => "video/mp2t",
        Some("mov") => "video/quicktime",
        Some("wmv") => "video/x-ms-wmv",
        Some("flv") => "video/x-flv",
        Some("ogv") => "video/ogg",
        Some("mpg" | "mpeg") => "video/mpeg",
        _ => "application/octet-stream",
    }
}

pub async fn serve(source: Arc<Source>) -> Result<(String, JoinHandle<()>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let token: Arc<str> = mio_util::random::random_hex(16)
        .map_err(anyhow::Error::msg)?
        .into();
    let url = format!("http://{addr}/{token}/");
    let task = tokio::spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                    let Ok((sock, _)) = accepted else { return };
                    let source = source.clone();
                    let token = token.clone();
                    connections.spawn(async move { let _ = handle(sock, source, &token).await; });
                }
                _ = connections.join_next(), if !connections.is_empty() => {}
            }
        }
    });
    Ok((url, task))
}

async fn write(sock: &mut TcpStream, bytes: &[u8]) -> Result<()> {
    timeout(WRITE_TIMEOUT, sock.write_all(bytes)).await??;
    Ok(())
}

async fn read_head(sock: &mut TcpStream) -> Result<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        let n = sock.read(&mut chunk).await?;
        if n == 0 {
            bail!("closed before request was complete");
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            return Ok(String::from_utf8_lossy(&buf).into_owned());
        }
        if buf.len() > 16 * 1024 {
            bail!("request head too large");
        }
    }
}

fn parse_range(header: Option<&str>, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return Ok(None);
    };
    let spec = spec.split(',').next().unwrap_or("");
    let (a, b) = spec.split_once('-').ok_or(())?;
    let (start, end) = match (a.trim(), b.trim()) {
        ("", suffix) => {
            let n: u64 = suffix.parse().map_err(|_| ())?;
            (len.saturating_sub(n), len.saturating_sub(1))
        }
        (start, "") => (start.parse().map_err(|_| ())?, len.saturating_sub(1)),
        (start, end) => (
            start.parse().map_err(|_| ())?,
            end.parse::<u64>()
                .map_err(|_| ())?
                .min(len.saturating_sub(1)),
        ),
    };
    if len == 0 || start > end || start >= len {
        Err(())
    } else {
        Ok(Some((start, end)))
    }
}

async fn handle(mut sock: TcpStream, src: Arc<Source>, token: &str) -> Result<()> {
    let head = timeout(HEADER_TIMEOUT, read_head(&mut sock)).await??;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().context("empty request")?;
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");
    let resource = path.strip_prefix('/').and_then(|path| path.split_once('/'));
    let ram_only = match resource {
        Some((secret, "")) if secret == token => false,
        Some((secret, RAM_PATH)) if secret == token => true,
        _ => {
            return write(
                &mut sock,
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        }
    };
    if !matches!(method, "GET" | "HEAD") {
        return write(&mut sock, b"HTTP/1.1 405 Method Not Allowed\r\nAllow: GET, HEAD\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
    }
    let range_header = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("range"))
        .map(|(_, v)| v.to_owned());

    if ram_only {
        return handle_ram(&mut sock, &src, method, range_header.as_deref()).await;
    }
    let (status, start, end) = match parse_range(range_header.as_deref(), src.file_len) {
        Ok(Some((s, e))) => ("206 Partial Content", s, e),
        Ok(None) => ("200 OK", 0, src.file_len.saturating_sub(1)),
        Err(()) => {
            let msg = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                src.file_len
            );
            write(&mut sock, msg.as_bytes()).await?;
            return Ok(());
        }
    };
    let body_len = if src.file_len == 0 {
        0
    } else {
        end - start + 1
    };
    let mut response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {}\r\nAccept-Ranges: bytes\r\nContent-Length: {body_len}\r\nConnection: close\r\n",
        src.content_type
    );
    if status.starts_with("206") {
        response.push_str(&format!(
            "Content-Range: bytes {start}-{end}/{}\r\n",
            src.file_len
        ));
    }
    response.push_str("\r\n");
    write(&mut sock, response.as_bytes()).await?;
    if method == "HEAD" || body_len == 0 {
        return Ok(());
    }

    let bounded_range = range_header
        .as_deref()
        .is_some_and(|r| r.split_once('-').is_some_and(|(_, e)| !e.trim().is_empty()));
    let lookahead = if bounded_range {
        Arc::new(AtomicU64::new(
            body_len.min(src.lookahead.load(Ordering::Relaxed)),
        ))
    } else {
        src.lookahead.clone()
    };
    let reader = src.playhead.open_reader(start);
    let mut stream = src
        .torrent
        .clone()
        .stream_with_lookahead_at(src.file_id, lookahead, start)
        .await?;
    let mut pos = start;
    let mut remaining = body_len;
    let mut chunk = vec![0u8; 64 * 1024];
    while remaining > 0 {
        let want = remaining.min(chunk.len() as u64) as usize;
        let read_fut = timeout(WRITE_TIMEOUT, stream.read(&mut chunk[..want]));
        let n = tokio::select! {
            res = read_fut => res??,
            _ = async {
                let mut probe = [0u8; 1];
                loop {
                    if sock.readable().await.is_err() {
                        break;
                    }
                    match sock.try_read(&mut probe) {
                        Ok(0) => break,
                        Ok(_) => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                        Err(_) => break,
                    }
                }
            } => {
                return Ok(());
            }
        };
        if n == 0 {
            break;
        }
        write(&mut sock, &chunk[..n]).await?;
        pos += n as u64;
        remaining -= n as u64;
        reader.set(pos);
    }
    Ok(())
}

async fn handle_ram(
    sock: &mut TcpStream,
    src: &Source,
    method: &str,
    range: Option<&str>,
) -> Result<()> {
    let refuse = |status: &str| {
        format!(
            "HTTP/1.1 {status}\r\nContent-Range: bytes */{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            src.file_len
        )
    };
    let open_ended = range.is_some_and(|r| r.trim().ends_with('-'));
    let (status, start, mut end) = match parse_range(range, src.file_len) {
        Ok(Some((s, e))) => ("206 Partial Content", s, e),
        Ok(None) => ("200 OK", 0, src.file_len.saturating_sub(1)),
        Err(()) => {
            write(sock, refuse("416 Range Not Satisfiable").as_bytes()).await?;
            return Ok(());
        }
    };
    let wanted = end - start + 1;
    let held = src.store.cached_run(src.file_abs_offset + start, wanted);
    if held == 0 || (held < wanted && !open_ended && status.starts_with("206")) {
        write(sock, refuse("416 Range Not Satisfiable").as_bytes()).await?;
        return Ok(());
    }
    end = start + held - 1;
    let body_len = end - start + 1;
    let mut response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {}\r\nAccept-Ranges: bytes\r\nContent-Length: {body_len}\r\nConnection: close\r\n",
        src.content_type
    );
    if status.starts_with("206") || held < src.file_len {
        response = response.replacen("200 OK", "206 Partial Content", 1);
        response.push_str(&format!(
            "Content-Range: bytes {start}-{end}/{}\r\n",
            src.file_len
        ));
    }
    response.push_str("\r\n");
    write(sock, response.as_bytes()).await?;
    if method == "HEAD" {
        return Ok(());
    }
    let mut chunk = vec![0u8; 64 * 1024];
    let mut pos = start;
    while pos <= end {
        let n = (end - pos + 1).min(chunk.len() as u64) as usize;
        if !src
            .store
            .copy_cached(src.file_abs_offset + pos, &mut chunk[..n])
        {
            break;
        }
        write(sock, &chunk[..n]).await?;
        pos += n as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_range;

    #[test]
    fn ranges() {
        assert_eq!(parse_range(None, 100), Ok(None));
        assert_eq!(parse_range(Some("bytes=0-"), 100), Ok(Some((0, 99))));
        assert_eq!(parse_range(Some("bytes=10-19"), 100), Ok(Some((10, 19))));
        assert_eq!(parse_range(Some("bytes=90-500"), 100), Ok(Some((90, 99))));
        assert_eq!(parse_range(Some("bytes=-10"), 100), Ok(Some((90, 99))));
        assert_eq!(parse_range(Some("bytes=100-"), 100), Err(()));
        assert_eq!(parse_range(Some("bytes=5-2"), 100), Err(()));
    }
}
