use animeos_player::{State, Track};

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
    pub fn title(self) -> &'static str {
        match self {
            Menu::Episodes => "Episodes",
            Menu::Audio => "Audio",
            Menu::Subs => "Subtitles",
            Menu::Video => "Video",
            Menu::Chapters => "Chapters",
        }
    }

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
            Menu::Subs => std::iter::once("Off".to_string())
                .chain(state.sub_tracks.iter().map(track_label))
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
            Menu::Subs => index_of(&state.sub_tracks, state.sub_id)
                .map(|i| i + 1)
                .or(Some(0)),
            _ => None,
        };
        self.labels(state)
            .into_iter()
            .enumerate()
            .map(|(i, l)| {
                let row = Row::new(i, l);
                if current == Some(i) {
                    row.marker(Marker::Accent).icon("check")
                } else {
                    row
                }
            })
            .collect()
    }

    pub fn nav(self, state: &State) -> ListNav {
        let (len, current) = match self {
            Menu::Audio => (
                state.audio_tracks.len(),
                index_of(&state.audio_tracks, state.audio_id),
            ),
            Menu::Subs => (
                state.sub_tracks.len() + 1,
                index_of(&state.sub_tracks, state.sub_id)
                    .map(|i| i + 1)
                    .or(Some(0)),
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

pub fn track_label(t: &Track) -> String {
    let mut parts = Vec::new();
    if let Some(title) = &t.title {
        parts.push(title.clone());
    }
    if let Some(lang) = &t.lang {
        parts.push(lang.clone());
    }
    if let Some(codec) = &t.codec {
        parts.push(codec.clone());
    }
    if parts.is_empty() {
        format!("Track {}", t.id)
    } else {
        parts.join("  ")
    }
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
    use animeos_player::TrackKind;

    fn track(id: i64) -> Track {
        Track {
            id,
            kind: TrackKind::Sub,
            title: None,
            lang: None,
            codec: None,
            default: false,
            external: false,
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
        assert_eq!(track_label(&t), "Commentary  eng");
    }

    #[test]
    fn the_subtitle_menu_starts_on_the_current_track_after_off() {
        let state = State {
            sub_tracks: vec![track(1), track(2)],
            sub_id: Some(2),
            ..State::default()
        };
        assert_eq!(Menu::Subs.labels(&state)[0], "Off");
        assert_eq!(Menu::Subs.nav(&state).index(), 2);
        let none = State {
            sub_tracks: vec![track(1)],
            ..State::default()
        };
        assert_eq!(Menu::Subs.nav(&none).index(), 0);
    }
}
