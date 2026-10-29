use std::collections::VecDeque;
use std::fmt::Write as _;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use animeos_core::media::MediaKey;
use animeos_core::parse::parse_filename;
use animeos_core::resume::{Progress, ResumeState, classify};
use animeos_torrent::stats::{MAP_AHEAD, MAP_BEHIND, MAP_PLAYHEAD};
use animeos_torrent::{Budget, Config, Engine, FileMeta, Link, Meta, OpenHandle, State, Stats};
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Image, ModelRc, SharedString, TimerMode, VecModel};

use super::{App, post, with_app};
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
const HISTORY_MAX: usize = 50;
const MAX_TORRENT_FILE: u64 = 16 << 20;
const HISTORY_BLOB: &str = "torrent-history";

const FIELD: i32 = 0;
const PASTE: i32 = 1;
const FILE: i32 = 2;
const CANCEL: i32 = 3;
const PLAY: i32 = 4;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HistoryEntry {
    hash: String,
    title: String,
    size: u64,
    date: i64,
    file: usize,
    magnet: Option<String>,
}

struct Current {
    title: String,
    link: Link,
    info_hash: String,
    file_index: usize,
    file_name: String,
    file_size: u64,
    total_size: u64,
    videos: usize,
    position: f64,
    duration: f64,
}

pub(super) struct Torrents {
    engine: Option<Engine>,
    budget: Budget,
    text: String,
    file: Option<Vec<u8>>,
    link: Option<Link>,
    hash: Option<String>,
    osk: bool,
    focus: i32,
    token: u64,
    resolving: Option<OpenHandle>,
    waiting: bool,
    failed: bool,
    failed_reason: String,
    meta: Option<Meta>,
    videos: Vec<FileMeta>,
    chosen: usize,
    return_to: Screen,
    reopen: Option<(u64, usize)>,
    current: Option<Current>,
    stats: Stats,
    samples: VecDeque<u64>,
    timer: slint::Timer,
    pushed_speed: String,
    stop: i32,
    history: Vec<HistoryEntry>,
    history_loaded: bool,
}

impl Torrents {
    pub(super) fn new() -> Self {
        Self {
            engine: None,
            budget: Budget::detect(),
            text: String::new(),
            file: None,
            link: None,
            hash: None,
            osk: false,
            focus: FIELD,
            token: 0,
            resolving: None,
            waiting: false,
            failed: false,
            failed_reason: "".to_owned(),
            meta: None,
            videos: Vec::new(),
            chosen: 0,
            return_to: Screen::Home,
            reopen: None,
            current: None,
            stats: Stats::default(),
            samples: VecDeque::new(),
            timer: slint::Timer::default(),
            pushed_speed: String::new(),
            stop: 0,
            history: Vec::new(),
            history_loaded: false,
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.current.is_some()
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
        self.token += 1;
        self.text.clear();
        self.file = None;
        self.link = None;
        self.hash = None;
        self.osk = false;
        self.focus = FIELD;
        self.waiting = false;
        self.failed = false;
        self.failed_reason = "".to_owned();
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
    MediaKey(format!("bt:{info_hash}:{file_index}"))
}

pub(super) fn parse_watch_key(key: &str) -> Option<(String, usize)> {
    let rest = key.strip_prefix("bt:")?;
    let (hash, file) = rest.split_once(':')?;
    Some((hash.to_owned(), file.parse().ok()?))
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
    format!("{:.1} / {:.1} {unit} RAM", used as f64 / size, budget as f64 / size)
}

fn speed_text(bps: u64) -> String {
    if bps == 0 { "0 kB/s".into() } else { format_speed(bps) }
}

fn ago(date: i64, now: i64) -> String {
    let offset = animeos_system::timezone::offset_minutes() * 60;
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
            let window = &samples.iter().copied().skip(from).take(to - from + 1).collect::<Vec<_>>();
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
    fn torrent_engine(&mut self) -> Engine {
        if self.torrents.engine.is_none() {
            let mut budget = Budget::detect();
            if let Some(mb) = std::env::var("ANIMEOS_TORRENT_BUDGET_MB")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
            {
                budget.torrent_bytes = mb << 20;
            }
            self.torrents.budget = budget;
            let cfg = Config {
                budget_bytes: budget.torrent_bytes,
                ..Config::default()
            };
            self.torrents.engine = Some(Engine::start(cfg));
        }
        self.torrents.engine.clone().expect("engine was just started")
    }

    fn ram_free_text(&self) -> String {
        format!("{} RAM free", human_size(self.torrents.budget.torrent_bytes))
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
        let failed_reason = t.failed_reason.clone();
        let (size, free) = if let Some(meta) = &t.meta {
            let size = if meta.videos().next().is_some() { human_size(meta.total_size) } else { "No video".into() };
            (size, format!("· {ram}"))
        } else if t.failed {
            (format!("No answer: {0}", failed_reason).into(), String::new())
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
                self.torrents.meta = Some(meta);
                if let Some((_, file)) = reopen {
                    self.torrent_play(file);
                    return;
                }
            }
            Err(e) => {
                eprintln!("animeos: torrent metadata: {e}");
                self.torrents.failed = true;
                self.torrents.failed_reason = e;
                self.torrents.hash = None;
                if reopen.is_some() {
                    self.push_toast(Toast::new(Kind::Warn, "magnet", "Could not reach this torrent"));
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

    pub(super) fn torrent_paste(&mut self) {
        let Some(text) = arboard::Clipboard::new().and_then(|mut c| c.get_text()).ok() else {
            return;
        };
        let text = text.trim();
        if text.is_empty() || text.len() > 8192 {
            return;
        }
        self.torrents.text = text.to_owned();
        self.add_text_changed();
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
        let name = path.file_stem().map_or_else(String::new, |n| n.to_string_lossy().replace(['&', '#', ' '], "+"));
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
        let Some(meta) = &self.torrents.meta else { return };
        let mut videos: Vec<FileMeta> = meta.videos().cloned().collect();
        match videos.len() {
            0 => {}
            1 => self.torrent_play(videos[0].index),
            _ => {
                videos.sort_by(|a, b| animeos_sources::local::natural_cmp(&a.path, &b.path));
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
        let progress = record.map(|r| Progress { position: r.position, duration: r.duration });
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
        let (Some(meta), g) = (&self.torrents.meta, ui.global::<Overlay>()) else { return };
        let rows: Vec<TorrentFileData> = self
            .torrents
            .videos
            .iter()
            .map(|f| TorrentFileData {
                episode: episode_number(file_name(&f.path)).map_or_else(String::new, |n| format!("E{n}")).into(),
                name: file_name(&f.path).into(),
                size: human_size(f.size).into(),
                watched: self.torrent_watched(&meta.info_hash, f.index),
            })
            .collect();
        g.set_files_name(meta.name.clone().into());
        g.set_files_summary(format!("· {} files · {}", rows.len(), human_size(meta.total_size)).into());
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
                PASTE => self.torrent_paste(),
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
        let Some(input) = input::parse(text, false) else { return };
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
        match input.key {
            Key::Char(c) => t.text.push(c),
            Key::Backspace => {
                t.text.pop();
            }
            _ => return,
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
        let (Some(meta), Some(link)) = (self.torrents.meta.clone(), self.torrents.link.clone()) else { return };
        let Some(file) = meta.files.iter().find(|f| f.index == file_index).cloned() else { return };
        let engine = self.torrent_engine();
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(0);
        }
        let videos = meta.videos().count();
        let title = if meta.name.is_empty() { file_name(&file.path).to_owned() } else { meta.name.clone() };
        let current = Current {
            title,
            link,
            info_hash: meta.info_hash.clone(),
            file_index,
            file_name: file_name(&file.path).to_owned(),
            file_size: file.size,
            total_size: meta.total_size,
            videos,
            position: 0.0,
            duration: 0.0,
        };
        let reopened = std::mem::take(&mut self.torrents.resolving);
        drop(reopened);
        self.torrents.waiting = false;
        engine.stream(file_index, move |result| {
            post(move |app| app.torrent_stream_ready(current, result));
        });
    }

    fn torrent_stream_ready(&mut self, current: Current, result: Result<String, String>) {
        let url = match result {
            Ok(url) => url,
            Err(e) => {
                eprintln!("animeos: cannot stream the torrent: {e}");
                self.push_toast(Toast::new(Kind::Warn, "magnet", "Could not start this torrent"));
                return;
            }
        };
        self.torrent_history_add(&current);
        let spec = super::StreamSpec {
            url,
            title: current.file_name.clone(),
            file_index: current.file_index,
            info_hash: current.info_hash.clone(),
        };
        self.torrents.samples.clear();
        self.torrents.stats = Stats::default();
        self.torrents.current = Some(current);
        self.torrents.reset_sheet_keep_current();
        self.begin(super::Playable::Stream(spec), None);
        self.sync_rail_torrents();
        self.retime_torrents();
    }

    pub(super) fn feed_torrent_position(&mut self) {
        let (position, duration) = (self.player.position(), self.pstate.duration);
        let (Some(engine), Some(current)) = (&self.torrents.engine, &mut self.torrents.current) else { return };
        if let Some(position) = position {
            current.position = position;
            current.duration = duration;
            engine.set_playback_time(position, duration);
        }
    }

    pub(super) fn torrent_playing(&self) -> bool {
        matches!(&self.playing, Some(p) if p.key.0.starts_with("bt:"))
    }

    pub(super) fn torrent_toggle_pause(&mut self) {
        let Some(engine) = &self.torrents.engine else { return };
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
            Screen::Player => self.view.overlay_shown,
            _ => true,
        }
    }

    pub(super) fn retime_torrents(&mut self) {
        let want = self.torrents.is_open() && self.torrent_data_visible();
        let running = self.torrents.timer.running();
        if want && !running {
            self.torrents.timer.start(TimerMode::Repeated, STATS_EVERY, || {
                with_app(App::torrent_tick);
            });
            self.torrent_tick();
        } else if !want && running {
            self.torrents.timer.stop();
        }
    }

    fn torrent_tick(&mut self) {
    self.feed_torrent_position();
        let Some(engine) = &self.torrents.engine else { return };
        let stats = engine.stats();
        self.torrents.samples.push_back(stats.down_bps);
        while self.torrents.samples.len() > SAMPLES {
            self.torrents.samples.pop_front();
        }
        self.torrents.stats = stats;
        if self.screen == Screen::Torrents {
            self.sync_torrents();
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

    fn torrent_cover(&self, title: &str) -> Image {
        let parsed = parse_filename(title);
        let show = self.meta.titled(&parsed.title);
        show.map_or_else(Image::default, |s| self.meta.image(&s.cover, animeos_anilist::ArtKind::Cover))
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
                format!("{} playhead · {min} min buffered", crate::fmt::time(current.position))
            }
            (true, _) => format!("{} playhead", crate::fmt::time(current.position)),
            _ => String::new(),
        };
        b.set_torrent_active(true);
        b.set_torrent_title(current.title.clone().into());
        b.set_torrent_cover_art(self.torrent_cover(&current.title));
        b.set_torrent_state(label.into());
        b.set_torrent_state_icon(icon(glyph));
        b.set_torrent_batch(if current.videos > 1 { format!("Batch · {} files", current.videos) } else { String::new() }.into());
        b.set_torrent_indexer(SharedString::new());
        b.set_torrent_meta(match episode {
            Some(n) => format!("Episode {n} · {}", human_size(current.total_size)),
            None => human_size(current.total_size),
        }.into());
        b.set_torrent_down(speed_text(s.down_bps).into());
        b.set_torrent_up(speed_text(s.up_bps).into());
        b.set_torrent_peers(if s.peers == 1 { "1 peer".to_string() } else { format!("{} peers", s.peers) }.into());
        b.set_torrent_memory(ram_text(s.ram_used, s.ram_budget.max(1)).into());
        b.set_torrent_pieces(ModelRc::new(VecModel::from(pieces)));
        b.set_torrent_playhead(playhead.into());
        b.set_torrent_duration(if duration > 0.0 { crate::fmt::time(duration) } else { String::new() }.into());
        b.set_torrent_session_down(human_size(s.session_down).into());
        b.set_torrent_session_up(human_size(s.session_up).into());
        b.set_torrent_link(self.torrent_link_text().into());
        b.set_torrent_chart_line(line.into());
        b.set_torrent_chart_area(area.into());
        b.set_torrent_ram_label(episode.map_or_else(|| "In RAM".to_string(), |n| format!("Episode {n} in RAM")).into());
        b.set_torrent_paused(s.state == State::Paused);
    }

    fn torrent_link_text(&self) -> String {
        if animeos_system::wired_up() {
            "Wired".into()
        } else if matches!(self.net_status.as_str(), "" | "Not connected" | "No Wi-Fi") {
            String::new()
        } else {
            format!("Wi-Fi · {}", self.net_status)
        }
    }

    fn torrent_stops(&self) -> Vec<i32> {
        let open_hash = self.torrents.current.as_ref().map(|c| c.info_hash.as_str());
        let rows = self.torrents.history.iter().filter(|e| Some(e.hash.as_str()) != open_hash).count();
        let mut stops = vec![0];
        if self.torrents.is_open() {
            stops.extend([1, 2]);
        }
        stops.extend((0..rows as i32).map(|i| 10 + i));
        stops
    }

    pub(super) fn input_torrents(&mut self, input: Input) -> Option<Action> {
        let stops = self.torrent_stops();
        let at = stops.iter().position(|s| *s == self.torrents.stop).unwrap_or(0);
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

    fn torrent_history_load(&mut self) {
        if self.torrents.history_loaded {
            return;
        }
        self.torrents.history_loaded = true;
        let bytes = self.store.blob(HISTORY_BLOB).ok().flatten();
        if let Some(entries) = bytes.and_then(|b| serde_json::from_slice::<Vec<HistoryEntry>>(&b).ok()) {
            self.torrents.history = entries;
        }
    }

    fn torrent_history_save(&self) {
        match serde_json::to_vec(&self.torrents.history) {
            Ok(bytes) => {
                if let Err(e) = self.store.set_blob(HISTORY_BLOB, &bytes) {
                    eprintln!("animeos: cannot save the torrent history: {e:#}");
                }
            }
            Err(e) => eprintln!("animeos: cannot save the torrent history: {e}"),
        }
    }

    fn torrent_blob_name(hash: &str) -> String {
        format!("torrent-{hash}")
    }

    fn torrent_history_add(&mut self, current: &Current) {
        self.torrent_history_load();
        let magnet = match &current.link {
            Link::Magnet(m) => Some(m.clone()),
            Link::Hash(h) => Some(format!("magnet:?xt=urn:btih:{h}")),
            Link::File(bytes) => {
                if let Err(e) = self.store.set_blob(&Self::torrent_blob_name(&current.info_hash), bytes) {
                    eprintln!("animeos: cannot keep the torrent file: {e:#}");
                }
                None
            }
        };
        let history = &mut self.torrents.history;
        history.retain(|e| e.hash != current.info_hash);
        history.insert(
            0,
            HistoryEntry {
                hash: current.info_hash.clone(),
                title: current.title.clone(),
                size: current.total_size,
                date: now(),
                file: current.file_index,
                magnet,
            },
        );
        for dropped in history.split_off(history.len().min(HISTORY_MAX)) {
            if dropped.magnet.is_none() {
                let _ = self.store.set_blob(&Self::torrent_blob_name(&dropped.hash), &[]);
            }
        }
        self.torrent_history_save();
    }

    fn history_link(&self, entry: &HistoryEntry) -> Link {
        if let Some(m) = &entry.magnet {
            return Link::Magnet(m.clone());
        }
        match self.store.blob(&Self::torrent_blob_name(&entry.hash)).ok().flatten() {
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
            self.torrent_reopen(&entry);
        }
    }

    pub(super) fn torrent_resume_key(&mut self, hash: &str, file: usize) {
        self.torrent_history_load();
        let entry = self.torrents.history.iter().find(|e| e.hash == hash).cloned().map(|mut e| {
            e.file = file;
            e
        });
        match entry {
            Some(entry) => self.torrent_reopen(&entry),
            None => self.push_toast(Toast::new(Kind::Warn, "magnet", "This torrent is not in the history any more")),
        }
    }

    fn torrent_reopen(&mut self, entry: &HistoryEntry) {
        let engine = self.torrent_engine();
        let link = self.history_link(entry);
        self.torrents.reset_sheet();
        self.torrents.link = Some(link.clone());
        self.torrents.hash = link.info_hash();
        self.torrents.waiting = true;
        let token = self.torrents.token;
        self.torrents.reopen = Some((token, entry.file));
        let handle = engine.open(link, move |result| {
            post(move |app| app.torrent_meta(token, result));
        });
        self.torrents.resolving = Some(handle);
        self.push_toast(Toast::new(Kind::Info, "magnet", "Opening torrent").key("torrent-open"));
    }

    pub(super) fn files_picked(&mut self, index: usize) {
        self.files_select(index);
    }
}

fn move_focus(at: i32, key: Key) -> i32 {
    match (at, key) {
        (FIELD, Key::Down | Key::Right) => PASTE,
        (PASTE, Key::Right) => FILE,
        (PASTE | FILE, Key::Up) => FIELD,
        (PASTE, Key::Down) => CANCEL,
        (FILE, Key::Left) => PASTE,
        (FILE, Key::Down) => PLAY,
        (CANCEL, Key::Up) => PASTE,
        (CANCEL, Key::Right | Key::Down) => PLAY,
        (PLAY, Key::Up) => FILE,
        (PLAY, Key::Left) => CANCEL,
        (focus, _) => focus,
    }
}

impl Torrents {
    fn reset_sheet_keep_current(&mut self) {
        self.token += 1;
        self.text.clear();
        self.file = None;
        self.link = None;
        self.hash = None;
        self.osk = false;
        self.focus = FIELD;
        self.waiting = false;
        self.failed = false;
        self.failed_reason = "".to_owned();
        self.meta = None;
        self.reopen = None;
        self.resolving = None;
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Overlay>();
    g.on_link_tapped(|| {
        with_app(App::torrent_field_tapped);
    });
    g.on_paste(|| {
        with_app(App::torrent_paste);
    });
    g.on_pick_file(|| {
        with_app(App::torrent_pick_file);
    });
    g.on_play_link(|| {
        with_app(App::torrent_play_link);
    });
    g.on_osk_typed(|text| {
        with_app(|a| a.torrent_osk_typed(text.as_str()));
    });
    g.on_osk_close(|| {
        with_app(App::torrent_osk_close);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_keys_round_trip() {
        let key = watch_key("abc123", 4);
        assert_eq!(key.0, "bt:abc123:4");
        assert_eq!(parse_watch_key(&key.0), Some(("abc123".into(), 4)));
        assert_eq!(parse_watch_key("D:/anime/a.mkv"), None);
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
        assert_eq!(move_focus(FIELD, Key::Down), PASTE);
        assert_eq!(move_focus(PASTE, Key::Right), FILE);
        assert_eq!(move_focus(FILE, Key::Down), PLAY);
        assert_eq!(move_focus(PLAY, Key::Left), CANCEL);
        assert_eq!(move_focus(CANCEL, Key::Up), PASTE);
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

impl App {
    pub(crate) fn snap_torrent_link(&mut self, text: String) {
        if self.sheet() != ADD {
            return;
        }
        self.torrents.text = text;
        self.add_text_changed();
    }
}
