use std::time::{Duration, Instant};

use mio_update::feed::{Channel, Release, is_dev, is_newer, release_summary};
use serde_json::json;

pub const STAGE_SETTING: &str = "update_stage";
pub const PREVIOUS_SETTING: &str = "update_previous";
pub use mio_update::feed::NOTE_LINES;
pub const CHECK_LIMIT: Duration = Duration::from_secs(45);
pub const NO_ANSWER: &str = "The update server did not answer";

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
    fn phase(&self) -> Phase {
        if self.ready {
            Phase::Ready
        } else {
            Phase::Paused
        }
    }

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Boot {
    #[default]
    Unknown,
    Trial,
    Settled,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Updater {
    pub phase: Phase,
    pub release: Option<Release>,
    pub stage: Option<Stage>,
    pub running: String,
    pub boot: Boot,
    check: Option<(u64, Instant)>,
    checks: u64,
}

impl Updater {
    pub fn restore(running: String, stage: Option<Stage>) -> Self {
        let mut up = Self {
            running,
            ..Self::default()
        };
        if let Some(stage) = stage {
            up.phase = stage.phase();
            up.release = Some(stage.release.clone());
            up.stage = Some(stage);
        }
        up.reconcile();
        up
    }

    pub fn offered(&self) -> bool {
        self.release
            .as_ref()
            .is_some_and(|r| is_newer(&r.version, &self.running))
    }

    pub fn may_download(&self) -> bool {
        self.boot == Boot::Settled && self.offered() && !self.phase.busy()
    }

    pub fn writing_over_previous(&self) -> bool {
        self.phase == Phase::Downloading || (self.stage.is_some() && self.offered())
    }

    pub fn is_dev(&self) -> bool {
        is_dev(&self.running)
    }

    pub fn checks_on_its_own(&self, auto: bool) -> bool {
        auto && !self.is_dev()
    }

    fn downloads_on_its_own(&self, auto: bool) -> bool {
        auto && !self.is_dev()
            && self.may_download()
            && matches!(self.phase, Phase::Found | Phase::Paused)
    }

    pub fn begin_check(&mut self, now: Instant) -> Option<u64> {
        if self.phase == Phase::Downloading
            || self
                .check
                .is_some_and(|(_, since)| now.duration_since(since) < CHECK_LIMIT)
        {
            return None;
        }
        self.checks += 1;
        self.check = Some((self.checks, now));
        if self.release.is_none() || matches!(self.phase, Phase::UpToDate | Phase::Failed(_)) {
            self.phase = Phase::Checking;
        }
        Some(self.checks)
    }

    pub fn awaits(&self, id: u64) -> bool {
        self.check.is_some_and(|(current, _)| current == id)
    }

    pub fn check_overdue(&mut self, id: u64) -> bool {
        if !self.awaits(id) {
            return false;
        }
        self.check = None;
        if self.phase == Phase::Checking {
            self.phase = Phase::Failed(NO_ANSWER.into());
        }
        true
    }

    pub fn forget_release(&mut self) {
        self.release = None;
        self.check = None;
        self.phase = Phase::Unchecked;
        self.reconcile();
    }

    pub fn switch_channel(&mut self, channel: Channel) {
        self.check = None;
        if self
            .stage
            .as_ref()
            .is_some_and(|s| !channel.takes(&s.release.version))
        {
            self.stage = None;
        }
        match &self.stage {
            Some(stage) => {
                self.release = Some(stage.release.clone());
                self.phase = stage.phase();
            }
            None => {
                self.release = None;
                self.phase = Phase::Unchecked;
            }
        }
        self.reconcile();
    }

    pub fn checked(&mut self, result: Result<Release, String>, auto: bool) -> bool {
        self.check = None;
        let release = match result {
            Ok(release) => release,
            Err(e) => {
                if self.phase == Phase::Checking {
                    self.phase = Phase::Failed(e);
                }
                return false;
            }
        };
        match &self.stage {
            Some(stage) if stage.release.version == release.version => {
                if self.phase == Phase::Checking {
                    self.phase = stage.phase();
                }
            }
            _ => {
                self.stage = None;
                self.phase = Phase::Found;
            }
        }
        self.release = Some(release);
        self.reconcile();
        self.downloads_on_its_own(auto)
    }

    pub fn set_running(&mut self, running: Option<String>) {
        if let Some(running) = running
            && running != self.running
        {
            self.running = running;
            if matches!(self.phase, Phase::Failed(_)) && self.release.is_some() && !self.offered() {
                self.phase = Phase::UpToDate;
            }
        }
        self.reconcile();
    }

    pub fn set_boot(&mut self, boot: Boot, auto: bool) -> bool {
        self.boot = boot;
        self.reconcile();
        self.downloads_on_its_own(auto)
    }

    pub fn reconcile(&mut self) {
        if self.offered() {
            return;
        }
        self.stage = None;
        if self.release.is_some() && !self.phase.busy() && !matches!(self.phase, Phase::Failed(_)) {
            self.phase = Phase::UpToDate;
        }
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
    pub title: String,
    pub sub: String,
    pub bar: Bar,
    pub fraction: f32,
    pub status: String,
    pub headline: String,
    pub intro: String,
    pub bullets: Vec<String>,
    pub bullet_markdown: Vec<String>,
    pub main: &'static str,
    pub main_icon: &'static str,
    pub main_primary: bool,
    pub notes: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Main,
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
pub struct Header {
    pub card: Card,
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
    let new = |release: &Release| {
        let summary = release_summary(&release.notes, NOTE_LINES);
        let lines = summary.bullets;
        Card {
            look: CardLook::New,
            icon: "download",
            title: format!("Mio {}", release.version),
            sub: crate::fmt::dots([size_text(release.size), released_text(&release.published)]),
            headline: summary.headline,
            intro: summary.intro,
            bullets: lines.iter().map(|l| l.plain.clone()).collect(),
            bullet_markdown: lines.into_iter().map(|l| l.inline_markdown).collect(),
            notes: !release.notes.trim().is_empty(),
            ..Card::default()
        }
    };
    let fraction = (input.done as f64 / input.total.max(1) as f64) as f32;
    match (input.phase, input.release) {
        (Phase::Found, Some(r)) => Card {
            main: if input.auto_download && !is_dev(input.running) {
                ""
            } else {
                "Download"
            },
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
            status: "Ready".into(),
            main: "Restart to update",
            main_icon: "rotate-cw",
            main_primary: true,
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
    use mio_update::feed::DEV_VERSION;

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
            updatable: true,
        }
    }

    #[test]
    fn a_download_shows_amount_speed_and_time_left() {
        assert_eq!(
            progress_text(169 << 20, 412 << 20, 6_100_000.0),
            "169 of 412 MB, 6.1 MB/s, 42 s left"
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
            "0.4.1, installed 2 Nov 2026"
        );
        assert!(previous_setting("0.4.1", 1_794_000_000).starts_with("0.4.1|2026-"));
        assert_eq!(
            previous_label("0.4.1", Some("0.4.1|2026-11-02")),
            "0.4.1, installed 2 Nov 2026"
        );
        assert_eq!(
            previous_label("", Some("0.4.1|2026-11-02")),
            "0.4.1, installed 2 Nov 2026"
        );
        assert_eq!(previous_label("0.5.0", Some("0.4.1|2026-11-02")), "0.5.0");
        assert_eq!(previous_label("0.4.1", None), "0.4.1");
    }

    #[test]
    fn headline_keeps_the_version_and_three_bullets() {
        let mut r = release();
        r.notes
            .insert_str(0, "# Movie night\nGrab some popcorn.\n\n");
        let ready = card(&input(&Phase::Ready, Some(&r)));
        assert_eq!(ready.title, "Mio 0.5.0");
        assert_eq!(ready.headline, "Movie night");
        assert_eq!(ready.intro, "Grab some popcorn.");
        assert_eq!(ready.bullets, ["Speed menu", "SFTP shares", "Gamepad"]);
    }

    #[test]
    fn the_card_follows_the_download() {
        let r = release();
        let found = card(&input(&Phase::Found, Some(&r)));
        assert_eq!(found.title, "Mio 0.5.0");
        assert!(found.headline.is_empty());
        assert_eq!(found.sub, "412 MB, released 12 Nov 2026");
        assert_eq!(found.bullets, ["Speed menu", "SFTP shares", "Gamepad"]);
        assert_eq!(found.main, "", "it downloads on its own");
        let manual = card(&CardInput {
            auto_download: false,
            ..input(&Phase::Found, Some(&r))
        });
        assert_eq!(manual.buttons(), [Button::Main, Button::Notes]);

        let down = card(&input(&Phase::Downloading, Some(&r)));
        assert_eq!(down.main, "Pause");
        assert!(down.status.starts_with("169 of 412 MB, 6.1 MB/s"));
        assert_eq!(card(&input(&Phase::Paused, Some(&r))).main, "Resume");

        let ready = card(&input(&Phase::Ready, Some(&r)));
        assert_eq!(ready.status, "Ready");
        assert_eq!(ready.buttons(), [Button::Main, Button::Notes]);
    }

    #[test]
    fn up_to_date_failed_and_single_slot_cards() {
        let mut r = release();
        r.version = "0.4.2".into();
        let current = card(&input(&Phase::UpToDate, Some(&r)));
        assert_eq!(current.title, "Mio is up to date");
        assert_eq!(current.sub, "0.4.2, released 12 Nov 2026");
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

    fn release_of(version: &str) -> Release {
        Release {
            version: version.into(),
            ..release()
        }
    }

    fn stage_of(version: &str, ready: bool) -> Stage {
        Stage {
            release: release_of(version),
            manifest: None,
            done: 40 << 20,
            total: 400 << 20,
            ready,
        }
    }

    #[test]
    fn a_stage_left_for_the_version_now_running_is_dropped() {
        let mut up = Updater::restore(DEV_VERSION.into(), Some(stage_of("0.0.3", true)));
        assert_eq!(up.phase, Phase::Ready);
        up.set_running(Some("0.0.3".into()));
        assert_eq!(up.stage, None);
        assert_eq!(up.phase, Phase::UpToDate);
        assert!(!up.offered());

        let up = Updater::restore("0.0.3".into(), Some(stage_of("0.0.3", false)));
        assert_eq!(up.stage, None);
        assert!(!up.offered());
        let up = Updater::restore("0.0.2".into(), Some(stage_of("0.0.3", false)));
        assert_eq!(up.phase, Phase::Paused);
    }

    #[test]
    fn nothing_downloads_before_the_boot_is_known_or_while_on_trial() {
        let mut up = Updater::restore(DEV_VERSION.into(), None);
        assert!(
            !up.checked(Ok(release_of("0.0.3")), true),
            "boot not known yet"
        );
        assert!(!up.set_boot(Boot::Trial, true));
        assert!(!up.may_download());
        up.set_running(Some("0.0.3".into()));
        assert_eq!(up.phase, Phase::UpToDate);
        assert!(
            !up.set_boot(Boot::Settled, true),
            "the trial version is running"
        );

        let mut up = Updater::restore("0.0.2".into(), None);
        up.set_boot(Boot::Trial, true);
        assert!(!up.checked(Ok(release_of("0.0.4")), true));
        assert_eq!(up.phase, Phase::Found);
        assert!(up.set_boot(Boot::Settled, true), "downloads once kept");
        assert!(
            !up.set_boot(Boot::Settled, false),
            "unless downloads are manual"
        );
    }

    #[test]
    fn a_release_equal_to_or_older_than_the_running_one_is_never_offered() {
        let mut up = Updater::restore("0.0.3".into(), None);
        up.set_boot(Boot::Settled, true);
        assert!(!up.checked(Ok(release_of("0.0.3")), true));
        assert_eq!(up.phase, Phase::UpToDate);
        assert!(!up.checked(Ok(release_of("0.0.2")), true));
        assert_eq!(up.phase, Phase::UpToDate);
        assert!(!up.may_download());

        let mut up = Updater::restore(DEV_VERSION.into(), None);
        up.set_boot(Boot::Settled, false);
        up.checked(Ok(release_of("0.0.3")), false);
        up.phase = Phase::Failed("This update is still on trial; try again in a minute".into());
        up.set_running(Some("0.0.3".into()));
        assert_eq!(up.phase, Phase::UpToDate);
    }

    #[test]
    fn the_previous_system_hides_only_while_a_newer_download_writes_over_it() {
        let mut up = Updater::restore(DEV_VERSION.into(), Some(stage_of("0.0.3", false)));
        assert!(up.writing_over_previous());
        up.phase = Phase::Failed("This update is still on trial; try again in a minute".into());
        up.set_running(Some("0.0.3".into()));
        assert!(!up.writing_over_previous());

        let mut up = Updater::restore("0.0.3".into(), None);
        up.set_boot(Boot::Settled, false);
        up.checked(Ok(release_of("0.0.4")), false);
        assert!(!up.writing_over_previous(), "found but not started");
        up.phase = Phase::Downloading;
        assert!(up.writing_over_previous());
    }

    #[test]
    fn a_stuck_check_fails_in_bounded_time_and_never_blocks_the_next_one() {
        let start = Instant::now();
        let mut up = Updater::restore("0.0.3".into(), None);
        let first = up.begin_check(start).unwrap();
        assert_eq!(up.phase, Phase::Checking);
        assert_eq!(up.begin_check(start + Duration::from_secs(5)), None);
        assert!(up.check_overdue(first));
        assert_eq!(up.phase, Phase::Failed(NO_ANSWER.into()));
        assert!(!up.check_overdue(first));

        let second = up.begin_check(start + CHECK_LIMIT).unwrap();
        assert!(
            !up.awaits(first),
            "a late answer to the stuck check is ignored"
        );
        assert!(up.awaits(second));
        up.checked(Ok(release_of("0.0.3")), true);
        assert_eq!(up.phase, Phase::UpToDate);
        assert!(!up.check_overdue(second));

        let hung = up.begin_check(start + CHECK_LIMIT * 2).unwrap();
        let next = up.begin_check(start + CHECK_LIMIT * 3).unwrap();
        assert!(next > hung && !up.awaits(hung));
    }

    #[test]
    fn a_first_failed_check_stays_failed_when_the_running_version_changes() {
        let mut up = Updater::restore("0.0.3".into(), None);
        up.begin_check(Instant::now());
        up.checked(Err("Offline".into()), true);
        up.set_running(Some("0.0.4-dev".into()));
        assert_eq!(up.phase, Phase::Failed("Offline".into()));
    }

    #[test]
    fn a_failed_check_after_an_up_to_date_one_stays_failed_when_the_slots_are_read() {
        let mut up = Updater::restore("0.0.3".into(), None);
        up.set_boot(Boot::Settled, true);
        up.checked(Ok(release_of("0.0.3")), true);
        assert_eq!(up.phase, Phase::UpToDate);
        up.begin_check(Instant::now());
        up.checked(Err("The release has no manifest.sig".into()), true);
        up.set_running(Some("0.0.3".into()));
        up.set_boot(Boot::Settled, true);
        assert_eq!(
            up.phase,
            Phase::Failed("The release has no manifest.sig".into())
        );
    }

    #[test]
    fn a_check_after_a_failed_download_resumes_the_stage() {
        let mut up = Updater::restore("0.0.2".into(), Some(stage_of("0.0.3", false)));
        up.set_boot(Boot::Settled, false);
        up.phase = Phase::Failed("No connection".into());
        up.begin_check(Instant::now());
        assert_eq!(up.phase, Phase::Checking);
        assert!(up.checked(Ok(release_of("0.0.3")), true));
        assert_eq!(up.phase, Phase::Paused);
        assert!(up.stage.is_some());
        up.phase = Phase::Checking;
        assert!(!up.checked(Err("No connection".into()), true));
        assert_eq!(up.phase, Phase::Failed("No connection".into()));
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

    #[test]
    fn switching_channel_keeps_only_a_download_the_new_channel_takes() {
        let mut up = Updater::restore("0.4.2".into(), Some(stage_of("0.5.0-beta.1", true)));
        let stale = up.begin_check(Instant::now()).unwrap();
        up.switch_channel(Channel::Beta);
        assert_eq!(up.phase, Phase::Ready, "the beta stays ready on Beta");
        assert!(!up.awaits(stale), "the old channel's answer is ignored");
        up.switch_channel(Channel::Stable);
        assert_eq!((up.stage.as_ref(), up.release.as_ref()), (None, None));
        assert_eq!(up.phase, Phase::Unchecked);

        let mut up = Updater::restore("0.4.2".into(), Some(stage_of("0.5.0", false)));
        up.switch_channel(Channel::Candidate);
        assert_eq!(
            up.phase,
            Phase::Paused,
            "a stable download resumes on any channel"
        );
        up.set_boot(Boot::Settled, false);
        up.begin_check(Instant::now());
        assert!(up.checked(Ok(release_of("0.5.0")), true));
    }

    #[test]
    fn a_newer_installed_beta_shows_only_its_version() {
        let stable = release_of("0.4.2");
        let view = card(&CardInput {
            running: "0.5.0-beta.2",
            ..input(&Phase::UpToDate, Some(&stable))
        });
        assert_eq!(view.sub, "0.5.0-beta.2");
    }

    #[test]
    fn a_dev_image_waits_for_manual_check_and_download() {
        let mut up = Updater::restore(DEV_VERSION.into(), None);
        assert!(up.is_dev());
        assert!(!up.checks_on_its_own(true));
        assert!(!up.set_boot(Boot::Settled, true));
        assert!(!up.checked(Ok(release_of("0.5.0")), true));
        assert_eq!(up.phase, Phase::Found);
        assert!(up.may_download(), "manual download is still allowed");

        let r = release();
        let found = card(&CardInput {
            running: DEV_VERSION,
            auto_download: true,
            ..input(&Phase::Found, Some(&r))
        });
        assert_eq!(found.main, "Download");
        assert_eq!(found.buttons(), [Button::Main, Button::Notes]);

        let mut released = Updater::restore("0.4.2".into(), None);
        assert!(!released.is_dev());
        assert!(released.checks_on_its_own(true));
        assert!(!released.checks_on_its_own(false));
        released.set_boot(Boot::Settled, true);
        assert!(released.checked(Ok(release_of("0.5.0")), true));
    }
}
