use std::cell::OnceCell;
use std::collections::VecDeque;
use std::rc::Rc;

use mio_core::batch::{BatchFile, Wanted};
use mio_core::media::MediaKey;
use mio_core::subs::SubMatch;
use mio_store::torrent_history::Entry as HistoryEntry;
use mio_torrent::{Budget, Engine, FileMeta, Link, Meta, OpenHandle, Stats};

use slint::VecModel;

use crate::screen::Screen;

mod add;
mod focus;
mod history;
mod library;
mod page;
mod screen;
mod stream;
use self::add::FIELD;
pub(crate) use self::add::wire;
pub(crate) use self::stream::{batch_files, buffer_pill};

#[derive(Debug, Clone)]
pub(crate) struct Target {
    pub show: i64,
    pub title: String,
    pub wanted: Wanted,
    pub choice: Option<String>,
    pub source: String,
}

#[derive(Clone)]
struct Current {
    title: String,
    link: Link,
    info_hash: String,
    file_index: usize,
    file_name: String,
    file_size: u64,
    total_size: u64,
    videos: usize,
    key: MediaKey,
    show: i64,
    files: Vec<BatchFile>,
    all_files: Vec<BatchFile>,
    target: Option<Target>,
    position: f64,
    duration: f64,
}

pub(super) struct Torrents {
    pub(super) engine: Option<Engine>,
    pub(super) budget: Budget,
    pub(super) automatic: Budget,
    pub(super) prefs: crate::torrent_prefs::TorrentPrefs,
    text: String,
    file: Option<Vec<u8>>,
    link: Option<Link>,
    hash: Option<String>,
    osk: bool,
    focus: i32,
    token: super::latest::Latest,
    pub(super) stream: u64,
    resolving: Option<OpenHandle>,
    waiting: bool,
    failed: bool,
    meta: Option<Meta>,
    videos: Vec<FileMeta>,
    chosen: usize,
    return_to: Screen,
    reopen: Option<(u64, usize)>,
    autoplay: Option<u64>,
    held: Option<(u64, String)>,
    hold_timer: slint::Timer,
    magnets: Vec<String>,
    library: Option<(String, Vec<(usize, MediaKey)>)>,
    pub(super) target: Option<Target>,
    current: Option<Current>,
    stats: Stats,
    samples: VecDeque<u64>,
    timer: slint::Timer,
    idle_timer: slint::Timer,
    idle: crate::stream::IdlePause,
    pause_timer: slint::Timer,
    paused: bool,
    pushed_speed: String,
    pieces: OnceCell<Rc<VecModel<i32>>>,
    rows: Vec<page::EpisodeRow>,
    episodes_seen: usize,
    history_seen: usize,
    last_episode: Option<usize>,
    last_recent: usize,
    stop: i32,
    pub(super) history: Vec<HistoryEntry>,
    pub(super) history_loaded: bool,
    subs: Option<SubsDue>,
    bound: Option<u64>,
}

struct SubsDue {
    hash: String,
    key: MediaKey,
    queue: VecDeque<SubMatch>,
    reading: bool,
}

impl Torrents {
    pub(super) fn new(prefs: crate::torrent_prefs::TorrentPrefs) -> Self {
        let mut automatic = Budget::detect();
        if let Some(mb) = std::env::var("MIO_TORRENT_BUDGET_MB")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
        {
            automatic.torrent_bytes = mb << 20;
        }
        Self {
            engine: None,
            budget: prefs.budget(automatic),
            automatic,
            prefs,
            text: String::new(),
            file: None,
            link: None,
            hash: None,
            osk: false,
            focus: FIELD,
            token: Default::default(),
            stream: 0,
            resolving: None,
            waiting: false,
            failed: false,
            meta: None,
            videos: Vec::new(),
            chosen: 0,
            return_to: Screen::Home,
            reopen: None,
            autoplay: None,
            held: None,
            hold_timer: slint::Timer::default(),
            magnets: Vec::new(),
            library: None,
            target: None,
            current: None,
            stats: Stats::default(),
            samples: VecDeque::new(),
            timer: slint::Timer::default(),
            idle_timer: slint::Timer::default(),
            idle: Default::default(),
            pause_timer: slint::Timer::default(),
            paused: false,
            pushed_speed: String::new(),
            pieces: OnceCell::new(),
            rows: Vec::new(),
            episodes_seen: 0,
            history_seen: 0,
            last_episode: None,
            last_recent: 0,
            stop: 0,
            history: Vec::new(),
            history_loaded: false,
            subs: None,
            bound: None,
        }
    }

    pub(super) fn quiet(&self) -> bool {
        self.current.is_none()
            && self.resolving.is_none()
            && self.meta.is_none()
            && self.subs.is_none()
            && !self.waiting
            && self.reopen.is_none()
            && self.autoplay.is_none()
            && self.held.is_none()
    }

    pub(super) fn is_open(&self) -> bool {
        self.current.is_some()
    }

    pub(super) fn current_link(&self) -> Option<Link> {
        self.current.as_ref().map(|c| c.link.clone())
    }

    pub(super) fn thumbnail_url(&self) -> Option<String> {
        self.engine.as_ref()?.thumbnail_url()
    }

    pub(super) fn speed(&self) -> Option<u64> {
        self.current.as_ref().map(|_| self.stats.down_bps)
    }

    pub(super) fn mpv_cache(&self) -> u64 {
        self.budget.mpv_bytes
    }

    pub(super) fn cancel_pending(&mut self) {
        self.stream += 1;
        if self.waiting || self.reopen.is_some() || self.held.is_some() {
            if let Some(handle) = self.resolving.take() {
                handle.cancel();
            }
            self.token.bump();
            self.waiting = false;
            self.autoplay = None;
            self.reopen = None;
            self.held = None;
            self.hold_timer.stop();
            if self.current.is_none() {
                self.meta = None;
                self.link = None;
                self.hash = None;
                self.target = None;
            }
        }
    }

    fn reset_sheet(&mut self) {
        if let Some(handle) = self.resolving.take() {
            handle.cancel();
        }
        self.clear_sheet();
        self.target = None;
    }

    fn reset_sheet_keep_current(&mut self) {
        self.resolving = None;
        self.clear_sheet();
    }

    fn clear_sheet(&mut self) {
        self.token.bump();
        self.text.clear();
        self.file = None;
        self.link = None;
        self.hash = None;
        self.osk = false;
        self.focus = FIELD;
        self.waiting = false;
        self.failed = false;
        self.meta = None;
        self.reopen = None;
        self.autoplay = None;
        self.held = None;
        self.hold_timer.stop();
    }
}

pub(super) fn watch_key(info_hash: &str, file_index: usize) -> MediaKey {
    MediaKey::torrent(info_hash, file_index)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_buffering_card_reads_speed_and_peers() {
        assert_eq!(
            super::buffer_pill(6_200_000, 38),
            ("6.2 MB/s".to_string(), "38 peers".to_string())
        );
        assert_eq!(
            super::buffer_pill(0, 1),
            ("0 kB/s".to_string(), "1 peer".to_string())
        );
    }

    use mio_core::library::build_library;
    use mio_store::MemoryStore;

    use super::add::{CANCEL, FILE, PLAY, file_key, key_moves, move_focus, next_target};
    use super::screen::{ago, buffered_text, chart_line};
    use super::stream::save_choice;
    use super::*;
    use crate::app::App;
    use crate::input::Key;
    use mio_core::media::FileEntry;
    use mio_store::Store;
    use std::path::PathBuf;

    #[test]
    fn the_choice_is_remembered_only_when_the_torrent_streams() {
        let store = MemoryStore::new();
        let target = |choice: Option<&str>| Target {
            show: 9,
            title: "T".into(),
            wanted: Wanted::default(),
            choice: choice.map(str::to_owned),
            source: String::new(),
        };
        save_choice(&store, &target(None));
        assert_eq!(store.setting(&App::last_key(9)).unwrap(), None);
        save_choice(&store, &target(Some("Group|1080")));
        assert_eq!(
            store.setting(&App::last_key(9)).unwrap().as_deref(),
            Some("Group|1080")
        );
    }

    #[test]
    fn a_failed_open_leaves_the_last_choice_and_hands_the_episode_back() {
        let store = MemoryStore::new();
        store.set_setting(&App::last_key(9), "Old|720").unwrap();
        let mut torrents = Torrents::new(Default::default());
        torrents.hash = Some("aa".into());
        torrents.target = Some(Target {
            show: 9,
            title: "T".into(),
            wanted: Wanted {
                episode: 4,
                ..Wanted::default()
            },
            choice: Some("Group|1080".into()),
            source: String::new(),
        });
        let (toast, wanted) = torrents.metadata_failed(false);
        assert!(toast && torrents.failed && torrents.hash.is_none() && torrents.target.is_none());
        assert_eq!(
            wanted.as_ref().map(|t| (t.show, t.wanted.episode)),
            Some((9, 4))
        );
        assert_eq!(
            store.setting(&App::last_key(9)).unwrap().as_deref(),
            Some("Old|720")
        );
        save_choice(&store, &wanted.unwrap());
        assert_eq!(
            store.setting(&App::last_key(9)).unwrap().as_deref(),
            Some("Group|1080")
        );
        let (toast, wanted) = Torrents::new(Default::default()).metadata_failed(false);
        assert!(!toast && wanted.is_none());
    }

    fn shown(id: i64, title: &str) -> std::sync::Arc<mio_anilist::Show> {
        std::sync::Arc::new(mio_anilist::Show {
            id,
            romaji: title.into(),
            ..Default::default()
        })
    }

    fn hand_added(names: &[&str]) -> crate::meta::Meta {
        let torrent = build_library(names.iter().map(|n| FileEntry {
            path: PathBuf::from(format!("bt/{n}")),
            size: 1,
            modified: 0,
        }));
        let mut meta = crate::meta::Meta::default();
        meta.lookup_extra(&torrent.series[0]);
        meta
    }

    #[test]
    fn a_torrent_waits_for_its_show_until_every_season_is_answered() {
        use mio_anilist::Event;
        let mut meta = hand_added(&["[G] Show S01E03.mkv", "[G] Show S02E03.mkv"]);
        assert!(meta.waiting_for("show"));
        meta.apply(Event::Matched(vec![(
            "show#1".into(),
            Some(shown(1, "Show")),
        )]));
        assert!(meta.waiting_for("show"));
        meta.apply(Event::Matched(vec![("show#2".into(), None)]));
        assert!(!meta.waiting_for("show"));
        assert!(!meta.waiting_for("other"));
    }

    #[test]
    fn a_hand_added_season_two_file_is_never_keyed_as_season_one() {
        use mio_anilist::Event;
        let mut meta = hand_added(&["[G] Show S01E03.mkv", "[G] Show S02E03.mkv"]);
        meta.apply(Event::Matched(vec![(
            "show#1".into(),
            Some(shown(1, "Show")),
        )]));
        let hash = "ab".repeat(20);
        let (key, show) = file_key(&meta, &hash, "[G] Show S02E03.mkv", 1, None);
        assert_eq!((key, show), (watch_key(&hash, 1), 0));
        let files = vec![
            (hash.clone(), 0, "[G] Show S01E03.mkv".to_string()),
            (hash.clone(), 1, "[G] Show S02E03.mkv".to_string()),
        ];
        assert_eq!(
            key_moves(&meta, files.clone()),
            vec![(watch_key(&hash, 0), MediaKey::al(1, 3))]
        );
        meta.apply(Event::Matched(vec![(
            "show#2".into(),
            Some(shown(2, "Show II")),
        )]));
        assert_eq!(
            file_key(&meta, &hash, "[G] Show S02E03.mkv", 1, None),
            (MediaKey::al(2, 3), 2)
        );
        assert_eq!(
            key_moves(&meta, files),
            vec![
                (watch_key(&hash, 0), MediaKey::al(1, 3)),
                (watch_key(&hash, 1), MediaKey::al(2, 3))
            ]
        );
    }

    #[test]
    fn the_next_episode_stops_at_the_last() {
        let target = |episode, count| Target {
            show: 1,
            title: "T".into(),
            wanted: Wanted {
                episode,
                episode_count: count,
                ..Wanted::default()
            },
            choice: None,
            source: String::new(),
        };
        assert_eq!(
            next_target(&target(5, Some(12))).map(|t| t.wanted.episode),
            Some(6)
        );
        assert!(next_target(&target(12, Some(12))).is_none());
        assert_eq!(
            next_target(&target(12, None)).map(|t| t.wanted.episode),
            Some(13)
        );
    }

    #[test]
    fn the_buffer_reads_as_time_when_the_length_is_known() {
        let text = |ahead, size, duration| {
            let (a, b) = buffered_text(ahead, size, duration);
            format!("{a}|{b}")
        };
        assert_eq!(text(300 << 20, 1200 << 20, 1440.0), "6 min|300.0 MB");
        assert_eq!(text(10 << 20, 1200 << 20, 1440.0), "12 s|10.0 MB");
        assert_eq!(text(10 << 20, 1200 << 20, 0.0), "10.0 MB|");
        assert_eq!(text(2400 << 20, 1200 << 20, 1440.0), "24 min|2.3 GB");
    }

    #[test]
    fn the_chart_is_a_line() {
        let samples: VecDeque<u64> = (0..120).map(|i| (i % 7) * 1_000_000).collect();
        let line = chart_line(&samples);
        assert!(line.starts_with("M ") && !line.ends_with(" Z"));
        assert_eq!(line.matches(" L ").count(), 120 - 1);
        assert!(chart_line(&VecDeque::new()).contains("L "));
    }

    #[test]
    fn focus_walks_the_sheet() {
        assert_eq!(move_focus(FIELD, Key::Down), FILE);
        assert_eq!(move_focus(FILE, Key::Down), PLAY);
        assert_eq!(move_focus(PLAY, Key::Left), CANCEL);
        assert_eq!(move_focus(CANCEL, Key::Up), FILE);
        assert_eq!(move_focus(FIELD, Key::Up), FIELD);
    }

    #[test]
    fn days_are_named_by_the_calendar() {
        let day = 86_400;
        let t = 100 * day + 3600;
        assert_eq!(ago(t, t), "Today");
        assert_eq!(ago(t - day, t), "Yesterday");
        assert_eq!(ago(t - 3 * day, t), "3 days ago");
    }
}
