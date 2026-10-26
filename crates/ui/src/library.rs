use animeos_core::library::Library;
use animeos_core::resume::{Progress, ResumeState, classify};
use animeos_store::{MemoryStore, Store};

use crate::grid::GridNav;
use crate::home::{Card, format_of, series_card};
use crate::meta;
use crate::screen::Action;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    OnThisPc,
    Watching,
    Completed,
}

impl Status {
    pub const ALL: [Self; 3] = [Self::OnThisPc, Self::Watching, Self::Completed];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::OnThisPc => "On this PC",
            Self::Watching => "Watching",
            Self::Completed => "Completed",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    LastWatched,
    Title,
}

impl Sort {
    fn next(self) -> Self {
        match self {
            Self::LastWatched => Self::Title,
            Self::Title => Self::LastWatched,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::LastWatched => "Last watched",
            Self::Title => "Title",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Focus {
    #[default]
    Grid,
    Chips,
    Status,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub series: usize,
    pub title: String,
    pub card: Card,
    pub episodes: usize,
    pub watched: usize,
    pub watching: bool,
    pub last: i64,
}

impl Entry {
    pub fn completed(&self) -> bool {
        self.episodes > 0 && self.watched == self.episodes
    }

    pub fn unwatched(&self) -> bool {
        self.watched < self.episodes
    }

    fn matches(&self, status: Status) -> bool {
        match status {
            Status::OnThisPc => true,
            Status::Watching => self.watching,
            Status::Completed => self.completed(),
        }
    }

    fn has_genre(&self, genre: &str) -> bool {
        meta::of(&self.title).genres.iter().any(|g| *g == genre)
    }
}

#[derive(Debug, Clone)]
pub struct LibraryState {
    pub entries: Vec<Entry>,
    pub visible: Vec<usize>,
    pub cards: Vec<Card>,
    pub nav: GridNav,
    pub cols: usize,
    pub status: Status,
    pub unwatched: bool,
    pub movies: bool,
    pub genre: Option<&'static str>,
    pub genres: Vec<&'static str>,
    pub sort: Sort,
    pub focus: Focus,
    pub chip: usize,
}

impl Default for LibraryState {
    fn default() -> Self {
        Self::new(&Library::default(), &MemoryStore::new(), 6)
    }
}

impl LibraryState {
    pub fn new(library: &Library, store: &dyn Store, cols: usize) -> Self {
        let mut state = Self {
            entries: collect(library, store),
            visible: Vec::new(),
            cards: Vec::new(),
            nav: GridNav::default(),
            cols: cols.max(1),
            status: Status::default(),
            unwatched: false,
            movies: false,
            genre: None,
            genres: Vec::new(),
            sort: Sort::default(),
            focus: Focus::default(),
            chip: 0,
        };
        state.genres = genres_present(&state.entries);
        state.refilter(None);
        state
    }

    pub fn rebuild(&mut self, library: &Library, store: &dyn Store) {
        let keep = self.focused_series();
        self.entries = collect(library, store);
        self.genres = genres_present(&self.entries);
        if self.genre.is_some_and(|g| !self.genres.contains(&g)) {
            self.genre = None;
        }
        self.refilter(keep);
    }

    pub fn set_cols(&mut self, cols: usize) {
        let cols = cols.max(1);
        if cols != self.cols {
            self.cols = cols;
            self.refilter(self.focused_series());
        }
    }

    pub fn selected(&self) -> usize {
        self.nav.flat()
    }

    pub fn focused_series(&self) -> Option<usize> {
        self.visible
            .get(self.nav.flat())
            .map(|&e| self.entries[e].series)
    }

    pub fn activate(&self, index: usize) -> Option<Action> {
        self.visible
            .get(index)
            .map(|&e| Action::OpenSeries(self.entries[e].series))
    }

    pub fn count(&self, status: Status) -> usize {
        self.entries.iter().filter(|e| e.matches(status)).count()
    }

    pub fn pick_status(&mut self, index: usize) {
        let status = Status::from_index(index);
        if status != self.status {
            let keep = self.focused_series();
            self.status = status;
            self.refilter(keep);
        }
    }

    pub fn pick_chip(&mut self, index: usize) {
        let keep = self.focused_series();
        match index {
            0 => self.unwatched = !self.unwatched,
            1 => self.movies = !self.movies,
            2 => self.genre = self.next_genre(),
            3 => self.sort = self.sort.next(),
            _ => return,
        }
        self.refilter(keep);
    }

    pub fn genre_label(&self) -> &'static str {
        self.genre.unwrap_or("Genre")
    }

    pub fn sort_label(&self) -> &'static str {
        self.sort.label()
    }

    fn next_genre(&self) -> Option<&'static str> {
        match self.genre {
            None => self.genres.first().copied(),
            Some(current) => {
                let at = self.genres.iter().position(|g| *g == current);
                match at {
                    Some(i) if i + 1 < self.genres.len() => Some(self.genres[i + 1]),
                    _ => None,
                }
            }
        }
    }

    fn refilter(&mut self, keep: Option<usize>) {
        let status = self.status;
        let filters = (self.unwatched, self.movies, self.genre);
        let sort = self.sort;
        let mut visible: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.matches(status))
            .filter(|(_, e)| !filters.0 || e.unwatched())
            .filter(|(_, e)| !filters.1 || format_of(&e.title, e.episodes) == "Movie")
            .filter(|(_, e)| filters.2.is_none_or(|g| e.has_genre(g)))
            .map(|(i, _)| i)
            .collect();
        match sort {
            Sort::LastWatched => visible.sort_by(|&a, &b| {
                let (a, b) = (&self.entries[a], &self.entries[b]);
                b.last
                    .cmp(&a.last)
                    .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            }),
            Sort::Title => visible.sort_by(|&a, &b| {
                let (a, b) = (&self.entries[a], &self.entries[b]);
                a.title.to_lowercase().cmp(&b.title.to_lowercase())
            }),
        }
        self.cards = visible.iter().map(|&i| self.entries[i].card.clone()).collect();
        self.visible = visible;
        let mut nav = GridNav::wrapped(self.visible.len(), self.cols);
        if let Some(series) = keep
            && let Some(pos) = self
                .visible
                .iter()
                .position(|&e| self.entries[e].series == series)
        {
            nav.select(pos / self.cols, pos % self.cols);
        }
        self.nav = nav;
    }
}

fn collect(library: &Library, store: &dyn Store) -> Vec<Entry> {
    library
        .series
        .iter()
        .enumerate()
        .map(|(series, show)| {
            let (mut watched, mut watching, mut last) = (0, false, 0);
            for episode in &show.episodes {
                let record = store.watch(&episode.file.key()).ok().flatten();
                last = last.max(record.as_ref().map_or(0, |r| r.updated_at));
                let state = classify(record.map(|r| Progress {
                    position: r.position,
                    duration: r.duration,
                }));
                match state {
                    ResumeState::Watched => watched += 1,
                    ResumeState::InProgress { .. } => watching = true,
                    ResumeState::Unwatched => {}
                }
            }
            let episodes = show.episodes.len();
            let mut card = series_card(show, "");
            card.progress = match (watched, episodes) {
                (0, _) | (_, 0) => None,
                (w, n) if w == n => None,
                (w, n) => Some(w as f32 / n as f32),
            };
            Entry {
                series,
                title: show.title.clone(),
                card,
                episodes,
                watched,
                watching,
                last,
            }
        })
        .collect()
}

fn genres_present(entries: &[Entry]) -> Vec<&'static str> {
    let mut out = Vec::new();
    for entry in entries {
        for genre in meta::of(&entry.title).genres {
            if !out.contains(&genre) {
                out.push(genre);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use animeos_core::library::build_library;
    use animeos_core::media::{FileEntry, MediaKey};
    use animeos_store::WatchRecord;
    use std::path::PathBuf;

    fn library() -> Library {
        build_library(
            [
                "[G] Alpha - 01.mkv",
                "[G] Alpha - 02.mkv",
                "[G] Beta - 01.mkv",
                "[G] Beta - 02.mkv",
                "[G] Gamma - 01.mkv",
            ]
            .into_iter()
            .map(|n| FileEntry {
                path: PathBuf::from(format!("D:/anime/{n}")),
                size: 1,
            }),
        )
    }

    fn watch(store: &MemoryStore, path: &str, position: f64, duration: f64, at: i64) {
        store
            .save_watch(&WatchRecord {
                key: MediaKey(path.into()),
                title: path.into(),
                position,
                duration,
                updated_at: at,
            })
            .unwrap();
    }

    fn store() -> MemoryStore {
        let store = MemoryStore::new();
        watch(&store, "D:/anime/[G] Alpha - 01.mkv", 1400.0, 1400.0, 100);
        watch(&store, "D:/anime/[G] Alpha - 02.mkv", 300.0, 1400.0, 200);
        watch(&store, "D:/anime/[G] Beta - 01.mkv", 1400.0, 1400.0, 70);
        watch(&store, "D:/anime/[G] Beta - 02.mkv", 1400.0, 1400.0, 80);
        store
    }

    fn titles(state: &LibraryState) -> Vec<&str> {
        state
            .visible
            .iter()
            .map(|&i| state.entries[i].title.as_str())
            .collect()
    }

    #[test]
    fn the_status_count_is_the_whole_library() {
        let store = store();
        let state = LibraryState::new(&library(), &store, 4);
        assert_eq!(state.count(Status::OnThisPc), 3);
        assert_eq!(state.count(Status::Watching), 1);
        assert_eq!(state.count(Status::Completed), 1);
    }

    #[test]
    fn status_filters_use_the_watch_history() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 4);
        state.pick_status(1);
        assert_eq!(titles(&state), ["Alpha"]);
        state.pick_status(2);
        assert_eq!(titles(&state), ["Beta"]);
        state.pick_status(0);
        assert_eq!(titles(&state).len(), 3);
    }

    #[test]
    fn the_unwatched_chip_drops_fully_watched_shows() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 4);
        state.pick_chip(0);
        assert!(state.unwatched);
        let shown = titles(&state);
        assert!(shown.contains(&"Alpha"));
        assert!(!shown.contains(&"Beta"));
        assert!(shown.contains(&"Gamma"));
        state.pick_chip(0);
        assert_eq!(titles(&state).len(), 3);
    }

    #[test]
    fn the_movies_chip_keeps_single_file_shows() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 4);
        state.pick_chip(1);
        assert_eq!(titles(&state), ["Gamma"]);
        assert!(state.movies);
    }

    #[test]
    fn the_genre_chip_cycles_through_the_genres_it_has() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 4);
        assert!(!state.genres.is_empty());
        let first = state.genres[0];
        state.pick_chip(2);
        assert_eq!(state.genre, Some(first));
        assert!(titles(&state).iter().all(|t| meta::of(t).genres.contains(&first)));
        for _ in 0..state.genres.len() {
            state.pick_chip(2);
        }
        assert_eq!(state.genre, None);
        assert_eq!(titles(&state).len(), 3);
    }

    #[test]
    fn the_sort_chip_orders_by_last_watched_then_by_title() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 4);
        assert_eq!(titles(&state), ["Alpha", "Beta", "Gamma"]);
        state.pick_chip(3);
        assert_eq!(state.sort_label(), "Title");
        assert_eq!(titles(&state), ["Alpha", "Beta", "Gamma"]);
        watch(&store, "D:/anime/[G] Gamma - 01.mkv", 600.0, 1400.0, 300);
        state.rebuild(&library(), &store);
        state.pick_chip(3);
        assert_eq!(state.sort_label(), "Last watched");
        assert_eq!(titles(&state), ["Gamma", "Alpha", "Beta"]);
    }

    #[test]
    fn the_filter_keeps_the_focused_show_when_it_is_still_listed() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 4);
        let gamma = state.entries.iter().position(|e| e.title == "Gamma").unwrap();
        state.nav.select(0, 2);
        assert_eq!(state.focused_series(), Some(gamma));
        state.pick_chip(3);
        assert_eq!(state.focused_series(), Some(gamma));
        state.pick_chip(1);
        assert!(state.focused_series().is_some());
    }

    #[test]
    fn resizing_keeps_the_same_card_focused() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 5);
        state.nav.select(1, 1);
        let focused = state.focused_series();
        state.set_cols(2);
        assert_eq!(state.focused_series(), focused);
    }

    #[test]
    fn activation_opens_the_series() {
        let store = store();
        let state = LibraryState::new(&library(), &store, 4);
        assert_eq!(state.activate(0), Some(Action::OpenSeries(0)));
        assert_eq!(state.activate(9), None);
    }

    #[test]
    fn progress_is_the_share_of_episodes_watched() {
        let store = store();
        let state = LibraryState::new(&library(), &store, 4);
        let alpha = state.entries.iter().find(|e| e.title == "Alpha").unwrap();
        assert_eq!(alpha.card.progress, Some(0.5));
        let beta = state.entries.iter().find(|e| e.title == "Beta").unwrap();
        assert_eq!(beta.card.progress, None);
    }

    #[test]
    fn an_empty_library_never_panics() {
        let state = LibraryState::new(&Library::default(), &MemoryStore::new(), 1);
        assert_eq!(state.selected(), 0);
        assert_eq!(state.activate(0), None);
    }
}
