use crate::nightlight::NightLight;
use crate::theme::{self, Theme};
use crate::tune::{
    SUB_COLOR_IDS, SUB_POS_HIGHEST, SUB_POS_LOWEST, SUB_SIZE_MAX, SUB_SIZE_MIN, SubBack, Tune,
};
use mio_anilist::TitleLanguage;
use mio_store::Store;
use mio_update::feed::{CHANNEL_SETTING, Channel};

#[derive(Debug, Clone, PartialEq)]
pub struct Prefs {
    pub subtitles: bool,
    pub volume: u8,
    pub muted: bool,
    pub boost: i32,
    pub evener: bool,
    pub volume_step: u8,
    pub brightness: Option<u8>,
    pub theme: Theme,
    pub scale: Option<f32>,
    pub reduce_motion: bool,
    pub touch_gestures: bool,
    pub natural_scroll: bool,
    pub share_cache: bool,
    pub mark_watched: u8,
    pub private_mode: bool,
    pub episode_alerts: bool,
    pub default_speed: usize,
    pub auto_skip: bool,
    pub autoplay_next: bool,
    pub titles: TitleLanguage,
    pub dim_idle: bool,
    pub open_episode: OpenEpisode,
    pub skip_filler: bool,
    pub dim_filler: bool,
    pub mal_adult: bool,
    pub files_sort: crate::browser::Sort,
    pub files_hidden: bool,
    pub hidden: Vec<(String, String)>,
    pub smoothing: Smoothing,
    pub countdown: Option<u8>,
    pub thumbs_on_low_battery: bool,
    pub audio_language: Option<String>,
    pub subtitle_language: Option<String>,
    pub sub_size: i32,
    pub sub_pos: i32,
    pub sub_color: usize,
    pub sub_back: SubBack,
    pub sub_keep_styling: bool,
    pub aniskip: bool,
    pub guess_chapters: bool,
    pub update_check: bool,
    pub update_download: bool,
    pub update_channel: Channel,
    pub night: NightLight,
    pub clock_24h: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenEpisode {
    Resume,
    Ask,
    Start,
}

impl OpenEpisode {
    pub const ALL: [OpenEpisode; 3] = [OpenEpisode::Resume, OpenEpisode::Ask, OpenEpisode::Start];

    fn id(self) -> &'static str {
        match self {
            OpenEpisode::Resume => "resume",
            OpenEpisode::Ask => "ask",
            OpenEpisode::Start => "start",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            OpenEpisode::Resume => "Resume where I stopped",
            OpenEpisode::Ask => "Ask",
            OpenEpisode::Start => "Start from the beginning",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Smoothing {
    Off,
    Resample,
    Smooth,
}

impl Smoothing {
    pub const ALL: [Smoothing; 3] = [Smoothing::Off, Smoothing::Resample, Smoothing::Smooth];

    fn id(self) -> &'static str {
        match self {
            Smoothing::Off => "off",
            Smoothing::Resample => "resample",
            Smoothing::Smooth => "smooth",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Smoothing::Off => "Off",
            Smoothing::Resample => "Display resample",
            Smoothing::Smooth => "Smooth",
        }
    }

    pub fn video_sync(self) -> &'static str {
        match self {
            Smoothing::Off => "audio",
            Smoothing::Resample | Smoothing::Smooth => "display-resample",
        }
    }

    pub fn interpolation(self) -> bool {
        self == Smoothing::Smooth
    }
}

pub const COUNTDOWNS: [Option<u8>; 5] = [Some(5), Some(10), Some(15), Some(30), None];

pub fn countdown_text(countdown: Option<u8>) -> String {
    countdown.map_or_else(|| "Off".into(), |s| format!("{s} seconds"))
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            subtitles: true,
            volume: 100,
            muted: false,
            boost: 100,
            evener: false,
            volume_step: 5,
            brightness: None,
            theme: Theme::default(),
            scale: None,
            reduce_motion: false,
            touch_gestures: true,
            natural_scroll: true,
            share_cache: false,
            mark_watched: 80,
            private_mode: false,
            episode_alerts: true,
            default_speed: 0,
            auto_skip: false,
            autoplay_next: true,
            titles: TitleLanguage::English,
            dim_idle: true,
            open_episode: OpenEpisode::Resume,
            skip_filler: false,
            dim_filler: false,
            mal_adult: true,
            files_sort: crate::browser::Sort::Name,
            files_hidden: false,
            hidden: Vec::new(),
            smoothing: Smoothing::Resample,
            countdown: Some(10),
            thumbs_on_low_battery: false,
            audio_language: None,
            subtitle_language: None,
            sub_size: 100,
            sub_pos: SUB_POS_LOWEST,
            sub_color: 0,
            sub_back: SubBack::Outline,
            sub_keep_styling: true,
            aniskip: true,
            guess_chapters: false,
            update_check: true,
            update_download: true,
            update_channel: Channel::Stable,
            night: NightLight::default(),
            clock_24h: true,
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
    ("touch_gestures", touch_gestures),
    ("natural_scroll", natural_scroll),
    ("share_cache", share_cache),
    ("private_mode", private_mode),
    ("episode_alerts", episode_alerts),
    ("dim_idle", dim_idle),
    ("auto_skip", auto_skip),
    ("autoplay_next", autoplay_next),
    ("thumbs_on_low_battery", thumbs_on_low_battery),
    ("sub_keep_styling", sub_keep_styling),
    ("aniskip", aniskip),
    ("skip_filler", skip_filler),
    ("dim_filler", dim_filler),
    ("mal_adult", mal_adult),
    ("files_hidden", files_hidden),
    ("guess_chapters", guess_chapters),
    ("update_check", update_check),
    ("update_download", update_download),
    ("clock_24h", clock_24h),
];

pub const VOLUME_STEPS: [u8; 3] = [2, 5, 10];

pub const MARK_WATCHED: [u8; 6] = [70, 75, 80, 85, 90, 95];

pub const SCALES: [Option<f32>; 5] = [None, Some(1.0), Some(1.25), Some(1.5), Some(2.0)];

pub(super) fn scale_text(pick: Option<f32>, now: f32) -> String {
    match pick {
        None => format!("Auto ({}%)", (now * 100.0).round() as i32),
        Some(v) if now < v - 0.01 => format!(
            "{}% (max {}%)",
            (v * 100.0).round() as i32,
            (now * 100.0).round() as i32
        ),
        Some(v) => format!("{}%", (v * 100.0).round() as i32),
    }
}

pub(super) fn cycle<T: Copy>(list: &[T], at: usize, delta: i32) -> T {
    let n = list.len() as i32;
    list[((at as i32 + delta).rem_euclid(n)) as usize]
}

impl Prefs {
    pub fn card_lead(&self) -> f64 {
        self.countdown.map_or(0.0, f64::from)
    }

    pub fn tune(&self) -> Tune {
        Tune {
            sub_size: self.sub_size,
            sub_base: self.sub_pos,
            sub_color: self.sub_color,
            sub_back: self.sub_back,
            override_styling: !self.sub_keep_styling,
            ..Tune::default()
        }
    }

    pub fn sub_size_fraction(&self) -> f32 {
        (self.sub_size - SUB_SIZE_MIN) as f32 / (SUB_SIZE_MAX - SUB_SIZE_MIN) as f32
    }

    pub fn set_sub_size_fraction(&mut self, fraction: f32) {
        let span = (SUB_SIZE_MAX - SUB_SIZE_MIN) as f32;
        let raw = SUB_SIZE_MIN as f32 + fraction.clamp(0.0, 1.0) * span;
        self.sub_size = (raw / 10.0).round() as i32 * 10;
    }

    pub fn step_sub_size(&mut self, delta: i32) {
        self.sub_size = (self.sub_size + delta * 10).clamp(SUB_SIZE_MIN, SUB_SIZE_MAX);
    }

    pub fn sub_pos_fraction(&self) -> f32 {
        (SUB_POS_LOWEST - self.sub_pos) as f32 / (SUB_POS_LOWEST - SUB_POS_HIGHEST) as f32
    }

    pub fn set_sub_pos_fraction(&mut self, fraction: f32) {
        let span = (SUB_POS_LOWEST - SUB_POS_HIGHEST) as f32;
        self.sub_pos = SUB_POS_LOWEST - (fraction.clamp(0.0, 1.0) * span).round() as i32;
    }

    pub fn step_sub_pos(&mut self, delta: i32) {
        self.sub_pos = (self.sub_pos - delta * 2).clamp(SUB_POS_HIGHEST, SUB_POS_LOWEST);
    }

    pub fn step_sub_color(&mut self, delta: i32) {
        self.sub_color =
            (self.sub_color as i32 + delta).rem_euclid(SUB_COLOR_IDS.len() as i32) as usize;
    }

    pub fn plays_next(&self) -> bool {
        self.autoplay_next && self.countdown.is_some()
    }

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
            night: NightLight::load(store),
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
            volume_step: get("volume_step")
                .and_then(|v| v.parse::<u8>().ok())
                .filter(|v| VOLUME_STEPS.contains(v))
                .unwrap_or(defaults.volume_step),
            audio_language: get("audio_language"),
            subtitle_language: get("subtitle_language"),
            open_episode: get("open_episode")
                .and_then(|v| OpenEpisode::ALL.into_iter().find(|o| o.id() == v))
                .unwrap_or(defaults.open_episode),
            hidden: get("hidden_shows")
                .and_then(|v| serde_json::from_str(&v).ok())
                .unwrap_or_default(),
            files_sort: get("files_sort")
                .and_then(|v| crate::browser::Sort::from_id(&v))
                .unwrap_or(defaults.files_sort),
            smoothing: get("frame_sync")
                .and_then(|v| Smoothing::ALL.into_iter().find(|o| o.id() == v))
                .unwrap_or(defaults.smoothing),
            countdown: get("upnext_countdown").map_or(defaults.countdown, |v| {
                if v == "off" {
                    return None;
                }
                v.parse::<u8>()
                    .ok()
                    .filter(|s| COUNTDOWNS.contains(&Some(*s)))
                    .or(defaults.countdown)
            }),
            sub_size: get("sub_size")
                .and_then(|v| v.parse::<i32>().ok())
                .map_or(defaults.sub_size, |v| v.clamp(SUB_SIZE_MIN, SUB_SIZE_MAX)),
            sub_pos: get("sub_pos")
                .and_then(|v| v.parse::<i32>().ok())
                .map_or(defaults.sub_pos, |v| {
                    v.clamp(SUB_POS_HIGHEST, SUB_POS_LOWEST)
                }),
            sub_color: get("sub_color")
                .and_then(|v| SUB_COLOR_IDS.iter().position(|id| *id == v))
                .unwrap_or(defaults.sub_color),
            sub_back: get("sub_back")
                .and_then(|v| SubBack::ALL.into_iter().find(|b| b.id() == v))
                .unwrap_or(defaults.sub_back),
            update_channel: get(CHANNEL_SETTING)
                .and_then(|v| Channel::from_id(&v))
                .unwrap_or(defaults.update_channel),
            ..prefs
        }
    }

    pub fn save(&self, store: &dyn Store) {
        for (name, get, _) in FLAGS {
            let _ = store.set_flag(name, get(self));
        }
        self.night.save(store);
        let put = |name: &str, value: String| {
            let _ = store.set_setting(name, &value);
        };
        put("volume", self.volume.to_string());
        put("boost", self.boost.to_string());
        put("volume_step", self.volume_step.to_string());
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
        put("sub_size", self.sub_size.to_string());
        put("sub_pos", self.sub_pos.to_string());
        put("sub_color", SUB_COLOR_IDS[self.sub_color].to_owned());
        put("sub_back", self.sub_back.id().to_owned());
        put("open_episode", self.open_episode.id().to_owned());
        put("frame_sync", self.smoothing.id().to_owned());
        put("files_sort", self.files_sort.id().to_owned());
        put(CHANNEL_SETTING, self.update_channel.id().to_owned());
        put(
            "hidden_shows",
            serde_json::to_string(&self.hidden).unwrap_or_default(),
        );
        put(
            "upnext_countdown",
            self.countdown.map_or("off".into(), |s| s.to_string()),
        );
        for (name, code) in [
            ("audio_language", &self.audio_language),
            ("subtitle_language", &self.subtitle_language),
        ] {
            let _ = match code {
                Some(code) => store.set_setting(name, code),
                None => store.remove_setting(name),
            };
        }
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

    pub fn step_scale(&mut self, delta: i32, cap: f32) {
        let offered: Vec<Option<f32>> = SCALES
            .iter()
            .copied()
            .filter(|s| cap < 1.0 || s.is_none_or(|v| v <= cap + 0.01))
            .collect();
        let at = offered
            .iter()
            .position(|s| match (s, self.scale) {
                (None, None) => true,
                (Some(a), Some(b)) => (a - b).abs() < 0.01,
                _ => false,
            })
            .or_else(|| {
                self.scale
                    .and_then(|b| offered.iter().rposition(|s| s.is_some_and(|a| a < b)))
            })
            .unwrap_or(0);
        self.scale = cycle(&offered, at, delta);
    }

    pub fn step_volume(&mut self, delta: i32) {
        self.volume = (self.volume as i32 + delta).clamp(0, 100) as u8;
        if delta > 0 {
            self.muted = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_steps_skip_sizes_above_the_screen_cap() {
        let mut prefs = Prefs {
            scale: None,
            ..Default::default()
        };
        let mut seen = Vec::new();
        for _ in 0..4 {
            prefs.step_scale(1, 1.25);
            seen.push(prefs.scale);
        }
        assert_eq!(seen, [Some(1.0), Some(1.25), None, Some(1.0)]);
        prefs.scale = Some(2.0);
        prefs.step_scale(-1, 1.25);
        assert_eq!(prefs.scale, Some(1.0));
        prefs.step_scale(1, 0.0);
        assert_eq!(prefs.scale, Some(1.25));
    }
}
