mod mpv;

use std::path::Path;
use std::sync::Arc;

use animeos_core::chapters::Chapter;
use anyhow::Result;

pub use mpv::{GlResolver, NativeDisplay};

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

#[derive(Clone)]
pub struct Player {
    inner: Arc<Inner>,
}

struct Inner {}

impl Player {
    pub fn new(config: PlayerConfig, wake: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let _ = (config, wake);
        todo!()
    }

    pub fn create_render_context(&self, get_proc_address: GlResolver, display: NativeDisplay) -> Result<()> {
        let _ = (get_proc_address, display);
        todo!()
    }

    pub fn render(&self, fbo: i32, width: i32, height: i32) {
        let _ = (fbo, width, height);
        todo!()
    }

    pub fn destroy_render_context(&self) {
        todo!()
    }

    pub fn pump(&self) -> State {
        todo!()
    }

    pub fn load(&self, path: &Path, start: f64) -> Result<()> {
        let _ = (path, start);
        todo!()
    }

    pub fn stop(&self) {
        todo!()
    }

    pub fn set_pause(&self, paused: bool) {
        let _ = paused;
        todo!()
    }

    pub fn seek_relative(&self, seconds: f64) {
        let _ = seconds;
        todo!()
    }

    pub fn seek_absolute(&self, seconds: f64) {
        let _ = seconds;
        todo!()
    }

    pub fn position(&self) -> Option<f64> {
        todo!()
    }

    pub fn set_audio_track(&self, id: Option<i64>) {
        let _ = id;
        todo!()
    }

    pub fn set_sub_track(&self, id: Option<i64>) {
        let _ = id;
        todo!()
    }

    pub fn set_display_fps(&self, hz: f64) {
        let _ = hz;
        todo!()
    }

    pub fn hwdec_current(&self) -> Option<String> {
        todo!()
    }

    pub fn container_fps(&self) -> Option<f64> {
        todo!()
    }
}
