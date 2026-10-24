mod mpv;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use animeos_core::chapters::Chapter;
use anyhow::{Result, anyhow};
use mpv::{Event, ObserveKind, Value};

pub use mpv::{GlResolver, NativeDisplay};

use mpv::Player as Mpv;

#[derive(Debug, Clone)]
pub struct PlayerConfig {
    pub hwdec: String,
    pub mute: bool,
    pub loop_file: bool,
}

impl Default for PlayerConfig {
    fn default() -> Self {
        Self { hwdec: "auto-safe".into(), mute: false, loop_file: false }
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
}

#[derive(Debug, Clone, Default)]
pub struct State {
    pub loaded: bool,
    pub ended: bool,
    pub paused: bool,
    pub duration: f64,
    pub error: Option<String>,
    pub audio_tracks: Vec<Track>,
    pub sub_tracks: Vec<Track>,
    pub audio_id: Option<i64>,
    pub sub_id: Option<i64>,
    pub chapters: Vec<Chapter>,
}

impl State {
    fn reset_for_load(&mut self) {
        *self = Self { paused: self.paused, ..Self::default() };
    }
}

#[derive(Clone)]
pub struct Player {
    inner: Arc<Inner>,
}

struct Inner {
    mpv: Mpv,
    state: Mutex<State>,
    events_pending: Arc<AtomicBool>,
    frame_pending: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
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

impl Inner {
    fn count(&self, name: &str) -> usize {
        self.mpv.get_string(name).and_then(|s| s.trim().parse().ok()).unwrap_or(0)
    }

    fn selected(&self, name: &str) -> Option<i64> {
        self.mpv.get_string(name).and_then(|s| parse_track_id(&s))
    }

    fn read_tracks(&self, state: &mut State) {
        state.audio_tracks.clear();
        state.sub_tracks.clear();
        for i in 0..self.count("track-list/count") {
            let key = |field: &str| format!("track-list/{i}/{field}");
            let Some(kind) = self.mpv.get_string(&key("type")).and_then(|t| track_kind(&t)) else {
                continue;
            };
            let Some(id) = self.mpv.get_string(&key("id")).and_then(|s| parse_track_id(&s)) else {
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
            };
            match kind {
                TrackKind::Audio => state.audio_tracks.push(track),
                TrackKind::Sub => state.sub_tracks.push(track),
            }
        }
    }

    fn read_chapters(&self, state: &mut State) {
        let raw = (0..self.count("chapter-list/count"))
            .map(|i| {
                let title = self.mpv.get_string(&format!("chapter-list/{i}/title")).unwrap_or_default();
                let start = self
                    .mpv
                    .get_string(&format!("chapter-list/{i}/time"))
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0.0);
                (title, start)
            })
            .collect();
        state.chapters = build_chapters(raw, state.duration);
    }

    fn apply(&self, state: &mut State, event: Event) {
        match event {
            Event::Log(line) => eprintln!("mpv: {line}"),
            Event::FileLoaded => {
                state.loaded = true;
                self.read_tracks(state);
                self.read_chapters(state);
                state.audio_id = self.selected("aid");
                state.sub_id = self.selected("sid");
            }
            Event::EndFile { eof, error } => match error {
                Some(e) => state.error = Some(e),
                None => state.ended |= eof,
            },
            Event::Shutdown => {}
            Event::Property { name, value } => match (name.as_str(), value) {
                ("pause", Value::Bool(v)) => state.paused = v,
                ("duration", value) => {
                    state.duration = if let Value::F64(v) = value { v } else { 0.0 };
                    self.read_chapters(state);
                }
                ("eof-reached", Value::Bool(true)) => state.ended = true,
                ("eof-reached", Value::Bool(false)) => {
                    if state.loaded {
                        state.ended = false;
                    }
                }
                ("aid", value) => state.audio_id = selected_id(&value),
                ("sid", value) => state.sub_id = selected_id(&value),
                ("track-list", _) => self.read_tracks(state),
                ("chapter-list", _) => self.read_chapters(state),
                _ => {}
            },
        }
    }

    fn drain(&self, state: &mut State) {
        self.events_pending.store(false, Ordering::Release);
        self.mpv.poll_events(|event| self.apply(state, event));
    }
}

impl Player {
    pub fn new(config: PlayerConfig, wake: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        Self::with_vo("libmpv", config, wake)
    }

    #[doc(hidden)]
    pub fn new_headless(config: PlayerConfig, wake: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        Self::with_vo("null", config, wake)
    }

    fn with_vo(vo: &str, config: PlayerConfig, wake: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let mpv = Mpv::new()?;
        mpv.set_option("vo", vo)?;
        mpv.set_option("hwdec", &config.hwdec)?;
        mpv.set_option("video-sync", "display-resample")?;
        mpv.set_option("keep-open", "yes")?;
        mpv.set_option("idle", "yes")?;
        mpv.set_option("terminal", "no")?;
        mpv.set_option("input-default-bindings", "no")?;
        mpv.set_option("osc", "no")?;
        mpv.set_option("input-vo-keyboard", "no")?;
        mpv.set_option("sub-auto", "fuzzy")?;
        mpv.set_option("embeddedfonts", "yes")?;
        mpv.set_option("ytdl", "no")?;
        mpv.set_option("load-scripts", "no")?;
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

        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let events_pending = Arc::new(AtomicBool::new(false));
        let ep = events_pending.clone();
        let w = wake.clone();
        mpv.set_wakeup_callback(move || {
            if !ep.swap(true, Ordering::AcqRel) {
                w();
            }
        });

        mpv.observe("pause", 1, ObserveKind::Bool)?;
        mpv.observe("duration", 2, ObserveKind::F64)?;
        mpv.observe("eof-reached", 3, ObserveKind::Bool)?;
        mpv.observe("aid", 4, ObserveKind::String)?;
        mpv.observe("sid", 5, ObserveKind::String)?;
        mpv.observe("track-list", 6, ObserveKind::None)?;
        mpv.observe("chapter-list", 7, ObserveKind::None)?;

        Ok(Self {
            inner: Arc::new(Inner {
                mpv,
                state: Mutex::new(State::default()),
                events_pending,
                frame_pending: Arc::new(AtomicBool::new(false)),
                wake,
            }),
        })
    }

    pub fn create_render_context(&self, get_proc_address: GlResolver, display: NativeDisplay) -> Result<()> {
        let fp = self.inner.frame_pending.clone();
        let wake = self.inner.wake.clone();
        self.inner.mpv.create_render_context(get_proc_address, display, move || {
            if !fp.swap(true, Ordering::AcqRel) {
                wake();
            }
        })
    }

    pub fn render(&self, fbo: i32, width: i32, height: i32) {
        self.inner.frame_pending.store(false, Ordering::Release);
        self.inner.mpv.render(fbo, width, height);
    }

    pub fn destroy_render_context(&self) {
        self.inner.mpv.destroy_render_context();
    }

    pub fn pump(&self) -> State {
        let mut state = self.inner.state.lock().unwrap();
        self.inner.drain(&mut state);
        state.clone()
    }

    pub fn load(&self, path: &Path, start: f64) -> Result<()> {
        let path = path.to_str().ok_or_else(|| anyhow!("path is not valid UTF-8: {}", path.display()))?;
        let mut state = self.inner.state.lock().unwrap();
        self.inner.drain(&mut state);
        if start > 0.5 {
            let options = format!("start={start}");
            self.inner.mpv.command(&["loadfile", path, "replace", "-1", &options])?;
        } else {
            self.inner.mpv.command(&["loadfile", path, "replace"])?;
        }
        state.reset_for_load();
        Ok(())
    }

    pub fn stop(&self) {
        let _ = self.inner.mpv.command(&["stop"]);
    }

    pub fn set_pause(&self, paused: bool) {
        let _ = self.inner.mpv.set_property("pause", if paused { "yes" } else { "no" });
    }

    pub fn seek_relative(&self, seconds: f64) {
        let _ = self.inner.mpv.command(&["seek", &seconds.to_string(), "relative"]);
    }

    pub fn seek_absolute(&self, seconds: f64) {
        let _ = self.inner.mpv.command(&["seek", &seconds.to_string(), "absolute"]);
    }

    pub fn position(&self) -> Option<f64> {
        self.inner.mpv.get_f64("time-pos")
    }

    pub fn set_audio_track(&self, id: Option<i64>) {
        let _ = self.inner.mpv.set_property("aid", &track_value(id));
    }

    pub fn set_sub_track(&self, id: Option<i64>) {
        let _ = self.inner.mpv.set_property("sid", &track_value(id));
    }

    pub fn set_display_fps(&self, hz: f64) {
        let _ = self.inner.mpv.set_property("display-fps-override", &hz.to_string());
    }

    pub fn hwdec_current(&self) -> Option<String> {
        non_empty(self.inner.mpv.get_string("hwdec-current"))
    }

    pub fn container_fps(&self) -> Option<f64> {
        self.inner.mpv.get_f64("container-fps")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_ids_parse_and_no_is_none() {
        assert_eq!(parse_track_id("3"), Some(3));
        assert_eq!(parse_track_id(" 12 "), Some(12));
        assert_eq!(parse_track_id("no"), None);
        assert_eq!(parse_track_id("auto"), None);
        assert_eq!(parse_track_id(""), None);
        assert_eq!(selected_id(&Value::Str("2".into())), Some(2));
        assert_eq!(selected_id(&Value::Str("no".into())), None);
        assert_eq!(selected_id(&Value::Unavailable), None);
    }

    #[test]
    fn track_value_round_trips() {
        assert_eq!(track_value(Some(4)), "4");
        assert_eq!(track_value(None), "no");
    }

    #[test]
    fn flags_and_strings() {
        assert!(parse_flag(Some("yes")));
        assert!(!parse_flag(Some("no")));
        assert!(!parse_flag(None));
        assert_eq!(non_empty(Some(String::new())), None);
        assert_eq!(non_empty(None), None);
        assert_eq!(non_empty(Some("jpn".into())), Some("jpn".into()));
    }

    #[test]
    fn only_audio_and_sub_tracks_are_kept() {
        assert_eq!(track_kind("audio"), Some(TrackKind::Audio));
        assert_eq!(track_kind("sub"), Some(TrackKind::Sub));
        assert_eq!(track_kind("video"), None);
    }

    #[test]
    fn chapter_ends_follow_next_start_and_duration() {
        let raw = vec![("Intro".into(), 0.0), ("OP".into(), 90.0), ("Part A".into(), 180.5)];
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
            chapters: vec![Chapter { title: "x".into(), start: 0.0, end: 1.0 }],
            ..State::default()
        };
        state.audio_tracks.push(Track {
            id: 1,
            kind: TrackKind::Audio,
            title: None,
            lang: None,
            codec: None,
            default: true,
            external: false,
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
