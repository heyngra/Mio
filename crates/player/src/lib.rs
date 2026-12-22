pub mod hwdec;
mod mpv;
mod probe;
mod thumbs;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Result;
use mio_core::chapters::Chapter;
use mpv::{Event, ObserveKind, Value};

pub use mpv::{GlResolver, NativeDisplay};
pub use probe::{MediaInfo, ProbeRequest, Prober};
pub use thumbs::{Frame, Thumbnailer};

use mpv::Player as Mpv;

#[derive(Debug, Clone)]
pub struct PlayerConfig {
    pub hwdec: String,
    pub mute: bool,
    pub loop_file: bool,
    pub video_sync: String,
}

impl Default for PlayerConfig {
    fn default() -> Self {
        Self {
            hwdec: "auto-safe".into(),
            mute: false,
            loop_file: false,
            video_sync: "display-resample".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Audio,
    Sub,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub id: i64,
    pub kind: TrackKind,
    pub title: Option<String>,
    pub lang: Option<String>,
    pub codec: Option<String>,
    pub default: bool,
    pub external: bool,
    pub channels: Option<u32>,
    pub styled: bool,
}

#[derive(Debug, Clone, Default)]
pub struct State {
    pub loaded: bool,
    pub ended: bool,
    pub paused: bool,
    pub duration: f64,
    pub error: Option<String>,
    pub audio_tracks: Arc<Vec<Track>>,
    pub sub_tracks: Arc<Vec<Track>>,
    pub audio_id: Option<i64>,
    pub sub_id: Option<i64>,
    pub styled_subs: Arc<Vec<i64>>,
    pub chapters: Arc<Vec<Chapter>>,
    pub buffering: bool,
    pub buffer_percent: u8,
    pub seeking: bool,
}

impl State {
    fn reset_for_load(&mut self) {
        *self = Self {
            paused: self.paused,
            ..Self::default()
        };
    }
}

#[derive(Clone)]
pub struct Player {
    inner: Arc<Inner>,
}

const PLAYING_POLL: f64 = 0.25;
const IDLE_POLL: f64 = 3600.0;
const SETTLE_POLL: f64 = 0.05;
const INFO_RETRIES: u32 = 40;
const SEEK_SETTLE: Duration = Duration::from_millis(1500);
const RUN_GAP: f64 = 3.0;
const RUN_JITTER: f64 = 0.5;
const RUNS_KEPT: usize = 64;

fn extend_runs(runs: &mut Vec<(f64, f64)>, at: f64, restarted: bool) {
    match runs.last_mut() {
        Some(run) if !restarted && at >= run.1 - RUN_JITTER && at - run.1 <= RUN_GAP => {
            run.1 = run.1.max(at);
        }
        _ => {
            if runs.len() >= RUNS_KEPT {
                runs.remove(0);
            }
            runs.push((at, at));
        }
    }
}

struct Inner {
    core: Arc<Core>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

struct Core {
    mpv: Mpv,
    state: Mutex<Arc<State>>,
    info: Mutex<Info>,
    position: AtomicU64,
    runs: Mutex<Vec<(f64, f64)>>,
    cached: AtomicU64,
    playing: AtomicBool,
    video_logged: AtomicBool,
    quit: AtomicBool,
    commands: Mutex<VecDeque<Command>>,
    pending_subs: Mutex<Vec<SubSource>>,
    events_pending: AtomicBool,
    frame_pending: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

struct SubSource {
    text: String,
    title: String,
    lang: Option<String>,
}

#[derive(Default)]
struct Info {
    hwdec: Option<String>,
    container_fps: Option<f64>,
    codec: Option<(String, String)>,
}

enum Command {
    Load {
        path: std::ffi::OsString,
        start: f64,
        cache: Option<u64>,
    },
    Stop,
    AddSub(SubSource),
    AddSubFile(std::ffi::OsString),
    Pause(bool),
    SeekRelative(f64),
    SeekAbsolute(f64),
    Audio(Option<i64>),
    Sub(Option<i64>),
    DisplayFps(f64),
    Volume(f64),
    Mute(bool),
    SubVisibility(bool),
    Property(&'static str, String),
    LogLevel(&'static str),
}

fn parse_track_id(s: &str) -> Option<i64> {
    s.trim().parse().ok()
}

fn selected_id(value: &Value) -> Option<i64> {
    match value {
        Value::Str(s) => parse_track_id(s),
        _ => None,
    }
}

fn track_value(id: Option<i64>) -> String {
    id.map_or_else(|| "no".into(), |id| id.to_string())
}

fn parse_flag(s: Option<&str>) -> bool {
    s == Some("yes")
}

fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.is_empty())
}

fn track_kind(s: &str) -> Option<TrackKind> {
    match s {
        "audio" => Some(TrackKind::Audio),
        "sub" => Some(TrackKind::Sub),
        _ => None,
    }
}

fn build_chapters(raw: Vec<(String, f64)>, duration: f64) -> Vec<Chapter> {
    let starts: Vec<f64> = raw.iter().map(|(_, start)| *start).collect();
    raw.into_iter()
        .enumerate()
        .map(|(i, (title, start))| {
            let end = starts.get(i + 1).copied().unwrap_or(duration).max(start);
            Chapter { title, start, end }
        })
        .collect()
}

impl Core {
    fn notify(&self) {
        if !self.events_pending.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
    }

    fn count(&self, name: &str) -> usize {
        self.mpv
            .get_string(name)
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }

    fn selected(&self, name: &str) -> Option<i64> {
        self.mpv.get_string(name).and_then(|s| parse_track_id(&s))
    }

    fn read_tracks(&self, state: &mut State) {
        let mut audio_tracks = Vec::new();
        let mut sub_tracks = Vec::new();
        for i in 0..self.count("track-list/count") {
            let key = |field: &str| format!("track-list/{i}/{field}");
            let Some(kind) = self
                .mpv
                .get_string(&key("type"))
                .and_then(|t| track_kind(&t))
            else {
                continue;
            };
            let Some(id) = self
                .mpv
                .get_string(&key("id"))
                .and_then(|s| parse_track_id(&s))
            else {
                continue;
            };
            let track = Track {
                id,
                kind,
                title: non_empty(self.mpv.get_string(&key("title"))),
                lang: non_empty(self.mpv.get_string(&key("lang"))),
                codec: non_empty(self.mpv.get_string(&key("codec"))),
                default: parse_flag(self.mpv.get_string(&key("default")).as_deref()),
                external: parse_flag(self.mpv.get_string(&key("external")).as_deref()),
                channels: self
                    .mpv
                    .get_string(&key("demux-channel-count"))
                    .and_then(|s| s.trim().parse().ok()),
                styled: state.styled_subs.contains(&id),
            };
            match kind {
                TrackKind::Audio => audio_tracks.push(track),
                TrackKind::Sub => sub_tracks.push(track),
            }
        }
        state.audio_tracks = Arc::new(audio_tracks);
        state.sub_tracks = Arc::new(sub_tracks);
    }

    fn note_styled(&self, state: &mut State) {
        let Some(id) = state.sub_id.filter(|id| !state.styled_subs.contains(id)) else {
            return;
        };
        let Some(header) = self.mpv.get_string("sub-ass-extradata") else {
            return;
        };
        if header.lines().filter(|l| l.starts_with("Style:")).count() >= 2 {
            Arc::make_mut(&mut state.styled_subs).push(id);
            if let Some(track) = Arc::make_mut(&mut state.sub_tracks)
                .iter_mut()
                .find(|t| t.id == id)
            {
                track.styled = true;
            }
        }
    }

    fn read_chapters(&self, state: &mut State) {
        let raw = (0..self.count("chapter-list/count"))
            .map(|i| {
                let title = self
                    .mpv
                    .get_string(&format!("chapter-list/{i}/title"))
                    .unwrap_or_default();
                let start = self
                    .mpv
                    .get_string(&format!("chapter-list/{i}/time"))
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0.0);
                (title, start)
            })
            .collect();
        state.chapters = Arc::new(build_chapters(raw, state.duration));
    }

    fn apply(&self, state: &mut State, event: Event) -> bool {
        match event {
            Event::Log(line) => {
                eprintln!("mpv: {line}");
                return false;
            }
            Event::FileLoaded => {
                state.loaded = true;
                state.ended = false;
                let waiting: Vec<SubSource> = self.pending_subs.lock().unwrap().drain(..).collect();
                for sub in &waiting {
                    self.add_sub(sub);
                }
                self.read_tracks(state);
                self.read_chapters(state);
                state.audio_id = self.selected("aid");
                state.sub_id = self.selected("sid");
                self.note_styled(state);
            }
            Event::PlaybackRestart => {
                self.note_styled(state);
                if !self.video_logged.swap(true, Ordering::AcqRel) {
                    self.log_video();
                }
            }
            Event::EndFile { eof, error } => match error {
                Some(e) => state.error = Some(e),
                None if state.loaded => state.ended |= eof,
                None => {}
            },
            Event::Shutdown => return false,
            Event::Property { name, value } => match (name.as_str(), value) {
                ("pause", Value::Bool(v)) => state.paused = v,
                ("duration", value) => {
                    state.duration = if let Value::F64(v) = value { v } else { 0.0 };
                    self.read_chapters(state);
                }
                ("paused-for-cache", Value::Bool(v)) => state.buffering = v,
                ("seeking", Value::Bool(v)) => state.seeking = v,
                ("cache-buffering-state", Value::F64(v)) => {
                    state.buffer_percent = v.clamp(0.0, 100.0) as u8;
                }
                ("eof-reached", Value::Bool(true)) => state.ended = true,
                ("eof-reached", Value::Bool(false)) => {
                    if state.loaded {
                        state.ended = false;
                    }
                }
                ("aid", value) => state.audio_id = selected_id(&value),
                ("sid", value) => {
                    state.sub_id = selected_id(&value);
                    self.note_styled(state);
                }
                ("track-list", _) => self.read_tracks(state),
                ("chapter-list", _) => self.read_chapters(state),
                _ => return false,
            },
        }
        true
    }

    fn log_video(&self) {
        let get = |name: &str| self.mpv.get_string(name).unwrap_or_else(|| "-".into());
        eprintln!(
            "mio-player: video {} {}x{} {} hwdec={} colormatrix={} fps={} deinterlace={} deband={} vf={}",
            get("video-codec"),
            get("video-params/w"),
            get("video-params/h"),
            get("video-params/pixelformat"),
            get("hwdec-current"),
            get("video-params/colormatrix"),
            get("container-fps"),
            get("deinterlace"),
            get("deband"),
            get("vf"),
        );
    }

    fn log_drops(&self) {
        let get = |name: &str| self.mpv.get_string(name).unwrap_or_else(|| "-".into());
        if self.mpv.get_f64("container-fps").is_none() {
            return;
        }
        eprintln!(
            "mio-player: frames dropped={} decoder={} delayed={} display-fps={}",
            get("frame-drop-count"),
            get("decoder-frame-drop-count"),
            get("vo-delayed-frame-count"),
            get("display-fps"),
        );
    }

    fn track_run(&self, position: Option<f64>, restarted: bool) {
        let Some(at) = position.filter(|p| p.is_finite()) else {
            return;
        };
        extend_runs(&mut self.runs.lock().unwrap(), at, restarted);
    }

    fn set_position(&self, position: Option<f64>) -> bool {
        let bits = position.unwrap_or(f64::NAN).to_bits();
        self.position.swap(bits, Ordering::AcqRel) != bits
    }

    fn refresh_info(&self) {
        let hwdec = non_empty(self.mpv.get_string("hwdec-current"));
        let container_fps = self.mpv.get_f64("container-fps");
        let codec = non_empty(self.mpv.get_string("video-codec")).zip(
            non_empty(self.mpv.get_string("video-params/pixelformat")).or(Some(String::new())),
        );
        *self.info.lock().unwrap() = Info {
            hwdec,
            container_fps,
            codec,
        };
    }

    fn set_demuxer_cache(&self, cache: Option<u64>) {
        let (ahead, behind) = match cache {
            Some(bytes) => (bytes / 4 * 3, bytes / 4),
            None => (64 << 20, 50 << 20),
        };
        let _ = self
            .mpv
            .set_property("demuxer-max-bytes", &ahead.to_string());
        let _ = self
            .mpv
            .set_property("demuxer-max-back-bytes", &behind.to_string());
    }

    fn add_sub(&self, sub: &SubSource) {
        let url = format!("memory://{}", sub.text);
        let lang = sub.lang.as_deref().unwrap_or("");
        let none = self.mpv.get_string("sid").is_none_or(|sid| sid == "no");
        let flag = if none { "select" } else { "auto" };
        if let Err(e) = self.mpv.command(&["sub-add", &url, flag, &sub.title, lang]) {
            eprintln!("mio: mpv cannot add the subtitle {}: {e:#}", sub.title);
        }
    }

    fn exec(&self, command: Command) {
        let result = match command {
            Command::Load { path, start, cache } => {
                self.pending_subs.lock().unwrap().clear();
                self.set_demuxer_cache(cache);
                Arc::make_mut(&mut self.state.lock().unwrap()).reset_for_load();
                self.video_logged.store(false, Ordering::Release);
                let _ = self.set_position(None);
                self.runs.lock().unwrap().clear();
                *self.info.lock().unwrap() = Info::default();
                let result = if start > 0.5 {
                    let options = format!("start={start}");
                    self.mpv.command_os(&[
                        "loadfile".as_ref(),
                        &path,
                        "replace".as_ref(),
                        "-1".as_ref(),
                        options.as_ref(),
                    ])
                } else {
                    self.mpv
                        .command_os(&["loadfile".as_ref(), &path, "replace".as_ref()])
                };
                if let Err(e) = &result {
                    Arc::make_mut(&mut self.state.lock().unwrap()).error = Some(e.to_string());
                    self.notify();
                }
                result
            }
            Command::Stop => {
                self.log_drops();
                self.pending_subs.lock().unwrap().clear();
                Arc::make_mut(&mut self.state.lock().unwrap()).reset_for_load();
                self.notify();
                self.mpv.command(&["stop"])
            }
            Command::AddSubFile(path) => {
                self.mpv
                    .command_os(&["sub-add".as_ref(), &path, "select".as_ref()])
            }
            Command::AddSub(sub) => {
                if self.state.lock().unwrap().loaded {
                    self.add_sub(&sub);
                } else {
                    self.pending_subs.lock().unwrap().push(sub);
                }
                Ok(())
            }
            Command::Pause(paused) => self
                .mpv
                .set_property("pause", if paused { "yes" } else { "no" }),
            Command::SeekRelative(s) => self.mpv.command(&["seek", &s.to_string(), "relative"]),
            Command::SeekAbsolute(s) => self.mpv.command(&["seek", &s.to_string(), "absolute"]),
            Command::Audio(id) => self.mpv.set_property("aid", &track_value(id)),
            Command::Sub(id) => self.mpv.set_property("sid", &track_value(id)),
            Command::DisplayFps(hz) => self
                .mpv
                .set_property("display-fps-override", &hz.to_string()),
            Command::Volume(v) => self
                .mpv
                .set_property("volume", &v.clamp(0.0, 130.0).to_string()),
            Command::Mute(m) => self.mpv.set_property("mute", if m { "yes" } else { "no" }),
            Command::SubVisibility(v) => self
                .mpv
                .set_property("sub-visibility", if v { "yes" } else { "no" }),
            Command::Property(name, value) => self.mpv.set_property(name, &value),
            Command::LogLevel(level) => self.mpv.log_level(level),
        };
        if let Err(e) = result {
            eprintln!("mio: mpv command failed: {e:#}");
        }
    }

    fn run(&self) {
        let mut settle_until: Option<Instant> = None;
        let mut info_read = false;
        let mut info_retries = 0u32;
        let mut seek_pending = false;
        while !self.quit.load(Ordering::Acquire) {
            loop {
                let next = self.commands.lock().unwrap().pop_front();
                let Some(command) = next else { break };
                if matches!(command, Command::Load { .. }) {
                    info_read = false;
                    info_retries = 0;
                }
                if matches!(
                    command,
                    Command::SeekRelative(_) | Command::SeekAbsolute(_) | Command::Load { .. }
                ) {
                    seek_pending = true;
                }
                if matches!(command, Command::SeekRelative(_) | Command::SeekAbsolute(_)) {
                    settle_until = Some(Instant::now() + SEEK_SETTLE);
                }
                self.exec(command);
            }
            let settling = settle_until.is_some_and(|t| t > Instant::now());
            if !settling {
                settle_until = None;
            }
            let lapsed = seek_pending && !settling;
            let timeout = if settling {
                SETTLE_POLL
            } else if self.playing.load(Ordering::Acquire) {
                PLAYING_POLL
            } else {
                IDLE_POLL
            };
            let mut events = Vec::new();
            self.mpv.wait_events(timeout, |event| events.push(event));
            let settled = events
                .iter()
                .any(|e| matches!(e, Event::PlaybackRestart | Event::FileLoaded));
            let any = !events.is_empty();
            let mut changed = false;
            let (loaded, playing) = if any {
                let mut state = State::clone(&self.state.lock().unwrap());
                for event in events {
                    changed |= self.apply(&mut state, event);
                }
                let flags = (state.loaded, state.loaded && !state.paused && !state.ended);
                if changed {
                    *self.state.lock().unwrap() = Arc::new(state);
                }
                flags
            } else {
                let state = self.state.lock().unwrap();
                (state.loaded, state.loaded && !state.paused && !state.ended)
            };
            self.playing.store(playing, Ordering::Release);
            let hwdec_pending = playing
                && info_read
                && info_retries < INFO_RETRIES
                && self.info.lock().unwrap().hwdec.is_none();
            if settled || (loaded && !info_read) || hwdec_pending {
                self.refresh_info();
                info_retries += u32::from(info_read);
                info_read = true;
            }
            let mut moved = false;
            if playing || any || settling {
                let position = self.mpv.get_f64("time-pos");
                moved = self.set_position(position);
                let restarted = settled || lapsed;
                if restarted {
                    seek_pending = false;
                }
                if !seek_pending {
                    self.track_run(position, restarted);
                }
                let cached = self.mpv.get_f64("demuxer-cache-time").unwrap_or(f64::NAN);
                self.cached.store(cached.to_bits(), Ordering::Release);
            }
            if changed || (moved && !playing) {
                self.notify();
            }
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.core.mpv.destroy_render_context();
        self.core.quit.store(true, Ordering::Release);
        self.core.mpv.wakeup();
        if let Some(thread) = self.thread.lock().unwrap().take() {
            let _ = thread.join();
        }
    }
}

impl Player {
    pub fn new(config: PlayerConfig, wake: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        Self::with_vo("libmpv", config, wake)
    }

    #[doc(hidden)]
    pub fn new_headless(
        config: PlayerConfig,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::with_vo("null", config, wake)
    }

    fn with_vo(
        vo: &str,
        config: PlayerConfig,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let mpv = Mpv::new()?;
        mpv.set_option("vo", vo)?;
        mpv.set_option("hwdec", &config.hwdec)?;
        mpv.set_option("video-sync", &config.video_sync)?;
        mpv.headless_defaults()?;
        mpv.set_option("keep-open", "yes")?;
        mpv.set_option("idle", "yes")?;
        mpv.set_option("input-default-bindings", "no")?;
        mpv.set_option("input-vo-keyboard", "no")?;
        mpv.set_option("sub-auto", "fuzzy")?;
        mpv.set_option("embeddedfonts", "yes")?;
        mpv.set_option("audio-display", "no")?;
        mpv.set_option("cache-secs", "30")?;
        mpv.set_option("demuxer-max-bytes", "64MiB")?;
        if config.mute {
            mpv.set_option("ao", "null")?;
        }
        if config.loop_file {
            mpv.set_option("loop-file", "inf")?;
        }
        mpv.initialize()?;

        mpv.observe("pause", 1, ObserveKind::Bool)?;
        mpv.observe("duration", 2, ObserveKind::F64)?;
        mpv.observe("eof-reached", 3, ObserveKind::Bool)?;
        mpv.observe("aid", 4, ObserveKind::String)?;
        mpv.observe("sid", 5, ObserveKind::String)?;
        mpv.observe("track-list", 6, ObserveKind::None)?;
        mpv.observe("chapter-list", 7, ObserveKind::None)?;
        mpv.observe("paused-for-cache", 8, ObserveKind::Bool)?;
        mpv.observe("cache-buffering-state", 9, ObserveKind::F64)?;
        mpv.observe("seeking", 10, ObserveKind::Bool)?;

        let core = Arc::new(Core {
            mpv,
            state: Mutex::new(Arc::default()),
            info: Mutex::new(Info::default()),
            position: AtomicU64::new(f64::NAN.to_bits()),
            runs: Mutex::new(Vec::new()),
            cached: AtomicU64::new(f64::NAN.to_bits()),
            playing: AtomicBool::new(false),
            video_logged: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            commands: Mutex::new(VecDeque::new()),
            pending_subs: Mutex::new(Vec::new()),
            events_pending: AtomicBool::new(false),
            frame_pending: Arc::new(AtomicBool::new(false)),
            wake: Arc::new(wake),
        });
        let worker = core.clone();
        let thread = std::thread::Builder::new()
            .name("mio-mpv".into())
            .spawn(move || worker.run())?;
        Ok(Self {
            inner: Arc::new(Inner {
                core,
                thread: Mutex::new(Some(thread)),
            }),
        })
    }

    fn send(&self, command: Command) {
        self.inner.core.commands.lock().unwrap().push_back(command);
        self.inner.core.mpv.wakeup();
    }

    pub fn create_render_context(
        &self,
        get_proc_address: GlResolver,
        display: NativeDisplay,
    ) -> Result<()> {
        let core = &self.inner.core;
        let fp = core.frame_pending.clone();
        let wake = core.wake.clone();
        let renderer = renderer_name(&get_proc_address);
        core.mpv
            .create_render_context(get_proc_address, display, move || {
                if !fp.swap(true, Ordering::AcqRel) {
                    wake();
                }
            })?;
        if software_renderer(&renderer) {
            eprintln!("mio-player: software graphics ({renderer}), using simple video rendering");
            self.set_property("gpu-dumb-mode", "yes");
        }
        Ok(())
    }

    pub fn render(&self, fbo: i32, width: i32, height: i32) {
        self.inner
            .core
            .frame_pending
            .store(false, Ordering::Release);
        self.inner.core.mpv.render(fbo, width, height);
    }

    pub fn destroy_render_context(&self) {
        self.inner.core.mpv.destroy_render_context();
    }

    pub fn state(&self) -> Arc<State> {
        Arc::clone(&self.inner.core.state.lock().unwrap())
    }

    pub fn pump(&self) -> Arc<State> {
        let core = &self.inner.core;
        core.events_pending.store(false, Ordering::Release);
        self.state()
    }

    pub fn poll_state(&self) -> Option<Arc<State>> {
        let core = &self.inner.core;
        core.events_pending
            .swap(false, Ordering::AcqRel)
            .then(|| self.state())
    }

    pub fn frame_pending(&self) -> bool {
        self.inner.core.frame_pending.load(Ordering::Acquire)
    }

    pub fn load(&self, source: impl AsRef<std::ffi::OsStr>, start: f64) -> Result<()> {
        self.load_with(source.as_ref(), start, None)
    }

    pub fn load_stream(&self, url: &str, start: f64, cache_bytes: u64) -> Result<()> {
        self.load_with(url.as_ref(), start, Some(cache_bytes))
    }

    fn load_with(&self, source: &std::ffi::OsStr, start: f64, cache: Option<u64>) -> Result<()> {
        #[cfg(not(unix))]
        if source.to_str().is_none() {
            anyhow::bail!("path is not valid UTF-8: {}", Path::new(source).display());
        }
        self.send(Command::Load {
            path: source.to_owned(),
            start,
            cache,
        });
        Ok(())
    }

    pub fn stop(&self) {
        self.send(Command::Stop);
    }

    pub fn add_subtitle(&self, text: String, title: String, lang: Option<String>) {
        self.send(Command::AddSub(SubSource { text, title, lang }));
    }

    pub fn add_subtitle_file(&self, path: &Path) {
        self.send(Command::AddSubFile(path.as_os_str().to_owned()));
    }

    pub fn set_pause(&self, paused: bool) {
        self.send(Command::Pause(paused));
    }

    pub fn seek_relative(&self, seconds: f64) {
        self.send(Command::SeekRelative(seconds));
    }

    pub fn seek_absolute(&self, seconds: f64) {
        self.send(Command::SeekAbsolute(seconds));
    }

    pub fn runs(&self) -> Vec<(f64, f64)> {
        self.inner.core.runs.lock().unwrap().clone()
    }

    pub fn position(&self) -> Option<f64> {
        let value = f64::from_bits(self.inner.core.position.load(Ordering::Acquire));
        (!value.is_nan()).then_some(value)
    }

    pub fn buffered_until(&self) -> Option<f64> {
        let value = f64::from_bits(self.inner.core.cached.load(Ordering::Acquire));
        (!value.is_nan()).then_some(value)
    }

    pub fn set_log_level(&self, level: &'static str) {
        self.send(Command::LogLevel(level));
    }

    pub fn set_property(&self, name: &'static str, value: impl Into<String>) {
        self.send(Command::Property(name, value.into()));
    }

    pub fn set_audio_track(&self, id: Option<i64>) {
        self.send(Command::Audio(id));
    }

    pub fn set_sub_track(&self, id: Option<i64>) {
        self.send(Command::Sub(id));
    }

    pub fn set_display_fps(&self, hz: f64) {
        self.send(Command::DisplayFps(hz));
    }

    pub fn set_volume(&self, percent: f64) {
        self.send(Command::Volume(percent));
    }

    pub fn set_mute(&self, muted: bool) {
        self.send(Command::Mute(muted));
    }

    pub fn set_sub_visibility(&self, visible: bool) {
        self.send(Command::SubVisibility(visible));
    }

    pub fn hwdec_current(&self) -> Option<String> {
        self.inner.core.info.lock().unwrap().hwdec.clone()
    }

    pub fn decode_report(&self) -> Option<(String, bool)> {
        let info = self.inner.core.info.lock().unwrap();
        let hardware = info.hwdec.as_deref().map(|h| h != "no")?;
        let (codec, format) = info.codec.as_ref()?;
        let codec = codec.to_ascii_lowercase();
        let name = if codec.contains("hevc") || codec.contains("h265") {
            if format.contains("10") {
                "hevc10"
            } else {
                "hevc"
            }
        } else if codec.contains("av1") {
            "av1"
        } else {
            "avc"
        };
        Some((name.to_owned(), hardware))
    }

    pub fn container_fps(&self) -> Option<f64> {
        self.inner.core.info.lock().unwrap().container_fps
    }
}

fn renderer_name(resolve: &GlResolver) -> String {
    const GL_RENDERER: u32 = 0x1F01;
    let get_string = resolve(c"glGetString");
    if get_string.is_null() {
        return String::new();
    }
    let get_string: unsafe extern "system" fn(u32) -> *const std::ffi::c_char =
        unsafe { std::mem::transmute(get_string) };
    let name = unsafe { get_string(GL_RENDERER) };
    if name.is_null() {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned()
}

fn software_renderer(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["llvmpipe", "softpipe", "swrast"]
        .iter()
        .any(|software| name.contains(software))
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_software_renderers_count_as_software() {
        assert!(super::software_renderer("llvmpipe (LLVM 19.1.7, 256 bits)"));
        assert!(super::software_renderer("softpipe"));
        assert!(!super::software_renderer(
            "Mesa Intel(R) UHD Graphics 620 (KBL GT2)"
        ));
        assert!(!super::software_renderer(""));
    }

    #[test]
    fn a_small_step_back_keeps_the_run_and_a_seek_starts_a_new_one() {
        let mut runs = Vec::new();
        for at in [100.0, 101.0, 100.7, 102.0, 103.0] {
            super::extend_runs(&mut runs, at, false);
        }
        assert_eq!(runs, vec![(100.0, 103.0)]);
        super::extend_runs(&mut runs, 90.0, false);
        assert_eq!(runs, vec![(100.0, 103.0), (90.0, 90.0)]);
    }

    use super::*;

    #[test]
    fn mpv_value_helpers_map_tracks_flags_and_strings() {
        assert_eq!(parse_track_id("3"), Some(3));
        assert_eq!(parse_track_id(" 12 "), Some(12));
        assert_eq!(parse_track_id("no"), None);
        assert_eq!(parse_track_id("auto"), None);
        assert_eq!(parse_track_id(""), None);
        assert_eq!(selected_id(&Value::Str("2".into())), Some(2));
        assert_eq!(selected_id(&Value::Str("no".into())), None);
        assert_eq!(selected_id(&Value::Unavailable), None);
        assert_eq!(track_value(Some(4)), "4");
        assert_eq!(track_value(None), "no");
        assert!(parse_flag(Some("yes")));
        assert!(!parse_flag(Some("no")));
        assert!(!parse_flag(None));
        assert_eq!(non_empty(Some(String::new())), None);
        assert_eq!(non_empty(None), None);
        assert_eq!(non_empty(Some("jpn".into())), Some("jpn".into()));
        assert_eq!(track_kind("audio"), Some(TrackKind::Audio));
        assert_eq!(track_kind("sub"), Some(TrackKind::Sub));
        assert_eq!(track_kind("video"), None);
    }

    #[test]
    fn chapter_ends_follow_next_start_and_duration() {
        let raw = vec![
            ("Intro".into(), 0.0),
            ("OP".into(), 90.0),
            ("Part A".into(), 180.5),
        ];
        let chapters = build_chapters(raw, 1400.0);
        assert_eq!(chapters.len(), 3);
        assert_eq!((chapters[0].start, chapters[0].end), (0.0, 90.0));
        assert_eq!((chapters[1].start, chapters[1].end), (90.0, 180.5));
        assert_eq!((chapters[2].start, chapters[2].end), (180.5, 1400.0));
        assert_eq!(chapters[1].title, "OP");
    }

    #[test]
    fn chapter_end_never_precedes_start_without_duration() {
        let chapters = build_chapters(vec![("Only".into(), 10.0)], 0.0);
        assert_eq!((chapters[0].start, chapters[0].end), (10.0, 10.0));
        assert!(build_chapters(Vec::new(), 100.0).is_empty());
    }

    #[test]
    fn reset_clears_per_file_fields_but_keeps_pause() {
        let mut state = State {
            loaded: true,
            ended: true,
            paused: true,
            duration: 1400.0,
            error: Some("boom".into()),
            audio_id: Some(1),
            sub_id: Some(2),
            chapters: vec![Chapter {
                title: "x".into(),
                start: 0.0,
                end: 1.0,
            }]
            .into(),
            ..State::default()
        };
        Arc::make_mut(&mut state.audio_tracks).push(Track {
            id: 1,
            kind: TrackKind::Audio,
            title: None,
            lang: None,
            codec: None,
            default: true,
            external: false,
            channels: None,
            styled: false,
        });
        state.reset_for_load();
        assert!(state.paused);
        assert!(!state.loaded && !state.ended);
        assert_eq!(state.duration, 0.0);
        assert!(state.error.is_none());
        assert!(state.audio_tracks.is_empty() && state.chapters.is_empty());
        assert_eq!((state.audio_id, state.sub_id), (None, None));
    }
}
