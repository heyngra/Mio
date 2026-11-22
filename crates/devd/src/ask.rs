use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const EVENT: usize = 2 * std::mem::size_of::<libc::c_long>() + 8;
const EV_KEY: u16 = 1;
const KEY_Y: u16 = 21;
const KEY_LAST_KEYBOARD: u16 = 0xff;
const LETTERS: [(u16, &str); 3] = [(16, "qwertyuiop"), (30, "asdfghjkl"), (44, "zxcvbnm")];

fn has_key(file: &File, code: u16) -> bool {
    let mut bits = [0u8; 96];
    let request = (2u64 << 30)
        | ((bits.len() as u64) << 16)
        | (u64::from(b'E') << 8)
        | (0x20 + u64::from(EV_KEY));
    let n = unsafe { libc::ioctl(file.as_raw_fd(), request as _, bits.as_mut_ptr()) };
    let at = usize::from(code / 8);
    n > 0 && at < bits.len() && bits[at] & (1 << (code % 8)) != 0
}

fn keyboards(open: &mut HashMap<PathBuf, File>) {
    let Ok(dir) = std::fs::read_dir("/dev/input") else {
        return;
    };
    for entry in dir.flatten() {
        let path = entry.path();
        let is_event = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("event"));
        if !is_event || open.contains_key(&path) {
            continue;
        }
        let Ok(file) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)
        else {
            continue;
        };
        if has_key(&file, KEY_Y) {
            open.insert(path, file);
        }
    }
}

pub fn name(code: u16) -> Option<String> {
    if !(1..=KEY_LAST_KEYBOARD).contains(&code) {
        return None;
    }
    let letter = LETTERS.iter().find_map(|(first, row)| {
        let at = usize::from(code.checked_sub(*first)?);
        row.chars().nth(at)
    });
    Some(letter.map_or_else(|| "other".to_owned(), String::from))
}

pub fn ask(wait: Duration) -> Option<String> {
    let end = Instant::now() + wait;
    let mut open = HashMap::new();
    let mut rescan = Instant::now();
    keyboards(&mut open);
    loop {
        let now = Instant::now();
        if now >= end {
            return None;
        }
        if now >= rescan {
            keyboards(&mut open);
            rescan = now + Duration::from_secs(1);
        }
        let mut fds: Vec<libc::pollfd> = open
            .values()
            .map(|f| libc::pollfd {
                fd: f.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        let left = end
            .saturating_duration_since(now)
            .min(Duration::from_secs(1));
        let ready =
            unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, left.as_millis() as i32) };
        if ready <= 0 {
            continue;
        }
        let mut gone = Vec::new();
        for (path, file) in &mut open {
            let mut buf = [0u8; EVENT * 32];
            match file.read(&mut buf) {
                Ok(0) => gone.push(path.clone()),
                Ok(n) => {
                    for event in buf[..n].as_chunks::<EVENT>().0 {
                        let at = EVENT - 8;
                        let kind = u16::from_ne_bytes([event[at], event[at + 1]]);
                        let code = u16::from_ne_bytes([event[at + 2], event[at + 3]]);
                        let value = i32::from_ne_bytes([
                            event[at + 4],
                            event[at + 5],
                            event[at + 6],
                            event[at + 7],
                        ]);
                        if kind == EV_KEY
                            && value == 1
                            && let Some(name) = name(code)
                        {
                            return Some(name);
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => gone.push(path.clone()),
            }
        }
        for path in gone {
            open.remove(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_keys_are_named_by_letter() {
        assert_eq!(name(KEY_Y).as_deref(), Some("y"));
        assert_eq!(name(32).as_deref(), Some("d"));
        assert_eq!(name(16).as_deref(), Some("q"));
        assert_eq!(name(50).as_deref(), Some("m"));
        assert_eq!(name(1).as_deref(), Some("other"));
        assert_eq!(name(28).as_deref(), Some("other"));
        assert_eq!(name(26).as_deref(), Some("other"));
        assert_eq!(name(0x110), None);
        assert_eq!(name(0), None);
    }
}
