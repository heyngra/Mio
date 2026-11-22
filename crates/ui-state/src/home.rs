use std::path::PathBuf;

use mio_core::library::Library;
use mio_sources::drives::Place;
use mio_store::WatchRecord;

use crate::fmt;
use crate::grid::GridNav;
use crate::screen::Action;

mod cards;
mod shelves;
use self::cards::{
    day_group, folder_shelves, hero_for, library_hero, recently_added, record_card, record_title,
    stream_label,
};
pub use self::cards::{find_series, watching};
pub use self::cards::{format_of, series_card};
pub use self::shelves::shelf_rows;

const CONTINUE_LIMIT: usize = 12;
const RECENT_LIMIT: usize = 20;
pub const HERO_SLIDES: usize = 6;

#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    HeroPlay,
    HeroEpisodes,
    HeroDetails,
    HeroMore,
    ShelfMore(usize),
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
    pub progress: Option<f32>,
    pub art: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShelfKind {
    Continue,
    NewEpisodes,
    #[default]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum More {
    #[default]
    None,
    History,
    Home,
    Schedule,
    Library,
    List,
    Sequels,
}

impl More {
    pub fn label(self) -> &'static str {
        match self {
            More::None => "",
            More::History => "History",
            More::Home => "Home",
            More::Schedule => "Schedule",
            More::Library => "Library",
            More::List => "More",
            More::Sequels => "See all",
        }
    }
}

fn row_len(shelf: &Shelf) -> usize {
    shelf.cells.len() + usize::from(shelf.more != More::None && !shelf.cells.is_empty())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shelf {
    pub kind: ShelfKind,
    pub title: String,
    pub wide: bool,
    pub tag: &'static str,
    pub tag_icon: &'static str,
    pub tag_accent: bool,
    pub more: More,
    pub cells: Vec<Cell>,
    pub cards: Vec<Card>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hero {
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
    pub episode: u32,
}

impl Hero {
    pub fn cells(&self) -> Vec<Cell> {
        let mut cells = vec![Cell::HeroPlay];
        if self.series.is_some() {
            cells.push(Cell::HeroEpisodes);
        }
        if self.show.is_some() {
            cells.push(Cell::HeroDetails);
        } else {
            cells.push(Cell::HeroMore);
        }
        cells
    }

    fn buttons(&self) -> usize {
        self.cells().len()
    }
}

#[derive(Debug, Clone, Default)]
pub struct HomeState {
    pub nav: GridNav,
    pub hero: Option<Hero>,
    pub slides: Vec<Hero>,
    pub slide: usize,
    pub shelves: Vec<Shelf>,
    pub history: bool,
}

impl HomeState {
    pub fn build(
        history: &[WatchRecord],
        library: &Library,
        folders: &[Place],
        previous: Option<&HomeState>,
        fallback: Vec<Hero>,
        finished: impl Fn(usize) -> bool,
    ) -> Self {
        let mut slides: Vec<Hero> = Vec::new();
        let mut shelves = Vec::new();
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
        let taken: Vec<Option<usize>> = slides.iter().map(|h| h.series).collect();
        let pick = (slides.len() < HERO_SLIDES)
            .then(|| library_hero(library, history, &taken, finished))
            .flatten();
        let at = slides.len().max(1);
        let room = HERO_SLIDES - usize::from(pick.is_some());
        for hero in fallback {
            if slides.len() >= room {
                break;
            }
            if slides.iter().all(|h| h.show != hero.show) {
                slides.push(hero);
            }
        }
        if let Some(hero) = pick {
            slides.insert(at.min(slides.len()), hero);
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
                                .find(|e| e.file.is_key(&r.key))
                        })
                        .and_then(|e| fmt::episode_label(&e.parsed))
                        .or_else(|| stream_label(r));
                    let on_art = match &episode {
                        Some(label) => format!("{label}, {}", fmt::left(left)),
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
                kind: ShelfKind::Continue,
                title: "Continue watching".into(),
                wide: true,
                tag: "",
                tag_icon: "",
                tag_accent: false,
                more: More::History,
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
                        let file = &series.episodes[e].file;
                        !history.iter().any(|r| file.is_key(&r.key) && !watching(r))
                    })
                    .collect();
                if unwatched.len() < series.episodes.len() {
                    fresh.push((i, unwatched));
                }
            }
            if !fresh.is_empty() {
                shelves.push(Shelf {
                    kind: ShelfKind::NewEpisodes,
                    title: "New episodes".into(),
                    wide: false,
                    tag: "",
                    tag_icon: "",
                    tag_accent: true,
                    more: More::None,
                    cards: fresh
                        .iter()
                        .map(|(i, unwatched)| {
                            let series = &library.series[*i];
                            Card {
                                title: series.title.clone(),
                                meta: crate::fmt::count(unwatched.len(), "new episode"),
                                count: unwatched.len(),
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
        shelves.extend(recently_added(library));
        let slide = previous
            .filter(|p| p.slides.len() == slides.len())
            .map_or(0, |p| p.slide);
        let hero = slides.get(slide).cloned();
        let mut state = Self {
            nav: GridNav::new(Vec::new()),
            hero,
            slides,
            slide,
            shelves,
            history: false,
        };
        state.nav = state.grid();
        if let Some(prev) = previous
            && prev.hero.is_some() == state.hero.is_some()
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
        let col = if row == 0 {
            col.min(self.hero.as_ref().map_or(0, |h| h.buttons() - 1))
        } else {
            col
        };
        self.nav.select(row, col);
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
                    kind: ShelfKind::Other,
                    title: group.into(),
                    wide: true,
                    tag: "",
                    tag_icon: "",
                    tag_accent: false,
                    more: More::None,
                    cells: vec![cell],
                    cards: vec![card],
                }),
            }
        }
        if let Some(first) = shelves.first_mut() {
            first.more = More::Home;
        }
        let nav = GridNav::new(shelves.iter().map(row_len).collect());
        Self {
            nav,
            hero: None,
            slides: Vec::new(),
            slide: 0,
            shelves,
            history: true,
        }
    }

    pub fn add_shelf(&mut self, shelf: Shelf) {
        let at = self
            .shelves
            .iter()
            .take_while(|s| s.kind != ShelfKind::Other)
            .count();
        self.insert_shelf(at, shelf);
    }

    pub fn drop_shelf(&mut self, kind: ShelfKind) {
        let Some(at) = self.shelves.iter().position(|s| s.kind == kind) else {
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
            .find(|s| s.kind == ShelfKind::Continue)
        else {
            return;
        };
        let mut pairs: Vec<(Cell, Card)> = std::mem::take(&mut shelf.cells)
            .into_iter()
            .zip(std::mem::take(&mut shelf.cards))
            .collect();
        pairs.sort_by_key(|(cell, _)| std::cmp::Reverse(stamp(cell)));
        (shelf.cells, shelf.cards) = pairs.into_iter().unzip();
    }

    pub fn continue_cells(&self) -> &[Cell] {
        self.shelves
            .iter()
            .find(|s| s.kind == ShelfKind::Continue)
            .map_or(&[], |s| s.cells.as_slice())
    }

    pub fn dedupe_continue<K: PartialEq>(&mut self, keys: &[Option<K>]) {
        let Some(at) = self
            .shelves
            .iter()
            .position(|s| s.kind == ShelfKind::Continue)
        else {
            return;
        };
        let (row, col) = (self.nav.row(), self.nav.col());
        let shelf_row = at + usize::from(self.hero.is_some());
        let shelf = &mut self.shelves[at];
        let focused = (row == shelf_row)
            .then(|| shelf.cells.get(col).cloned())
            .flatten();
        let mut seen: Vec<&K> = Vec::new();
        let pairs: Vec<(Cell, Card)> = std::mem::take(&mut shelf.cells)
            .into_iter()
            .zip(std::mem::take(&mut shelf.cards))
            .zip(keys.iter().map(Some).chain(std::iter::repeat(None)))
            .filter(|(_, key)| match key.and_then(Option::as_ref) {
                Some(k) if seen.contains(&k) => false,
                Some(k) => {
                    seen.push(k);
                    true
                }
                None => true,
            })
            .map(|(pair, _)| pair)
            .take(CONTINUE_LIMIT)
            .collect();
        (shelf.cells, shelf.cards) = pairs.into_iter().unzip();
        let col = focused
            .and_then(|cell| shelf.cells.iter().position(|c| *c == cell))
            .unwrap_or(col);
        self.nav = self.grid();
        self.nav.select(row, col);
    }

    pub fn push_shelf(&mut self, shelf: Shelf) {
        self.insert_shelf(self.shelves.len(), shelf);
    }

    pub fn add_next_up(&mut self, list: Vec<NextUp>) {
        if list.is_empty() || self.history {
            return;
        }
        let (cells, cards): (Vec<Cell>, Vec<Card>) = list
            .into_iter()
            .map(|n| {
                let label = format!("Next: E{}", n.episode);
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
            .position(|s| s.kind == ShelfKind::Continue)
        {
            Some(at) => {
                let (row, col) = (self.nav.row(), self.nav.col());
                let shelf = &mut self.shelves[at];
                shelf.cells.extend(cells);
                shelf.cards.extend(cards);
                self.nav = self.grid();
                self.nav.select(row, col);
            }
            None => self.insert_shelf(
                0,
                Shelf {
                    kind: ShelfKind::Continue,
                    title: "Continue watching".into(),
                    wide: true,
                    tag: "",
                    tag_icon: "",
                    tag_accent: false,
                    more: More::History,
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
        rows.extend(self.shelves.iter().map(row_len));
        GridNav::new(rows)
    }

    pub fn shelf_of(&self, row: usize) -> Option<&Shelf> {
        let offset = usize::from(self.hero.is_some());
        row.checked_sub(offset).and_then(|r| self.shelves.get(r))
    }

    pub fn cell_at(&self, row: usize, col: usize) -> Option<Cell> {
        match self.shelf_of(row) {
            Some(shelf) if col < shelf.cells.len() => shelf.cells.get(col).cloned(),
            Some(shelf) => (col < row_len(shelf))
                .then(|| Cell::ShelfMore(row - usize::from(self.hero.is_some()))),
            None if row == 0 => self.hero.as_ref().and_then(|h| h.cells().get(col).cloned()),
            None => None,
        }
    }

    pub fn activate(&self, row: usize, col: usize) -> Option<Action> {
        match self.cell_at(row, col)? {
            Cell::HeroPlay => self.hero.as_ref().map(|h| match h.show {
                Some(show) if h.record.is_none() => Action::Find {
                    show,
                    episode: h.episode.max(1),
                    auto: false,
                },
                _ => Action::Play {
                    path: h.path.clone(),
                    series: h.series,
                },
            }),
            Cell::HeroDetails => self
                .hero
                .as_ref()
                .and_then(|h| h.show)
                .map(Action::OpenShow),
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
            Cell::HeroMore | Cell::ShelfMore(_) => None,
        }
    }

    pub fn has_options(&self, row: usize, col: usize) -> bool {
        if row == 0
            && let Some(hero) = &self.hero
        {
            return hero.show.is_none();
        }
        matches!(self.cell_at(row, col), Some(Cell::Continue { .. }))
    }

    pub fn select_label(&self, row: usize, col: usize) -> &'static str {
        match self.cell_at(row, col) {
            Some(Cell::HeroPlay | Cell::Continue { .. } | Cell::NextUp { file: Some(_), .. }) => {
                "Play"
            }
            Some(Cell::HeroMore) => "More",
            Some(Cell::NextUp { file: None, .. }) => "Find",
            Some(_) => "Open",
            None => "Select",
        }
    }

    pub fn is_empty(&self) -> bool {
        self.shelves.is_empty() && self.hero.is_none()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeroTurns(usize);

impl HeroTurns {
    pub fn keep_turning(self, slides: usize) -> bool {
        slides > 1 && self.0 < slides
    }

    pub fn turned(&mut self) {
        self.0 += 1;
    }

    pub fn reset(&mut self) {
        self.0 = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::cards::facts_for;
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
                modified: 0,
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
    fn the_hero_stops_turning_after_one_loop_until_input() {
        let mut turns = HeroTurns::default();
        assert!(!turns.keep_turning(1));
        for _ in 0..3 {
            assert!(turns.keep_turning(3));
            turns.turned();
        }
        assert!(!turns.keep_turning(3));
        turns.reset();
        assert!(turns.keep_turning(3));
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
        assert_eq!(state.shelves[0].more, More::Home);
        assert_eq!(state.shelves[0].cards[0].meta, "Watched");
        assert!(state.hero.is_none());
        assert!(matches!(state.activate(1, 0), Some(Action::Play { .. })));
    }

    fn build(hist: &[WatchRecord], lib: &Library) -> HomeState {
        HomeState::build(hist, lib, &[], None, Vec::new(), |_| false)
    }

    #[test]
    fn the_hero_is_what_you_are_watching() {
        let lib = library();
        let hist = vec![record("D:/anime/[G] Show A - 01.mkv", 300.0, 1400.0)];
        let state = build(&hist, &lib);
        let hero = state.hero.unwrap();
        assert_eq!(hero.title, "Show A");
        assert_eq!(hero.series, Some(0));
        assert!(hero.play.contains("left"));
    }

    #[test]
    fn without_history_the_hero_is_the_first_show() {
        let state = build(&[], &library());
        assert_eq!(slide_kind(&state.hero.unwrap()), "library");
        assert!(build(&[], &Library::default()).is_empty());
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
        let state = build(&hist, &lib);
        let titles: Vec<&str> = state.shelves.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Continue watching", "Library"]);
        assert!(state.shelves[0].wide);
        assert_eq!(state.shelves[0].cells.len(), 1);
        assert_eq!(state.shelves[1].cells.len(), 2);
    }

    #[test]
    fn each_library_folder_gets_a_shelf() {
        let lib = library();
        let folders = vec![Place::plain("anime", PathBuf::from("D:/anime"))];
        let one = HomeState::build(&[], &lib, &folders, None, Vec::new(), |_| false);
        assert_eq!(one.shelves[0].title, "Library");
        let lib2 = build_library(
            ["D:/a/[G] A - 01.mkv", "E:/b/[G] B - 01.mkv"]
                .into_iter()
                .map(|p| FileEntry {
                    path: PathBuf::from(p),
                    size: 1,
                    modified: 0,
                }),
        );
        let folders = vec![
            Place::plain("a", PathBuf::from("D:/a")),
            Place::plain("192.168.1.16", PathBuf::from("E:/b")),
        ];
        let two = HomeState::build(&[], &lib2, &folders, None, Vec::new(), |_| false);
        let titles: Vec<&str> = two.shelves.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["a", "192.168.1.16"]);
        assert_eq!(two.shelves[0].tag, "");
    }

    #[test]
    fn recently_added_lists_shows_by_their_newest_file() {
        let file = |name: &str, modified: i64| FileEntry {
            path: PathBuf::from(format!("D:/anime/{name}")),
            size: 1,
            modified,
        };
        let lib = build_library([
            file("[G] Alpha - 01.mkv", 50),
            file("[G] Alpha - 02.mkv", 300),
            file("[G] Beta - 01.mkv", 200),
            file("[G] Gamma - 01.mkv", 0),
        ]);
        let state = build(&[], &lib);
        let recent = state.shelves.last().unwrap();
        assert_eq!(recent.title, "Recently added");
        let titles: Vec<&str> = recent.cards.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Alpha", "Beta"]);
        assert_eq!(recent.cells, [Cell::Series(0), Cell::Series(1)]);

        let many =
            build_library((0..25).map(|n| file(&format!("[G] Show {n:02} - 01.mkv"), n + 1)));
        let recent = build(&[], &many).shelves.pop().unwrap();
        assert_eq!(recent.cells.len(), 20);
        assert_eq!(recent.cards[0].title, "Show 24");

        let unknown = build(&[], &library());
        assert!(unknown.shelves.iter().all(|s| s.title != "Recently added"));
    }

    #[test]
    fn activation_maps_to_actions() {
        let lib = library();
        let hist = vec![record("D:/anime/[G] Show A - 01.mkv", 300.0, 1400.0)];
        let state = build(&hist, &lib);
        assert!(matches!(state.activate(0, 0), Some(Action::Play { .. })));
        assert_eq!(state.activate(0, 1), Some(Action::OpenSeries(0)));
        assert!(matches!(state.activate(1, 0), Some(Action::Play { .. })));
        assert_eq!(state.activate(2, 1), Some(Action::OpenSeries(1)));
        assert_eq!(state.activate(9, 0), None);
    }

    #[test]
    fn options_and_the_select_label_follow_the_focused_card() {
        let lib = library();
        let hist = vec![record("D:/anime/[G] Show A - 01.mkv", 300.0, 1400.0)];
        let state = build(&hist, &lib);
        assert!(state.has_options(0, 0));
        assert_eq!(state.select_label(0, 0), "Play");
        let more = state.hero.as_ref().unwrap().cells().len() - 1;
        assert_eq!(state.cell_at(0, more), Some(Cell::HeroMore));
        assert_eq!(state.select_label(0, more), "More");
        assert!(state.has_options(1, 0));
        assert_eq!(state.select_label(1, 0), "Play");
        assert!(!state.has_options(2, 1));
        assert_eq!(state.select_label(2, 1), "Open");
        assert!(!state.has_options(9, 0));
        let shelf = &state.shelves[0];
        assert_ne!(shelf.more, More::None);
        let end = shelf.cells.len();
        assert_eq!(state.cell_at(1, end), Some(Cell::ShelfMore(0)));
        assert_eq!(state.cell_at(1, end + 1), None);
        assert_eq!(state.activate(1, end), None);

        let mut streams = HomeState::build(
            &[streamed(9, 4, 600.0), record("D:/gone.mkv", 300.0, 1400.0)],
            &Library::default(),
            &[],
            None,
            Vec::new(),
            |_| false,
        );
        streams.add_next_up(vec![NextUp {
            show: 7,
            episode: 2,
            title: "Show".into(),
            name: String::new(),
            file: None,
            at: 0,
        }]);
        let row = usize::from(streams.hero.is_some());
        assert!(streams.has_options(row, 0));
        assert_eq!(streams.select_label(row, 0), "Play");
        assert!(!streams.has_options(row, 2));
        assert_eq!(streams.select_label(row, 2), "Find");
    }

    fn airing(id: i64) -> Hero {
        Hero {
            title: format!("Show {id}"),
            score: String::new(),
            facts: Vec::new(),
            genres: Vec::new(),
            desc: String::new(),
            play: "Play".into(),
            series: None,
            path: PathBuf::new(),
            record: None,
            show: Some(id),
            episode: 3,
        }
    }

    #[test]
    fn the_hero_falls_back_to_airing_shows_that_open_the_picker_or_their_page() {
        let slides: Vec<Hero> = (1..=8).map(airing).collect();
        let mut state = HomeState::build(&[], &Library::default(), &[], None, slides, |_| false);
        assert_eq!(state.slides.len(), HERO_SLIDES);
        assert_eq!(
            state.activate(0, 0),
            Some(Action::Find {
                show: 1,
                episode: 3,
                auto: false
            })
        );
        assert_eq!(state.select_label(0, 0), "Play");
        assert_eq!(state.activate(0, 1), Some(Action::OpenShow(1)));
        assert_eq!(state.activate(0, 2), None);
        state.goto_slide(1);
        assert_eq!(state.activate(0, 1), Some(Action::OpenShow(2)));
        state.goto_slide(0);
        state.goto_slide(HERO_SLIDES - 1);
        assert_eq!(state.slide, HERO_SLIDES - 1);
        assert_eq!(state.slide_dir(crate::input::Key::Right), None);
        assert_eq!(state.slide_dir(crate::input::Key::Left), Some(-1));
        state.nav.select(0, 1);
        assert_eq!(state.slide_dir(crate::input::Key::Right), Some(1));
        let hist = vec![record("D:/anime/[G] Show A - 01.mkv", 300.0, 1400.0)];
        let state = HomeState::build(&hist, &library(), &[], None, vec![airing(1)], |_| false);
        let kinds: Vec<_> = state.slides.iter().map(slide_kind).collect();
        assert_eq!(kinds, ["continue", "library", "airing"]);
        assert_eq!(state.slides[1].title, "Show B");
    }

    fn slide_kind(h: &Hero) -> &'static str {
        if h.record.is_some() {
            "continue"
        } else if h.series.is_some() {
            "library"
        } else {
            "airing"
        }
    }

    fn library_slides(state: &HomeState) -> Vec<&Hero> {
        state
            .slides
            .iter()
            .filter(|h| slide_kind(h) == "library")
            .collect()
    }

    #[test]
    fn one_library_show_turns_among_the_airing_ones() {
        let slides: Vec<Hero> = (1..=8).map(airing).collect();
        let state = HomeState::build(&[], &library(), &[], None, slides, |_| false);
        assert_eq!(state.slides.len(), HERO_SLIDES);
        assert_eq!(library_slides(&state).len(), 1);
        assert_eq!(state.slides[0].show, Some(1));
        assert_eq!(slide_kind(&state.slides[1]), "library");
    }

    #[test]
    fn the_library_slide_skips_extras_folders() {
        let lib = build_library(
            [
                "D:/anime/Show/Extras/[DB]Other Show_-_SP.mkv",
                "D:/anime/Show/Extras/[DB]Show_-_OVA01.mkv",
            ]
            .into_iter()
            .map(|p| FileEntry {
                path: PathBuf::from(p),
                size: 1,
                modified: 0,
            }),
        );
        let state = HomeState::build(&[], &lib, &[], None, vec![airing(1)], |_| false);
        assert!(library_slides(&state).is_empty());
    }

    #[test]
    fn the_library_slide_skips_finished_shows_and_prefers_started_ones() {
        let lib = library();
        let a1 = record("D:/anime/[G] Show A - 01.mkv", 1400.0, 1400.0);
        let a2 = record("D:/anime/[G] Show A - 02.mkv", 1400.0, 1400.0);
        let b1 = record("D:/anime/[G] Show B - 01.mkv", 1400.0, 1400.0);
        let pick = |hist: &[WatchRecord], finished: fn(usize) -> bool| {
            let state = HomeState::build(hist, &lib, &[], None, vec![airing(1)], finished);
            library_slides(&state)
                .first()
                .map(|h| (h.title.clone(), h.play.clone(), h.path.clone()))
        };
        let started = pick(std::slice::from_ref(&a1), |_| false).unwrap();
        assert_eq!(started.0, "Show A");
        assert_eq!(started.1, "E2");
        assert_eq!(started.2, PathBuf::from("D:/anime/[G] Show A - 02.mkv"));
        assert_eq!(
            pick(&[a1.clone(), a2.clone()], |_| false).unwrap().0,
            "Show B"
        );
        assert_eq!(pick(&[], |_| false).unwrap().1, "Play");
        assert_eq!(
            pick(std::slice::from_ref(&a1), |i| i == 0).unwrap().0,
            "Show B"
        );
        assert_eq!(pick(&[a1, a2, b1], |_| false), None);
    }

    #[test]
    fn turning_the_hero_keeps_the_column_on_a_shelf() {
        let slides: Vec<Hero> = (1..=3).map(airing).collect();
        let mut state = HomeState::build(&[], &library(), &[], None, slides, |_| false);
        let row = (1..=state.shelves.len())
            .find(|&r| state.shelf_of(r).is_some_and(|s| s.cells.len() > 1))
            .unwrap();
        state.nav.select(row, 1);
        state.goto_slide(1);
        assert_eq!((state.nav.row(), state.nav.col()), (row, 1));
        state.nav.select(0, 0);
        state.goto_slide(2);
        assert_eq!((state.nav.row(), state.nav.col()), (0, 0));
    }

    #[test]
    fn rebuild_keeps_the_selection() {
        let lib = library();
        let mut state = build(&[], &lib);
        state.nav.select(1, 1);
        let rebuilt = HomeState::build(&[], &lib, &[], Some(&state), Vec::new(), |_| false);
        assert_eq!((rebuilt.nav.row(), rebuilt.nav.col()), (1, 1));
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
            Vec::new(),
            |_| false,
        );
        state.add_next_up(vec![up(7)]);
        assert_eq!(state.shelves[0].title, "Continue watching");
        assert_eq!(state.shelves[0].cells.len(), 2);
        assert_eq!(state.shelves[0].cards[1].on_art, "Next: E2");

        let mut empty = build(&[], &Library::default());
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

    #[test]
    fn continue_keeps_one_card_per_show() {
        let up = |show| NextUp {
            file: None,
            at: 0,
            show,
            episode: 5,
            title: "Show".into(),
            name: String::new(),
        };
        let mut state = HomeState::build(
            &[streamed(9, 5, 600.0)],
            &Library::default(),
            &[],
            None,
            Vec::new(),
            |_| false,
        );
        state.add_next_up(vec![up(9), up(7)]);
        assert_eq!(state.continue_cells().len(), 3);
        state.dedupe_continue(&[Some(9), Some(9), Some(7)]);
        let cells = state.continue_cells();
        assert_eq!(cells.len(), 2);
        assert!(matches!(cells[0], Cell::Continue { .. }));
        assert!(matches!(cells[1], Cell::NextUp { show: 7, .. }));
        assert_eq!(state.shelves[0].cards.len(), 2);
    }

    #[test]
    fn duplicates_do_not_use_up_the_continue_room_and_focus_stays_on_its_card() {
        let up = |show| NextUp {
            file: None,
            at: 0,
            show,
            episode: 5,
            title: "Show".into(),
            name: String::new(),
        };
        let mut state = build(&[], &Library::default());
        let shows: Vec<i64> = (0..20).collect();
        state.add_next_up(shows.iter().map(|s| up(*s)).collect());
        assert_eq!(state.continue_cells().len(), 20);
        let row = usize::from(state.hero.is_some());
        state.nav.select(row, 6);
        let keys: Vec<Option<i64>> = shows
            .iter()
            .map(|s| Some(if *s < 4 { 0 } else { *s }))
            .collect();
        state.dedupe_continue(&keys);
        let cells = state.continue_cells();
        assert_eq!(cells.len(), CONTINUE_LIMIT);
        assert_eq!(state.nav.col(), 3);
        assert!(matches!(
            cells[state.nav.col()],
            Cell::NextUp { show: 6, .. }
        ));
    }
}
