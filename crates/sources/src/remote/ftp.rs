use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{Item, Meta, Remote, civil, join, usable};
use crate::net::kernel::reach_within;
use crate::net::{Failure, Share};

pub const DEFAULT_PORT: u16 = 21;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const IO_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_LINE: u64 = 8 * 1024;
const MAX_REPLY_LINES: usize = 1000;
const MAX_WAITS: usize = 10;
const POOL: usize = 3;
const LISTING_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Debug)]
pub struct Reply {
    pub code: u16,
    pub text: String,
}

impl Reply {
    fn ok(&self) -> bool {
        (200..400).contains(&self.code)
    }

    fn fail(&self) -> io::Error {
        let kind = match self.code {
            530 | 532 => io::ErrorKind::PermissionDenied,
            550 => io::ErrorKind::NotFound,
            421 | 425 | 426 => io::ErrorKind::ConnectionAborted,
            _ => io::ErrorKind::Other,
        };
        io::Error::new(kind, format!("{} {}", self.code, self.text))
    }
}

pub fn parse_reply(lines: &mut dyn FnMut() -> io::Result<String>) -> io::Result<Reply> {
    let first = lines()?;
    let code = first
        .get(..3)
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not an FTP server"))?;
    let mut text = first.get(4..).unwrap_or("").to_string();
    if first.as_bytes().get(3) == Some(&b'-') {
        let end = format!("{code} ");
        for read in 0.. {
            if read >= MAX_REPLY_LINES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the FTP reply is too long",
                ));
            }
            let line = lines()?;
            text.push('\n');
            text.push_str(line.trim_start());
            if line.starts_with(&end) || line == end.trim_end() {
                break;
            }
        }
    }
    Ok(Reply { code, text })
}

pub fn passive_port(text: &str) -> Option<u16> {
    let open = text.find('(')?;
    let inner = &text[open + 1..text[open..].find(')')? + open];
    let parts: Vec<u16> = inner
        .split(',')
        .map(|p| p.trim().parse().ok())
        .collect::<Option<_>>()?;
    match parts.as_slice() {
        [_, _, _, _, hi, lo] if *hi < 256 && *lo < 256 => Some(hi * 256 + lo),
        _ => None,
    }
}

pub fn extended_port(text: &str) -> Option<u16> {
    let open = text.find('(')?;
    let inner = &text[open + 1..];
    let delim = inner.chars().next()?;
    inner
        .split(delim)
        .nth(3)
        .and_then(|p| p.parse().ok())
        .filter(|p| *p > 0)
}

fn mlsd_time(value: &str) -> Option<std::time::SystemTime> {
    let digits = value.get(..14)?;
    let n = |a: usize, b: usize| digits.get(a..b)?.parse::<u32>().ok();
    civil(
        i64::from(n(0, 4)?),
        n(4, 6)?,
        n(6, 8)?,
        n(8, 10)?,
        n(10, 12)?,
        n(12, 14)?,
    )
}

pub fn parse_mlsd(text: &str) -> Vec<Item> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_end_matches('\r');
            let (facts, name) = line.split_once(' ')?;
            let mut dir = None;
            let mut size = 0;
            let mut modified = None;
            for fact in facts.split(';') {
                let Some((key, value)) = fact.split_once('=') else {
                    continue;
                };
                match key.to_ascii_lowercase().as_str() {
                    "type" => {
                        dir = match value.to_ascii_lowercase().as_str() {
                            "dir" => Some(true),
                            "file" => Some(false),
                            "os.unix=symlink" | "os.unix=slink" => Some(false),
                            _ => None,
                        }
                    }
                    "size" => size = value.parse().unwrap_or(0),
                    "modify" => modified = mlsd_time(value),
                    _ => {}
                }
            }
            let dir = dir?;
            usable(name).then(|| Item {
                name: name.to_string(),
                meta: Meta {
                    dir,
                    size: if dir { 0 } else { size },
                    modified,
                },
            })
        })
        .collect()
}

fn fields(line: &str, count: usize) -> Option<(Vec<&str>, &str)> {
    let mut rest = line.trim_start();
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let end = rest.find(char::is_whitespace)?;
        out.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    Some((out, rest))
}

pub fn parse_list(text: &str) -> Vec<Item> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_end_matches('\r');
            let first = line.chars().next()?;
            if first.is_ascii_digit() {
                let (parts, name) = fields(line, 3)?;
                let dir = parts[2].eq_ignore_ascii_case("<DIR>");
                let size = if dir { 0 } else { parts[2].parse().ok()? };
                return usable(name).then(|| Item {
                    name: name.to_string(),
                    meta: Meta {
                        dir,
                        size,
                        modified: None,
                    },
                });
            }
            if !matches!(first, '-' | 'd' | 'l') {
                return None;
            }
            let (parts, name) = fields(line, 8)?;
            let size = parts[4].parse().unwrap_or(0);
            let name = if first == 'l' {
                name.split(" -> ").next().unwrap_or(name)
            } else {
                name
            };
            usable(name).then(|| Item {
                name: name.to_string(),
                meta: Meta {
                    dir: first == 'd',
                    size: if first == 'd' { 0 } else { size },
                    modified: None,
                },
            })
        })
        .collect()
}

struct Conn {
    ctrl: BufReader<TcpStream>,
    ip: IpAddr,
}

impl Conn {
    fn open(ip: IpAddr, port: u16, user: &str, password: &str) -> io::Result<Conn> {
        let stream = TcpStream::connect_timeout(&SocketAddr::new(ip, port), CONNECT_TIMEOUT)?;
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        let mut conn = Conn {
            ctrl: BufReader::new(stream),
            ip,
        };
        let mut hello = conn.reply()?;
        let mut waits = 0;
        while hello.code == 120 && waits < MAX_WAITS {
            hello = conn.reply()?;
            waits += 1;
        }
        if hello.code != 220 {
            return Err(hello.fail());
        }
        let (user, password) = if user.is_empty() {
            ("anonymous", "anonymous@")
        } else {
            (user, password)
        };
        let mut reply = conn.cmd(&format!("USER {user}"))?;
        if reply.code == 331 {
            reply = conn.cmd(&format!("PASS {password}"))?;
        }
        if !matches!(reply.code, 230 | 202) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} {}", reply.code, reply.text),
            ));
        }
        let _ = conn.cmd("OPTS UTF8 ON")?;
        let binary = conn.cmd("TYPE I")?;
        if !binary.ok() {
            return Err(binary.fail());
        }
        Ok(conn)
    }

    fn line(&mut self) -> io::Result<String> {
        let mut raw = Vec::new();
        let read = (&mut self.ctrl)
            .take(MAX_LINE)
            .read_until(b'\n', &mut raw)?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if raw.last() != Some(&b'\n') && read as u64 >= MAX_LINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the FTP line is too long",
            ));
        }
        let text = String::from_utf8_lossy(&raw);
        Ok(text.trim_end_matches(['\r', '\n']).to_string())
    }

    fn reply(&mut self) -> io::Result<Reply> {
        parse_reply(&mut || self.line())
    }

    fn cmd(&mut self, text: &str) -> io::Result<Reply> {
        if text.contains(['\r', '\n']) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let stream = self.ctrl.get_mut();
        stream.write_all(text.as_bytes())?;
        stream.write_all(b"\r\n")?;
        self.reply()
    }

    fn passive(&mut self) -> io::Result<TcpStream> {
        let extended = self.cmd("EPSV")?;
        let port = if extended.code == 229 {
            extended_port(&extended.text)
        } else {
            None
        };
        let port = match port {
            Some(port) => port,
            None => {
                let reply = self.cmd("PASV")?;
                if reply.code != 227 {
                    return Err(reply.fail());
                }
                passive_port(&reply.text)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad PASV reply"))?
            }
        };
        let data = TcpStream::connect_timeout(&SocketAddr::new(self.ip, port), CONNECT_TIMEOUT)?;
        data.set_read_timeout(Some(IO_TIMEOUT))?;
        Ok(data)
    }

    fn transfer(&mut self, command: &str) -> io::Result<TcpStream> {
        let data = self.passive()?;
        let reply = self.cmd(command)?;
        if !matches!(reply.code, 125 | 150) {
            return Err(reply.fail());
        }
        Ok(data)
    }

    fn finish(&mut self) -> io::Result<()> {
        let reply = self.reply()?;
        if reply.ok() {
            Ok(())
        } else {
            Err(reply.fail())
        }
    }

    fn fetch(&mut self, command: &str) -> io::Result<String> {
        let data = self.transfer(command)?;
        let mut raw = Vec::new();
        let read = data.take(LISTING_LIMIT + 1).read_to_end(&mut raw);
        if let Err(e) = read {
            // Control channel still has an unread 226/426 reply; do not reuse this connection.
            return Err(io::Error::new(io::ErrorKind::InvalidData, e));
        }
        if raw.len() as u64 > LISTING_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "directory listing too large",
            ));
        }
        self.finish()?;
        Ok(String::from_utf8_lossy(&raw).into_owned())
    }

    fn quit(mut self) {
        let _ = self.ctrl.get_mut().write_all(b"QUIT\r\n");
        let _ = self.ctrl.get_ref().shutdown(Shutdown::Both);
    }
}

struct Inner {
    ip: IpAddr,
    port: u16,
    user: String,
    password: String,
    base: String,
    mlsd: AtomicBool,
    pool: Mutex<Vec<Conn>>,
}

impl Inner {
    fn take(&self) -> io::Result<Conn> {
        if let Some(conn) = self.pool.lock().ok().and_then(|mut p| p.pop()) {
            return Ok(conn);
        }
        Conn::open(self.ip, self.port, &self.user, &self.password)
    }

    fn give(&self, conn: Conn) {
        if let Ok(mut pool) = self.pool.lock()
            && pool.len() < POOL
        {
            pool.push(conn);
            return;
        }
        conn.quit();
    }

    fn with<T>(&self, op: impl Fn(&mut Conn) -> io::Result<T>) -> io::Result<T> {
        let mut conn = self.take()?;
        match op(&mut conn) {
            Ok(value) => {
                self.give(conn);
                Ok(value)
            }
            Err(e) if dropped(&e) => {
                let mut fresh = Conn::open(self.ip, self.port, &self.user, &self.password)?;
                let value = op(&mut fresh)?;
                self.give(fresh);
                Ok(value)
            }
            Err(e) => {
                if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::Other) {
                    self.give(conn);
                }
                Err(e)
            }
        }
    }
}

fn dropped(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::TimedOut
            | io::ErrorKind::WouldBlock
    )
}

pub fn host_of(host: &str) -> &str {
    let host = host.trim();
    let host = host
        .get(..6)
        .filter(|scheme| scheme.eq_ignore_ascii_case("ftp://"))
        .map_or(host, |_| &host[6..]);
    host.trim_end_matches('/')
}

pub struct Ftp {
    inner: Arc<Inner>,
}

impl Ftp {
    pub fn connect(share: &Share) -> Result<Ftp, Failure> {
        let ip = reach_within(host_of(&share.host), share.port, CONNECT_TIMEOUT)?;
        let mut conn = Conn::open(ip, share.port, share.user.trim(), share.password())
            .map_err(|e| classify(&e))?;
        let folder = share.folder.trim().trim_end_matches('/');
        let base = if folder.is_empty() {
            let reply = conn.cmd("PWD").map_err(|e| classify(&e))?;
            quoted(&reply.text).unwrap_or_else(|| "/".into())
        } else if folder.starts_with('/') {
            folder.to_string()
        } else {
            format!("/{folder}")
        };
        let cwd = conn.cmd(&format!("CWD {base}")).map_err(|e| classify(&e))?;
        if !cwd.ok() {
            return Err(Failure::FolderNotFound);
        }
        let inner = Arc::new(Inner {
            ip,
            port: share.port,
            user: share.user.trim().to_string(),
            password: share.password().to_string(),
            base,
            mlsd: AtomicBool::new(true),
            pool: Mutex::new(Vec::new()),
        });
        inner.give(conn);
        Ok(Ftp { inner })
    }
}

fn quoted(text: &str) -> Option<String> {
    let start = text.find('"')?;
    let mut out = String::new();
    let mut chars = text[start + 1..].chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            if chars.peek() == Some(&'"') {
                chars.next();
                out.push('"');
                continue;
            }
            return Some(out);
        }
        out.push(c);
    }
    None
}

pub fn classify(error: &io::Error) -> Failure {
    match error.kind() {
        io::ErrorKind::PermissionDenied => Failure::WrongLogin,
        io::ErrorKind::NotFound => Failure::FolderNotFound,
        io::ErrorKind::InvalidData => Failure::Unsupported,
        io::ErrorKind::TimedOut
        | io::ErrorKind::WouldBlock
        | io::ErrorKind::ConnectionRefused
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::UnexpectedEof
        | io::ErrorKind::HostUnreachable
        | io::ErrorKind::NetworkUnreachable => Failure::NoAnswer,
        _ => Failure::Unknown,
    }
}

impl Remote for Ftp {
    fn list(&self, path: &str) -> io::Result<Vec<Item>> {
        let full = join(&self.inner.base, path);
        if self.inner.mlsd.load(Ordering::Relaxed) {
            match self.inner.with(|c| c.fetch(&format!("MLSD {full}"))) {
                Ok(text) => return Ok(parse_mlsd(&text)),
                Err(e) if e.kind() == io::ErrorKind::Other && e.to_string().starts_with('5') => {
                    self.inner.mlsd.store(false, Ordering::Relaxed);
                }
                Err(e) => return Err(e),
            }
        }
        self.inner.with(|c| {
            let cwd = c.cmd(&format!("CWD {full}"))?;
            if !cwd.ok() {
                return Err(cwd.fail());
            }
            c.fetch("LIST").map(|text| parse_list(&text))
        })
    }

    fn open(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let full = join(&self.inner.base, path);
        let start = |conn: &mut Conn| -> io::Result<TcpStream> {
            if offset > 0 {
                let rest = conn.cmd(&format!("REST {offset}"))?;
                if rest.code != 350 {
                    return Err(rest.fail());
                }
            }
            conn.transfer(&format!("RETR {full}"))
        };
        let mut conn = self.inner.take()?;
        let data = match start(&mut conn) {
            Ok(data) => data,
            Err(e) if dropped(&e) => {
                conn = Conn::open(
                    self.inner.ip,
                    self.inner.port,
                    &self.inner.user,
                    &self.inner.password,
                )?;
                start(&mut conn)?
            }
            Err(e) => {
                conn.quit();
                return Err(e);
            }
        };
        Ok(Box::new(Download {
            data,
            conn: Some(conn),
            inner: self.inner.clone(),
        }))
    }
}

struct Download {
    data: TcpStream,
    conn: Option<Conn>,
    inner: Arc<Inner>,
}

impl Read for Download {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.data.read(buf)?;
        if n == 0
            && !buf.is_empty()
            && let Some(mut conn) = self.conn.take()
            && conn.finish().is_ok()
        {
            self.inner.give(conn);
        }
        Ok(n)
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        let _ = self.data.shutdown(Shutdown::Both);
        if let Some(conn) = self.conn.take() {
            conn.quit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply_of(text: &str) -> Reply {
        let mut lines = text.lines().map(str::to_string);
        parse_reply(&mut || lines.next().ok_or(io::ErrorKind::UnexpectedEof.into())).unwrap()
    }

    #[test]
    fn replies_span_lines_until_the_code_repeats() {
        let r = reply_of("211-Features:\n MLSD\n SIZE\n211 End");
        assert_eq!(r.code, 211);
        assert!(r.text.contains("MLSD"));
        assert_eq!(reply_of("230 Logged in").text, "Logged in");
    }

    #[test]
    fn an_endless_reply_and_an_ftp_scheme_are_handled() {
        let mut n = 0;
        let endless = parse_reply(&mut || {
            n += 1;
            Ok(if n == 1 {
                "220-hi".to_string()
            } else {
                "more".to_string()
            })
        });
        assert!(endless.is_err());
        assert!(n <= MAX_REPLY_LINES + 1);
        assert_eq!(host_of(" FTP://nas.local/ "), "nas.local");
        assert_eq!(host_of("nas.local"), "nas.local");
    }

    #[test]
    fn passive_ports_come_from_either_reply() {
        assert_eq!(
            passive_port("Entering Passive Mode (192,168,1,2,195,80)."),
            Some(50000)
        );
        assert_eq!(
            extended_port("Entering Extended Passive Mode (|||50001|)"),
            Some(50001)
        );
        assert_eq!(passive_port("nope"), None);
    }

    #[test]
    fn mlsd_lines_give_kind_size_and_time() {
        let text = "type=cdir;modify=20240101000000; .\r\ntype=dir;modify=20240301123005; TV Shows\r\ntype=file;size=1234;modify=20240301123005; Frieren 01.mkv\r\n";
        let items = parse_mlsd(text);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "TV Shows");
        assert!(items[0].meta.dir);
        assert_eq!(items[1].name, "Frieren 01.mkv");
        assert_eq!(items[1].meta.size, 1234);
        assert_eq!(items[1].meta.modified, civil(2024, 3, 1, 12, 30, 5));
    }

    #[test]
    fn unix_and_dos_listings_parse() {
        let unix = "drwxr-xr-x    2 ftp      ftp          4096 Jan 01 12:00 Season 1\r\n-rw-r--r--    1 ftp      ftp     734003200 Mar 01  2024 Ep 01 [1080p].mkv\r\nlrwxrwxrwx    1 ftp ftp 7 Jan 01 12:00 latest -> Season 1\r\ntotal 3\r\n";
        let items = parse_list(unix);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].name, "Season 1");
        assert!(items[0].meta.dir);
        assert_eq!(items[1].name, "Ep 01 [1080p].mkv");
        assert_eq!(items[1].meta.size, 734_003_200);
        assert_eq!(items[2].name, "latest");
        let dos = "03-01-24  12:30PM       <DIR>          Movies\r\n03-01-24  12:30PM            123456 a b.mp4\r\n";
        let items = parse_list(dos);
        assert_eq!(items[0].name, "Movies");
        assert!(items[0].meta.dir);
        assert_eq!(items[1].meta.size, 123_456);
    }

    #[test]
    fn the_home_folder_comes_from_pwd() {
        assert_eq!(
            quoted("\"/home/an \"\"x\"\"\" is current directory"),
            Some("/home/an \"x\"".into())
        );
    }

    #[test]
    fn login_and_folder_errors_map_to_failures() {
        let denied = Reply {
            code: 530,
            text: "Login incorrect".into(),
        };
        assert_eq!(classify(&denied.fail()), Failure::WrongLogin);
        let missing = Reply {
            code: 550,
            text: "No such file".into(),
        };
        assert_eq!(classify(&missing.fail()), Failure::FolderNotFound);
    }
}
