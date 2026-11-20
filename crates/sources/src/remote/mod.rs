pub mod dav;
#[cfg(target_os = "linux")]
pub mod fs;
pub mod ftp;
pub mod mount;

use std::io::{self, Read};
use std::time::SystemTime;

use crate::net::{Failure, Protocol, Share};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Meta {
    pub dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

impl Meta {
    pub const DIR: Meta = Meta {
        dir: true,
        size: 0,
        modified: None,
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub meta: Meta,
}

pub trait Remote: Send + Sync {
    fn list(&self, path: &str) -> io::Result<Vec<Item>>;
    fn open(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>>;
}

pub fn connect(share: &Share) -> Result<Box<dyn Remote>, Failure> {
    match share.protocol {
        Protocol::Ftp => Ok(Box::new(ftp::Ftp::connect(share)?)),
        Protocol::Webdav => Ok(Box::new(dav::Dav::connect(share)?)),
        _ => Err(Failure::Unsupported),
    }
}

pub fn join(base: &str, rel: &str) -> String {
    let base = base.trim_end_matches('/');
    let rel = rel.trim_matches('/');
    match (base.is_empty(), rel.is_empty()) {
        (_, true) if base.is_empty() => "/".into(),
        (_, true) => base.into(),
        _ => format!("{base}/{rel}"),
    }
}

pub fn usable(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0'])
}

pub fn civil(
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
) -> Option<SystemTime> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + i64::from(hour * 3600 + minute * 60 + second.min(60));
    u64::try_from(secs)
        .ok()
        .map(|s| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_join_without_double_slashes() {
        assert_eq!(join("/srv/anime/", "TV/a.mkv"), "/srv/anime/TV/a.mkv");
        assert_eq!(join("", ""), "/");
        assert_eq!(join("/", "x"), "/x");
        assert_eq!(join("/srv", ""), "/srv");
    }

    #[test]
    fn dot_entries_and_slashes_are_skipped() {
        assert!(usable("Frieren"));
        assert!(!usable("."));
        assert!(!usable(".."));
        assert!(!usable("a/b"));
    }

    #[test]
    fn civil_dates_turn_into_unix_time() {
        let t = civil(2024, 3, 1, 12, 30, 5).unwrap();
        let secs = t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(secs, 1_709_296_205);
        assert!(civil(2024, 13, 1, 0, 0, 0).is_none());
    }
}
