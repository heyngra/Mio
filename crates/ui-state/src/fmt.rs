use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use mio_core::parse::{Kind, ParsedName, parse_filename};

pub const SAVE_EVERY: Duration = Duration::from_secs(10);

static CLOCK_24H: AtomicBool = AtomicBool::new(true);

pub fn set_clock_24h(on: bool) {
    CLOCK_24H.store(on, Ordering::Relaxed);
}

pub fn clock_24h() -> bool {
    CLOCK_24H.load(Ordering::Relaxed)
}

pub fn clock(hour: u32, minute: u32) -> String {
    clock_in(hour, minute, clock_24h())
}

pub fn clock_in(hour: u32, minute: u32, h24: bool) -> String {
    if h24 {
        return format!("{hour:02}:{minute:02}");
    }
    let half = if hour < 12 { "AM" } else { "PM" };
    let h = match hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{h}:{minute:02} {half}")
}

pub fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

pub fn dots<S: AsRef<str>>(parts: impl IntoIterator<Item = S>) -> String {
    parts
        .into_iter()
        .filter(|part| !part.as_ref().is_empty())
        .map(|part| part.as_ref().to_owned())
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn time(seconds: f64) -> String {
    let s = if seconds.is_finite() {
        seconds.max(0.0) as u64
    } else {
        0
    };
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn signed_time(seconds: f64) -> String {
    let sign = if seconds < 0.0 { "-" } else { "+" };
    format!("{sign}{}", time(seconds.abs()))
}

pub fn left(seconds: f64) -> String {
    let secs = if seconds.is_finite() {
        seconds.max(0.0) as u64
    } else {
        0
    };
    let mins = ((secs + 30) / 60).max(1);
    match (mins / 60, mins % 60) {
        (0, m) => format!("{m} min left"),
        (h, 0) => format!("{h} h left"),
        (h, m) => format!("{h} h {m} min left"),
    }
}

pub fn episode_label(parsed: &ParsedName) -> Option<String> {
    let number = parsed.episode.as_ref();
    match (&parsed.kind, number) {
        (Kind::Special(label), Some(e)) => Some(format!("{label} {}", e.number)),
        (Kind::Special(label), None) => Some(label.clone()),
        (Kind::Episode, Some(e)) => Some(match (parsed.season, e.last) {
            (Some(s), Some(last)) => format!("S{s} E{}-{last}", e.number),
            (Some(s), None) => format!("S{s} E{}", e.number),
            (None, Some(last)) => format!("E{}-{last}", e.number),
            (None, None) => format!("E{}", e.number),
        }),
        (Kind::Episode, None) => None,
    }
}

pub fn spelled_label(label: &str) -> String {
    match label
        .strip_prefix('E')
        .filter(|n| n.starts_with(|c: char| c.is_ascii_digit()))
    {
        Some(number) => format!("Episode {number}"),
        None => label.to_string(),
    }
}

pub fn display_title(path: &Path) -> String {
    let name = file_name(path);
    let parsed = parse_filename(&name);
    let title = if parsed.title.is_empty() {
        name
    } else {
        parsed.title.clone()
    };
    match episode_label(&parsed) {
        Some(label) => format!("{title} - {label}"),
        None => title,
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

pub fn save_due(since_last_save: Duration, paused: bool, forced: bool) -> bool {
    forced || (!paused && since_last_save >= SAVE_EVERY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_clocks() {
        assert_eq!(clock_in(9, 5, true), "09:05");
        assert_eq!(clock_in(0, 30, false), "12:30 AM");
        assert_eq!(clock_in(12, 0, false), "12:00 PM");
        assert_eq!(clock_in(21, 42, false), "9:42 PM");
    }

    #[test]
    fn formats_times() {
        assert_eq!(time(0.0), "0:00");
        assert_eq!(time(65.9), "1:05");
        assert_eq!(time(3725.0), "1:02:05");
        assert_eq!(time(f64::NAN), "0:00");
        assert_eq!(time(-4.0), "0:00");
        assert_eq!(signed_time(-12.0), "-0:12");
        assert_eq!(signed_time(83.0), "+1:23");
        assert_eq!(left(0.0), "1 min left");
        assert_eq!(left(29.0), "1 min left");
        assert_eq!(left(720.0), "12 min left");
        assert_eq!(left(3900.0), "1 h 5 min left");
        assert_eq!(left(3600.0), "1 h left");
        assert_eq!(left(3599.0), "1 h left");
    }

    #[test]
    fn labels_episodes() {
        let p = parse_filename("[SubsPlease] Sousou no Frieren - 05 (1080p) [ABCD1234].mkv");
        assert_eq!(episode_label(&p).as_deref(), Some("E5"));
        let p = parse_filename("Title - S02E05 - Name.mkv");
        assert_eq!(episode_label(&p).as_deref(), Some("S2 E5"));
        let p = parse_filename("Some Movie.mkv");
        assert_eq!(episode_label(&p), None);
    }

    #[test]
    fn display_title_combines_title_and_episode() {
        let t = display_title(Path::new(
            "D:/Anime/[SubsPlease] Sousou no Frieren - 05 (1080p).mkv",
        ));
        assert_eq!(t, "Sousou no Frieren - E5");
        assert_eq!(display_title(Path::new("clip.mp4")), "clip");
    }

    #[test]
    fn save_policy() {
        assert!(!save_due(Duration::from_secs(3), false, false));
        assert!(save_due(Duration::from_secs(10), false, false));
        assert!(!save_due(Duration::from_secs(60), true, false));
        assert!(save_due(Duration::ZERO, true, true));
    }
}
