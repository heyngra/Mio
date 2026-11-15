use std::time::Instant;

use mio_update::feed::{Release, first_lines};
use serde_json::json;

pub const STAGE_SETTING: &str = "update_stage";
pub const PREVIOUS_SETTING: &str = "update_previous";
pub const NOTE_LINES: usize = 3;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Phase {
    #[default]
    Unchecked,
    Checking,
    UpToDate,
    Found,
    Downloading,
    Paused,
    Ready,
    Failed(String),
}

impl Phase {
    pub fn busy(&self) -> bool {
        matches!(self, Phase::Checking | Phase::Downloading)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stage {
    pub release: Release,
    pub manifest: Option<mio_update::Manifest>,
    pub done: u64,
    pub total: u64,
    pub ready: bool,
}

impl Stage {
    pub fn to_setting(&self) -> String {
        let r = &self.release;
        json!({
            "version": r.version,
            "notes": r.notes,
            "published": r.published,
            "base": r.base,
            "size": r.size,
            "done": self.done,
            "total": self.total,
            "ready": self.ready,
            "manifest": self.manifest,
        })
        .to_string()
    }

    pub fn from_setting(text: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        let s = |k: &str| v[k].as_str().map(str::to_owned);
        Some(Self {
            release: Release {
                version: s("version")?,
                notes: s("notes").unwrap_or_default(),
                published: s("published").unwrap_or_default(),
                base: s("base")?,
                size: v["size"].as_u64().unwrap_or_default(),
            },
            manifest: serde_json::from_value(v["manifest"].clone()).ok(),
            done: v["done"].as_u64().unwrap_or_default(),
            total: v["total"].as_u64().unwrap_or_default(),
            ready: v["ready"].as_bool().unwrap_or_default(),
        })
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Rate {
    last: Option<(Instant, u64)>,
    bytes_per_second: f64,
}

impl Rate {
    pub fn sample(&mut self, now: Instant, done: u64) {
        if let Some((at, before)) = self.last {
            let secs = now.duration_since(at).as_secs_f64();
            if secs < 0.2 {
                return;
            }
            let now_rate = done.saturating_sub(before) as f64 / secs;
            self.bytes_per_second = if self.bytes_per_second == 0.0 {
                now_rate
            } else {
                0.7 * self.bytes_per_second + 0.3 * now_rate
            };
        }
        self.last = Some((now, done));
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn bytes_per_second(&self) -> f64 {
        self.bytes_per_second
    }
}

fn mb(bytes: u64) -> u64 {
    (bytes + (1 << 19)) >> 20
}

pub fn size_text(bytes: u64) -> String {
    format!("{} MB", mb(bytes).max(1))
}

fn seconds_left(seconds: f64) -> String {
    if seconds < 60.0 {
        format!("{} s left", seconds.ceil().max(1.0) as u64)
    } else {
        crate::fmt::left(seconds)
    }
}

pub fn progress_text(done: u64, total: u64, bytes_per_second: f64) -> String {
    let amount = format!("{} of {}", mb(done), size_text(total));
    if bytes_per_second < 1.0 {
        return amount;
    }
    let left = total.saturating_sub(done) as f64 / bytes_per_second;
    crate::fmt::dots([
        amount,
        mio_util::fmt::human_rate(bytes_per_second as u64),
        seconds_left(left),
    ])
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub fn date_text(iso: &str) -> String {
    let mut parts = iso.splitn(3, '-').map(|p| p.parse::<usize>().ok());
    match (parts.next(), parts.next(), parts.next()) {
        (Some(Some(y)), Some(Some(m)), Some(Some(d))) if (1..=12).contains(&m) => {
            format!("{d} {} {y}", MONTHS[m - 1])
        }
        _ => String::new(),
    }
}

pub fn released_text(iso: &str) -> String {
    let date = date_text(iso);
    if date.is_empty() {
        date
    } else {
        format!("released {date}")
    }
}

pub fn previous_setting(version: &str, unix: i64) -> String {
    let day = crate::calendar::day_of(unix, crate::calendar::local_offset());
    let (y, m, d) = crate::calendar::civil(day);
    format!("{version}|{y}-{m:02}-{d:02}")
}

pub fn previous_text(setting: &str) -> String {
    let (version, date) = setting.split_once('|').unwrap_or((setting, ""));
    let date = date_text(date);
    crate::fmt::dots([
        version.to_owned(),
        if date.is_empty() {
            date
        } else {
            format!("installed {date}")
        },
    ])
}

pub fn previous_label(version: &str, setting: Option<&str>) -> String {
    match setting {
        Some(s) if version.is_empty() || s.split('|').next() == Some(version) => previous_text(s),
        _ => version.to_owned(),
    }
}

pub fn checked_text(seconds_ago: Option<u64>) -> String {
    match seconds_ago {
        None => String::new(),
        Some(0..=59) => "Checked just now".into(),
        Some(s @ 60..=3599) => {
            let m = s / 60;
            format!("Checked {m} minute{} ago", if m == 1 { "" } else { "s" })
        }
        Some(s @ 3600..=86_399) => {
            let h = s / 3600;
            format!("Checked {h} hour{} ago", if h == 1 { "" } else { "s" })
        }
        Some(s) => {
            let d = s / 86_400;
            format!("Checked {d} day{} ago", if d == 1 { "" } else { "s" })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CardLook {
    #[default]
    Info,
    Ok,
    New,
    Danger,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Bar {
    #[default]
    None,
    Progress,
    Done,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Card {
    pub look: CardLook,
    pub icon: &'static str,
    pub eyebrow: String,
    pub title: String,
    pub sub: String,
    pub bar: Bar,
    pub fraction: f32,
    pub status: String,
    pub bullets: Vec<String>,
    pub main: &'static str,
    pub main_icon: &'static str,
    pub main_primary: bool,
    pub later: bool,
    pub notes: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Main,
    Later,
    Notes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAction {
    Button(Button),
    Check,
    RollBack,
    ConfirmRollBack,
    Feed,
    Restart,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct UpdatesView {
    pub card: Card,
    pub running: String,
    pub checked: String,
    pub checking: bool,
    pub previous: Option<String>,
    pub feed: String,
    pub updatable: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shape {
    pub buttons: Vec<Button>,
    pub updatable: bool,
    pub previous: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Header {
    pub card: Card,
    pub later: Option<usize>,
    pub main: Option<usize>,
    pub notes: Option<usize>,
}

pub struct CardInput<'a> {
    pub phase: &'a Phase,
    pub release: Option<&'a Release>,
    pub running: &'a str,
    pub done: u64,
    pub total: u64,
    pub bytes_per_second: f64,
    pub auto_download: bool,
    pub tonight: bool,
    pub updatable: bool,
}

pub fn card(input: &CardInput) -> Card {
    if !input.updatable {
        return Card {
            icon: "info",
            title: "This stick updates only by reflashing".into(),
            sub: input.running.to_owned(),
            ..Card::default()
        };
    }
    let new = |release: &Release| Card {
        look: CardLook::New,
        icon: "download",
        eyebrow: "New version".into(),
        title: format!("Mio {}", release.version),
        sub: crate::fmt::dots([size_text(release.size), released_text(&release.published)]),
        bullets: first_lines(&release.notes, NOTE_LINES),
        notes: !release.notes.trim().is_empty(),
        ..Card::default()
    };
    let fraction = (input.done as f64 / input.total.max(1) as f64) as f32;
    match (input.phase, input.release) {
        (Phase::Found, Some(r)) => Card {
            main: if input.auto_download { "" } else { "Download" },
            main_icon: "download",
            main_primary: true,
            ..new(r)
        },
        (Phase::Downloading, Some(r)) => Card {
            bar: Bar::Progress,
            fraction,
            status: progress_text(input.done, input.total, input.bytes_per_second),
            main: "Pause",
            main_icon: "pause",
            ..new(r)
        },
        (Phase::Paused, Some(r)) => Card {
            bar: Bar::Progress,
            fraction,
            status: crate::fmt::dots([
                progress_text(input.done, input.total, 0.0),
                "Paused".into(),
            ]),
            main: "Resume",
            main_icon: "play",
            ..new(r)
        },
        (Phase::Ready, Some(r)) => Card {
            bar: Bar::Done,
            fraction: 1.0,
            status: if input.tonight {
                "Downloaded and checked · installs tonight".into()
            } else {
                "Downloaded and checked".into()
            },
            main: "Restart to update",
            main_icon: "rotate-cw",
            main_primary: true,
            later: !input.tonight,
            ..new(r)
        },
        (Phase::Failed(reason), release) => Card {
            look: CardLook::Danger,
            icon: "triangle-alert",
            status: reason.clone(),
            main: "Try again",
            main_icon: "refresh-cw",
            ..release.map_or_else(
                || Card {
                    title: "Cannot check for updates".into(),
                    ..Card::default()
                },
                new,
            )
        },
        (Phase::Checking | Phase::Unchecked, None) => Card {
            icon: if *input.phase == Phase::Checking {
                "loader-circle"
            } else {
                "refresh-cw"
            },
            title: if *input.phase == Phase::Checking {
                "Checking for updates"
            } else {
                "Not checked yet"
            }
            .into(),
            sub: input.running.to_owned(),
            ..Card::default()
        },
        (_, release) => Card {
            look: CardLook::Ok,
            icon: "circle-check",
            title: "Mio is up to date".into(),
            sub: crate::fmt::dots([
                input.running.to_owned(),
                release
                    .filter(|r| r.version == input.running)
                    .map_or_else(String::new, |r| released_text(&r.published)),
            ]),
            main: if release.is_some_and(|r| !r.notes.trim().is_empty()) {
                "What's new"
            } else {
                ""
            },
            ..Card::default()
        },
    }
}

impl Card {
    pub fn buttons(&self) -> Vec<Button> {
        let mut out = Vec::new();
        if self.later {
            out.push(Button::Later);
        }
        if !self.main.is_empty() {
            out.push(Button::Main);
        }
        if self.notes {
            out.push(Button::Notes);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release() -> Release {
        Release {
            version: "0.5.0".into(),
            notes: "- Speed menu\n- SFTP shares\n- Gamepad\n- More".into(),
            published: "2026-11-12".into(),
            base: "http://x/dl".into(),
            size: 412 << 20,
        }
    }

    fn input<'a>(phase: &'a Phase, release: Option<&'a Release>) -> CardInput<'a> {
        CardInput {
            phase,
            release,
            running: "0.4.2",
            done: 169 << 20,
            total: 412 << 20,
            bytes_per_second: 6_100_000.0,
            auto_download: true,
            tonight: false,
            updatable: true,
        }
    }

    #[test]
    fn a_download_shows_amount_speed_and_time_left() {
        assert_eq!(
            progress_text(169 << 20, 412 << 20, 6_100_000.0),
            "169 of 412 MB · 6.1 MB/s · 42 s left"
        );
        assert_eq!(progress_text(0, 412 << 20, 0.0), "0 of 412 MB");
        assert!(progress_text(0, 4120 << 20, 1_000_000.0).ends_with("1 h 12 min left"));
    }

    #[test]
    fn dates_and_check_ages_read_naturally() {
        assert_eq!(released_text("2026-11-12"), "released 12 Nov 2026");
        assert_eq!(released_text(""), "");
        assert_eq!(checked_text(Some(10)), "Checked just now");
        assert_eq!(checked_text(Some(300)), "Checked 5 minutes ago");
        assert_eq!(checked_text(Some(3600)), "Checked 1 hour ago");
        assert_eq!(checked_text(None), "");
        assert_eq!(
            previous_text("0.4.1|2026-11-02"),
            "0.4.1 · installed 2 Nov 2026"
        );
        assert!(previous_setting("0.4.1", 1_794_000_000).starts_with("0.4.1|2026-"));
        assert_eq!(
            previous_label("0.4.1", Some("0.4.1|2026-11-02")),
            "0.4.1 · installed 2 Nov 2026"
        );
        assert_eq!(
            previous_label("", Some("0.4.1|2026-11-02")),
            "0.4.1 · installed 2 Nov 2026"
        );
        assert_eq!(previous_label("0.5.0", Some("0.4.1|2026-11-02")), "0.5.0");
        assert_eq!(previous_label("0.4.1", None), "0.4.1");
    }

    #[test]
    fn the_card_follows_the_download() {
        let r = release();
        let found = card(&input(&Phase::Found, Some(&r)));
        assert_eq!(found.title, "Mio 0.5.0");
        assert_eq!(found.sub, "412 MB · released 12 Nov 2026");
        assert_eq!(found.bullets, ["Speed menu", "SFTP shares", "Gamepad"]);
        assert_eq!(found.main, "", "it downloads on its own");
        let manual = card(&CardInput {
            auto_download: false,
            ..input(&Phase::Found, Some(&r))
        });
        assert_eq!(manual.buttons(), [Button::Main, Button::Notes]);

        let down = card(&input(&Phase::Downloading, Some(&r)));
        assert_eq!(down.main, "Pause");
        assert!(down.status.starts_with("169 of 412 MB · 6.1 MB/s"));
        assert_eq!(card(&input(&Phase::Paused, Some(&r))).main, "Resume");

        let ready = card(&input(&Phase::Ready, Some(&r)));
        assert_eq!(ready.status, "Downloaded and checked");
        assert_eq!(
            ready.buttons(),
            [Button::Later, Button::Main, Button::Notes]
        );
        let tonight = card(&CardInput {
            tonight: true,
            ..input(&Phase::Ready, Some(&r))
        });
        assert!(!tonight.later);
    }

    #[test]
    fn up_to_date_failed_and_single_slot_cards() {
        let mut r = release();
        r.version = "0.4.2".into();
        let current = card(&input(&Phase::UpToDate, Some(&r)));
        assert_eq!(current.title, "Mio is up to date");
        assert_eq!(current.sub, "0.4.2 · released 12 Nov 2026");
        assert_eq!(current.main, "What's new");
        let failed = card(&input(&Phase::Failed("No connection".into()), None));
        assert_eq!(failed.title, "Cannot check for updates");
        assert_eq!(failed.main, "Try again");
        let single = card(&CardInput {
            updatable: false,
            ..input(&Phase::Found, Some(&r))
        });
        assert!(single.buttons().is_empty());
    }

    #[test]
    fn a_stage_survives_a_restart_through_the_store() {
        let manifest: mio_update::Manifest = serde_json::from_str(
            r#"{"version":"0.5.0","kernel":"0123456789abcdef","root":{"size":9,"sha256":"aa"},"vmlinuz":{"size":1,"sha256":"bb"},"initrd":{"size":2,"sha256":"cc"}}"#,
        )
        .unwrap();
        let stage = Stage {
            release: release(),
            manifest: Some(manifest),
            done: 40 << 20,
            total: 400 << 20,
            ready: false,
        };
        assert_eq!(Stage::from_setting(&stage.to_setting()), Some(stage));
        assert_eq!(Stage::from_setting("{}"), None);
    }
}
