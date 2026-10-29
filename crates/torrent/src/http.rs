use std::io::SeekFrom;
use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use librqbit::ManagedTorrent;

use crate::playhead::Playhead;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

pub struct Source {
    pub torrent: Arc<ManagedTorrent>,
    pub file_id: usize,
    pub file_len: u64,
    pub file_abs_offset: u64,
    pub content_type: &'static str,
    pub playhead: Arc<Playhead>,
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
        _ => "application/octet-stream",
    }
}

pub async fn serve(source: Arc<Source>) -> Result<(SocketAddr, JoinHandle<()>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                return;
            };
            let source = source.clone();
            tokio::spawn(async move {
                let _ = handle(sock, source).await;
            });
        }
    });
    Ok((addr, task))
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

async fn handle(mut sock: TcpStream, src: Arc<Source>) -> Result<()> {
    let head = read_head(&mut sock).await?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().context("empty request")?;
    let method = request_line.split(' ').next().unwrap_or("");
    let range_header = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("range"))
        .map(|(_, v)| v.to_owned());

    let (status, start, end) = match parse_range(range_header.as_deref(), src.file_len) {
        Ok(Some((s, e))) => ("206 Partial Content", s, e),
        Ok(None) => ("200 OK", 0, src.file_len.saturating_sub(1)),
        Err(()) => {
            let msg = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                src.file_len
            );
            sock.write_all(msg.as_bytes()).await?;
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
    sock.write_all(response.as_bytes()).await?;
    if method == "HEAD" || body_len == 0 {
        return Ok(());
    }

    let reader = src.playhead.open_reader(start);
    let mut stream = src.torrent.clone().stream(src.file_id).await?;
    stream.seek(SeekFrom::Start(start)).await?;
    let mut pos = start;
    let mut remaining = body_len;
    let mut chunk = vec![0u8; 64 * 1024];
    while remaining > 0 {
        let want = chunk.len().min(remaining as usize);
        let n = stream.read(&mut chunk[..want]).await?;
        if n == 0 {
            break;
        }
        sock.write_all(&chunk[..n]).await?;
        pos += n as u64;
        remaining -= n as u64;
        reader.set(pos);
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
