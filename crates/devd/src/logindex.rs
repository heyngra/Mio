use std::collections::VecDeque;
use std::ffi::CString;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const MAX_MARKS: usize = 20_000;
const MAX_READ: u64 = 4 << 20;
const COALESCE: f64 = 0.05;

pub fn monotonic() -> f64 {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as f64 + ts.tv_nsec as f64 / 1e9
}

pub struct LogIndex {
    path: PathBuf,
    marks: Mutex<VecDeque<(f64, u64)>>,
}

fn size_of(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |m| m.len())
}

impl LogIndex {
    pub fn new(path: PathBuf) -> Arc<Self> {
        let index = Arc::new(Self {
            marks: Mutex::new(VecDeque::from([(monotonic(), size_of(&path))])),
            path,
        });
        let watcher = index.clone();
        std::thread::spawn(move || watcher.watch());
        index
    }

    pub fn note(&self) {
        let size = size_of(&self.path);
        let now = monotonic();
        let mut marks = self.marks.lock().unwrap();
        let last = marks.back().copied().unwrap_or((0.0, 0));
        if size < last.1 {
            marks.clear();
            marks.push_back((now, 0));
            marks.push_back((now, size));
            return;
        }
        if size == last.1 {
            return;
        }
        if now - last.0 < COALESCE && marks.len() > 1 {
            marks.back_mut().unwrap().1 = size;
            return;
        }
        marks.push_back((now, size));
        if marks.len() > MAX_MARKS {
            marks.pop_front();
        }
    }

    fn watch(&self) {
        let Some(dir) = self.path.parent() else {
            return;
        };
        let Some(name) = self.path.file_name().map(|n| n.as_bytes().to_vec()) else {
            return;
        };
        let _ = fs::create_dir_all(dir);
        let Ok(cdir) = CString::new(dir.as_os_str().as_bytes()) else {
            return;
        };
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
        if fd < 0 {
            return;
        }
        let mask = libc::IN_MODIFY | libc::IN_CREATE | libc::IN_MOVED_TO | libc::IN_CLOSE_WRITE;
        if unsafe { libc::inotify_add_watch(fd, cdir.as_ptr(), mask) } < 0 {
            unsafe { libc::close(fd) };
            return;
        }
        let mut buf = [0u8; 8192];
        loop {
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            let mut ours = false;
            let mut at = 0usize;
            let head = std::mem::size_of::<libc::inotify_event>();
            while at + head <= n as usize {
                let event: libc::inotify_event =
                    unsafe { std::ptr::read_unaligned(buf[at..].as_ptr().cast()) };
                let start = at + head;
                let end = (start + event.len as usize).min(n as usize);
                let raw = &buf[start..end];
                let file = &raw[..raw.iter().position(|b| *b == 0).unwrap_or(raw.len())];
                ours |= file == name.as_slice();
                at = end;
            }
            if ours {
                self.note();
            }
        }
        unsafe { libc::close(fd) };
    }

    pub fn lines_since(&self, since: f64, max_lines: usize) -> Vec<(f64, String)> {
        self.note();
        let marks: Vec<(f64, u64)> = self.marks.lock().unwrap().iter().copied().collect();
        let start = marks
            .iter()
            .rev()
            .find(|(t, _)| *t < since)
            .map_or(0, |(_, s)| *s);
        let Ok(mut file) = fs::File::open(&self.path) else {
            return Vec::new();
        };
        let end = file.metadata().map_or(0, |m| m.len());
        let from = start.max(end.saturating_sub(MAX_READ));
        if from >= end || file.seek(SeekFrom::Start(from)).is_err() {
            return Vec::new();
        }
        let mut bytes = Vec::new();
        if file.take(end - from).read_to_end(&mut bytes).is_err() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut offset = from;
        let mut skip_partial = from != start;
        for raw in bytes.split_inclusive(|b| *b == b'\n') {
            offset += raw.len() as u64;
            if std::mem::take(&mut skip_partial) {
                continue;
            }
            let text = String::from_utf8_lossy(raw).trim_end().to_owned();
            if text.is_empty() {
                continue;
            }
            let time = marks
                .iter()
                .find(|(_, s)| *s >= offset)
                .map_or_else(monotonic, |(t, _)| *t);
            out.push((time, text));
        }
        let skip = out.len().saturating_sub(max_lines);
        out.drain(..skip);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::Duration;

    #[test]
    fn times_lines_as_they_are_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("player.log");
        fs::write(&path, "old line\n").unwrap();
        let index = LogIndex::new(path.clone());
        std::thread::sleep(Duration::from_millis(100));
        let cut = monotonic();
        std::thread::sleep(Duration::from_millis(100));
        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(f, "new line").unwrap();
        drop(f);
        std::thread::sleep(Duration::from_millis(200));
        let lines = index.lines_since(cut, 100);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].1, "new line");
        assert!(lines[0].0 >= cut);
        let all = index.lines_since(0.0, 100);
        assert_eq!(all.len(), 2);
        assert_eq!(index.lines_since(cut, 100)[0].1, "new line");
    }

    #[test]
    fn starts_over_when_the_log_is_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("player.log");
        fs::write(&path, "a long first line\nanother\n").unwrap();
        let index = LogIndex::new(path.clone());
        std::thread::sleep(Duration::from_millis(100));
        let cut = monotonic();
        fs::write(&path, "fresh\n").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let lines = index.lines_since(cut, 100);
        assert_eq!(
            lines.iter().map(|l| l.1.as_str()).collect::<Vec<_>>(),
            ["fresh"]
        );
    }
}
