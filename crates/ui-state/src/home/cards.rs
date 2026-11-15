use super::Card;
use super::Cell;
use super::Hero;
use super::More;
use super::RECENT_LIMIT;
use super::Shelf;
use super::ShelfKind;
use crate::fmt;
use mio_core::library::{Library, Series};
use mio_core::resume::{Progress, ResumeState, classify};
use mio_sources::drives::Place;
use mio_store::WatchRecord;
use std::path::{Path, PathBuf};

pub(super) fn record_card(record: &WatchRecord, library: &Library) -> (Cell, Card) {
    let series = find_series(library, record);
    let title = series
        .map(|i| library.series[i].title.clone())
        .unwrap_or_else(|| record_title(record));
    let episode = series
        .and_then(|i| {
            library.series[i]
                .episodes
                .iter()
                .find(|e| e.file.is_key(&record.key))
        })
        .and_then(|e| fmt::episode_label(&e.parsed))
        .or_else(|| stream_label(record));
    let state = if watching(record) {
        fmt::left((record.duration - record.position).max(0.0))
    } else {
        "Watched".to_string()
    };
    let on_art = match &episode {
        Some(label) => format!("{label} · {state}"),
        None => state.clone(),
    };
    let card = Card {
        title: title.clone(),
        meta: state,
        on_art,
        progress: (record.duration > 0.0)
            .then(|| (record.position / record.duration).clamp(0.0, 1.0) as f32),
        art: title,
        ..Card::default()
    };
    (
        Cell::Continue {
            record: record.clone(),
            series,
        },
        card,
    )
}

pub(super) fn day_group(updated_at: i64, today: i64) -> &'static str {
    const DAY: i64 = 86_400;
    if updated_at >= today {
        "Today"
    } else if updated_at >= today - DAY {
        "Yesterday"
    } else if updated_at >= today - 6 * DAY {
        "This week"
    } else {
        "Earlier"
    }
}

pub fn series_card(series: &Series, source: &'static str) -> Card {
    Card {
        title: series.title.clone(),
        meta: format!(
            "{} · {} eps",
            format_of(series.episodes.len()),
            series.episodes.len()
        ),
        count: series.episodes.len(),
        progress: None,
        source,
        art: series.title.clone(),
        ..Card::default()
    }
}

pub fn format_of(episodes: usize) -> &'static str {
    if episodes > 1 { "TV" } else { "Movie" }
}

pub fn watching(record: &WatchRecord) -> bool {
    !matches!(
        classify(Some(Progress {
            position: record.position,
            duration: record.duration
        })),
        ResumeState::Watched
    )
}

pub(super) fn stream_label(record: &WatchRecord) -> Option<String> {
    let (_, episode) = record.key.parse_al()?;
    Some(format!("E{episode}"))
}

pub(super) fn record_title(record: &WatchRecord) -> String {
    if record.title.is_empty() {
        fmt::display_title(Path::new(&record.key.0))
    } else {
        record.title.clone()
    }
}

pub fn find_series(library: &Library, record: &WatchRecord) -> Option<usize> {
    library.series_of(&record.key)
}

pub(super) fn folder_shelves(
    library: &Library,
    folders: &[Place],
    matching: &[usize],
) -> Vec<Shelf> {
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for &i in matching {
        let first = library.series[i].episodes.first().map(|e| &e.file.path);
        let title = first
            .and_then(|p| folders.iter().find(|f| p.starts_with(&f.path)))
            .map_or_else(|| "Library".to_string(), |f| f.name.clone());
        match groups.iter_mut().find(|(t, _)| *t == title) {
            Some((_, list)) => list.push(i),
            None => groups.push((title, vec![i])),
        }
    }
    let single = groups.len() == 1;
    groups
        .into_iter()
        .map(|(title, list)| Shelf {
            kind: ShelfKind::Other,
            title: if single { "Library".into() } else { title },
            wide: false,
            tag: if single { "" } else { "Read-only" },
            tag_icon: if single { "" } else { "hard-drive" },
            tag_accent: false,
            more: More::None,
            cards: list
                .iter()
                .map(|&i| series_card(&library.series[i], if single { "" } else { "hard-drive" }))
                .collect(),
            cells: list.into_iter().map(Cell::Series).collect(),
        })
        .collect()
}

pub(super) fn recently_added(library: &Library) -> Option<Shelf> {
    let mut added: Vec<(i64, usize)> = library
        .series
        .iter()
        .enumerate()
        .filter_map(|(i, s)| Some((s.episodes.iter().map(|e| e.file.modified).max()?, i)))
        .filter(|(at, _)| *at > 0)
        .collect();
    if added.is_empty() {
        return None;
    }
    added.sort_by_key(|&(at, i)| (std::cmp::Reverse(at), i));
    added.truncate(RECENT_LIMIT);
    Some(Shelf {
        kind: ShelfKind::Other,
        title: "Recently added".into(),
        wide: false,
        tag: "",
        tag_icon: "",
        tag_accent: false,
        more: More::None,
        cards: added
            .iter()
            .map(|&(_, i)| series_card(&library.series[i], ""))
            .collect(),
        cells: added.into_iter().map(|(_, i)| Cell::Series(i)).collect(),
    })
}

pub(super) fn hero_for(record: &WatchRecord, library: &Library) -> Hero {
    let series = find_series(library, record);
    let title = series
        .map(|i| library.series[i].title.clone())
        .unwrap_or_else(|| record_title(record));
    let episode = series
        .and_then(|i| {
            library.series[i]
                .episodes
                .iter()
                .find(|e| e.file.is_key(&record.key))
                .and_then(|e| fmt::episode_label(&e.parsed))
        })
        .or_else(|| stream_label(record));
    let streamed = series
        .is_none()
        .then(|| record.key.parse_al())
        .flatten()
        .map(|(id, _)| id);
    let episodes = series.map_or(1, |i| library.series[i].episodes.len());
    let left = fmt::left((record.duration - record.position).max(0.0));
    let play = match &episode {
        Some(label) => format!("{label} · {left}"),
        None => format!("Continue · {left}"),
    };
    let stream = series.is_none()
        && (record.key.parse_al().is_some() || record.key.parse_torrent().is_some());
    Hero {
        kicker: "CONTINUE WATCHING",
        title: title.clone(),
        score: String::new(),
        facts: if stream {
            Vec::new()
        } else {
            facts_for(episodes)
        },
        genres: Vec::new(),
        desc: String::new(),
        play,
        series,
        path: PathBuf::from(&record.key.0),
        record: Some(record.clone()),
        show: streamed,
    }
}

pub(super) fn facts_for(episodes: usize) -> Vec<String> {
    vec![
        format_of(episodes).to_string(),
        crate::fmt::count(episodes, "episode"),
    ]
}

pub(super) fn library_hero(library: &Library) -> Option<Hero> {
    let series = library.series.first()?;
    let first = series.episodes.first()?;
    Some(Hero {
        kicker: "FROM YOUR LIBRARY",
        title: series.title.clone(),
        score: String::new(),
        facts: facts_for(series.episodes.len()),
        genres: Vec::new(),
        desc: String::new(),
        play: "Play".into(),
        series: Some(0),
        path: first.file.path.clone(),
        record: None,
        show: None,
    })
}
