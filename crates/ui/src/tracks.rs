use mio_player::{State, Track};

use crate::fmt;
use crate::nav::ListNav;
use crate::rows::{Marker, Row};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Episodes,
    Subs,
    Audio,
    Video,
    Chapters,
}

impl Menu {
    pub fn tab(self) -> i32 {
        match self {
            Menu::Episodes => 0,
            Menu::Subs => 1,
            Menu::Audio => 2,
            Menu::Video => 3,
            Menu::Chapters => 4,
        }
    }

    pub fn from_tab(tab: i32) -> Self {
        match tab {
            0 => Menu::Episodes,
            1 => Menu::Subs,
            2 => Menu::Audio,
            3 => Menu::Video,
            _ => Menu::Chapters,
        }
    }

    pub fn labels(self, state: &State) -> Vec<String> {
        match self {
            Menu::Episodes | Menu::Video => Vec::new(),
            Menu::Audio => state.audio_tracks.iter().map(track_label).collect(),
            Menu::Subs => state
                .sub_tracks
                .iter()
                .map(track_label)
                .chain(std::iter::once("Off".to_string()))
                .collect(),
            Menu::Chapters => state
                .chapters
                .iter()
                .map(|ch| {
                    format!(
                        "{}  {}",
                        fmt::time(ch.start),
                        if ch.title.is_empty() {
                            "Chapter"
                        } else {
                            &ch.title
                        }
                    )
                })
                .collect(),
        }
    }

    pub fn rows(self, state: &State) -> Vec<Row> {
        let current = match self {
            Menu::Audio => index_of(&state.audio_tracks, state.audio_id),
            Menu::Subs => {
                index_of(&state.sub_tracks, state.sub_id).or(Some(state.sub_tracks.len()))
            }
            _ => None,
        };
        let details: Vec<String> = match self {
            Menu::Audio => state.audio_tracks.iter().map(track_detail).collect(),
            Menu::Subs => state.sub_tracks.iter().map(track_detail).collect(),
            _ => Vec::new(),
        };
        self.labels(state)
            .into_iter()
            .enumerate()
            .map(|(i, l)| {
                let row = Row::new(i, l).subtitle(details.get(i).cloned().unwrap_or_default());
                if current == Some(i) {
                    row.marker(Marker::Accent).icon("check")
                } else {
                    row
                }
            })
            .chain((self == Menu::Subs).then(|| {
                Row::new(state.sub_tracks.len() + 1, "Load from a drive…").icon("folder-open")
            }))
            .collect()
    }

    pub fn nav(self, state: &State) -> ListNav {
        let (len, current) = match self {
            Menu::Audio => (
                state.audio_tracks.len(),
                index_of(&state.audio_tracks, state.audio_id),
            ),
            Menu::Subs => (
                state.sub_tracks.len() + 2,
                index_of(&state.sub_tracks, state.sub_id).or(Some(state.sub_tracks.len())),
            ),
            Menu::Chapters => (state.chapters.len(), None),
            Menu::Episodes | Menu::Video => (0, None),
        };
        let mut nav = ListNav::new(len);
        nav.select(current.unwrap_or(0));
        nav
    }
}

pub fn index_of(tracks: &[Track], id: Option<i64>) -> Option<usize> {
    id.and_then(|id| tracks.iter().position(|t| t.id == id))
}

fn language_name(code: &str) -> Option<&'static str> {
    Some(match code.to_ascii_lowercase().as_str() {
        "en" | "eng" => "English",
        "ja" | "jpn" => "Japanese",
        "es" | "spa" => "Spanish",
        "fr" | "fre" | "fra" => "French",
        "de" | "ger" | "deu" => "German",
        "it" | "ita" => "Italian",
        "pt" | "por" => "Portuguese",
        "ru" | "rus" => "Russian",
        "pl" | "pol" => "Polish",
        "ko" | "kor" => "Korean",
        "zh" | "chi" | "zho" => "Chinese",
        "ar" | "ara" => "Arabic",
        _ => return None,
    })
}

pub fn language_short(code: &str) -> Option<String> {
    let code = code.to_ascii_lowercase();
    if code == "und" || code.is_empty() {
        return None;
    }
    let short = match code.as_str() {
        "eng" => "en",
        "jpn" => "ja",
        "spa" => "es",
        "fre" | "fra" => "fr",
        "ger" | "deu" => "de",
        "ita" => "it",
        "por" => "pt",
        "rus" => "ru",
        "pol" => "pl",
        "kor" => "ko",
        "chi" | "zho" => "zh",
        "ara" => "ar",
        other => other,
    };
    Some(short.to_ascii_uppercase())
}

pub fn video_codec_name(codec: &str) -> String {
    let codec = codec.to_ascii_lowercase();
    match codec.as_str() {
        "hevc" | "h265" => "HEVC".into(),
        "h264" | "avc" | "avc1" => "H.264".into(),
        "av1" => "AV1".into(),
        "vp9" => "VP9".into(),
        "vp8" => "VP8".into(),
        "mpeg2video" => "MPEG-2".into(),
        "mpeg4" => "MPEG-4".into(),
        other => other.to_ascii_uppercase(),
    }
}

fn channel_layout(channels: u32) -> String {
    match channels {
        1 => "1.0".into(),
        2 => "2.0".into(),
        6 => "5.1".into(),
        8 => "7.1".into(),
        n => format!("{n} ch"),
    }
}

fn title_without_language(title: &str, language: &str) -> Option<String> {
    let at = title
        .to_ascii_lowercase()
        .find(&language.to_ascii_lowercase())?;
    let rest = format!("{}{}", &title[..at], &title[at + language.len()..]);
    Some(
        rest.trim_matches(|c: char| c.is_whitespace() || "()[]{}-–—·:,|/".contains(c))
            .to_string(),
    )
}

fn codec_name(codec: &str) -> String {
    match codec {
        "ass" | "ssa" => "ASS".into(),
        "subrip" | "srt" => "SRT".into(),
        "hdmv_pgs_subtitle" | "pgssub" => "PGS".into(),
        "webvtt" => "WebVTT".into(),
        "dvd_subtitle" | "dvdsub" => "VobSub".into(),
        "aac" => "AAC".into(),
        "opus" => "Opus".into(),
        "flac" => "FLAC".into(),
        "ac3" => "AC-3".into(),
        "eac3" => "E-AC-3".into(),
        "dts" => "DTS".into(),
        "truehd" => "TrueHD".into(),
        "mp3" => "MP3".into(),
        other => other.to_ascii_uppercase(),
    }
}

pub fn track_label(t: &Track) -> String {
    let language = t
        .lang
        .as_deref()
        .map(|code| language_name(code).map_or_else(|| code.to_ascii_uppercase(), str::to_string));
    match (language, t.title.as_deref().filter(|s| !s.is_empty())) {
        (Some(language), Some(title)) => match title_without_language(title, &language) {
            Some(rest) if rest.is_empty() => language,
            Some(rest) => format!("{language} · {rest}"),
            None => format!("{language} · {title}"),
        },
        (Some(language), None) => language,
        (None, Some(title)) => title.to_string(),
        (None, None) => format!("Track {}", t.id),
    }
}

pub fn track_detail(t: &Track) -> String {
    let mut parts = Vec::new();
    if let Some(codec) = &t.codec {
        parts.push(match t.channels {
            Some(channels) => format!("{} {}", codec_name(codec), channel_layout(channels)),
            None if t.styled => format!("{}, styled", codec_name(codec)),
            None => codec_name(codec),
        });
    }
    if t.default {
        parts.push("default".to_string());
    }
    if t.external {
        parts.push("external".to_string());
    }
    parts.join(" · ")
}

pub fn next_in_cycle(tracks: &[Track], current: Option<i64>, allow_off: bool) -> Option<i64> {
    let pos = index_of(tracks, current);
    match (pos, allow_off) {
        (None, _) => tracks.first().map(|t| t.id),
        (Some(i), true) if i + 1 == tracks.len() => None,
        (Some(i), _) => tracks.get((i + 1) % tracks.len()).map(|t| t.id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_player::TrackKind;

    fn track(id: i64) -> Track {
        Track {
            id,
            kind: TrackKind::Sub,
            title: None,
            lang: None,
            codec: None,
            default: false,
            external: false,
            channels: None,
            styled: false,
        }
    }

    #[test]
    fn cycling_subtitles_passes_through_off() {
        let tracks = vec![track(1), track(2)];
        assert_eq!(next_in_cycle(&tracks, None, true), Some(1));
        assert_eq!(next_in_cycle(&tracks, Some(1), true), Some(2));
        assert_eq!(next_in_cycle(&tracks, Some(2), true), None);
    }

    #[test]
    fn cycling_audio_wraps() {
        let tracks = vec![track(1), track(2)];
        assert_eq!(next_in_cycle(&tracks, Some(2), false), Some(1));
        assert_eq!(next_in_cycle(&[], None, false), None);
    }

    #[test]
    fn labels_fall_back_to_the_id() {
        assert_eq!(track_label(&track(3)), "Track 3");
        let mut t = track(1);
        t.title = Some("Commentary".into());
        t.lang = Some("eng".into());
        assert_eq!(track_label(&t), "English · Commentary");
    }

    #[test]
    fn a_title_repeating_the_language_is_not_shown_twice() {
        let mut t = track(1);
        t.lang = Some("eng".into());
        t.title = Some("English (ASS, embedded font)".into());
        assert_eq!(track_label(&t), "English · ASS, embedded font");
        t.title = Some("[SubsPlease] English".into());
        assert_eq!(track_label(&t), "English · SubsPlease");
        t.title = Some("english".into());
        assert_eq!(track_label(&t), "English");
    }

    #[test]
    fn audio_details_name_the_channels() {
        let mut t = track(1);
        t.codec = Some("aac".into());
        t.channels = Some(2);
        t.default = true;
        assert_eq!(track_detail(&t), "AAC 2.0 · default");
        t.channels = Some(6);
        t.default = false;
        assert_eq!(track_detail(&t), "AAC 5.1");
    }

    #[test]
    fn languages_shorten_for_the_files_list() {
        assert_eq!(language_short("jpn").as_deref(), Some("JA"));
        assert_eq!(language_short("en").as_deref(), Some("EN"));
        assert_eq!(language_short("und"), None);
    }

    #[test]
    fn the_subtitle_menu_ends_with_loading_from_a_drive() {
        let state = State {
            sub_tracks: vec![track(1)],
            sub_id: Some(1),
            ..State::default()
        };
        let rows = Menu::Subs.rows(&state);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].title, "Off");
        assert_eq!(rows[2].title, "Load from a drive…");
        let mut nav = Menu::Subs.nav(&state);
        nav.select(2);
        assert_eq!(nav.index(), 2);
    }

    #[test]
    fn the_subtitle_menu_starts_on_the_current_track_with_off_last() {
        let state = State {
            sub_tracks: vec![track(1), track(2)],
            sub_id: Some(2),
            ..State::default()
        };
        assert_eq!(Menu::Subs.labels(&state).last().unwrap(), "Off");
        assert_eq!(Menu::Subs.nav(&state).index(), 1);
        let none = State {
            sub_tracks: vec![track(1)],
            ..State::default()
        };
        assert_eq!(Menu::Subs.nav(&none).index(), 1);
    }
}
