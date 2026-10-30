use animeos_core::library::Series;
use animeos_core::media::MediaKey;
use animeos_core::resume::{Progress, ResumeState, classify};
use animeos_store::Store;

use crate::fmt;
use crate::input::Input;
use crate::nav::ListNav;
use crate::screen::Action;

pub const PER_PAGE: usize = 12;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Focus {
    Actions,
    Tabs,
    Range,
    #[default]
    Episodes,
    Synopsis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Local(usize),
    Remote(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Remote {
    pub show: i64,
    pub count: u32,
}

pub struct SeriesState {
    pub index: usize,
    pub nav: ListNav,
    pub rows: Vec<Row>,
    pub remote: Option<Remote>,
    pub states: Vec<ResumeState>,
    pub durations: Vec<f64>,
    pub focus: Focus,
    pub action: usize,
    pub range: usize,
    pub tab: usize,
    pub other: ListNav,
    pub synopsis_open: bool,
}

fn rows_of(series: &Series, remote: Option<Remote>) -> Vec<Row> {
    let number = |i: usize| series.episodes[i].parsed.episode.as_ref().map(|n| n.number);
    let Some(remote) = remote else {
        return (0..series.episodes.len()).map(Row::Local).collect();
    };
    let mut rows = Vec::new();
    let mut placed = vec![false; series.episodes.len()];
    for n in 1..=remote.count {
        let mut found = false;
        for i in 0..series.episodes.len() {
            if number(i) == Some(n) {
                rows.push(Row::Local(i));
                placed[i] = true;
                found = true;
            }
        }
        if !found {
            rows.push(Row::Remote(n));
        }
    }
    rows.extend((0..series.episodes.len()).filter(|i| !placed[*i]).map(Row::Local));
    rows
}

impl SeriesState {
    pub fn open(index: usize, series: &Series, store: &dyn Store, remote: Option<Remote>) -> Self {
        let rows = rows_of(series, remote);
        let mut states = Vec::with_capacity(rows.len());
        let mut durations = Vec::with_capacity(rows.len());
        for row in &rows {
            let key = match row {
                Row::Local(i) => series.episodes[*i].file.key(),
                Row::Remote(n) => MediaKey::al(remote.map_or(0, |r| r.show), *n),
            };
            let record = store.watch(&key).ok().flatten();
            durations.push(record.as_ref().map_or(0.0, |r| r.duration));
            states.push(classify(record.map(|r| Progress {
                position: r.position,
                duration: r.duration,
            })));
        }
        let mut nav = ListNav::new(rows.len());
        let current = first_to_watch(&states);
        nav.select(current);
        Self {
            index,
            nav,
            rows,
            remote,
            states,
            durations,
            focus: Focus::default(),
            action: 0,
            range: current / PER_PAGE,
            tab: 0,
            other: ListNav::new(0),
            synopsis_open: false,
        }
    }

    pub fn reopen(&mut self, series: &Series, store: &dyn Store, remote: Option<Remote>) {
        if remote == self.remote {
            return;
        }
        let kept = self.rows.get(self.nav.index()).copied();
        let mut fresh = Self::open(self.index, series, store, remote);
        fresh.focus = self.focus;
        fresh.action = self.action;
        fresh.tab = self.tab;
        fresh.synopsis_open = self.synopsis_open;
        std::mem::swap(&mut fresh.other, &mut self.other);
        if let Some(at) = kept.and_then(|k| fresh.rows.iter().position(|r| *r == k)) {
            fresh.jump_to(at);
        }
        *self = fresh;
    }

    pub fn watched(&self) -> usize {
        self.states
            .iter()
            .filter(|s| matches!(s, ResumeState::Watched))
            .count()
    }

    pub fn current(&self) -> usize {
        first_to_watch(&self.states)
    }

    pub fn pages(&self) -> usize {
        self.rows.len().div_ceil(PER_PAGE).max(1)
    }

    pub fn range_shown(&self) -> bool {
        self.rows.len() > PER_PAGE
    }

    pub fn page(&self) -> (usize, usize) {
        let start = (self.range * PER_PAGE).min(self.rows.len());
        let end = (start + PER_PAGE).min(self.rows.len());
        (start, end)
    }

    pub fn is_current_page(&self, episode: usize) -> bool {
        let (start, end) = self.page();
        (start..end).contains(&episode)
    }

    pub fn activate(&self, local: usize, series: &Series) -> Option<Action> {
        let index = self.range * PER_PAGE + local;
        Some(match self.rows.get(index)? {
            Row::Local(i) => Action::Play {
                path: series.episodes[*i].file.path.clone(),
                series: Some(self.index),
            },
            Row::Remote(n) => Action::Find {
                show: self.remote?.show,
                episode: *n,
                auto: true,
            },
        })
    }

    pub fn jump_to_current(&mut self) {
        let current = self.current();
        self.jump_to(current);
        self.focus = Focus::Episodes;
    }

    pub fn jump_to(&mut self, episode: usize) {
        self.nav.select(episode);
        self.range = (self.nav.index() / PER_PAGE).min(self.pages() - 1);
    }

    pub fn pick_range(&mut self, page: usize) {
        let pages = self.pages();
        self.range = page.min(pages - 1);
        self.focus = Focus::Range;
        let start = self.range * PER_PAGE;
        self.nav.select(start);
    }

    pub fn step(&mut self, input: Input) -> bool {
        let moved = self.nav.apply(input);
        if moved {
            let page = self.nav.index() / PER_PAGE;
            self.range = page.min(self.pages() - 1);
        }
        moved
    }

    pub fn local(&self) -> usize {
        self.nav.index().saturating_sub(self.range * PER_PAGE)
    }

    pub fn left(&self, episode: usize) -> String {
        match (self.states.get(episode), self.durations.get(episode)) {
            (Some(ResumeState::InProgress { position }), Some(duration)) if *duration > 0.0 => {
                fmt::left((duration - position).max(0.0))
            }
            _ => String::new(),
        }
    }

    pub fn progress(&self, episode: usize) -> f32 {
        match (self.states.get(episode), self.durations.get(episode)) {
            (Some(ResumeState::InProgress { position }), Some(duration)) if *duration > 0.0 => {
                (position / duration) as f32
            }
            _ => -1.0,
        }
    }
}

pub fn first_to_watch(states: &[ResumeState]) -> usize {
    states
        .iter()
        .position(|s| matches!(s, ResumeState::InProgress { .. }))
        .or_else(|| {
            states
                .iter()
                .position(|s| matches!(s, ResumeState::Unwatched))
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use animeos_core::library::build_library;
    use animeos_core::media::{FileEntry, MediaKey};
    use animeos_store::{MemoryStore, WatchRecord};
    use std::path::PathBuf;

    fn series(count: usize) -> Series {
        let library = build_library((1..=count).map(|n| FileEntry {
            path: PathBuf::from(format!("D:/anime/[G] Show - {n:02}.mkv")),
            size: 1,
        }));
        library.series.into_iter().next().unwrap()
    }

    fn record(path: &str, position: f64, duration: f64) -> WatchRecord {
        WatchRecord {
            key: MediaKey(path.into()),
            title: path.into(),
            position,
            duration,
            updated_at: 1,
        }
    }

    #[test]
    fn picks_in_progress_then_first_unwatched() {
        use ResumeState::*;
        assert_eq!(
            first_to_watch(&[Watched, InProgress { position: 5.0 }, Unwatched]),
            1
        );
        assert_eq!(first_to_watch(&[Watched, Watched, Unwatched, Unwatched]), 2);
        assert_eq!(first_to_watch(&[Watched, Watched]), 0);
        assert_eq!(first_to_watch(&[]), 0);
    }

    #[test]
    fn the_current_episode_is_the_one_in_progress() {
        let show = series(4);
        let store = MemoryStore::new();
        store
            .save_watch(&record("D:/anime/[G] Show - 02.mkv", 300.0, 1400.0))
            .unwrap();
        let state = SeriesState::open(0, &show, &store, None);
        assert_eq!(state.current(), 1);
        assert_eq!(state.watched(), 0);
        assert_eq!(state.left(1), "18 min left");
        assert!((state.progress(1) - 0.214).abs() < 0.01);
        assert_eq!(state.left(0), "");
    }

    #[test]
    fn the_range_starts_on_the_page_of_the_current_episode() {
        let show = series(28);
        let store = MemoryStore::new();
        store
            .save_watch(&record("D:/anime/[G] Show - 20.mkv", 300.0, 1400.0))
            .unwrap();
        let state = SeriesState::open(0, &show, &store, None);
        assert_eq!(state.range, 1);
        assert_eq!(state.page(), (12, 24));
        assert!(state.range_shown());
        assert_eq!(state.pages(), 3);
        assert_eq!(state.local(), 7);
        let short = series(12);
        assert!(!SeriesState::open(0, &short, &MemoryStore::new(), None).range_shown());
    }

    #[test]
    fn the_page_follows_the_selection() {
        let show = series(30);
        let mut state = SeriesState::open(0, &show, &MemoryStore::new(), None);
        for _ in 0..13 {
            state.step(Input::plain(crate::input::Key::Down));
        }
        assert_eq!(state.nav.index(), 13);
        assert_eq!(state.range, 1);
        assert_eq!(state.local(), 1);
    }

    #[test]
    fn picking_a_range_jumps_the_list_to_its_first_episode() {
        let show = series(28);
        let mut state = SeriesState::open(0, &show, &MemoryStore::new(), None);
        state.pick_range(1);
        assert_eq!(state.range, 1);
        assert_eq!(state.nav.index(), 12);
        assert_eq!(state.focus, Focus::Range);
        state.pick_range(9);
        assert_eq!(state.range, 2);
    }

    #[test]
    fn jumping_to_the_current_episode_moves_the_page() {
        let show = series(28);
        let store = MemoryStore::new();
        store
            .save_watch(&record("D:/anime/[G] Show - 20.mkv", 300.0, 1400.0))
            .unwrap();
        let mut state = SeriesState::open(0, &show, &store, None);
        state.nav.select(0);
        state.range = 0;
        state.jump_to_current();
        assert_eq!(state.nav.index(), 19);
        assert_eq!(state.range, 1);
        assert_eq!(state.focus, Focus::Episodes);
    }

    #[test]
    fn activation_plays_the_episode_of_the_page() {
        let show = series(20);
        let mut state = SeriesState::open(0, &show, &MemoryStore::new(), None);
        state.pick_range(1);
        assert_eq!(
            state.activate(1, &show),
            Some(Action::Play {
                path: PathBuf::from("D:/anime/[G] Show - 14.mkv"),
                series: Some(0),
            })
        );
        assert_eq!(state.activate(20, &show), None);
    }

    #[test]
    fn episodes_that_are_not_on_the_pc_get_rows_that_find_them() {
        let show = series(3);
        let store = MemoryStore::new();
        store
            .save_watch(&WatchRecord {
                key: MediaKey::al(7, 4),
                title: "Show".into(),
                position: 100.0,
                duration: 1400.0,
                updated_at: 1,
            })
            .unwrap();
        let state = SeriesState::open(0, &show, &store, Some(Remote { show: 7, count: 6 }));
        assert_eq!(
            state.rows,
            vec![Row::Local(0), Row::Local(1), Row::Local(2), Row::Remote(4), Row::Remote(5), Row::Remote(6)]
        );
        assert_eq!(state.current(), 3);
        assert_eq!(
            state.activate(4, &show),
            Some(Action::Find { show: 7, episode: 5, auto: true })
        );
        assert_eq!(
            state.activate(0, &show),
            Some(Action::Play { path: PathBuf::from("D:/anime/[G] Show - 01.mkv"), series: Some(0) })
        );
    }

    #[test]
    fn reopening_keeps_the_selected_episode() {
        let show = series(3);
        let store = MemoryStore::new();
        let mut state = SeriesState::open(0, &show, &store, None);
        state.nav.select(2);
        state.reopen(&show, &store, Some(Remote { show: 7, count: 6 }));
        assert_eq!(state.rows.len(), 6);
        assert_eq!(state.rows[state.nav.index()], Row::Local(2));
    }
}
