use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const POLL: Duration = Duration::from_millis(200);
const START_WAIT: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
struct Request {
    op: String,
    args: Value,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Line {
    Event(Value),
    Ok(Value),
    Err(String),
}

fn send_line(out: &mut UnixStream, line: &impl Serialize) -> std::io::Result<()> {
    let mut text = serde_json::to_vec(line).map_err(std::io::Error::other)?;
    text.push(b'\n');
    out.write_all(&text)
}

fn reach(path: &Path) -> std::io::Result<UnixStream> {
    let started = std::time::Instant::now();
    loop {
        match UnixStream::connect(path) {
            Err(e)
                if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused)
                    && started.elapsed() < START_WAIT =>
            {
                std::thread::sleep(POLL);
            }
            other => return other,
        }
    }
}

fn connect(path: &Path, op: &str, args: &impl Serialize) -> Result<UnixStream> {
    let mut stream = reach(path)
        .with_context(|| format!("cannot reach the system helper at {}", path.display()))?;
    let request = Request {
        op: op.to_owned(),
        args: serde_json::to_value(args)?,
    };
    send_line(&mut stream, &request).context("cannot talk to the system helper")?;
    Ok(stream)
}

struct Lines {
    reader: BufReader<UnixStream>,
    pending: Vec<u8>,
}

impl Lines {
    fn new(stream: UnixStream) -> Self {
        Self {
            reader: BufReader::new(stream),
            pending: Vec::new(),
        }
    }

    fn next(&mut self, mut idle: impl FnMut()) -> Result<Line> {
        loop {
            match self.reader.read_until(b'\n', &mut self.pending) {
                Ok(0) => bail!("the system helper hung up"),
                Ok(_) if self.pending.ends_with(b"\n") => {
                    let line = serde_json::from_slice(&self.pending)
                        .map_err(|e| anyhow!("the system helper answered nonsense: {e}"));
                    self.pending.clear();
                    return line;
                }
                Ok(_) => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => idle(),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e).context("the system helper hung up"),
            }
        }
    }
}

pub(crate) fn stream<A: Serialize, R: DeserializeOwned>(
    path: &Path,
    op: &str,
    args: &A,
    stop: Option<&AtomicBool>,
    on_event: &mut dyn FnMut(Value),
) -> Result<R> {
    let stream = connect(path, op, args)?;
    let mut out = stream.try_clone()?;
    if stop.is_some() {
        stream.set_read_timeout(Some(POLL))?;
    }
    let mut lines = Lines::new(stream);
    let mut asked = false;
    let mut ask = |asked: &mut bool| {
        if !*asked && stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            *asked = true;
            let _ = out.write_all(b"\"stop\"\n");
        }
    };
    loop {
        let line = lines.next(|| ask(&mut asked))?;
        ask(&mut asked);
        match line {
            Line::Err(err) => bail!("{err}"),
            Line::Ok(ok) => {
                return serde_json::from_value(ok)
                    .map_err(|e| anyhow!("the system helper answered nonsense: {e}"));
            }
            Line::Event(event) => on_event(event),
        }
    }
}

pub struct Held {
    _stream: UnixStream,
}

impl Held {
    pub fn take<A: Serialize>(op: &str, args: &A) -> Result<Self> {
        let path = crate::socket_path();
        let stream = connect(&path, op, args)?;
        let mut lines = Lines::new(stream.try_clone()?);
        match lines.next(|| {})? {
            Line::Err(err) => bail!("{err}"),
            Line::Ok(_) => bail!("the system helper let go at once"),
            Line::Event(_) => Ok(Self { _stream: stream }),
        }
    }
}

pub struct Ctx {
    out: UnixStream,
    stop: Arc<AtomicBool>,
    closed: Arc<(Mutex<bool>, Condvar)>,
    pub peer: u32,
}

impl Ctx {
    pub fn event(&mut self, event: impl Serialize) -> bool {
        let Ok(event) = serde_json::to_value(event) else {
            return false;
        };
        send_line(&mut self.out, &Line::Event(event)).is_ok()
    }

    pub fn stop(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }

    pub fn wait_closed(&self) {
        let (lock, wake) = &*self.closed;
        let mut closed = lock.lock().unwrap_or_else(PoisonError::into_inner);
        while !*closed {
            closed = wake.wait(closed).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

pub type Handler = dyn Fn(&str, Value, &mut Ctx) -> Result<Value> + Send + Sync;

#[cfg(target_os = "linux")]
pub fn peer_uid(stream: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &raw mut len,
        )
    };
    (rc == 0).then_some(cred.uid)
}

#[cfg(not(target_os = "linux"))]
pub fn peer_uid(_stream: &UnixStream) -> Option<u32> {
    Some(0)
}

pub fn read_frame(
    reader: &mut BufReader<UnixStream>,
    limit: usize,
    within: Duration,
    allow_idle: bool,
) -> io::Result<Option<Vec<u8>>> {
    let mut deadline = (!allow_idle).then(|| Instant::now() + within);
    let mut frame = Vec::new();
    loop {
        let timeout = match deadline {
            Some(end) => {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(ErrorKind::TimedOut.into());
                }
                Some(left)
            }
            None => None,
        };
        reader.get_ref().set_read_timeout(timeout)?;
        let data = match reader.fill_buf() {
            Ok(data) => data,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if data.is_empty() {
            return if frame.is_empty() {
                Ok(None)
            } else {
                Err(ErrorKind::UnexpectedEof.into())
            };
        }
        deadline.get_or_insert_with(|| Instant::now() + within);
        let newline = data.iter().position(|&b| b == b'\n');
        let count = newline.map_or(data.len(), |at| at + 1);
        if count > limit.saturating_sub(frame.len()) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "line exceeds size limit",
            ));
        }
        frame.extend_from_slice(&data[..count]);
        reader.consume(count);
        if newline.is_some() {
            return Ok(Some(frame));
        }
    }
}

fn handle(stream: UnixStream, peer: u32, handler: &Handler) -> Result<()> {
    let mut lines = Lines::new(stream.try_clone()?);
    stream.set_write_timeout(Some(FIRST_LINE_WITHIN))?;
    let line = read_frame(&mut lines.reader, REQUEST_LIMIT, FIRST_LINE_WITHIN, false)?
        .context("missing request")?;
    let request: Request = serde_json::from_slice(&line).context("a bad request")?;
    let stop = Arc::new(AtomicBool::new(false));
    let closed = Arc::new((Mutex::new(false), Condvar::new()));
    {
        let (stop, closed) = (stop.clone(), closed.clone());
        std::thread::Builder::new()
            .name("helper-peer".into())
            .spawn(move || {
                let _ = read_frame(
                    &mut lines.reader,
                    b"\"stop\"\n".len(),
                    FIRST_LINE_WITHIN,
                    true,
                );
                stop.store(true, Ordering::Relaxed);
                let (lock, wake) = &*closed;
                *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
                wake.notify_all();
            })?;
    }
    let mut ctx = Ctx {
        out: stream.try_clone()?,
        stop,
        closed,
        peer,
    };
    let result = handler(&request.op, request.args, &mut ctx);
    let line = match result {
        Ok(ok) => Line::Ok(ok),
        Err(e) => Line::Err(format!("{e:#}")),
    };
    let mut out = stream;
    let _ = send_line(&mut out, &line);
    let _ = out.shutdown(std::net::Shutdown::Both);
    Ok(())
}

const REQUEST_LIMIT: usize = 1 << 20;
const FIRST_LINE_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);
const MAX_CALLS: usize = 64;

struct Call(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for Call {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn serve(
    path: &Path,
    allowed: Vec<u32>,
    group: Option<u32>,
    handler: Arc<Handler>,
) -> Result<()> {
    let _ = std::fs::remove_file(path);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let listener =
        UnixListener::bind(path).with_context(|| format!("cannot listen on {}", path.display()))?;
    set_access(path, group)?;
    let live = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let Some(peer) = peer_uid(&stream).filter(|uid| *uid == 0 || allowed.contains(uid)) else {
            eprintln!("mio-helper: refused a caller that is not the session");
            continue;
        };
        if live.fetch_add(1, Ordering::AcqRel) >= MAX_CALLS {
            live.fetch_sub(1, Ordering::AcqRel);
            eprintln!("mio-helper: refused a caller over {MAX_CALLS} open calls");
            continue;
        }
        let call = Call(live.clone());
        let handler = handler.clone();
        let _ = std::thread::Builder::new()
            .name("helper-call".into())
            .spawn(move || {
                let _call = call;
                if let Err(e) = handle(stream, peer, &*handler) {
                    eprintln!("mio-helper: {e:#}");
                }
            });
    }
    Ok(())
}

fn set_access(path: &Path, group: Option<u32>) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let mode = if group.is_some() { 0o660 } else { 0o600 };
    if let Some(gid) = group {
        let c = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        if unsafe { libc::chown(c.as_ptr(), u32::MAX, gid) } != 0 {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("cannot hand {} to the session", path.display()));
        }
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn start(handler: Arc<Handler>) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("helper.sock");
        let at = path.clone();
        let uid = unsafe { libc::getuid() };
        std::thread::spawn(move || serve(&at, vec![uid], None, handler));
        for _ in 0..100 {
            if path.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        (dir, path)
    }

    #[test]
    fn a_call_gets_its_answer_or_its_error() {
        let (_dir, path) = start(Arc::new(|op: &str, args: Value, _: &mut Ctx| match op {
            "double" => crate::reply(args.as_i64().unwrap_or(0) * 2),
            "nothing" => crate::reply(()),
            other => crate::unknown(other),
        }));
        let doubled: i64 = stream(&path, "double", &21, None, &mut |_| {}).unwrap();
        assert_eq!(doubled, 42);
        let () = stream(&path, "nothing", &(), None, &mut |_| {}).unwrap();
        let none: Option<u8> = stream(&path, "nothing", &(), None, &mut |_| {}).unwrap();
        assert_eq!(none, None);
        let err = stream::<_, Value>(&path, "nope", &(), None, &mut |_| {}).unwrap_err();
        assert!(format!("{err:#}").contains("does not know"), "{err:#}");
    }

    #[test]
    fn an_oversized_request_gets_no_answer() {
        let (_dir, path) = start(Arc::new(|_: &str, _: Value, _: &mut Ctx| crate::reply(1)));
        let mut s = UnixStream::connect(&path).unwrap();
        let big = vec![b'x'; REQUEST_LIMIT + 10];
        let _ = s.write_all(&big);
        let mut answer = String::new();
        let _ = s.read_to_string(&mut answer);
        assert!(answer.is_empty());
        let one: i64 = stream(&path, "x", &(), None, &mut |_| {}).unwrap();
        assert_eq!(one, 1);
    }

    #[test]
    fn partial_frames_expire_and_buffered_frames_stay_separate() {
        let (mut client, server) = UnixStream::pair().unwrap();
        let mut reader = BufReader::new(server);
        let within = Duration::from_millis(50);
        client.write_all(b"abc\ndef\n").unwrap();
        assert_eq!(
            read_frame(&mut reader, 4, within, true).unwrap(),
            Some(b"abc\n".to_vec())
        );
        assert_eq!(
            read_frame(&mut reader, 4, within, true).unwrap(),
            Some(b"def\n".to_vec())
        );
        client.write_all(b"x").unwrap();
        let error = read_frame(&mut reader, 4, within, true).unwrap_err();
        assert!(matches!(
            error.kind(),
            ErrorKind::WouldBlock | ErrorKind::TimedOut
        ));
    }

    #[test]
    fn events_stream_and_a_stop_reaches_the_helper() {
        let (_dir, path) = start(Arc::new(|_: &str, _: Value, ctx: &mut Ctx| {
            let mut n = 0u32;
            while !ctx.stop().load(Ordering::Relaxed) && n < 500 {
                ctx.event(n);
                n += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            crate::reply(n)
        }));
        let stop = AtomicBool::new(false);
        let mut seen = 0;
        let sent: u32 = stream(&path, "count", &(), Some(&stop), &mut |_| {
            seen += 1;
            if seen == 5 {
                stop.store(true, Ordering::Relaxed);
            }
        })
        .unwrap();
        assert!(sent < 100, "{sent}");
        assert!(seen >= 5);
    }

    #[test]
    fn a_hold_lasts_until_it_is_dropped() {
        let released = Arc::new(AtomicBool::new(false));
        let flag = released.clone();
        let (_dir, path) = start(Arc::new(move |_: &str, _: Value, ctx: &mut Ctx| {
            ctx.event("held");
            ctx.wait_closed();
            flag.store(true, Ordering::Relaxed);
            crate::reply(())
        }));
        let stream = connect(&path, "inhibit", &()).unwrap();
        let mut lines = Lines::new(stream.try_clone().unwrap());
        assert!(matches!(lines.next(|| {}).unwrap(), Line::Event(_)));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!released.load(Ordering::Relaxed));
        drop(lines);
        drop(stream);
        for _ in 0..100 {
            if released.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(released.load(Ordering::Relaxed));
    }
}
