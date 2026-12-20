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

pub struct Language {
    pub name: &'static str,
    pub codes: &'static [&'static str],
}

pub const LANGUAGES: [Language; 16] = [
    Language {
        name: "Japanese",
        codes: &["ja", "jpn"],
    },
    Language {
        name: "English",
        codes: &["en", "eng"],
    },
    Language {
        name: "Spanish",
        codes: &["es", "spa"],
    },
    Language {
        name: "Portuguese",
        codes: &["pt", "por"],
    },
    Language {
        name: "French",
        codes: &["fr", "fre", "fra"],
    },
    Language {
        name: "German",
        codes: &["de", "ger", "deu"],
    },
    Language {
        name: "Italian",
        codes: &["it", "ita"],
    },
    Language {
        name: "Russian",
        codes: &["ru", "rus"],
    },
    Language {
        name: "Korean",
        codes: &["ko", "kor"],
    },
    Language {
        name: "Chinese",
        codes: &["zh", "chi", "zho"],
    },
    Language {
        name: "Arabic",
        codes: &["ar", "ara"],
    },
    Language {
        name: "Polish",
        codes: &["pl", "pol"],
    },
    Language {
        name: "Indonesian",
        codes: &["id", "ind"],
    },
    Language {
        name: "Thai",
        codes: &["th", "tha"],
    },
    Language {
        name: "Vietnamese",
        codes: &["vi", "vie"],
    },
    Language {
        name: "Turkish",
        codes: &["tr", "tur"],
    },
];

pub fn language(code: &str) -> Option<usize> {
    let code = code.to_ascii_lowercase();
    let base = code.split(['-', '_']).next().unwrap_or_default();
    LANGUAGES
        .iter()
        .position(|l| l.codes.contains(&code.as_str()) || l.codes.contains(&base))
}

pub fn language_name(code: Option<&str>) -> &'static str {
    code.and_then(language)
        .map_or("File default", |i| LANGUAGES[i].name)
}

pub fn mpv_languages(code: Option<&str>) -> String {
    match code {
        Some(code) => {
            language(code).map_or_else(|| code.to_owned(), |i| LANGUAGES[i].codes.join(","))
        }
        None => String::new(),
    }
}

pub fn language_short(code: &str) -> Option<String> {
    if code.is_empty() || code.eq_ignore_ascii_case("und") {
        return None;
    }
    let short = language(code).map_or(code, |i| LANGUAGES[i].codes[0]);
    Some(short.to_ascii_uppercase())
}

pub fn track_in(tracks: &[Track], current: Option<i64>, language: usize) -> Option<i64> {
    let speaks = |t: &&Track| t.lang.as_deref().and_then(self::language) == Some(language);
    let current = index_of(tracks, current).map(|i| &tracks[i]);
    if current.is_some_and(|t| speaks(&t)) {
        return None;
    }
    tracks.iter().find(speaks).map(|t| t.id)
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
    let language = t.lang.as_deref().map(|code| {
        language(code).map_or_else(
            || code.to_ascii_uppercase(),
            |i| LANGUAGES[i].name.to_string(),
        )
    });
    match (language, t.title.as_deref().filter(|s| !s.is_empty())) {
        (Some(language), Some(title)) => match title_without_language(title, &language) {
            Some(rest) if rest.is_empty() => language,
            Some(rest) => format!("{language}, {rest}"),
            None => format!("{language}, {title}"),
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
    parts.join(", ")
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
        assert_eq!(track_label(&t), "English, Commentary");
    }

    #[test]
    fn a_title_repeating_the_language_is_not_shown_twice() {
        let mut t = track(1);
        t.lang = Some("eng".into());
        t.title = Some("English (ASS, embedded font)".into());
        assert_eq!(track_label(&t), "English, ASS, embedded font");
        t.title = Some("[SubsPlease] English".into());
        assert_eq!(track_label(&t), "English, SubsPlease");
        t.title = Some("english".into());
        assert_eq!(track_label(&t), "English");
    }

    #[test]
    fn audio_details_name_the_channels() {
        let mut t = track(1);
        t.codec = Some("aac".into());
        t.channels = Some(2);
        t.default = true;
        assert_eq!(track_detail(&t), "AAC 2.0, default");
        t.channels = Some(6);
        t.default = false;
        assert_eq!(track_detail(&t), "AAC 5.1");
    }

    #[test]
    fn languages_shorten_for_the_files_list() {
        assert_eq!(language_short("jpn").as_deref(), Some("JA"));
        assert_eq!(language_short("en").as_deref(), Some("EN"));
        assert_eq!(language_short("und"), None);
        assert_eq!(language_short("pt-BR").as_deref(), Some("PT"));
        assert_eq!(language_short("xx").as_deref(), Some("XX"));
    }

    fn spoken(id: i64, lang: &str) -> Track {
        Track {
            lang: Some(lang.into()),
            ..track(id)
        }
    }

    #[test]
    fn the_preferred_language_is_picked_only_when_the_current_track_is_another() {
        let english = language("en").unwrap();
        let tracks = vec![spoken(1, "spa"), spoken(2, "eng"), spoken(3, "en-US")];
        assert_eq!(track_in(&tracks, Some(1), english), Some(2));
        assert_eq!(track_in(&tracks, None, english), Some(2));
        assert_eq!(track_in(&tracks, Some(3), english), None);
        assert_eq!(track_in(&tracks, Some(1), language("ja").unwrap()), None);
    }

    #[test]
    fn a_language_code_names_itself_and_lists_every_code_for_mpv() {
        assert_eq!(language_name(Some("ja")), "Japanese");
        assert_eq!(language_name(None), "File default");
        assert_eq!(mpv_languages(Some("fr")), "fr,fre,fra");
        assert_eq!(mpv_languages(Some("tlh")), "tlh");
        assert_eq!(mpv_languages(None), "");
    }

    #[test]
    fn the_subtitle_menu_ends_with_loading_from_a_drive() {
        let state = State {
            sub_tracks: vec![track(1)].into(),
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
            sub_tracks: vec![track(1), track(2)].into(),
            sub_id: Some(2),
            ..State::default()
        };
        assert_eq!(Menu::Subs.labels(&state).last().unwrap(), "Off");
        assert_eq!(Menu::Subs.nav(&state).index(), 1);
        let none = State {
            sub_tracks: vec![track(1)].into(),
            ..State::default()
        };
        assert_eq!(Menu::Subs.nav(&none).index(), 1);
    }
}
