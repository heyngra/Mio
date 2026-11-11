use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mio_core::batch::{BatchFile, Wanted, next_file, pick_episode};
use mio_core::library::build_library;
use mio_core::media::{FileEntry, MediaKey};
use mio_core::parse::parse_filename;
use mio_core::resume::{Progress, ResumeState, classify};
use mio_core::subs::{self, SubMatch};
use mio_store::Store;
use mio_store::torrent_history::{self, Entry as HistoryEntry};
use mio_torrent::stats::{MAP_AHEAD, MAP_BEHIND, MAP_PLAYHEAD};
use mio_torrent::{Budget, Config, Engine, FileMeta, Link, Meta, OpenHandle, State, Stats};
use slint::{ComponentHandle, Image, ModelRc, SharedString, TimerMode, VecModel};

use super::{App, field, post, with_app};
use crate::browser::human_size;
use crate::icons::icon;
use crate::input::{self, Input, Key};
use crate::overlays::{Kind, Toast};
use crate::screen::{Action, BrowseMode, Screen};
use crate::status::format_speed;
use crate::{Browse, HistoryData, Overlay, TorrentFileData};

pub(super) const ADD: i32 = 3;
pub(super) const FILES: i32 = 6;

const STATS_EVERY: Duration = Duration::from_secs(1);
const SAMPLES: usize = 120;
const MAX_TORRENT_FILE: u64 = 16 << 20;

const FIELD: i32 = 0;
const FILE: i32 = 2;
const CANCEL: i32 = 3;
const PLAY: i32 = 4;

#[derive(Debug, Clone)]
pub(super) struct Target {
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
    token: u64,
    /// Bumped by every stream request and by Stop, so only the latest stream starts playing.
    stream: u64,
    resolving: Option<OpenHandle>,
    waiting: bool,
    failed: bool,
    meta: Option<Meta>,
    videos: Vec<FileMeta>,
    chosen: usize,
    return_to: Screen,
    reopen: Option<(u64, usize)>,
    pub(super) target: Option<Target>,
    current: Option<Current>,
    stats: Stats,
    samples: VecDeque<u64>,
    timer: slint::Timer,
    pushed_speed: String,
    stop: i32,
    pub(super) history: Vec<HistoryEntry>,
    pub(super) history_loaded: bool,
    subs: Option<SubsDue>,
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
            token: 0,
            stream: 0,
            resolving: None,
            waiting: false,
            failed: false,
            meta: None,
            videos: Vec::new(),
            chosen: 0,
            return_to: Screen::Home,
            reopen: None,
            target: None,
            current: None,
            stats: Stats::default(),
            samples: VecDeque::new(),
            timer: slint::Timer::default(),
            pushed_speed: String::new(),
            stop: 0,
            history: Vec::new(),
            history_loaded: false,
            subs: None,
        }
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
        self.token += 1;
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
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub(super) fn watch_key(info_hash: &str, file_index: usize) -> MediaKey {
    MediaKey::torrent(info_hash, file_index)
}

const MAX_SUBTITLE: u64 = 4 << 20;

fn subtitle_files(current: &Current) -> Vec<SubMatch> {
    let Some(video) = current
        .all_files
        .iter()
        .find(|f| f.index == current.file_index)
    else {
        return Vec::new();
    };
    subs::subtitles_for(&current.all_files, video, current.videos)
}

pub(super) fn batch_files(meta: &Meta) -> Vec<BatchFile> {
    meta.videos()
        .map(|f| BatchFile {
            index: f.index,
            path: f.path.clone(),
            size: f.size,
        })
        .collect()
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn episode_number(name: &str) -> Option<u32> {
    parse_filename(name).episode.map(|e| e.number)
}

fn ram_text(used: u64, budget: u64) -> String {
    const UNITS: [(&str, f64); 3] = [("GB", 1_073_741_824.0), ("MB", 1_048_576.0), ("KB", 1024.0)];
    let (unit, size) = UNITS
        .iter()
        .find(|(_, size)| budget as f64 >= *size)
        .copied()
        .unwrap_or(("B", 1.0));
    format!(
        "{:.1} / {:.1} {unit} RAM",
        used as f64 / size,
        budget as f64 / size
    )
}

fn speed_text(bps: u64) -> String {
    if bps == 0 {
        "0 kB/s".into()
    } else {
        format_speed(bps)
    }
}

pub(super) fn buffer_pill(bps: u64, peers: u32) -> (String, String) {
    let peers = if peers == 1 {
        "1 peer".to_string()
    } else {
        format!("{peers} peers")
    };
    (speed_text(bps), peers)
}

pub(super) struct StreamBuffer {
    pub file_size: u64,
    pub ahead: u64,
    pub down_bps: u64,
    pub peers: u32,
}

fn ago(date: i64, now: i64) -> String {
    let offset = mio_system::timezone::offset_minutes() * 60;
    let day = |t: i64| (t + offset).div_euclid(86_400);
    match day(now) - day(date) {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        n => format!("{n} days ago"),
    }
}

fn chart_paths(samples: &VecDeque<u64>) -> (String, String) {
    const W: f32 = 884.0;
    const H: f32 = 120.0;
    const THICK: f32 = 2.5;
    const TOP: f32 = 22.0;
    const BOTTOM: f32 = 118.0;
    let n = samples.len();
    let smooth: Vec<f32> = (0..n)
        .map(|i| {
            let from = i.saturating_sub(1);
            let to = (i + 1).min(n - 1);
            let window = &samples
                .iter()
                .copied()
                .skip(from)
                .take(to - from + 1)
                .collect::<Vec<_>>();
            window.iter().sum::<u64>() as f32 / window.len() as f32
        })
        .collect();
    let max = smooth.iter().copied().fold(1_000_000.0_f32, f32::max);
    let step = W / (SAMPLES - 1) as f32;
    let first_x = W - n.saturating_sub(1) as f32 * step;
    let mut points: Vec<(f32, f32)> = smooth
        .iter()
        .enumerate()
        .map(|(i, v)| (first_x + i as f32 * step, BOTTOM - (BOTTOM - TOP) * v / max))
        .collect();
    if points.len() < 2 {
        points = vec![(0.0, BOTTOM), (W, BOTTOM)];
    }
    let mut line = String::new();
    let _ = write!(line, "M {:.1} {:.1}", points[0].0, points[0].1);
    for (x, y) in &points[1..] {
        let _ = write!(line, " L {x:.1} {y:.1}");
    }
    for (x, y) in points.iter().rev() {
        let _ = write!(line, " L {x:.1} {:.1}", y + THICK);
    }
    line.push_str(" Z");
    let mut area = String::new();
    let _ = write!(area, "M {:.1} {H:.0}", points[0].0);
    for (x, y) in &points {
        let _ = write!(area, " L {x:.1} {y:.1}");
    }
    let _ = write!(area, " L {:.1} {H:.0} Z", points[points.len() - 1].0);
    (line, area)
}

impl App {
    pub(super) fn torrent_engine(&mut self) -> Engine {
        if self.torrents.engine.is_none() {
            let prefs = self.torrents.prefs;
            let budget = prefs.budget(self.torrents.automatic);
            self.torrents.budget = budget;
            let cfg = Config {
                budget_bytes: budget.torrent_bytes,
                keep_behind_bytes: prefs.keep_behind_bytes(budget),
                upload_bps: prefs.upload_bps(),
                ..Config::default()
            };
            let engine = Engine::start(cfg);
            engine.set_upload(prefs.upload, prefs.upload_bps());
            self.torrents.engine = Some(engine);
        }
        self.torrents
            .engine
            .clone()
            .expect("engine was just started")
    }

    pub(super) fn ram_free_text(&self) -> String {
        format!(
            "{} RAM free",
            human_size(self.torrents.budget.torrent_bytes)
        )
    }

    pub(super) fn open_add_sheet(&mut self) {
        if self.ignore_input {
            return;
        }
        self.torrent_engine();
        self.torrents.reset_sheet();
        self.show_add_sheet();
    }

    fn show_add_sheet(&mut self) {
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(ADD);
        }
        self.sync_add_sheet();
    }

    pub(super) fn sync_add_sheet(&self) {
        let Some(ui) = self.ui() else { return };
        let t = &self.torrents;
        let g = ui.global::<Overlay>();
        let ram = self.ram_free_text();
        let (size, free) = if let Some(meta) = &t.meta {
            let size = if meta.videos().next().is_some() {
                human_size(meta.total_size)
            } else {
                "No video".into()
            };
            (size, format!("· {ram}"))
        } else if t.failed {
            ("No answer".into(), String::new())
        } else if t.waiting {
            ("Connecting".into(), String::new())
        } else {
            (String::new(), ram)
        };
        g.set_link(t.text.clone().into());
        g.set_link_size(size.into());
        g.set_link_free(free.into());
        g.set_link_osk(t.osk);
        g.set_link_ready(t.meta.as_ref().is_some_and(|m| m.videos().next().is_some()));
        g.set_focused(t.focus);
    }

    fn resolve_link(&mut self) {
        let link = match &self.torrents.file {
            Some(bytes) => Some(Link::File(bytes.clone())),
            None => Link::parse(&self.torrents.text),
        };
        let hash = link.as_ref().and_then(Link::info_hash);
        if hash.is_some() && hash == self.torrents.hash {
            self.torrents.link = link;
            return;
        }
        if let Some(handle) = self.torrents.resolving.take() {
            handle.cancel();
        }
        let t = &mut self.torrents;
        t.token += 1;
        t.meta = None;
        t.failed = false;
        t.waiting = false;
        t.hash = hash;
        t.link = link.clone();
        let Some(link) = link else { return };
        let token = self.torrents.token;
        self.torrents.waiting = true;
        let engine = self.torrent_engine();
        let handle = engine.open(link, move |result| {
            post(move |app| app.torrent_meta(token, result));
        });
        self.torrents.resolving = Some(handle);
    }

    fn torrent_meta(&mut self, token: u64, result: Result<Meta, String>) {
        if token != self.torrents.token {
            return;
        }
        self.torrents.waiting = false;
        let reopen = self.torrents.reopen.take_if(|(t, _)| *t == token);
        match result {
            Ok(meta) => {
                let target = self.torrents.target.clone();
                if target.is_none() {
                    self.lookup_torrent_show(&meta);
                }
                let found = target
                    .as_ref()
                    .and_then(|t| pick_episode(&batch_files(&meta), t.wanted));
                self.torrents.meta = Some(meta);
                if let Some((_, file)) = reopen {
                    self.torrent_play(file);
                    return;
                }
                if target.is_some() {
                    match found {
                        Some(file) => self.torrent_play(file),
                        None => self.torrent_no_episode(),
                    }
                    return;
                }
            }
            Err(e) => {
                eprintln!("mio: torrent metadata: {e}");
                let (toast, wanted) = self.torrents.metadata_failed(reopen.is_some());
                if toast {
                    self.push_toast(Toast::new(
                        Kind::Warn,
                        "magnet",
                        "Could not reach this torrent",
                    ));
                }
                if let Some(target) = wanted {
                    self.open_find(target.show, target.wanted.episode, false);
                }
            }
        }
        if self.sheet() == ADD {
            self.sync_add_sheet();
        }
    }

    fn add_text_changed(&mut self) {
        self.torrents.file = None;
        self.resolve_link();
        self.sync_add_sheet();
    }

    pub(super) fn torrent_pick_file(&mut self) {
        self.torrents.return_to = self.screen;
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(0);
        }
        self.handle(Action::OpenBrowser(BrowseMode::PickTorrent));
    }

    pub(super) fn torrent_file_picked(&mut self, path: std::path::PathBuf) {
        let bytes = std::fs::metadata(&path)
            .ok()
            .filter(|m| m.len() <= MAX_TORRENT_FILE)
            .and_then(|_| std::fs::read(&path).ok())
            .filter(|b| Link::File(b.clone()).info_hash().is_some());
        let Some(bytes) = bytes else {
            self.push_toast(Toast::new(Kind::Warn, "file", "This is not a torrent file"));
            return;
        };
        let hash = Link::File(bytes.clone()).info_hash().unwrap_or_default();
        let name = path.file_stem().map_or_else(String::new, |n| {
            n.to_string_lossy().replace(['&', '#', ' '], "+")
        });
        self.torrent_return_to_sheet();
        self.torrents.text = format!("magnet:?xt=urn:btih:{hash}&dn={name}");
        self.torrents.file = Some(bytes);
        self.resolve_link();
        self.show_add_sheet();
    }

    fn torrent_return_to_sheet(&mut self) {
        self.browser = None;
        self.screen = self.torrents.return_to;
        self.show_screen();
    }

    pub(super) fn torrent_pick_cancelled(&mut self) {
        self.torrent_return_to_sheet();
        self.show_add_sheet();
    }

    pub(super) fn torrent_sheet_closed(&mut self) {
        self.torrents.reset_sheet();
    }

    pub(super) fn torrent_play_link(&mut self) {
        let Some(meta) = &self.torrents.meta else {
            return;
        };
        let mut videos: Vec<FileMeta> = meta.videos().cloned().collect();
        match videos.len() {
            0 => {}
            1 => self.torrent_play(videos[0].index),
            _ => {
                videos.sort_by(|a, b| mio_sources::local::natural_cmp(&a.path, &b.path));
                let hash = meta.info_hash.clone();
                let chosen = videos
                    .iter()
                    .position(|f| !self.torrent_watched(&hash, f.index))
                    .unwrap_or(0);
                self.torrents.videos = videos;
                self.torrents.chosen = chosen;
                if let Some(ui) = self.ui() {
                    ui.global::<Overlay>().set_open(FILES);
                }
                self.sync_files_sheet();
            }
        }
    }

    fn torrent_watched(&self, hash: &str, file: usize) -> bool {
        let record = self.store.watch(&watch_key(hash, file)).ok().flatten();
        let progress = record.map(|r| Progress {
            position: r.position,
            duration: r.duration,
        });
        classify(progress) == ResumeState::Watched
    }

    fn files_play_label(&self) -> String {
        self.torrents
            .videos
            .get(self.torrents.chosen)
            .and_then(|f| episode_number(file_name(&f.path)))
            .map_or_else(|| "Play".into(), |n| format!("Play episode {n}"))
    }

    fn sync_files_sheet(&self) {
        let Some(ui) = self.ui() else { return };
        let (Some(meta), g) = (&self.torrents.meta, ui.global::<Overlay>()) else {
            return;
        };
        let rows: Vec<TorrentFileData> = self
            .torrents
            .videos
            .iter()
            .map(|f| TorrentFileData {
                episode: episode_number(file_name(&f.path))
                    .map_or_else(String::new, |n| format!("E{n}"))
                    .into(),
                name: file_name(&f.path).into(),
                size: human_size(f.size).into(),
                watched: self.torrent_watched(&meta.info_hash, f.index),
            })
            .collect();
        g.set_files_name(meta.name.clone().into());
        g.set_files_summary(
            format!("· {} files · {}", rows.len(), human_size(meta.total_size)).into(),
        );
        g.set_files(ModelRc::new(VecModel::from(rows)));
        g.set_files_selected(self.torrents.chosen as i32);
        g.set_files_free(self.ram_free_text().into());
        g.set_files_play(self.files_play_label().into());
    }

    pub(super) fn input_torrent_sheet(&mut self, open: i32, input: Input) -> bool {
        if open == FILES {
            let last = self.torrents.videos.len().saturating_sub(1);
            match input.key {
                Key::Escape | Key::Backspace => self.close_sheet(),
                Key::Up => self.files_select(self.torrents.chosen.saturating_sub(1)),
                Key::Down => self.files_select((self.torrents.chosen + 1).min(last)),
                Key::Home => self.files_select(0),
                Key::End => self.files_select(last),
                Key::PageUp => self.files_select(self.torrents.chosen.saturating_sub(7)),
                Key::PageDown => self.files_select((self.torrents.chosen + 7).min(last)),
                Key::Enter | Key::Space => self.torrent_play_chosen(),
                _ => {}
            }
            return true;
        }
        let t = &mut self.torrents;
        match input.key {
            Key::Escape => {
                if t.osk {
                    t.osk = false;
                    self.sync_add_sheet();
                } else {
                    self.close_sheet();
                }
            }
            Key::Backspace => {
                if t.focus == FIELD && !t.text.is_empty() {
                    t.text.pop();
                    self.add_text_changed();
                } else {
                    self.close_sheet();
                }
            }
            Key::Char(c) => {
                t.focus = FIELD;
                t.text.push(c);
                self.add_text_changed();
            }
            Key::Up | Key::Down | Key::Left | Key::Right => {
                t.focus = move_focus(t.focus, input.key);
                self.sync_add_sheet();
            }
            Key::Enter | Key::Space => match t.focus {
                FILE => self.torrent_pick_file(),
                CANCEL => self.close_sheet(),
                PLAY => self.torrent_play_link(),
                _ => {
                    t.osk = false;
                    if t.meta.is_some() {
                        self.torrent_play_link();
                    } else {
                        self.sync_add_sheet();
                    }
                }
            },
            _ => {}
        }
        true
    }

    fn files_select(&mut self, index: usize) {
        self.torrents.chosen = index.min(self.torrents.videos.len().saturating_sub(1));
        if let Some(ui) = self.ui() {
            let g = ui.global::<Overlay>();
            g.set_files_selected(self.torrents.chosen as i32);
            g.set_files_play(self.files_play_label().into());
        }
    }

    fn torrent_play_chosen(&mut self) {
        if let Some(file) = self.torrents.videos.get(self.torrents.chosen) {
            let index = file.index;
            self.torrent_play(index);
        }
    }

    pub(super) fn torrent_osk_typed(&mut self, text: &str) {
        if self.ignore_input || self.sheet() != ADD {
            return;
        }
        let Some(input) = input::parse(text, false) else {
            return;
        };
        match input.key {
            Key::Enter => {
                self.torrents.osk = false;
                self.sync_add_sheet();
            }
            Key::Escape => {}
            _ => {
                self.torrent_osk_key(input);
            }
        }
    }

    fn torrent_osk_key(&mut self, input: Input) {
        let t = &mut self.torrents;
        t.focus = FIELD;
        if !field::typed(&mut t.text, input.key) {
            return;
        }
        self.add_text_changed();
    }

    pub(super) fn torrent_osk_close(&mut self) {
        self.torrents.osk = false;
        self.sync_add_sheet();
    }

    pub(super) fn torrent_field_tapped(&mut self) {
        self.torrents.focus = FIELD;
        self.torrents.osk = true;
        self.sync_add_sheet();
    }

    pub(super) fn torrent_play(&mut self, file_index: usize) {
        let (Some(meta), Some(link)) = (self.torrents.meta.clone(), self.torrents.link.clone())
        else {
            return;
        };
        let Some(file) = meta.files.iter().find(|f| f.index == file_index).cloned() else {
            return;
        };
        let engine = self.torrent_engine();
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(0);
        }
        let videos = meta.videos().count();
        let title = if meta.name.is_empty() {
            file_name(&file.path).to_owned()
        } else {
            meta.name.clone()
        };
        let target = self.torrents.target.take();
        let (key, show) = self.stream_key(&meta.info_hash, &file.path, file_index, target.as_ref());
        let current = Current {
            title,
            link,
            info_hash: meta.info_hash.clone(),
            file_index,
            file_name: file_name(&file.path).to_owned(),
            file_size: file.size,
            total_size: meta.total_size,
            videos,
            key,
            show,
            files: batch_files(&meta),
            all_files: meta
                .files
                .iter()
                .map(|f| BatchFile {
                    index: f.index,
                    path: f.path.clone(),
                    size: f.size,
                })
                .collect(),
            target,
            position: 0.0,
            duration: 0.0,
        };
        self.torrents.resolving = None;
        self.torrents.waiting = false;
        self.torrents.stream += 1;
        let stream = self.torrents.stream;
        engine.stream(file_index, move |result| {
            post(move |app| app.torrent_stream_ready(stream, current, result));
        });
    }

    pub(super) fn torrent_open_for(&mut self, link: Link, target: Target) {
        self.torrent_open_with(link, target, true);
    }

    pub(super) fn torrent_open_with(&mut self, link: Link, target: Target, say: bool) {
        let engine = self.torrent_engine();
        self.torrents.reset_sheet();
        self.torrents.hash = link.info_hash();
        self.torrents.link = Some(link.clone());
        self.torrents.target = Some(target);
        self.torrents.waiting = true;
        let token = self.torrents.token;
        let handle = engine.open(link, move |result| {
            post(move |app| app.torrent_meta(token, result));
        });
        self.torrents.resolving = Some(handle);
        if say {
            self.push_toast(
                Toast::new(Kind::Info, "magnet", "Opening torrent").key("torrent-open"),
            );
        }
    }

    fn torrent_stream_ready(
        &mut self,
        stream: u64,
        current: Current,
        result: Result<String, String>,
    ) {
        if stream != self.torrents.stream {
            return;
        }
        let url = match result {
            Ok(url) => url,
            Err(e) => {
                eprintln!("mio: cannot stream the torrent: {e}");
                self.push_toast(Toast::new(
                    Kind::Warn,
                    "magnet",
                    "Could not start this torrent",
                ));
                return;
            }
        };
        self.torrent_history_add(&current);
        if let Some(target) = &current.target {
            save_choice(&*self.store, target);
        }
        let (header, next) = self.stream_header(&current);
        let spec = super::StreamSpec {
            url,
            title: current.file_name.clone(),
            key: current.key.clone(),
            header,
            next,
        };
        self.torrents.samples.clear();
        self.torrents.stats = Stats::default();
        let subtitles = subtitle_files(&current);
        let (hash, key) = (current.info_hash.clone(), current.key.clone());
        self.torrents.current = Some(current);
        self.torrents.reset_sheet_keep_current();
        self.torrents.subs = Some(SubsDue {
            hash,
            key,
            queue: subtitles.into(),
            reading: false,
        });
        self.begin(super::Playable::Stream(spec), None);
        self.sync_rail_torrents();
        self.retime_torrents();
    }

    pub(super) fn torrent_subtitles_next(&mut self) {
        if !self.pstate.loaded || !self.torrent_playing() {
            return;
        }
        let (Some(engine), Some(due)) = (&self.torrents.engine, &mut self.torrents.subs) else {
            return;
        };
        if due.reading {
            return;
        }
        let Some(sub) = due.queue.pop_front() else {
            self.torrents.subs = None;
            return;
        };
        due.reading = true;
        let key = due.key.clone();
        engine.read_file(&due.hash, sub.index, MAX_SUBTITLE, move |result| {
            post(move |app| app.torrent_subtitle_arrived(&key, sub, result));
        });
    }

    fn torrent_subtitle_arrived(
        &mut self,
        key: &MediaKey,
        sub: SubMatch,
        result: Result<Vec<u8>, String>,
    ) {
        if !self
            .playing
            .as_ref()
            .is_some_and(|p| p.stream && p.key == *key)
        {
            return;
        }
        if let Some(due) = self.torrents.subs.as_mut().filter(|d| d.key == *key) {
            due.reading = false;
        }
        match result {
            Ok(bytes) => self
                .player
                .add_subtitle(subs::decode_text(&bytes), sub.title, sub.lang),
            Err(e) => eprintln!("mio: cannot read the subtitle {}: {e}", sub.path),
        }
        self.torrent_subtitles_next();
    }

    pub(super) fn feed_torrent_position(&mut self) {
        let (position, duration) = (self.player.position(), self.pstate.duration);
        let (Some(engine), Some(current)) = (&self.torrents.engine, &mut self.torrents.current)
        else {
            return;
        };
        if let Some(position) = position {
            current.position = position;
            current.duration = duration;
            engine.set_playback_time(position, duration);
        }
    }

    pub(super) fn torrent_playing(&self) -> bool {
        self.playing.as_ref().is_some_and(|p| p.stream)
    }

    pub(super) fn stream_buffer(&self) -> Option<StreamBuffer> {
        if !self.torrent_playing() {
            return None;
        }
        let current = self.torrents.current.as_ref()?;
        let s = &self.torrents.stats;
        Some(StreamBuffer {
            file_size: current.file_size,
            ahead: s.buffered_ahead,
            down_bps: s.down_bps,
            peers: s.peers,
        })
    }

    pub(super) fn torrent_toggle_pause(&mut self) {
        let Some(engine) = &self.torrents.engine else {
            return;
        };
        if self.torrents.current.is_none() {
            return;
        }
        if self.torrents.stats.state == State::Paused {
            engine.resume();
        } else {
            engine.pause();
        }
        self.torrent_tick();
    }

    pub(super) fn torrent_stop(&mut self) {
        if let Some(engine) = &self.torrents.engine {
            engine.stop();
        }
        self.torrents.current = None;
        self.torrents.stream += 1;
        self.torrents.stats = Stats::default();
        self.torrents.samples.clear();
        self.torrents.stop = 0;
        self.sync_rail_torrents();
        self.retime_torrents();
        self.sync_status();
        if self.screen == Screen::Torrents {
            self.sync_torrents();
        }
    }

    pub(super) fn sync_rail_torrents(&self) {
        if let Some(ui) = self.ui() {
            ui.set_torrent_count(i32::from(self.torrents.is_open()));
        }
    }

    fn torrent_data_visible(&self) -> bool {
        match self.screen {
            Screen::Player => {
                self.view.overlay_shown
                    || self.pstate.buffering
                    || (self.upnext.wants_stats() && self.next_card().is_some())
            }
            _ => true,
        }
    }

    pub(super) fn retime_torrents(&mut self) {
        let want = (self.torrents.is_open() || self.upnext.holds()) && self.torrent_data_visible();
        let running = self.torrents.timer.running();
        if want && !running {
            self.torrents
                .timer
                .start(TimerMode::Repeated, STATS_EVERY, || {
                    with_app(App::torrent_tick);
                });
            self.torrent_tick();
        } else if !want && running {
            self.torrents.timer.stop();
        }
    }

    fn torrent_tick(&mut self) {
        self.feed_torrent_position();
        let Some(engine) = &self.torrents.engine else {
            return;
        };
        let stats = engine.stats();
        self.torrents.samples.push_back(stats.down_bps);
        while self.torrents.samples.len() > SAMPLES {
            self.torrents.samples.pop_front();
        }
        self.torrents.stats = stats;
        self.upnext_progress();
        if self.screen == Screen::Torrents {
            self.sync_torrents();
        } else if self.screen == Screen::Player {
            self.sync_player();
        }
        let speed = self.status_info().speed_text();
        if speed != self.torrents.pushed_speed {
            self.torrents.pushed_speed = speed;
            self.sync_status();
        }
    }

    fn torrent_state_label(&self) -> (&'static str, &'static str) {
        let playing = self.torrent_playing();
        match self.torrents.stats.state {
            State::Paused => ("Paused", "pause"),
            State::Connecting => ("Connecting", "loader"),
            State::Buffering if playing => ("Buffering", "loader"),
            State::Downloading | State::Buffering if playing => ("Playing", "play"),
            _ => ("Ready", "circle-check"),
        }
    }

    fn torrent_cover(&self, current: &Current) -> Image {
        let show = (current.show != 0)
            .then(|| self.meta.by_id(current.show))
            .flatten()
            .or_else(|| self.meta.file_show(&current.title))
            .or_else(|| self.meta.file_show(&current.file_name));
        show.map_or_else(Image::default, |s| {
            self.meta.image(&s.cover, mio_anilist::ArtKind::Cover)
        })
    }

    pub(super) fn sync_torrents(&mut self) {
        self.torrent_history_load();
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        let now = now();
        let open_hash = self.torrents.current.as_ref().map(|c| c.info_hash.clone());
        let history: Vec<HistoryData> = self
            .torrents
            .history
            .iter()
            .filter(|e| Some(&e.hash) != open_hash.as_ref())
            .map(|e| HistoryData {
                title: e.title.clone().into(),
                meta: format!("{} · {}", ago(e.date, now), human_size(e.size)).into(),
            })
            .collect();
        let history_len = history.len();
        b.set_torrent_history(ModelRc::new(VecModel::from(history)));
        let stop = self.torrents.stop;
        b.set_torrent_focused(stop);
        let t = &self.torrents;
        let Some(current) = &t.current else {
            b.set_torrent_active(false);
            b.set_torrent_title(SharedString::new());
            b.set_torrent_pieces(ModelRc::new(VecModel::from(Vec::<i32>::new())));
            let (line, area) = chart_paths(&VecDeque::new());
            b.set_torrent_chart_line(line.into());
            b.set_torrent_chart_area(area.into());
            b.set_torrent_session_down(human_size(t.stats.session_down).into());
            b.set_torrent_session_up(human_size(t.stats.session_up).into());
            b.set_torrent_link(self.torrent_link_text().into());
            let _ = history_len;
            return;
        };
        let s = &t.stats;
        let (label, glyph) = self.torrent_state_label();
        let episode = episode_number(&current.file_name);
        let (line, area) = chart_paths(&t.samples);
        let pieces: Vec<i32> = s
            .pieces
            .iter()
            .map(|p| match *p {
                MAP_BEHIND => 1,
                MAP_PLAYHEAD => 2,
                MAP_AHEAD => 3,
                _ => 0,
            })
            .collect();
        let duration = current.duration;
        let buffered = if duration > 0.0 && current.file_size > 0 {
            let seconds = s.buffered_ahead as f64 * duration / current.file_size as f64;
            Some((seconds / 60.0).floor() as u64)
        } else {
            None
        };
        let playhead = match (duration > 0.0, buffered) {
            (true, Some(min)) if s.buffered_ahead > 0 => {
                format!(
                    "{} playhead · {min} min buffered",
                    crate::fmt::time(current.position)
                )
            }
            (true, _) => format!("{} playhead", crate::fmt::time(current.position)),
            _ => String::new(),
        };
        b.set_torrent_active(true);
        b.set_torrent_title(current.title.clone().into());
        b.set_torrent_cover_art(self.torrent_cover(current));
        b.set_torrent_state(label.into());
        b.set_torrent_state_icon(icon(glyph));
        b.set_torrent_state_icon_spin(crate::icons::spins(glyph));
        b.set_torrent_batch(
            if current.videos > 1 {
                format!("Batch · {} files", current.videos)
            } else {
                String::new()
            }
            .into(),
        );
        b.set_torrent_indexer(
            current
                .target
                .as_ref()
                .map_or_else(String::new, |t| t.source.clone())
                .into(),
        );
        b.set_torrent_meta(
            match episode {
                Some(n) => format!("Episode {n} · {}", human_size(current.total_size)),
                None => human_size(current.total_size),
            }
            .into(),
        );
        b.set_torrent_down(speed_text(s.down_bps).into());
        b.set_torrent_up(speed_text(s.up_bps).into());
        let peers = if s.peers == 1 {
            "1 peer".to_string()
        } else {
            format!("{} peers", s.peers)
        };
        let seeds = if s.seeds == 1 {
            "1 seed".to_string()
        } else {
            format!("{} seeds", s.seeds)
        };
        b.set_torrent_peers(format!("{peers} · {seeds}").into());
        b.set_torrent_memory(ram_text(s.ram_used, s.ram_budget.max(1)).into());
        b.set_torrent_pieces(ModelRc::new(VecModel::from(pieces)));
        b.set_torrent_playhead(playhead.into());
        b.set_torrent_duration(
            if duration > 0.0 {
                crate::fmt::time(duration)
            } else {
                String::new()
            }
            .into(),
        );
        b.set_torrent_session_down(human_size(s.session_down).into());
        b.set_torrent_session_up(human_size(s.session_up).into());
        b.set_torrent_link(self.torrent_link_text().into());
        b.set_torrent_chart_line(line.into());
        b.set_torrent_chart_area(area.into());
        b.set_torrent_ram_label(
            episode
                .map_or_else(|| "In RAM".to_string(), |n| format!("Episode {n} in RAM"))
                .into(),
        );
        b.set_torrent_paused(s.state == State::Paused);
    }

    fn torrent_link_text(&self) -> String {
        if mio_system::wired_up() {
            "Wired".into()
        } else if matches!(
            self.net_status.as_str(),
            "" | "Not connected" | "No Wi-Fi" | "Wi-Fi off"
        ) {
            String::new()
        } else {
            format!("Wi-Fi · {}", self.net_status)
        }
    }

    fn torrent_stops(&self) -> Vec<i32> {
        let open_hash = self.torrents.current.as_ref().map(|c| c.info_hash.as_str());
        let rows = self
            .torrents
            .history
            .iter()
            .filter(|e| Some(e.hash.as_str()) != open_hash)
            .count();
        let mut stops = vec![0];
        if self.torrents.is_open() {
            stops.extend([1, 2]);
        }
        stops.extend((0..rows as i32).map(|i| 10 + i));
        stops
    }

    pub(super) fn input_torrents(&mut self, input: Input) -> Option<Action> {
        let stops = self.torrent_stops();
        let at = stops
            .iter()
            .position(|s| *s == self.torrents.stop)
            .unwrap_or(0);
        match input.key {
            Key::Escape | Key::Backspace => return Some(Action::Back),
            Key::Up | Key::Left => self.torrents.stop = stops[at.saturating_sub(1)],
            Key::Down | Key::Right => self.torrents.stop = stops[(at + 1).min(stops.len() - 1)],
            Key::Enter | Key::Space => match self.torrents.stop {
                0 => self.open_add_sheet(),
                1 => self.torrent_toggle_pause(),
                2 => self.torrent_stop(),
                n if n >= 10 => self.torrent_resume((n - 10) as usize),
                _ => {}
            },
            _ => return None,
        }
        self.sync_torrents();
        None
    }

    pub(super) fn torrent_history_load(&mut self) {
        if self.torrents.history_loaded {
            return;
        }
        self.torrents.history_loaded = true;
        self.torrents.history = torrent_history::load(&*self.store);
    }

    fn torrent_history_add(&mut self, current: &Current) {
        self.torrent_history_load();
        let link = match &current.link {
            Link::Magnet(m) => m.clone(),
            Link::Hash(h) => format!("magnet:?xt=urn:btih:{h}"),
            Link::Url { url, .. } => url.clone(),
            Link::File(bytes) => {
                if let Err(e) = self
                    .store
                    .set_blob(&torrent_history::blob_name(&current.info_hash), bytes)
                {
                    eprintln!("mio: cannot keep the torrent file: {e:#}");
                }
                current.info_hash.clone()
            }
        };
        let title = current
            .target
            .as_ref()
            .map_or_else(|| current.title.clone(), |t| t.title.clone());
        let entry = HistoryEntry {
            show: current.show,
            title,
            episode: current.key.0.clone(),
            link,
            hash: current.info_hash.clone(),
            file: current.file_index,
            size: current.total_size,
            date: now(),
            wanted: current.target.as_ref().map(|t| t.wanted.into()),
            episodes: Vec::new(),
        };
        match torrent_history::record(&*self.store, entry) {
            Ok(recorded) => self.torrents.history = recorded.entries,
            Err(e) => eprintln!("mio: cannot save the torrent history: {e:#}"),
        }
    }

    fn history_link(&self, entry: &HistoryEntry) -> Link {
        if entry.link.starts_with("magnet:") {
            return Link::Magnet(entry.link.clone());
        }
        if entry.link.starts_with("http") {
            return Link::Url {
                url: entry.link.clone(),
                hash: Some(entry.hash.clone()),
            };
        }
        match self
            .store
            .blob(&torrent_history::blob_name(&entry.hash))
            .ok()
            .flatten()
        {
            Some(bytes) if !bytes.is_empty() => Link::File(bytes),
            _ => Link::Hash(entry.hash.clone()),
        }
    }

    pub(super) fn torrent_resume(&mut self, index: usize) {
        self.torrent_history_load();
        let open_hash = self.torrents.current.as_ref().map(|c| c.info_hash.clone());
        let entry = self
            .torrents
            .history
            .iter()
            .filter(|e| Some(&e.hash) != open_hash.as_ref())
            .nth(index)
            .cloned();
        if let Some(entry) = entry {
            self.torrent_reopen(&entry, None);
        }
    }

    pub(super) fn torrent_resume_key(&mut self, key: &MediaKey) {
        self.torrent_history_load();
        let found =
            torrent_history::find_episode(&self.torrents.history, &key.0).map(|(show, played)| {
                let mut torrent = show.clone();
                torrent.link = played.link.clone();
                torrent.hash = played.hash.clone();
                torrent.file = played.file;
                let target = key.parse_al().map(|(id, episode)| Target {
                    show: id,
                    title: show.title.clone(),
                    wanted: played.wanted.map_or(
                        Wanted {
                            episode,
                            ..Wanted::default()
                        },
                        Wanted::from,
                    ),
                    choice: None,
                    source: String::new(),
                });
                (torrent, target)
            });
        if let Some((torrent, target)) = found {
            self.torrent_reopen(&torrent, target);
        } else if let Some((show, episode)) = key.parse_al() {
            self.open_find(show, episode, true);
        } else {
            self.push_toast(Toast::new(
                Kind::Warn,
                "magnet",
                "This torrent is not in the history any more",
            ));
        }
    }

    fn torrent_reopen(&mut self, entry: &HistoryEntry, target: Option<Target>) {
        let engine = self.torrent_engine();
        let link = self.history_link(entry);
        self.torrents.reset_sheet();
        self.torrents.link = Some(link.clone());
        self.torrents.hash = link.info_hash();
        self.torrents.waiting = true;
        let token = self.torrents.token;
        self.torrents.reopen = target.is_none().then_some((token, entry.file));
        self.torrents.target = target;
        let handle = engine.open(link, move |result| {
            post(move |app| app.torrent_meta(token, result));
        });
        self.torrents.resolving = Some(handle);
        self.push_toast(Toast::new(Kind::Info, "magnet", "Opening torrent").key("torrent-open"));
    }

    fn lookup_torrent_show(&mut self, meta: &Meta) {
        let files = meta.videos().map(|f| FileEntry {
            path: PathBuf::from(&f.path),
            size: f.size,
        });
        if let Some(series) = build_library(files).series.first() {
            self.meta.lookup_extra(series);
        }
    }

    pub(super) fn migrate_torrent_keys(&mut self) {
        let mut files: Vec<(String, usize, String)> = Vec::new();
        if let Some(meta) = &self.torrents.meta {
            files.extend(
                meta.videos()
                    .map(|f| (meta.info_hash.clone(), f.index, f.path.clone())),
            );
        }
        if let Some(c) = &self.torrents.current {
            files.extend(
                c.files
                    .iter()
                    .map(|f| (c.info_hash.clone(), f.index, f.path.clone())),
            );
        }
        let moves = key_moves(&self.meta, files);
        if moves.is_empty() {
            return;
        }
        match mio_store::keys::migrate(&**self.aliases.inner(), &moves) {
            Ok(0) => {}
            Ok(_) => self.rebuild_home(),
            Err(e) => {
                eprintln!("mio: cannot move the progress of a torrent to episode keys: {e:#}")
            }
        }
        match torrent_history::rekey(&*self.store, &moves) {
            Ok(true) => self.torrents.history = torrent_history::load(&*self.store),
            Ok(false) => {}
            Err(e) => eprintln!("mio: cannot move the torrent history to episode keys: {e:#}"),
        }
        for (old, new) in &moves {
            if let Some(c) = &mut self.torrents.current
                && c.key == *old
                && let Some((show, _)) = new.parse_al()
            {
                c.key = new.clone();
                c.show = show;
            }
            if let Some(p) = &mut self.playing
                && p.stream
                && p.key == *old
            {
                p.key = new.clone();
            }
        }
    }

    fn stream_key(
        &self,
        hash: &str,
        path: &str,
        file: usize,
        target: Option<&Target>,
    ) -> (MediaKey, i64) {
        file_key(&self.meta, hash, path, file, target)
    }

    fn stream_header(&self, current: &Current) -> ((String, String), Option<usize>) {
        let Some(t) = &current.target else {
            let next = next_file(&current.files, current.file_index);
            let header = self.hand_added_header(&current.key, &current.title);
            return (header, next);
        };
        let next = next_target(t)
            .and_then(|n| pick_episode(&current.files, n.wanted))
            .filter(|f| *f != current.file_index);
        ((t.title.clone(), format!("E{}", t.wanted.episode)), next)
    }

    fn hand_added_header(&self, key: &MediaKey, fallback: &str) -> (String, String) {
        let known = key
            .parse_al()
            .and_then(|(id, n)| Some((self.meta.by_id(id)?.title().to_owned(), n)));
        match known {
            Some((title, n)) => (title, format!("E{n}")),
            None => (fallback.to_owned(), String::new()),
        }
    }

    pub(super) fn torrent_next_header(&self, file: usize) -> (String, String) {
        let Some(current) = self.torrents.current.as_ref() else {
            return (String::new(), String::new());
        };
        match current.target.as_ref() {
            Some(t) => next_target(t).map_or((String::new(), String::new()), |n| {
                (t.title.clone(), format!("E{}", n.wanted.episode))
            }),
            None => {
                let Some(entry) = current.files.iter().find(|f| f.index == file) else {
                    return (String::new(), String::new());
                };
                let (key, _) = self.stream_key(&current.info_hash, &entry.path, file, None);
                self.hand_added_header(&key, file_name(&entry.path))
            }
        }
    }

    pub(super) fn torrent_next_key(&self, file: usize) -> Option<MediaKey> {
        let current = self.torrents.current.as_ref()?;
        match current.target.as_ref() {
            Some(t) => next_target(t).map(|n| MediaKey::al(n.show, n.wanted.episode)),
            None => {
                let entry = current.files.iter().find(|f| f.index == file)?;
                Some(
                    self.stream_key(&current.info_hash, &entry.path, file, None)
                        .0,
                )
            }
        }
    }

    pub(super) fn torrent_play_episode(&mut self, episode: u32) -> bool {
        let Some(mut current) = self.torrents.current.clone() else {
            return false;
        };
        let Some(target) = current.target.clone() else {
            return false;
        };
        let wanted = Wanted {
            episode,
            absolute: target
                .wanted
                .absolute
                .and_then(|a| (a + episode).checked_sub(target.wanted.episode)),
            ..target.wanted
        };
        let Some(file) =
            pick_episode(&current.files, wanted).filter(|file| *file != current.file_index)
        else {
            return false;
        };
        current.key = MediaKey::al(target.show, episode);
        current.target = Some(Target { wanted, ..target });
        self.torrent_switch_file(current, file);
        true
    }

    pub(super) fn torrent_play_next(&mut self, file: usize) {
        let Some(mut current) = self.torrents.current.clone() else {
            return;
        };
        let Some(entry) = current.files.iter().find(|f| f.index == file).cloned() else {
            return;
        };
        match current.target.as_ref() {
            Some(t) => {
                let Some(next) = next_target(t) else { return };
                current.key = MediaKey::al(next.show, next.wanted.episode);
                current.target = Some(next);
            }
            None => {
                (current.key, current.show) =
                    self.stream_key(&current.info_hash, &entry.path, file, None);
            }
        }
        self.torrent_switch_file(current, file);
    }

    fn torrent_switch_file(&mut self, mut current: Current, file: usize) {
        let Some(entry) = current.files.iter().find(|f| f.index == file).cloned() else {
            return;
        };
        current.file_index = file;
        current.file_name = file_name(&entry.path).to_owned();
        current.file_size = entry.size;
        self.torrents.stream += 1;
        let stream = self.torrents.stream;
        let Some(engine) = &self.torrents.engine else {
            return;
        };
        engine.stream(file, move |result| {
            post(move |app| app.torrent_stream_ready(stream, current, result));
        });
    }

    fn torrent_no_episode(&mut self) {
        self.push_toast(Toast::new(
            Kind::Warn,
            "magnet",
            "This episode is not in this torrent",
        ));
    }

    pub(super) fn files_picked(&mut self, index: usize) {
        self.files_select(index);
    }
}

fn next_target(t: &Target) -> Option<Target> {
    let episode = t.wanted.episode + 1;
    if t.wanted.episode_count.is_some_and(|count| episode > count) {
        return None;
    }
    let wanted = Wanted {
        episode,
        absolute: t.wanted.absolute.map(|a| a + 1),
        ..t.wanted
    };
    Some(Target {
        wanted,
        ..t.clone()
    })
}

fn move_focus(at: i32, key: Key) -> i32 {
    match (at, key) {
        (FIELD, Key::Down) => FILE,
        (FILE, Key::Up) => FIELD,
        (FILE, Key::Down) => PLAY,
        (CANCEL, Key::Up) => FILE,
        (CANCEL, Key::Right | Key::Down) => PLAY,
        (PLAY, Key::Up) => FILE,
        (PLAY, Key::Left) => CANCEL,
        (focus, _) => focus,
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Overlay>();
    g.on_link_tapped(|| {
        with_app(App::torrent_field_tapped);
    });
    g.on_pick_file(|| {
        with_app(App::torrent_pick_file);
    });
    g.on_play_link(|| {
        with_app(App::torrent_play_link);
    });
    g.on_osk_typed(|text| {
        with_app(|a| a.sheet_osk_typed(text.as_str()));
    });
    g.on_osk_close(|| {
        with_app(App::sheet_osk_close);
    });
    g.on_file_picked(|i| {
        with_app(|a| a.files_picked(i as usize));
    });
    g.on_play_file(|| {
        with_app(App::torrent_play_chosen);
    });
    let b = ui.global::<Browse>();
    b.on_torrent_add(|| {
        with_app(App::open_add_sheet);
    });
    b.on_torrent_pause(|| {
        with_app(App::torrent_toggle_pause);
    });
    b.on_torrent_stop(|| {
        with_app(App::torrent_stop);
    });
    b.on_torrent_resume(|i| {
        with_app(|a| a.torrent_resume(i as usize));
    });
}

fn file_key(
    meta: &crate::meta::Meta,
    hash: &str,
    path: &str,
    file: usize,
    target: Option<&Target>,
) -> (MediaKey, i64) {
    if let Some(t) = target {
        return (MediaKey::al(t.show, t.wanted.episode), t.show);
    }
    if let Some(found) = meta.torrent_file_key(file_name(path)) {
        return found;
    }
    (watch_key(hash, file), 0)
}

fn key_moves(
    meta: &crate::meta::Meta,
    files: Vec<(String, usize, String)>,
) -> Vec<(MediaKey, MediaKey)> {
    let mut moves = Vec::new();
    for (hash, index, path) in files {
        let Some((key, _)) = meta.torrent_file_key(file_name(&path)) else {
            continue;
        };
        let pair = (watch_key(&hash, index), key);
        if !moves.contains(&pair) {
            moves.push(pair);
        }
    }
    moves
}

impl Torrents {
    fn metadata_failed(&mut self, reopen: bool) -> (bool, Option<Target>) {
        self.failed = true;
        self.hash = None;
        let toast = reopen || self.target.is_some();
        (toast, self.target.take())
    }
}

fn save_choice(store: &dyn Store, target: &Target) {
    if let Some(choice) = &target.choice {
        let _ = store.set_setting(&App::last_key(target.show), choice);
    }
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

    use super::*;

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
        }));
        let mut meta = crate::meta::Meta::default();
        meta.lookup_extra(&torrent.series[0]);
        meta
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
    fn ram_text_uses_one_unit() {
        assert_eq!(ram_text(1_288_490_189, 3_650_722_201), "1.2 / 3.4 GB RAM");
        assert_eq!(ram_text(10 << 20, 96 << 20), "10.0 / 96.0 MB RAM");
    }

    #[test]
    fn the_chart_is_a_ribbon_and_an_area() {
        let samples: VecDeque<u64> = (0..120).map(|i| (i % 7) * 1_000_000).collect();
        let (line, area) = chart_paths(&samples);
        assert!(line.starts_with("M ") && line.ends_with(" Z"));
        assert!(area.starts_with("M ") && area.ends_with(" Z"));
        assert_eq!(line.matches(" L ").count(), 2 * 120 - 1);
        let (empty, _) = chart_paths(&VecDeque::new());
        assert!(empty.contains("L "));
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
