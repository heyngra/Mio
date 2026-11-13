use crate::theme::{self, Theme};
use mio_store::Store;

#[derive(Debug, Clone, PartialEq)]
pub struct Prefs {
    pub subtitles: bool,
    pub volume: u8,
    pub muted: bool,
    pub boost: i32,
    pub evener: bool,
    pub brightness: Option<u8>,
    pub theme: Theme,
    pub scale: Option<f32>,
    pub reduce_motion: bool,
    pub mark_watched: u8,
    pub private_mode: bool,
    pub episode_alerts: bool,
    pub default_speed: usize,
    pub auto_skip: bool,
    pub autoplay_next: bool,
    pub romaji_titles: bool,
    pub dim_idle: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            subtitles: true,
            volume: 100,
            muted: false,
            boost: 100,
            evener: false,
            brightness: None,
            theme: Theme::default(),
            scale: None,
            reduce_motion: false,
            mark_watched: 80,
            private_mode: false,
            episode_alerts: true,
            default_speed: 0,
            auto_skip: false,
            autoplay_next: true,
            romaji_titles: false,
            dim_idle: true,
        }
    }
}

pub const MARK_WATCHED: [u8; 6] = [70, 75, 80, 85, 90, 95];

pub const SCALES: [Option<f32>; 5] = [None, Some(1.0), Some(1.25), Some(1.5), Some(2.0)];

pub(super) fn scale_text(pick: Option<f32>, now: f32) -> String {
    match pick {
        None => format!("Auto · {}%", (now * 100.0).round() as i32),
        Some(v) => format!("{}%", (v * 100.0).round() as i32),
    }
}

pub(super) fn cycle<T: Copy>(list: &[T], at: usize, delta: i32) -> T {
    let n = list.len() as i32;
    list[((at as i32 + delta).rem_euclid(n)) as usize]
}

impl Prefs {
    pub fn load(store: &dyn Store) -> Self {
        let get = |name: &str| store.setting(name).ok().flatten();
        let defaults = Self::default();
        Self {
            subtitles: get("subtitles").map_or(defaults.subtitles, |v| v != "off"),
            volume: get("volume")
                .and_then(|v| v.parse::<u8>().ok())
                .map_or(defaults.volume, |v| v.min(100)),
            muted: get("muted").is_some_and(|v| v == "on"),
            boost: get("boost")
                .and_then(|v| v.parse::<i32>().ok())
                .map_or(defaults.boost, |v| v.clamp(100, crate::tune::BOOST_MAX)),
            evener: get("audio_evener").is_some_and(|v| v == "on"),
            brightness: get("brightness")
                .and_then(|v| v.parse::<u8>().ok())
                .map(|v| v.clamp(5, 100)),
            theme: Theme::load(store),
            scale: theme::load_scale_override(store),
            reduce_motion: get("reduce_motion").is_some_and(|v| v == "on"),
            mark_watched: get("mark_watched")
                .and_then(|v| v.parse::<u8>().ok())
                .filter(|v| MARK_WATCHED.contains(v))
                .unwrap_or(defaults.mark_watched),
            private_mode: get("private_mode").is_some_and(|v| v == "on"),
            episode_alerts: get("episode_alerts").map_or(defaults.episode_alerts, |v| v != "off"),
            default_speed: get("default_speed")
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|v| *v < crate::tune::SPEEDS.len())
                .unwrap_or(defaults.default_speed),
            auto_skip: get("auto_skip").is_some_and(|v| v == "on"),
            romaji_titles: get("romaji_titles").is_some_and(|v| v == "on"),
            dim_idle: get("dim_idle").map_or(defaults.dim_idle, |v| v != "off"),
            autoplay_next: get("autoplay_next").map_or(defaults.autoplay_next, |v| v != "off"),
        }
    }

    pub fn save(&self, store: &dyn Store) -> bool {
        let mut ok = true;
        let mut put = |name: &str, value: String| ok &= store.set_setting(name, &value).is_ok();
        put(
            "subtitles",
            if self.subtitles { "on" } else { "off" }.to_owned(),
        );
        put("volume", self.volume.to_string());
        put("muted", if self.muted { "on" } else { "off" }.to_owned());
        put("boost", self.boost.to_string());
        put(
            "audio_evener",
            if self.evener { "on" } else { "off" }.to_owned(),
        );
        if let Some(b) = self.brightness {
            put("brightness", b.to_string());
        }
        put("theme", self.theme.id().to_owned());
        put(
            "interface_scale",
            self.scale.map_or("auto".to_owned(), |v| v.to_string()),
        );
        put(
            "reduce_motion",
            if self.reduce_motion { "on" } else { "off" }.to_owned(),
        );
        put("mark_watched", self.mark_watched.to_string());
        put(
            "private_mode",
            if self.private_mode { "on" } else { "off" }.to_owned(),
        );
        put(
            "episode_alerts",
            if self.episode_alerts { "on" } else { "off" }.to_owned(),
        );
        put("default_speed", self.default_speed.to_string());
        put(
            "romaji_titles",
            if self.romaji_titles { "on" } else { "off" }.to_owned(),
        );
        put(
            "dim_idle",
            if self.dim_idle { "on" } else { "off" }.to_owned(),
        );
        put(
            "auto_skip",
            if self.auto_skip { "on" } else { "off" }.to_owned(),
        );
        put(
            "autoplay_next",
            if self.autoplay_next { "on" } else { "off" }.to_owned(),
        );
        ok
    }

    pub fn step_mark_watched(&mut self, delta: i32) {
        let at = MARK_WATCHED
            .iter()
            .position(|v| *v == self.mark_watched)
            .unwrap_or(2);
        self.mark_watched = cycle(&MARK_WATCHED, at, delta);
    }

    pub fn step_theme(&mut self, delta: i32) {
        let at = Theme::ALL
            .iter()
            .position(|t| *t == self.theme)
            .unwrap_or(0);
        self.theme = cycle(&Theme::ALL, at, delta);
    }

    pub fn step_scale(&mut self, delta: i32) {
        let at = SCALES
            .iter()
            .position(|s| match (s, self.scale) {
                (None, None) => true,
                (Some(a), Some(b)) => (a - b).abs() < 0.01,
                _ => false,
            })
            .unwrap_or(0);
        self.scale = cycle(&SCALES, at, delta);
    }

    pub fn step_volume(&mut self, delta: i32) {
        self.volume = (self.volume as i32 + delta).clamp(0, 100) as u8;
        if delta > 0 {
            self.muted = false;
        }
    }
}
