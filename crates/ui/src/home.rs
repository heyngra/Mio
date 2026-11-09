use std::path::{Path, PathBuf};

use mio_core::library::{Library, Series};
use mio_core::resume::{Progress, ResumeState, classify};
use mio_store::WatchRecord;

use crate::fmt;
use crate::grid::GridNav;
use crate::screen::Action;

const CONTINUE_LIMIT: usize = 12;
const HERO_BUTTONS: usize = 2;
pub const HERO_SLIDES: usize = 6;

#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    HeroPlay,
    HeroEpisodes,
    Continue {
        record: WatchRecord,
        series: Option<usize>,
    },
    Series(usize),
    Show(i64),
    NextUp {
        show: i64,
        episode: u32,
        file: Option<(PathBuf, usize)>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct NextUp {
    pub show: i64,
    pub episode: u32,
    pub title: String,
    pub name: String,
    pub file: Option<(PathBuf, usize)>,
    pub at: i64,
}

pub fn next_up(history: &[WatchRecord], aired: impl Fn(i64) -> Option<u32>) -> Vec<(i64, u32)> {
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for record in history {
        let Some((show, episode)) = record.key.parse_al() else {
            continue;
        };
        if seen.contains(&show) {
            continue;
        }
        seen.push(show);
        if watching(record) {
            continue;
        }
        let next = episode + 1;
        if aired(show).is_some_and(|n| next <= n) {
            out.push((show, next));
        }
        if out.len() >= CONTINUE_LIMIT {
            break;
        }
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Card {
    pub title: String,
    pub meta: String,
    pub sub: String,
    pub on_art: String,
    pub count: usize,
    pub fresh: bool,
    pub progress: Option<f32>,
    pub source: &'static str,
    pub art: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shelf {
    pub title: String,
    pub wide: bool,
    pub tag: &'static str,
    pub tag_icon: &'static str,
    pub tag_accent: bool,
    pub more: &'static str,
    pub cells: Vec<Cell>,
    pub cards: Vec<Card>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hero {
    pub kicker: &'static str,
    pub title: String,
    pub score: String,
    pub facts: Vec<String>,
    pub genres: Vec<&'static str>,
    pub desc: String,
    pub play: String,
    pub series: Option<usize>,
    pub path: PathBuf,
    pub record: Option<WatchRecord>,
    pub show: Option<i64>,
}

impl Hero {
    fn buttons(&self) -> usize {
        if self.show.is_some() { 1 } else { HERO_BUTTONS }
    }
}

#[derive(Debug, Clone, Default)]
pub struct HomeState {
    pub nav: GridNav,
    pub hero: Option<Hero>,
    pub slides: Vec<Hero>,
    pub slide: usize,
    pub shelves: Vec<Shelf>,
    pub searching: bool,
    pub history: bool,
}

fn record_card(record: &WatchRecord, library: &Library) -> (Cell, Card) {
    let series = find_series(library, record);
    let title = series
        .map(|i| library.series[i].title.clone())
        .unwrap_or_else(|| record_title(record));
    let episode = series
        .and_then(|i| {
            library.series[i]
                .episodes
                .iter()
                .find(|e| e.file.key() == record.key)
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

fn day_group(updated_at: i64, today: i64) -> &'static str {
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

pub(crate) fn watching(record: &WatchRecord) -> bool {
    !matches!(
        classify(Some(Progress {
            position: record.position,
            duration: record.duration
        })),
        ResumeState::Watched
    )
}

fn stream_label(record: &WatchRecord) -> Option<String> {
    let (_, episode) = record.key.parse_al()?;
    Some(format!("E{episode}"))
}

fn record_title(record: &WatchRecord) -> String {
    if record.title.is_empty() {
        fmt::display_title(Path::new(&record.key.0))
    } else {
        record.title.clone()
    }
}

pub(crate) fn find_series(library: &Library, record: &WatchRecord) -> Option<usize> {
    library
        .series
        .iter()
        .position(|s| s.episodes.iter().any(|e| e.file.key() == record.key))
}

fn folder_title(folder: &Path) -> String {
    folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| folder.display().to_string())
}

fn folder_shelves(library: &Library, folders: &[PathBuf], matching: &[usize]) -> Vec<Shelf> {
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for &i in matching {
        let first = library.series[i].episodes.first().map(|e| &e.file.path);
        let title = first
            .and_then(|p| folders.iter().find(|f| p.starts_with(f)))
            .map_or_else(|| "Library".to_string(), |f| folder_title(f));
        match groups.iter_mut().find(|(t, _)| *t == title) {
            Some((_, list)) => list.push(i),
            None => groups.push((title, vec![i])),
        }
    }
    let single = groups.len() == 1;
    groups
        .into_iter()
        .map(|(title, list)| Shelf {
            title: if single { "Library".into() } else { title },
            wide: false,
            tag: if single { "" } else { "Read-only" },
            tag_icon: if single { "" } else { "hard-drive" },
            tag_accent: false,
            more: "",
            cards: list
                .iter()
                .map(|&i| series_card(&library.series[i], if single { "" } else { "hard-drive" }))
                .collect(),
            cells: list.into_iter().map(Cell::Series).collect(),
        })
        .collect()
}

impl HomeState {
    pub fn build(
        history: &[WatchRecord],
        library: &Library,
        folders: &[PathBuf],
        previous: Option<&HomeState>,
        query: &str,
        fallback: Vec<Hero>,
    ) -> Self {
        let needle = query.trim().to_lowercase();
        let searching = !needle.is_empty();
        let mut slides: Vec<Hero> = Vec::new();
        let mut shelves = Vec::new();
        if searching {
            let found: Vec<usize> = library
                .series
                .iter()
                .enumerate()
                .filter(|(_, s)| s.title.to_lowercase().contains(&needle))
                .map(|(i, _)| i)
                .collect();
            if !found.is_empty() {
                shelves.push(Shelf {
                    title: "Results".into(),
                    wide: false,
                    tag: "",
                    tag_icon: "",
                    tag_accent: false,
                    more: "",
                    cards: found
                        .iter()
                        .map(|&i| series_card(&library.series[i], ""))
                        .collect(),
                    cells: found.into_iter().map(Cell::Series).collect(),
                });
            }
        } else {
            let resumable: Vec<&WatchRecord> = history
                .iter()
                .filter(|r| watching(r))
                .take(CONTINUE_LIMIT)
                .collect();
            for record in &resumable {
                let hero = hero_for(record, library);
                if slides.len() < HERO_SLIDES
                    && (hero.series.is_none() || slides.iter().all(|h| h.series != hero.series))
                {
                    slides.push(hero);
                }
            }
            if slides.is_empty() {
                slides.extend(library_hero(library));
            }
            if slides.is_empty() {
                slides = fallback;
                slides.truncate(HERO_SLIDES);
            }
            if !resumable.is_empty() {
                let (cells, cards): (Vec<_>, Vec<_>) = resumable
                    .iter()
                    .map(|r| {
                        let left = (r.duration - r.position).max(0.0);
                        let series = find_series(library, r);
                        let title = series
                            .map(|i| library.series[i].title.clone())
                            .unwrap_or_else(|| record_title(r));
                        let episode = series
                            .and_then(|i| {
                                library.series[i]
                                    .episodes
                                    .iter()
                                    .find(|e| e.file.key() == r.key)
                            })
                            .and_then(|e| fmt::episode_label(&e.parsed))
                            .or_else(|| stream_label(r));
                        let on_art = match &episode {
                            Some(label) => format!("{label} · {}", fmt::left(left)),
                            None => fmt::left(left),
                        };
                        let card = Card {
                            title: title.clone(),
                            meta: fmt::left(left),
                            sub: String::new(),
                            on_art,
                            progress: (r.duration > 0.0).then(|| (r.position / r.duration) as f32),
                            art: title,
                            ..Card::default()
                        };
                        let cell = Cell::Continue {
                            record: (*r).clone(),
                            series,
                        };
                        (cell, card)
                    })
                    .unzip();
                shelves.push(Shelf {
                    title: "Continue watching".into(),
                    wide: true,
                    tag: "",
                    tag_icon: "",
                    tag_accent: false,
                    more: "History",
                    cells,
                    cards,
                });
                let started: Vec<usize> = history
                    .iter()
                    .filter(|r| watching(r))
                    .filter_map(|r| find_series(library, r))
                    .collect();
                let mut seen = Vec::new();
                let mut fresh = Vec::new();
                for i in started {
                    if seen.contains(&i) {
                        continue;
                    }
                    seen.push(i);
                    let series = &library.series[i];
                    let unwatched: Vec<usize> = (0..series.episodes.len())
                        .filter(|&e| {
                            let key = series.episodes[e].file.key();
                            !history.iter().any(|r| r.key == key && !watching(r))
                        })
                        .collect();
                    if unwatched.len() < series.episodes.len() {
                        fresh.push((i, unwatched));
                    }
                }
                if !fresh.is_empty() {
                    shelves.push(Shelf {
                        title: "New episodes".into(),
                        wide: false,
                        tag: "From your list",
                        tag_icon: "",
                        tag_accent: true,
                        more: "",
                        cards: fresh
                            .iter()
                            .map(|(i, unwatched)| {
                                let series = &library.series[*i];
                                Card {
                                    title: series.title.clone(),
                                    meta: match unwatched.len() {
                                        1 => "1 new episode".into(),
                                        n => format!("{n} new episodes"),
                                    },
                                    count: unwatched.len(),
                                    fresh: true,
                                    art: series.title.clone(),
                                    ..Card::default()
                                }
                            })
                            .collect(),
                        cells: fresh.iter().map(|(i, _)| Cell::Series(*i)).collect(),
                    });
                }
            }
            let all: Vec<usize> = (0..library.series.len()).collect();
            shelves.extend(folder_shelves(library, folders, &all));
        }
        let slide = previous
            .filter(|p| p.searching == searching && p.slides.len() == slides.len())
            .map_or(0, |p| p.slide);
        let hero = slides.get(slide).cloned();
        let mut state = Self {
            nav: GridNav::new(Vec::new()),
            hero,
            slides,
            slide,
            shelves,
            searching,
            history: false,
        };
        state.nav = state.grid();
        if let Some(prev) = previous
            && prev.hero.is_some() == state.hero.is_some()
            && prev.searching == searching
        {
            state.nav.select(prev.nav.row(), prev.nav.col());
        }
        state
    }

    pub fn goto_slide(&mut self, i: usize) {
        let Some(hero) = self.slides.get(i) else {
            return;
        };
        self.slide = i;
        self.hero = Some(hero.clone());
        let (row, col) = (self.nav.row(), self.nav.col());
        self.nav = self.grid();
        self.nav.select(
            row,
            col.min(self.hero.as_ref().map_or(0, |h| h.buttons() - 1)),
        );
    }

    pub fn slide_dir(&self, key: crate::input::Key) -> Option<i32> {
        use crate::input::Key;
        let buttons = self.hero.as_ref().map(Hero::buttons)?;
        if self.nav.row() != 0 || self.slides.len() < 2 {
            return None;
        }
        match key {
            Key::Left if self.nav.col() == 0 => Some(-1),
            Key::Right if self.nav.col() + 1 >= buttons => Some(1),
            _ => None,
        }
    }

    pub fn history(history: &[WatchRecord], library: &Library, today: i64) -> Self {
        let mut shelves: Vec<Shelf> = Vec::new();
        for record in history {
            let group = day_group(record.updated_at, today);
            let (cell, card) = record_card(record, library);
            match shelves.last_mut() {
                Some(shelf) if shelf.title == group => {
                    shelf.cells.push(cell);
                    shelf.cards.push(card);
                }
                _ => shelves.push(Shelf {
                    title: group.into(),
                    wide: true,
                    tag: "",
                    tag_icon: "",
                    tag_accent: false,
                    more: "",
                    cells: vec![cell],
                    cards: vec![card],
                }),
            }
        }
        if let Some(first) = shelves.first_mut() {
            first.more = "Home";
        }
        let nav = GridNav::new(shelves.iter().map(|s| s.cells.len()).collect());
        Self {
            nav,
            hero: None,
            slides: Vec::new(),
            slide: 0,
            shelves,
            searching: false,
            history: true,
        }
    }

    pub fn add_shelf(&mut self, shelf: Shelf) {
        let at = self
            .shelves
            .iter()
            .take_while(|s| s.title == "Continue watching" || s.title == "New episodes")
            .count();
        self.insert_shelf(at, shelf);
    }

    pub fn drop_shelf(&mut self, title: &str) {
        let Some(at) = self.shelves.iter().position(|s| s.title == title) else {
            return;
        };
        let offset = usize::from(self.hero.is_some());
        let (row, col) = (self.nav.row(), self.nav.col());
        self.shelves.remove(at);
        self.nav = self.grid();
        let row = if row > at + offset { row - 1 } else { row };
        self.nav.select(row, col);
    }

    pub fn sort_continue(&mut self, stamp: impl Fn(&Cell) -> i64) {
        let Some(shelf) = self
            .shelves
            .iter_mut()
            .find(|s| s.title == "Continue watching")
        else {
            return;
        };
        let mut pairs: Vec<(Cell, Card)> = std::mem::take(&mut shelf.cells)
            .into_iter()
            .zip(std::mem::take(&mut shelf.cards))
            .collect();
        pairs.sort_by_key(|(cell, _)| std::cmp::Reverse(stamp(cell)));
        pairs.truncate(CONTINUE_LIMIT);
        (shelf.cells, shelf.cards) = pairs.into_iter().unzip();
    }

    pub fn push_shelf(&mut self, shelf: Shelf) {
        self.insert_shelf(self.shelves.len(), shelf);
    }

    pub fn add_next_up(&mut self, list: Vec<NextUp>) {
        if list.is_empty() || self.searching || self.history {
            return;
        }
        let (cells, cards): (Vec<Cell>, Vec<Card>) = list
            .into_iter()
            .map(|n| {
                let label = format!("E{} · Next up", n.episode);
                let card = Card {
                    title: n.title.clone(),
                    meta: label.clone(),
                    sub: n.name,
                    on_art: label,
                    art: n.title,
                    ..Card::default()
                };
                (
                    Cell::NextUp {
                        show: n.show,
                        episode: n.episode,
                        file: n.file,
                    },
                    card,
                )
            })
            .unzip();
        match self
            .shelves
            .iter()
            .position(|s| s.title == "Continue watching")
        {
            Some(at) => {
                let (row, col) = (self.nav.row(), self.nav.col());
                let shelf = &mut self.shelves[at];
                let room = CONTINUE_LIMIT.saturating_sub(shelf.cells.len());
                shelf.cells.extend(cells.into_iter().take(room));
                shelf.cards.extend(cards.into_iter().take(room));
                self.nav = self.grid();
                self.nav.select(row, col);
            }
            None => self.insert_shelf(
                0,
                Shelf {
                    title: "Continue watching".into(),
                    wide: true,
                    tag: "",
                    tag_icon: "",
                    tag_accent: false,
                    more: "History",
                    cells,
                    cards,
                },
            ),
        }
    }

    fn insert_shelf(&mut self, at: usize, shelf: Shelf) {
        let offset = usize::from(self.hero.is_some());
        let (row, col) = (self.nav.row(), self.nav.col());
        self.shelves.insert(at, shelf);
        self.nav = self.grid();
        let row = if row >= at + offset { row + 1 } else { row };
        self.nav.select(row, col);
    }

    fn grid(&self) -> GridNav {
        let mut rows = Vec::new();
        if let Some(hero) = &self.hero {
            rows.push(hero.buttons());
        }
        rows.extend(self.shelves.iter().map(|s| s.cells.len()));
        GridNav::new(rows)
    }

    pub fn shelf_of(&self, row: usize) -> Option<&Shelf> {
        let offset = usize::from(self.hero.is_some());
        row.checked_sub(offset).and_then(|r| self.shelves.get(r))
    }

    pub fn cell_at(&self, row: usize, col: usize) -> Option<Cell> {
        match self.shelf_of(row) {
            Some(shelf) => shelf.cells.get(col).cloned(),
            None if self.hero.is_some() && row == 0 => match col {
                0 => Some(Cell::HeroPlay),
                1 if self.hero.as_ref().is_some_and(|h| h.show.is_none()) => {
                    Some(Cell::HeroEpisodes)
                }
                _ => None,
            },
            None => None,
        }
    }

    pub fn activate(&self, row: usize, col: usize) -> Option<Action> {
        match self.cell_at(row, col)? {
            Cell::HeroPlay => self.hero.as_ref().map(|h| match h.show {
                Some(id) if h.record.is_none() => Action::OpenShow(id),
                _ => Action::Play {
                    path: h.path.clone(),
                    series: h.series,
                },
            }),
            Cell::HeroEpisodes => self
                .hero
                .as_ref()
                .and_then(|h| h.series)
                .map(Action::OpenSeries),
            Cell::Continue { record, series } => Some(Action::Play {
                path: PathBuf::from(&record.key.0),
                series,
            }),
            Cell::Series(i) => Some(Action::OpenSeries(i)),
            Cell::Show(id) => Some(Action::OpenShow(id)),
            Cell::NextUp {
                file: Some((path, series)),
                ..
            } => Some(Action::Play {
                path,
                series: Some(series),
            }),
            Cell::NextUp { show, episode, .. } => Some(Action::Find {
                show,
                episode,
                auto: true,
            }),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.shelves.is_empty() && self.hero.is_none()
    }
}

fn hero_for(record: &WatchRecord, library: &Library) -> Hero {
    let series = find_series(library, record);
    let title = series
        .map(|i| library.series[i].title.clone())
        .unwrap_or_else(|| record_title(record));
    let episode = series
        .and_then(|i| {
            library.series[i]
                .episodes
                .iter()
                .find(|e| e.file.key() == record.key)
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

fn facts_for(episodes: usize) -> Vec<String> {
    vec![
        format_of(episodes).to_string(),
        match episodes {
            1 => "1 episode".to_string(),
            n => format!("{n} episodes"),
        },
    ]
}

fn library_hero(library: &Library) -> Option<Hero> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use mio_core::library::build_library;
    use mio_core::media::{FileEntry, MediaKey};

    fn library() -> Library {
        build_library(
            [
                "[G] Show A - 01.mkv",
                "[G] Show A - 02.mkv",
                "[G] Show B - 01.mkv",
            ]
            .into_iter()
            .map(|n| FileEntry {
                path: PathBuf::from(format!("D:/anime/{n}")),
                size: 1,
            }),
        )
    }

    fn record(path: &str, position: f64, duration: f64) -> WatchRecord {
        WatchRecord {
            key: MediaKey(path.into()),
            title: "x".into(),
            position,
            duration,
            updated_at: 1,
        }
    }

    #[test]
    fn history_is_grouped_by_day_newest_first() {
        let lib = library();
        let today = 10 * 86_400;
        let mut a = record("D:/anime/[G] Show A - 02.mkv", 1400.0, 1400.0);
        a.updated_at = today + 60;
        let mut b = record("D:/anime/[G] Show A - 01.mkv", 300.0, 1400.0);
        b.updated_at = today - 60;
        let mut c = record("D:/x/clip.mkv", 10.0, 100.0);
        c.updated_at = today - 30 * 86_400;
        let state = HomeState::history(&[a, b, c], &lib, today);
        let titles: Vec<_> = state.shelves.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Today", "Yesterday", "Earlier"]);
        assert_eq!(state.shelves[0].more, "Home");
        assert_eq!(state.shelves[0].cards[0].meta, "Watched");
        assert!(state.hero.is_none());
        assert!(matches!(state.activate(1, 0), Some(Action::Play { .. })));
    }

    fn build(hist: &[WatchRecord], lib: &Library, query: &str) -> HomeState {
        HomeState::build(hist, lib, &[], None, query, Vec::new())
    }

    #[test]
    fn the_hero_is_what_you_are_watching() {
        let lib = library();
        let hist = vec![record("D:/anime/[G] Show A - 01.mkv", 300.0, 1400.0)];
        let state = build(&hist, &lib, "");
        let hero = state.hero.unwrap();
        assert_eq!(hero.title, "Show A");
        assert_eq!(hero.series, Some(0));
        assert!(hero.play.contains("left"));
    }

    #[test]
    fn without_history_the_hero_is_the_first_show() {
        let state = build(&[], &library(), "");
        assert_eq!(state.hero.unwrap().kicker, "FROM YOUR LIBRARY");
        assert!(build(&[], &Library::default(), "").is_empty());
    }

    #[test]
    fn a_streamed_episode_has_no_movie_facts() {
        let streamed = WatchRecord {
            key: MediaKey::al(42, 3),
            title: String::new(),
            position: 100.0,
            duration: 1400.0,
            updated_at: 1,
        };
        let hero = hero_for(&streamed, &library());
        assert!(hero.facts.is_empty());
        assert_eq!(hero.show, Some(42));
        assert_eq!(
            hero_for(
                &record("D:/gone/[G] Gone - 01.mkv", 100.0, 1400.0),
                &library()
            )
            .facts,
            facts_for(1)
        );
    }

    #[test]
    fn shelves_are_continue_then_library() {
        let lib = library();
        let hist = vec![
            record("D:/anime/[G] Show A - 01.mkv", 300.0, 1400.0),
            record("D:/anime/done.mkv", 1390.0, 1400.0),
        ];
        let state = build(&hist, &lib, "");
        let titles: Vec<&str> = state.shelves.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Continue watching", "Library"]);
        assert!(state.shelves[0].wide);
        assert_eq!(state.shelves[0].cells.len(), 1);
        assert_eq!(state.shelves[1].cells.len(), 2);
    }

    #[test]
    fn each_library_folder_gets_a_shelf() {
        let lib = library();
        let folders = vec![PathBuf::from("D:/anime")];
        let one = HomeState::build(&[], &lib, &folders, None, "", Vec::new());
        assert_eq!(one.shelves[0].title, "Library");
        let lib2 = build_library(
            ["D:/a/[G] A - 01.mkv", "E:/b/[G] B - 01.mkv"]
                .into_iter()
                .map(|p| FileEntry {
                    path: PathBuf::from(p),
                    size: 1,
                }),
        );
        let folders = vec![PathBuf::from("D:/a"), PathBuf::from("E:/b")];
        let two = HomeState::build(&[], &lib2, &folders, None, "", Vec::new());
        let titles: Vec<&str> = two.shelves.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["a", "b"]);
        assert_eq!(two.shelves[0].tag, "Read-only");
    }

    #[test]
    fn activation_maps_to_actions() {
        let lib = library();
        let hist = vec![record("D:/anime/[G] Show A - 01.mkv", 300.0, 1400.0)];
        let state = build(&hist, &lib, "");
        assert!(matches!(state.activate(0, 0), Some(Action::Play { .. })));
        assert_eq!(state.activate(0, 1), Some(Action::OpenSeries(0)));
        assert!(matches!(state.activate(1, 0), Some(Action::Play { .. })));
        assert_eq!(state.activate(2, 1), Some(Action::OpenSeries(1)));
        assert_eq!(state.activate(9, 0), None);
    }

    fn airing(id: i64) -> Hero {
        Hero {
            kicker: "AIRING THIS SEASON",
            title: format!("Show {id}"),
            score: String::new(),
            facts: Vec::new(),
            genres: Vec::new(),
            desc: String::new(),
            play: "Details".into(),
            series: None,
            path: PathBuf::new(),
            record: None,
            show: Some(id),
        }
    }

    #[test]
    fn the_hero_falls_back_to_airing_shows_that_turn_and_open_their_page() {
        let slides: Vec<Hero> = (1..=8).map(airing).collect();
        let mut state = HomeState::build(&[], &Library::default(), &[], None, "", slides);
        assert_eq!(state.slides.len(), HERO_SLIDES);
        assert_eq!(state.activate(0, 0), Some(Action::OpenShow(1)));
        assert_eq!(state.activate(0, 1), None);
        state.goto_slide(1);
        assert_eq!(state.activate(0, 0), Some(Action::OpenShow(2)));
        state.goto_slide(0);
        state.goto_slide(HERO_SLIDES - 1);
        assert_eq!(state.slide, HERO_SLIDES - 1);
        assert_eq!(state.slide_dir(crate::input::Key::Right), Some(1));
        assert_eq!(state.slide_dir(crate::input::Key::Left), Some(-1));
        let hist = vec![record("D:/anime/[G] Show A - 01.mkv", 300.0, 1400.0)];
        let state = HomeState::build(&hist, &library(), &[], None, "", vec![airing(1)]);
        assert_eq!(state.slides.len(), 1);
        assert_eq!(state.hero.unwrap().kicker, "CONTINUE WATCHING");
    }

    #[test]
    fn rebuild_keeps_the_selection() {
        let lib = library();
        let mut state = build(&[], &lib, "");
        state.nav.select(1, 1);
        let rebuilt = HomeState::build(&[], &lib, &[], Some(&state), "", Vec::new());
        assert_eq!((rebuilt.nav.row(), rebuilt.nav.col()), (1, 1));
    }

    #[test]
    fn searching_shows_matches_only() {
        let lib = library();
        let state = build(&[], &lib, "show b");
        assert!(state.hero.is_none());
        assert_eq!(state.shelves.len(), 1);
        assert_eq!(state.shelves[0].cells, vec![Cell::Series(1)]);
        assert_eq!(state.activate(0, 0), Some(Action::OpenSeries(1)));
        assert!(build(&[], &lib, "zzz").is_empty());
    }

    fn streamed(show: i64, episode: u32, position: f64) -> WatchRecord {
        WatchRecord {
            key: MediaKey::al(show, episode),
            title: String::new(),
            position,
            duration: 1400.0,
            updated_at: 1,
        }
    }

    #[test]
    fn a_finished_stream_offers_the_next_aired_episode() {
        let history = [
            streamed(1, 2, 1400.0),
            streamed(1, 1, 1400.0),
            streamed(2, 5, 1400.0),
            streamed(3, 3, 600.0),
            streamed(4, 1, 1400.0),
        ];
        let aired = |id: i64| match id {
            1 => Some(5),
            2 => Some(5),
            3 => Some(12),
            _ => None,
        };
        assert_eq!(next_up(&history, aired), vec![(1, 3)]);
    }

    #[test]
    fn next_up_cards_join_or_create_the_continue_shelf() {
        let up = |show| NextUp {
            file: None,
            at: 0,
            show,
            episode: 2,
            title: "Show".into(),
            name: String::new(),
        };
        let mut state = HomeState::build(
            &[streamed(9, 4, 600.0)],
            &Library::default(),
            &[],
            None,
            "",
            Vec::new(),
        );
        state.add_next_up(vec![up(7)]);
        assert_eq!(state.shelves[0].title, "Continue watching");
        assert_eq!(state.shelves[0].cells.len(), 2);
        assert_eq!(state.shelves[0].cards[1].on_art, "E2 · Next up");

        let mut empty = build(&[], &Library::default(), "");
        empty.add_next_up(vec![up(7)]);
        assert_eq!(empty.shelves[0].title, "Continue watching");
        let row = usize::from(empty.hero.is_some());
        assert_eq!(
            empty.activate(row, 0),
            Some(Action::Find {
                show: 7,
                episode: 2,
                auto: true
            })
        );
    }
}
