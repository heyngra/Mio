use mio_core::library::Library;
use mio_core::resume::{Progress, ResumeState, classify};
use mio_store::{MemoryStore, Store};

use crate::grid::GridNav;
use crate::home::{Card, Cell, format_of, series_card};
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
pub struct Streamed {
    pub show: i64,
    pub title: String,
    pub meta: String,
    pub local: Option<usize>,
    pub genres: Vec<String>,
    pub movie: Option<bool>,
    pub episodes: usize,
    pub watched: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Local(usize),
    Remote(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub series: usize,
    pub show: Option<i64>,
    pub title: String,
    pub card: Card,
    pub episodes: usize,
    pub watched: usize,
    pub watching: bool,
    pub last: i64,
    pub genres: Vec<String>,
    pub movie: Option<bool>,
}

impl Entry {
    pub fn completed(&self) -> bool {
        self.episodes > 0 && self.watched == self.episodes
    }

    pub fn unwatched(&self) -> bool {
        self.watched < self.episodes || (self.show.is_some() && self.episodes == 0)
    }

    fn matches(&self, status: Status) -> bool {
        match status {
            Status::OnThisPc => true,
            Status::Watching => self.watching,
            Status::Completed => self.completed(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LibraryState {
    pub entries: Vec<Entry>,
    pub remote: Vec<Entry>,
    pub streamed: Vec<Streamed>,
    pub visible: Vec<Item>,
    pub cards: Vec<Card>,
    pub nav: GridNav,
    pub cols: usize,
    pub status: Status,
    pub unwatched: bool,
    pub movies: bool,
    pub torrents: bool,
    pub genre: Option<String>,
    pub sort: Sort,
    pub focus: Focus,
    pub chip: usize,
}

pub const CHIP_UNWATCHED: usize = 0;
pub const CHIP_MOVIES: usize = 1;
pub const CHIP_TORRENTS: usize = 2;
pub const CHIP_GENRE: usize = 3;
pub const CHIP_SORT: usize = 4;

impl Default for LibraryState {
    fn default() -> Self {
        Self::new(&Library::default(), &MemoryStore::new(), 6)
    }
}

impl LibraryState {
    pub fn new(library: &Library, store: &dyn Store, cols: usize) -> Self {
        let mut state = Self {
            entries: collect(library, store),
            remote: Vec::new(),
            streamed: Vec::new(),
            visible: Vec::new(),
            cards: Vec::new(),
            nav: GridNav::default(),
            cols: cols.max(1),
            status: Status::default(),
            unwatched: false,
            movies: false,
            torrents: false,
            genre: None,
            sort: Sort::default(),
            focus: Focus::default(),
            chip: 0,
        };
        state.refilter(None);
        state
    }

    pub fn rebuild(&mut self, library: &Library, store: &dyn Store) {
        let keep = self.focused();
        self.entries = collect(library, store);
        self.refilter(keep);
    }

    pub fn set_streamed(&mut self, shows: Vec<Streamed>) {
        let keep = self.focused();
        self.remote = shows
            .iter()
            .filter(|s| s.local.is_none())
            .map(|s| {
                let card = Card {
                    title: s.title.clone(),
                    meta: s.meta.clone(),
                    art: s.title.clone(),
                    ..Card::default()
                };
                Entry {
                    series: usize::MAX,
                    show: Some(s.show),
                    title: s.title.clone(),
                    card,
                    episodes: s.episodes,
                    watched: s.watched,
                    watching: false,
                    last: 0,
                    genres: s.genres.clone(),
                    movie: s.movie,
                }
            })
            .collect();
        self.streamed = shows;
        self.refilter(keep);
    }

    pub fn entry(&self, item: Item) -> &Entry {
        match item {
            Item::Local(i) => &self.entries[i],
            Item::Remote(i) => &self.remote[i],
        }
    }

    pub fn cells(&self) -> Vec<Cell> {
        self.visible
            .iter()
            .map(|&item| match self.entry(item).show {
                Some(id) => Cell::Show(id),
                None => Cell::Series(self.entry(item).series),
            })
            .collect()
    }

    pub fn set_cols(&mut self, cols: usize) {
        let cols = cols.max(1);
        if cols != self.cols {
            self.cols = cols;
            self.refilter(self.focused());
        }
    }

    pub fn selected(&self) -> usize {
        self.nav.flat()
    }

    #[cfg(test)]
    pub fn focused_series(&self) -> Option<usize> {
        self.visible
            .get(self.nav.flat())
            .map(|&item| self.entry(item).series)
            .filter(|&series| series != usize::MAX)
    }

    fn focused(&self) -> Option<Ident> {
        self.visible
            .get(self.nav.flat())
            .map(|&item| ident(self.entry(item)))
    }

    pub fn activate(&self, index: usize) -> Option<Action> {
        self.visible.get(index).map(|&item| {
            let entry = self.entry(item);
            match entry.show {
                Some(id) => Action::OpenShow(id),
                None => Action::OpenSeries(entry.series),
            }
        })
    }

    pub fn count(&self, status: Status) -> usize {
        self.entries.iter().filter(|e| e.matches(status)).count()
    }

    pub fn pick_status(&mut self, index: usize) {
        let status = Status::from_index(index);
        if status != self.status {
            let keep = self.focused();
            self.status = status;
            self.refilter(keep);
        }
    }

    pub fn annotate(&mut self, info: impl Fn(usize) -> (Vec<String>, Option<bool>)) {
        let keep = self.focused();
        for entry in &mut self.entries {
            (entry.genres, entry.movie) = info(entry.series);
        }
        self.refilter(keep);
    }

    pub fn genres(&self) -> Vec<String> {
        let mut genres: Vec<String> = self
            .entries
            .iter()
            .flat_map(|e| e.genres.iter().cloned())
            .collect();
        genres.sort();
        genres.dedup();
        genres
    }

    pub fn set_genre(&mut self, genre: Option<String>) {
        let keep = self.focused();
        self.genre = genre;
        self.refilter(keep);
    }

    pub fn pick_chip(&mut self, index: usize) {
        let keep = self.focused();
        match index {
            CHIP_UNWATCHED => self.unwatched = !self.unwatched,
            CHIP_MOVIES => self.movies = !self.movies,
            CHIP_TORRENTS => self.torrents = !self.torrents,
            CHIP_SORT => self.sort = self.sort.next(),
            _ => return,
        }
        self.refilter(keep);
    }

    pub fn genre_label(&self) -> &str {
        self.genre.as_deref().unwrap_or("Genre")
    }

    pub fn sort_label(&self) -> &'static str {
        self.sort.label()
    }

    fn refilter(&mut self, keep: Option<Ident>) {
        let status = self.status;
        let filters = (self.unwatched, self.movies);
        let sort = self.sort;
        let rank = |item: Item| -> Option<usize> {
            let entry = self.entry(item);
            self.streamed
                .iter()
                .position(|s| match (s.local, entry.show) {
                    (Some(series), None) => series == entry.series,
                    (None, Some(id)) => id == s.show,
                    _ => false,
                })
        };
        let pool: Vec<Item> = (0..self.entries.len())
            .map(Item::Local)
            .chain((0..self.remote.len()).map(Item::Remote))
            .collect();
        let mut visible: Vec<Item> = pool
            .into_iter()
            .filter(|&item| {
                if self.torrents {
                    rank(item).is_some()
                } else {
                    matches!(item, Item::Local(_))
                }
            })
            .filter(|&item| {
                let e = self.entry(item);
                e.matches(status)
                    && (!filters.0 || e.unwatched())
                    && (!filters.1
                        || e.movie
                            .unwrap_or(e.show.is_none() && format_of(e.episodes) == "Movie"))
                    && self.genre.as_ref().is_none_or(|g| e.genres.contains(g))
            })
            .collect();
        match sort {
            Sort::LastWatched if self.torrents => visible.sort_by_key(|&item| rank(item)),
            Sort::LastWatched => visible.sort_by(|&a, &b| {
                let (a, b) = (self.entry(a), self.entry(b));
                b.last
                    .cmp(&a.last)
                    .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            }),
            Sort::Title => visible.sort_by(|&a, &b| {
                let (a, b) = (self.entry(a), self.entry(b));
                a.title.to_lowercase().cmp(&b.title.to_lowercase())
            }),
        }
        self.cards = visible
            .iter()
            .map(|&item| self.entry(item).card.clone())
            .collect();
        self.visible = visible;
        let mut nav = GridNav::wrapped(self.visible.len(), self.cols);
        if let Some(keep) = keep
            && let Some(pos) = self
                .visible
                .iter()
                .position(|&item| ident(self.entry(item)) == keep)
        {
            nav.select(pos / self.cols, pos % self.cols);
        }
        self.nav = nav;
    }
}

type Ident = (bool, i64);

fn ident(entry: &Entry) -> Ident {
    match entry.show {
        Some(id) => (true, id),
        None => (false, entry.series as i64),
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
                show: None,
                title: show.title.clone(),
                card,
                episodes,
                watched,
                watching,
                last,
                genres: Vec::new(),
                movie: None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_core::library::build_library;
    use mio_core::media::{FileEntry, MediaKey};
    use mio_store::WatchRecord;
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
            .map(|&item| state.entry(item).title.as_str())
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
    fn the_sort_chip_orders_by_last_watched_then_by_title() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 4);
        assert_eq!(titles(&state), ["Alpha", "Beta", "Gamma"]);
        state.pick_chip(CHIP_SORT);
        assert_eq!(state.sort_label(), "Title");
        assert_eq!(titles(&state), ["Alpha", "Beta", "Gamma"]);
        watch(&store, "D:/anime/[G] Gamma - 01.mkv", 600.0, 1400.0, 300);
        state.rebuild(&library(), &store);
        state.pick_chip(CHIP_SORT);
        assert_eq!(state.sort_label(), "Last watched");
        assert_eq!(titles(&state), ["Gamma", "Alpha", "Beta"]);
    }

    #[test]
    fn the_filter_keeps_the_focused_show_when_it_is_still_listed() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 4);
        let gamma = state
            .entries
            .iter()
            .position(|e| e.title == "Gamma")
            .unwrap();
        state.nav.select(0, 2);
        assert_eq!(state.focused_series(), Some(gamma));
        state.pick_chip(CHIP_SORT);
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

    fn streamed(show: i64, title: &str, local: Option<usize>) -> Streamed {
        Streamed {
            show,
            title: title.into(),
            meta: "TV".into(),
            local,
            genres: Vec::new(),
            movie: None,
            episodes: 0,
            watched: 0,
        }
    }

    fn with_history() -> LibraryState {
        let store = store();
        let lib = library();
        let gamma = lib.series.iter().position(|s| s.title == "Gamma").unwrap();
        let mut state = LibraryState::new(&lib, &store, 4);
        state.set_streamed(vec![
            streamed(7, "Zeta", None),
            streamed(3, "Gamma", Some(gamma)),
        ]);
        state
    }

    #[test]
    fn the_torrents_chip_lists_the_history_newest_first_and_nothing_else() {
        let mut state = with_history();
        assert_eq!(titles(&state), ["Alpha", "Beta", "Gamma"]);
        state.pick_chip(CHIP_TORRENTS);
        assert!(state.torrents);
        assert_eq!(titles(&state), ["Zeta", "Gamma"]);
        assert_eq!(state.cells()[0], Cell::Show(7));
        assert!(matches!(state.cells()[1], Cell::Series(_)));
        state.pick_chip(CHIP_TORRENTS);
        assert_eq!(titles(&state), ["Alpha", "Beta", "Gamma"]);
    }

    #[test]
    fn a_streamed_only_show_opens_its_page_on_anilist_and_a_local_one_its_series() {
        let mut state = with_history();
        state.pick_chip(CHIP_TORRENTS);
        assert_eq!(state.activate(0), Some(Action::OpenShow(7)));
        assert!(matches!(state.activate(1), Some(Action::OpenSeries(_))));
    }

    #[test]
    fn the_torrents_chip_combines_with_the_other_chips() {
        let mut state = with_history();
        state.pick_chip(CHIP_TORRENTS);
        state.pick_chip(CHIP_UNWATCHED);
        assert_eq!(titles(&state), ["Zeta", "Gamma"]);
        state.pick_chip(CHIP_MOVIES);
        assert_eq!(titles(&state), ["Gamma"]);
        state.pick_chip(CHIP_MOVIES);
        state.pick_chip(CHIP_SORT);
        assert_eq!(titles(&state), ["Gamma", "Zeta"]);
    }

    #[test]
    fn a_streamed_only_show_watched_to_its_last_aired_episode_is_not_unwatched() {
        let mut state = with_history();
        let lib = library();
        let gamma = lib.series.iter().position(|s| s.title == "Gamma").unwrap();
        let finished = Streamed {
            episodes: 12,
            watched: 12,
            ..streamed(7, "Zeta", None)
        };
        let halfway = Streamed {
            episodes: 12,
            watched: 5,
            ..streamed(8, "Eta", None)
        };
        state.set_streamed(vec![finished, halfway, streamed(3, "Gamma", Some(gamma))]);
        state.pick_chip(CHIP_TORRENTS);
        state.pick_chip(CHIP_UNWATCHED);
        assert_eq!(titles(&state), ["Eta", "Gamma"]);
    }

    #[test]
    fn clearing_the_history_empties_the_chip() {
        let mut state = with_history();
        state.pick_chip(CHIP_TORRENTS);
        state.set_streamed(Vec::new());
        assert!(state.visible.is_empty());
        assert_eq!(state.activate(0), None);
        state.pick_chip(CHIP_TORRENTS);
        assert_eq!(titles(&state).len(), 3);
    }

    #[test]
    fn the_focus_stays_on_a_streamed_only_show_across_a_refilter() {
        let mut state = with_history();
        state.pick_chip(CHIP_TORRENTS);
        state.nav.select(0, 0);
        state.set_genre(None);
        assert_eq!(state.activate(state.selected()), Some(Action::OpenShow(7)));
    }

    #[test]
    fn an_empty_library_never_panics() {
        let state = LibraryState::new(&Library::default(), &MemoryStore::new(), 1);
        assert_eq!(state.selected(), 0);
        assert_eq!(state.activate(0), None);
    }
}
