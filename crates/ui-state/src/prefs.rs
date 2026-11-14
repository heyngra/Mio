use crate::theme::{self, Theme};
use mio_anilist::TitleLanguage;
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
    pub titles: TitleLanguage,
    pub dim_idle: bool,
    pub thumbs_on_low_battery: bool,
    pub audio_language: Option<String>,
    pub subtitle_language: Option<String>,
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
            titles: TitleLanguage::English,
            dim_idle: true,
            thumbs_on_low_battery: false,
            audio_language: None,
            subtitle_language: None,
        }
    }
}

macro_rules! flags {
    ($(($name:literal, $field:ident)),* $(,)?) => {
        const FLAGS: &[(&str, fn(&Prefs) -> bool, fn(&mut Prefs, bool))] =
            &[$(($name, |p| p.$field, |p, on| p.$field = on)),*];
    };
}

flags![
    ("subtitles", subtitles),
    ("muted", muted),
    ("audio_evener", evener),
    ("reduce_motion", reduce_motion),
    ("private_mode", private_mode),
    ("episode_alerts", episode_alerts),
    ("dim_idle", dim_idle),
    ("auto_skip", auto_skip),
    ("autoplay_next", autoplay_next),
    ("thumbs_on_low_battery", thumbs_on_low_battery),
];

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
        let mut prefs = Self::default();
        for (name, get, set) in FLAGS {
            let on = store.flag(name, get(&prefs));
            set(&mut prefs, on);
        }
        let defaults = Self::default();
        Self {
            volume: get("volume")
                .and_then(|v| v.parse::<u8>().ok())
                .map_or(defaults.volume, |v| v.min(100)),
            boost: get("boost")
                .and_then(|v| v.parse::<i32>().ok())
                .map_or(defaults.boost, |v| v.clamp(100, crate::tune::BOOST_MAX)),
            brightness: get("brightness")
                .and_then(|v| v.parse::<u8>().ok())
                .map(|v| v.clamp(5, 100)),
            theme: Theme::load(store),
            scale: theme::load_scale_override(store),
            mark_watched: get("mark_watched")
                .and_then(|v| v.parse::<u8>().ok())
                .filter(|v| MARK_WATCHED.contains(v))
                .unwrap_or(defaults.mark_watched),
            default_speed: get("default_speed")
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|v| *v < crate::tune::SPEEDS.len())
                .unwrap_or(defaults.default_speed),
            titles: get("title_language")
                .and_then(|id| TitleLanguage::from_id(&id))
                .unwrap_or(if store.flag("romaji_titles", false) {
                    TitleLanguage::Romaji
                } else {
                    TitleLanguage::English
                }),
            audio_language: get("audio_language"),
            subtitle_language: get("subtitle_language"),
            ..prefs
        }
    }

    pub fn save(&self, store: &dyn Store) -> bool {
        let mut ok = true;
        for (name, get, _) in FLAGS {
            ok &= store.set_flag(name, get(self)).is_ok();
        }
        let mut put = |name: &str, value: String| ok &= store.set_setting(name, &value).is_ok();
        put("volume", self.volume.to_string());
        put("boost", self.boost.to_string());
        if let Some(b) = self.brightness {
            put("brightness", b.to_string());
        }
        put("theme", self.theme.id().to_owned());
        put(
            "interface_scale",
            self.scale.map_or("auto".to_owned(), |v| v.to_string()),
        );
        put("mark_watched", self.mark_watched.to_string());
        put("default_speed", self.default_speed.to_string());
        put("title_language", self.titles.id().to_owned());
        for (name, code) in [
            ("audio_language", &self.audio_language),
            ("subtitle_language", &self.subtitle_language),
        ] {
            ok &= match code {
                Some(code) => store.set_setting(name, code).is_ok(),
                None => store.remove_setting(name).is_ok(),
            };
        }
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
