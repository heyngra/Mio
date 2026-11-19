use std::collections::{HashMap, HashSet};

use mio_accounts::ListStatus;
use mio_core::library::Library;
use mio_store::{MemoryStore, Store};

use crate::grid::GridNav;
use crate::home::{Card, Cell, format_of};
use crate::screen::Action;

pub use crate::library_data::Entry;
use crate::library_data::{Ident, collect, ident};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    OnPc,
    Streamed,
    List(ListStatus),
    Airing,
    Movies,
    Genre,
}

impl Filter {
    pub fn label(self) -> &'static str {
        match self {
            Self::OnPc => "On this PC",
            Self::Streamed => "Streamed",
            Self::List(status) => status.label(),
            Self::Airing => "Airing",
            Self::Movies => "Movies",
            Self::Genre => "Genre",
        }
    }
}

#[derive(Debug, Default)]
pub struct Tally {
    on_pc: usize,
    streamed: usize,
    airing: usize,
    lists: HashMap<ListStatus, usize>,
}

impl Tally {
    pub fn of(&self, filter: Filter) -> usize {
        match filter {
            Filter::OnPc => self.on_pc,
            Filter::Streamed => self.streamed,
            Filter::List(status) => self.lists.get(&status).copied().unwrap_or(0),
            Filter::Airing => self.airing,
            Filter::Movies | Filter::Genre => 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub show: i64,
    pub status: ListStatus,
    pub title: String,
    pub meta: String,
    pub episodes: usize,
    pub progress: usize,
    pub updated_at: i64,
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
}

#[derive(Debug, Clone, PartialEq)]
pub struct Streamed {
    pub show: i64,
    pub title: String,
    pub meta: String,
    pub local: Option<usize>,
    pub genres: Vec<String>,
    pub movie: Option<bool>,
    pub airing: bool,
    pub episodes: usize,
    pub watched: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Local(usize),
    Remote(usize),
    Listed(usize),
}

#[derive(Debug, Clone)]
pub struct LibraryState {
    pub entries: Vec<Entry>,
    pub remote: Vec<Entry>,
    pub listed: Vec<Entry>,
    pub account: bool,
    pub streamed: Vec<Streamed>,
    pub visible: Vec<Item>,
    pub cards: Vec<Card>,
    pub nav: GridNav,
    pub cols: usize,
    pub pc: bool,
    pub stream: bool,
    pub statuses: Vec<ListStatus>,
    pub movies: bool,
    pub airing: bool,
    pub genre: Option<String>,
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
            remote: Vec::new(),
            listed: Vec::new(),
            account: false,
            streamed: Vec::new(),
            visible: Vec::new(),
            cards: Vec::new(),
            nav: GridNav::default(),
            cols: cols.max(1),
            pc: false,
            stream: false,
            statuses: Vec::new(),
            movies: false,
            airing: false,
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

    pub fn hide_series(&mut self, hidden: impl Fn(usize) -> bool) {
        let keep = self.focused();
        let at = self.nav.row() * self.cols + self.nav.col();
        let before = self.entries.len();
        self.entries
            .retain(|e| e.series == usize::MAX || !hidden(e.series));
        if self.entries.len() != before {
            self.refilter(keep);
            let found = keep.is_some_and(|keep| {
                self.visible
                    .iter()
                    .any(|&item| ident(self.entry(item)) == keep)
            });
            if !found && !self.visible.is_empty() && self.cols > 0 {
                let at = at.min(self.visible.len() - 1);
                self.nav.select(at / self.cols, at % self.cols);
            }
        }
    }

    pub fn local_series(&self, index: usize) -> Option<usize> {
        match self.visible.get(index)? {
            Item::Local(i) => self.entries.get(*i).map(|e| e.series),
            _ => None,
        }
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
                    airing: s.airing,
                    list: None,
                }
            })
            .collect();
        self.streamed = shows;
        self.refilter(keep);
    }

    pub fn set_list(
        &mut self,
        account: bool,
        local: impl Fn(usize) -> Option<ListStatus>,
        listed: Vec<Listed>,
    ) {
        let keep = self.focused();
        self.account = account;
        for entry in &mut self.entries {
            entry.list = if account { local(entry.series) } else { None };
        }
        self.listed = listed
            .into_iter()
            .map(|l| Entry {
                series: usize::MAX,
                show: Some(l.show),
                title: l.title.clone(),
                card: Card {
                    title: l.title.clone(),
                    meta: l.meta,
                    art: l.title.clone(),
                    ..Card::default()
                },
                episodes: l.episodes,
                watched: l.progress,
                watching: false,
                last: l.updated_at,
                genres: Vec::new(),
                movie: None,
                airing: false,
                list: Some(l.status),
            })
            .collect();
        if !account {
            self.statuses.clear();
        }
        self.refilter(keep);
    }

    pub fn filters(&self) -> Vec<Filter> {
        let mut filters = vec![Filter::OnPc, Filter::Streamed];
        if self.account {
            filters.extend(ListStatus::ALL.into_iter().map(Filter::List));
        }
        filters.extend([Filter::Airing, Filter::Movies, Filter::Genre]);
        filters
    }

    pub fn sort_index(&self) -> usize {
        self.filters().len()
    }

    pub fn is_on(&self, filter: Filter) -> bool {
        match filter {
            Filter::OnPc => self.pc,
            Filter::Streamed => self.stream,
            Filter::List(status) => self.statuses.contains(&status),
            Filter::Airing => self.airing,
            Filter::Movies => self.movies,
            Filter::Genre => self.genre.is_some(),
        }
    }

    pub fn is_genre(&self, index: usize) -> bool {
        self.filters().get(index) == Some(&Filter::Genre)
    }

    pub fn chip_up(&mut self) {
        if self.chip < self.side_count() {
            self.chip = self.chip.saturating_sub(1);
        }
    }

    pub fn chip_down(&mut self) {
        if self.chip + 1 < self.side_count() {
            self.chip += 1;
        } else {
            self.focus = Focus::Grid;
        }
    }

    fn side_count(&self) -> usize {
        self.filters()
            .iter()
            .filter(|f| !matches!(f, Filter::Movies | Filter::Genre))
            .count()
    }

    fn streamed_local(&self) -> HashSet<usize> {
        self.streamed.iter().filter_map(|s| s.local).collect()
    }

    fn remote_shows(&self) -> HashSet<i64> {
        self.remote.iter().filter_map(|e| e.show).collect()
    }

    fn status_of(&self, item: Item) -> Option<ListStatus> {
        match item {
            Item::Remote(i) => {
                let show = self.remote[i].show?;
                self.listed
                    .iter()
                    .find(|l| l.show == Some(show))
                    .and_then(|l| l.list)
            }
            _ => self.entry(item).list,
        }
    }

    fn status_map(&self) -> HashMap<i64, Option<ListStatus>> {
        let mut map = HashMap::new();
        for listed in &self.listed {
            if let Some(show) = listed.show {
                map.entry(show).or_insert(listed.list);
            }
        }
        map
    }

    fn status_with(
        &self,
        map: &HashMap<i64, Option<ListStatus>>,
        item: Item,
    ) -> Option<ListStatus> {
        match item {
            Item::Remote(i) => map.get(&self.remote[i].show?).copied().flatten(),
            _ => self.entry(item).list,
        }
    }

    fn pool(&self) -> Vec<Item> {
        let remote = self.remote_shows();
        (0..self.entries.len())
            .map(Item::Local)
            .chain((0..self.remote.len()).map(Item::Remote))
            .chain(
                (0..self.listed.len())
                    .filter(|&i| {
                        self.account && self.listed[i].show.is_none_or(|s| !remote.contains(&s))
                    })
                    .map(Item::Listed),
            )
            .collect()
    }

    fn sources(&self, item: Item, local_streamed: &HashSet<usize>) -> (bool, bool) {
        match item {
            Item::Local(i) => (true, local_streamed.contains(&self.entries[i].series)),
            Item::Remote(_) => (false, true),
            Item::Listed(_) => (false, false),
        }
    }

    pub fn tally(&self) -> Tally {
        let local_streamed = self.streamed_local();
        let statuses = self.status_map();
        let mut tally = Tally::default();
        for item in self.pool() {
            let (on_pc, streamed) = self.sources(item, &local_streamed);
            tally.on_pc += usize::from(on_pc);
            tally.streamed += usize::from(streamed);
            tally.airing += usize::from(self.entry(item).airing);
            if let Some(status) = self.status_with(&statuses, item) {
                *tally.lists.entry(status).or_default() += 1;
            }
        }
        tally
    }

    pub fn count(&self, filter: Filter) -> usize {
        self.tally().of(filter)
    }

    pub fn entry(&self, item: Item) -> &Entry {
        match item {
            Item::Local(i) => &self.entries[i],
            Item::Remote(i) => &self.remote[i],
            Item::Listed(i) => &self.listed[i],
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

    pub fn completed_entry(entry: &Entry) -> bool {
        entry.episodes > 0 && entry.watched == entry.episodes
    }

    pub fn removable(&self, index: usize) -> Option<i64> {
        match self.visible.get(index)? {
            Item::Remote(i) => self.remote[*i].show,
            _ => None,
        }
    }

    pub fn status_at(&self, index: usize) -> Option<ListStatus> {
        self.status_of(*self.visible.get(index)?)
    }

    pub fn show_at(&self, index: usize) -> Option<i64> {
        self.entry(*self.visible.get(index)?).show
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
            .chain(&self.remote)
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
        let filters = self.filters();
        match filters.get(index) {
            Some(Filter::OnPc) => self.pc = !self.pc,
            Some(Filter::Streamed) => self.stream = !self.stream,
            Some(Filter::List(status)) => match self.statuses.iter().position(|s| s == status) {
                Some(at) => {
                    self.statuses.remove(at);
                }
                None => self.statuses.push(*status),
            },
            Some(Filter::Airing) => self.airing = !self.airing,
            Some(Filter::Movies) => self.movies = !self.movies,
            Some(Filter::Genre) => return,
            None if index == filters.len() => self.sort = self.sort.next(),
            None => return,
        }
        self.refilter(keep);
    }

    fn clear_filters(&mut self) {
        self.pc = false;
        self.stream = false;
        self.movies = false;
        self.airing = false;
        self.genre = None;
        self.statuses.clear();
    }

    pub fn show_only(&mut self, status: ListStatus) {
        self.clear_filters();
        self.statuses = vec![status];
        self.refilter(None);
    }

    pub fn show_streamed(&mut self) {
        self.clear_filters();
        self.stream = true;
        self.refilter(None);
    }

    pub fn genre_label(&self) -> &str {
        self.genre.as_deref().unwrap_or("Genre")
    }

    pub fn sort_label(&self) -> &'static str {
        self.sort.label()
    }

    fn refilter(&mut self, keep: Option<Ident>) {
        let sort = self.sort;
        let local_streamed = self.streamed_local();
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
        let by_source = self.pc || self.stream;
        let statuses = self.status_map();
        let mut visible: Vec<Item> = self
            .pool()
            .into_iter()
            .filter(|&item| {
                let (on_pc, streamed) = self.sources(item, &local_streamed);
                !by_source || (self.pc && on_pc) || (self.stream && streamed)
            })
            .filter(|&item| {
                self.statuses.is_empty()
                    || self
                        .status_with(&statuses, item)
                        .is_some_and(|s| self.statuses.contains(&s))
            })
            .filter(|&item| {
                let e = self.entry(item);
                (!self.airing || e.airing)
                    && (!self.movies
                        || e.movie
                            .unwrap_or(e.show.is_none() && format_of(e.episodes) == "Movie"))
                    && self.genre.as_ref().is_none_or(|g| e.genres.contains(g))
            })
            .collect();
        match sort {
            Sort::LastWatched => visible.sort_by_cached_key(|&item| {
                let entry = self.entry(item);
                (
                    std::cmp::Reverse(entry.last),
                    rank(item).unwrap_or(usize::MAX),
                    entry.title.to_lowercase(),
                )
            }),
            Sort::Title => {
                visible.sort_by_cached_key(|&item| self.entry(item).title.to_lowercase())
            }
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
                modified: 0,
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
    fn a_hidden_show_leaves_the_on_this_pc_count() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 4);
        state.nav.select(0, 2);
        state.hide_series(|i| i == 2);
        assert_eq!(titles(&state), ["Alpha", "Beta"]);
        assert_eq!((state.nav.row(), state.nav.col()), (0, 1));
        assert_eq!(state.count(Filter::OnPc), 2);
        state.hide_series(|i| i != 1);
        assert_eq!(titles(&state), ["Beta"]);
        assert_eq!(state.count(Filter::OnPc), 1);
    }

    #[test]
    fn nothing_selected_shows_everything() {
        let store = store();
        let state = LibraryState::new(&library(), &store, 4);
        assert_eq!(titles(&state), ["Alpha", "Beta", "Gamma"]);
        assert_eq!(state.count(Filter::OnPc), 3);
    }

    #[test]
    fn up_and_down_walk_the_side_filters_and_leave_for_the_grid() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 4);
        state.focus = Focus::Chips;
        state.chip_up();
        assert_eq!(state.chip, 0);
        state.chip_down();
        state.chip_down();
        assert_eq!(
            (state.filters()[state.chip], state.focus),
            (Filter::Airing, Focus::Chips)
        );
        state.chip_up();
        assert_eq!(state.filters()[state.chip], Filter::Streamed);
        state.chip = state.sort_index();
        state.chip_up();
        assert_eq!(state.chip, state.sort_index());
        state.chip_down();
        assert_eq!(state.focus, Focus::Grid);
    }

    #[test]
    fn the_movies_chip_keeps_single_file_shows() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 4);
        state.pick_chip(3);
        assert_eq!(state.filters()[3], Filter::Movies);
        assert_eq!(titles(&state), ["Gamma"]);
        assert!(state.movies);
    }

    #[test]
    fn the_sort_chip_orders_by_last_watched_then_by_title() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 4);
        let sort = state.sort_index();
        assert_eq!(titles(&state), ["Alpha", "Beta", "Gamma"]);
        state.pick_chip(sort);
        assert_eq!(state.sort_label(), "Title");
        assert_eq!(titles(&state), ["Alpha", "Beta", "Gamma"]);
        watch(&store, "D:/anime/[G] Gamma - 01.mkv", 600.0, 1400.0, 300);
        state.rebuild(&library(), &store);
        state.pick_chip(sort);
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
        state.pick_chip(state.sort_index());
        assert_eq!(state.focused_series(), Some(gamma));
        state.pick_chip(3);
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
            airing: false,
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
    fn streamed_shows_sit_in_the_library_among_the_local_ones() {
        let state = with_history();
        assert_eq!(titles(&state), ["Alpha", "Beta", "Zeta", "Gamma"]);
        assert_eq!(state.count(Filter::OnPc), 3);
        assert_eq!(state.count(Filter::Streamed), 2);
        assert_eq!(state.cells()[2], Cell::Show(7));
        assert!(matches!(state.cells()[0], Cell::Series(_)));
    }

    #[test]
    fn a_streamed_only_show_opens_its_page_on_anilist_and_a_local_one_its_series() {
        let state = with_history();
        assert_eq!(state.activate(2), Some(Action::OpenShow(7)));
        assert!(matches!(state.activate(0), Some(Action::OpenSeries(_))));
    }

    #[test]
    fn the_source_filters_narrow_to_what_is_selected() {
        let mut state = with_history();
        state.pick_chip(1);
        assert_eq!(titles(&state), ["Zeta", "Gamma"]);
        state.pick_chip(0);
        assert_eq!(titles(&state), ["Alpha", "Beta", "Zeta", "Gamma"]);
        state.pick_chip(1);
        assert_eq!(titles(&state), ["Alpha", "Beta", "Gamma"]);
    }

    #[test]
    fn showing_the_streamed_shows_replaces_other_filters() {
        let mut state = with_history();
        state.movies = true;
        state.show_streamed();
        assert!(state.stream && !state.pc && !state.movies);
        assert_eq!(titles(&state), ["Zeta", "Gamma"]);
    }

    #[test]
    fn only_a_streamed_show_without_files_can_be_deleted() {
        let state = with_history();
        assert_eq!(state.removable(2), Some(7));
        assert_eq!(state.removable(0), None);
        assert_eq!(state.removable(3), None);
        assert_eq!(state.removable(9), None);
    }

    #[test]
    fn clearing_the_history_removes_the_streamed_shows() {
        let mut state = with_history();
        state.set_streamed(Vec::new());
        assert_eq!(titles(&state), ["Alpha", "Beta", "Gamma"]);
    }

    #[test]
    fn the_focus_stays_on_a_streamed_only_show_across_a_refilter() {
        let mut state = with_history();
        state.nav.select(0, 2);
        state.set_genre(None);
        assert_eq!(state.activate(state.selected()), Some(Action::OpenShow(7)));
    }

    fn listed(show: i64, status: ListStatus, title: &str) -> Listed {
        Listed {
            show,
            status,
            title: title.into(),
            meta: "TV, 12 eps".into(),
            episodes: 12,
            progress: 3,
            updated_at: 0,
        }
    }

    fn status_at(state: &LibraryState, status: ListStatus) -> usize {
        state
            .filters()
            .iter()
            .position(|f| *f == Filter::List(status))
            .unwrap()
    }

    #[test]
    fn an_account_adds_the_list_filters_with_shows_from_the_whole_list() {
        let store = store();
        let mut state = LibraryState::new(&library(), &store, 4);
        let gamma = state
            .entries
            .iter()
            .find(|e| e.title == "Gamma")
            .unwrap()
            .series;
        let beta = state
            .entries
            .iter()
            .find(|e| e.title == "Beta")
            .unwrap()
            .series;
        assert_eq!(state.filters().len(), 5);
        state.set_list(
            true,
            |i| match i {
                _ if i == gamma => Some(ListStatus::Planning),
                _ if i == beta => Some(ListStatus::Dropped),
                _ => None,
            },
            vec![
                listed(9, ListStatus::Planning, "Zeta"),
                listed(10, ListStatus::Completed, "Eta"),
            ],
        );
        assert_eq!(state.filters().len(), 11);
        assert_eq!(titles(&state).len(), 5);
        assert_eq!(state.count(Filter::OnPc), 3);
        assert_eq!(state.count(Filter::List(ListStatus::Planning)), 2);
        assert_eq!(state.count(Filter::List(ListStatus::Completed)), 1);
        assert_eq!(state.count(Filter::List(ListStatus::Dropped)), 1);
        state.pick_chip(status_at(&state, ListStatus::Planning));
        state.sort = Sort::Title;
        state.refilter(None);
        assert_eq!(titles(&state), ["Gamma", "Zeta"]);
        assert_eq!(state.activate(1), Some(Action::OpenShow(9)));
        state.pick_chip(status_at(&state, ListStatus::Completed));
        assert_eq!(titles(&state), ["Eta", "Gamma", "Zeta"]);
        state.pick_chip(0);
        assert_eq!(titles(&state), ["Gamma"]);

        state.set_list(false, |_| None, Vec::new());
        assert!(state.statuses.is_empty());
        assert_eq!(state.filters().len(), 5);
    }

    #[test]
    fn a_streamed_show_on_the_list_is_one_card_with_its_status() {
        let mut state = with_history();
        state.set_list(
            true,
            |_| None,
            vec![
                listed(7, ListStatus::Watching, "Zeta"),
                listed(11, ListStatus::Paused, "Theta"),
            ],
        );
        assert_eq!(titles(&state).iter().filter(|t| **t == "Zeta").count(), 1);
        assert_eq!(state.count(Filter::List(ListStatus::Watching)), 1);
        state.pick_chip(status_at(&state, ListStatus::Watching));
        assert_eq!(titles(&state), ["Zeta"]);
        assert_eq!(state.removable(0), Some(7));
        assert_eq!(state.status_at(0), Some(ListStatus::Watching));
    }

    #[test]
    fn an_empty_library_never_panics() {
        let state = LibraryState::new(&Library::default(), &MemoryStore::new(), 1);
        assert_eq!(state.selected(), 0);
        assert_eq!(state.activate(0), None);
    }
}
