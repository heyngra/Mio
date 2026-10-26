use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use animeos_core::library::{Episode, Series};
use animeos_core::resume::ResumeState;
use animeos_sources::drives::{self, Place};
use animeos_sources::local::EntryKind;

use super::App;
use crate::art;
use crate::browser::human_size;
use crate::home::Card;
use crate::home::format_of;
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::library::{Focus, Sort, Status};
use crate::nav::ListNav;
use crate::overlays::{Kind, Modal};
use crate::screen::{Action, Screen};
use crate::series::{Focus as SeriesFocus, PER_PAGE, SeriesState};
use crate::browser::Location;
use crate::{Browse, CardData, DriveData, EpisodeData, FileData, FilesData, FilterItem, HeroData, SeriesData, ShelfData, SourceData};

fn episode_number(episode: &Episode, index: usize) -> String {
    use animeos_core::parse::Kind;
    match (&episode.parsed.kind, &episode.parsed.episode) {
        (Kind::Special(label), Some(e)) => format!("{label} {}", e.number),
        (Kind::Special(label), None) => label.clone(),
        (Kind::Episode, Some(e)) => e.number.to_string(),
        (Kind::Episode, None) => (index + 1).to_string(),
    }
}

fn episode_number_value(episode: &Episode, index: usize) -> u32 {
    episode
        .parsed
        .episode
        .as_ref()
        .map_or((index + 1) as u32, |e| e.number)
}

fn season_of(title: &str) -> (String, i64) {
    let season = crate::meta::of(title).season;
    let mut parts = season.split_whitespace();
    let name = parts.next().unwrap_or_default().to_string();
    let year = parts.next().and_then(|y| y.parse().ok()).unwrap_or(0);
    (name, year)
}

fn meta_year(title: &str) -> i64 {
    season_of(title).1
}


fn card_data(card: &Card) -> CardData {
    let (c1, c2) = art::colors(&card.art);
    CardData {
        title: card.title.clone().into(),
        meta: card.meta.clone().into(),
        sub: card.sub.clone().into(),
        on_art: card.on_art.clone().into(),
        count: card.count as i32,
        fresh: card.fresh,
        progress: card.progress.unwrap_or(-1.0),
        source: icon(card.source),
        c1: art::color(c1),
        c2: art::color(c2),
        initials: art::initials(&card.art).into(),
    }
}

fn cards_model(cards: &[Card]) -> ModelRc<CardData> {
    ModelRc::new(VecModel::from(
        cards.iter().map(card_data).collect::<Vec<_>>(),
    ))
}

impl App {
    pub(super) fn sync_home(&self) {
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        match &self.home.hero {
            Some(h) => {
                let (c1, c2) = art::colors(&h.title);
                b.set_has_hero(true);
                b.set_hero(HeroData {
                    kicker: h.kicker.into(),
                    title: h.title.clone().into(),
                    score: h.score.clone().into(),
                    facts: ModelRc::new(VecModel::from(
                        h.facts.iter().map(|f| f.as_str().into()).collect::<Vec<SharedString>>(),
                    )),
                    genres: ModelRc::new(VecModel::from(
                        h.genres.iter().map(|g| g.to_string().into()).collect::<Vec<SharedString>>(),
                    )),
                    desc: h.desc.clone().into(),
                    play: h.play.clone().into(),
                    c1: art::color(c1),
                    c2: art::color(c2),
                    initials: art::initials(&h.title).into(),
                    series: h.series.is_some(),
                });
            }
            None => b.set_has_hero(false),
        }
        let shelves: Vec<ShelfData> = self
            .home
            .shelves
            .iter()
            .map(|s| ShelfData {
                title: s.title.clone().into(),
                tag: s.tag.into(),
                more: s.more.into(),
                wide: s.wide,
                cards: cards_model(&s.cards),
            })
            .collect();
        b.set_shelves(ModelRc::new(VecModel::from(shelves)));
        b.set_row(self.home.nav.row() as i32);
        b.set_col(self.home.nav.col() as i32);
        let note = if self.library.series.is_empty() && self.home.is_empty() {
            if self.scanning {
                "Scanning your folders..."
            } else {
                "No library yet. Open Files and add a folder with your anime."
            }
        } else if self.home.is_empty() && !self.search.query.is_empty() {
            "Nothing matches that."
        } else if self.scanning && self.home.hero.is_none() {
            "Scanning for changes..."
        } else {
            ""
        };
        b.set_note(note.into());
    }

    pub(super) fn sync_library(&self) {
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        let view = &self.library_view;
        b.set_grid(cards_model(&view.cards));
        b.set_grid_selected(view.selected() as i32);
        let status: Vec<FilterItem> = Status::ALL
            .iter()
            .map(|s| FilterItem {
                label: s.label().into(),
                icon: if *s == Status::OnThisPc {
                    icon("hard-drive")
                } else {
                    Default::default()
                },
                count: view.count(*s).to_string().into(),
                on: *s == view.status,
                disabled: false,
            })
            .collect();
        b.set_lib_status(ModelRc::new(VecModel::from(status)));
        b.set_lib_status_index(view.status.index() as i32);
        let chips: Vec<FilterItem> = vec![
            FilterItem {
                label: "Unwatched".into(),
                icon: if view.unwatched { icon("check") } else { Default::default() },
                count: SharedString::new(),
                on: view.unwatched,
                disabled: false,
            },
            FilterItem {
                label: "Movies".into(),
                icon: Default::default(),
                count: SharedString::new(),
                on: view.movies,
                disabled: false,
            },
            FilterItem {
                label: view.genre_label().into(),
                icon: icon("sliders-horizontal"),
                count: SharedString::new(),
                on: view.genre.is_some(),
                disabled: false,
            },
        ];
        b.set_lib_chips(ModelRc::new(VecModel::from(chips)));
        b.set_lib_sort(FilterItem {
            label: view.sort_label().into(),
            icon: icon("arrow-up-down"),
            count: SharedString::new(),
            on: view.sort != Sort::default(),
            disabled: false,
        });
        b.set_lib_focus(match view.focus {
            Focus::Grid => 0,
            Focus::Chips => 1,
            Focus::Status => 2,
        });
        b.set_lib_focus_index(if view.focus == Focus::Status {
            view.status.index() as i32
        } else {
            view.chip as i32
        });
    }

    pub(super) fn sync_series(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(data) = self.series_data() else { return };
        let state = self.series.as_ref();
        let ui_data = ui.global::<Browse>();
        ui_data.set_series(data);
        ui_data.set_series_focus(match state.map(|s| s.focus) {
            Some(SeriesFocus::Actions) => 0,
            Some(SeriesFocus::Range) => 1,
            _ => 2,
        });
        ui_data.set_series_action(state.map_or(0, |s| s.action as i32));
        ui_data.set_series_episode(state.map_or(0, |s| s.local() as i32));
    }

    fn series_data(&self) -> Option<SeriesData> {
        let state = self.series.as_ref()?;
        let series = self.library.series.get(state.index)?;
        let meta = crate::meta::of(&series.title);
        let (c1, c2) = art::colors(&series.title);
        let total = series.episodes.len();
        let watched = state.watched();
        let current = state.current();
        let (first, last) = state.page(series);

        let facts = vec![
            format!("{} · {}", crate::home::format_of(&series.title, total), meta.season),
            format!("{total} episodes · {} min", crate::meta::episode(&series.title, 1).minutes),
            meta.studio.to_string(),
        ];
        let sources = self.series_sources(series);
        let tabs = vec![FilterItem {
            label: SharedString::from("Episodes"),
            icon: slint::Image::default(),
            count: SharedString::new(),
            on: true,
            disabled: false,
        }];
        let pages = state.pages(series);
        let ranges: Vec<FilterItem> = (0..pages)
            .map(|page| {
                let start = page * PER_PAGE + 1;
                let end = ((page + 1) * PER_PAGE).min(total);
                FilterItem {
                    label: format!("{start}–{end}").into(),
                    icon: slint::Image::default(),
                    count: SharedString::new(),
                    on: page == state.range,
                    disabled: false,
                }
            })
            .collect();
        let episodes: Vec<EpisodeData> = (first..last)
            .map(|i| {
                let episode = &series.episodes[i];
                let number = episode_number(episode, i);
                let info = crate::meta::episode(&series.title, episode_number_value(episode, i));
                EpisodeData {
                    number: number.into(),
                    label: info.title.into(),
                    synopsis: info.synopsis.into(),
                    minutes: format!("{} min", info.minutes).into(),
                    quality: info.quality.into(),
                    audio: info.audio.into(),
                    left: state.left(i).into(),
                    watched: matches!(state.states.get(i), Some(ResumeState::Watched)),
                    current: i == current,
                    progress: if i == current { state.progress(i) } else { -1.0 },
                }
            })
            .collect();

        Some(SeriesData {
            title: series.title.clone().into(),
            native: SharedString::new(),
            score: meta.score.into(),
            facts: ModelRc::new(VecModel::from(
                facts.into_iter().map(SharedString::from).collect::<Vec<_>>(),
            )),
            genres: ModelRc::new(VecModel::from(
                meta.genres
                    .iter()
                    .take(3)
                    .map(|g| SharedString::from(*g))
                    .collect::<Vec<_>>(),
            )),
            synopsis: meta.synopsis.into(),
            primary: if total == 0 {
                SharedString::from("Continue")
            } else {
                format!("Continue episode {}", episode_number(&series.episodes[current], current)).into()
            },
            progress: format!("Watching · {watched} / {total}").into(),
            c1: art::color(c1),
            c2: art::color(c2),
            initials: art::initials(&series.title).into(),
            sources: ModelRc::new(VecModel::from(sources)),
            tabs: ModelRc::new(VecModel::from(tabs)),
            ranges: ModelRc::new(VecModel::from(ranges)),
            range: state.range as i32,
            range_shown: state.range_shown(series),
            episodes: ModelRc::new(VecModel::from(episodes)),
        })
    }

    fn series_sources(&self, series: &Series) -> Vec<SourceData> {
        let mut out = Vec::new();
        let folders = self.store.folders().unwrap_or_default();
        let path = series.episodes.first().map(|e| &e.file.path);
        if let Some(path) = path {
            let folder = folders
                .iter()
                .filter(|f| path.starts_with(f))
                .max_by_key(|f| f.components().count());
            let name = folder
                .and_then(|f| f.file_name().map(|n| n.to_string_lossy().into_owned()))
                .or_else(|| {
                    path.parent()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| "This PC".to_string());
            out.push(SourceData {
                title: name.into(),
                subtitle: format!(
                    "{} · {} {}",
                    series.title,
                    series.episodes.len(),
                    if series.episodes.len() == 1 { "file" } else { "files" }
                )
                .into(),
            });
        }
        out
    }

    pub(super) fn rebuild_library(&mut self) {
        self.library_view.rebuild(&self.library, &*self.store);
    }

    pub(super) fn grid_cols(&mut self, cols: usize) {
        self.library_view.set_cols(cols);
        if self.screen == Screen::Library {
            self.sync_library();
        }
    }

    pub(super) fn input_home(&mut self, input: Input) -> Option<Action> {
        if self.home.nav.apply(input) {
            self.sync_home();
            return None;
        }
        match input.key {
            Key::Enter | Key::Space => self.home.activate(self.home.nav.row(), self.home.nav.col()),
            Key::Escape | Key::Backspace => {
                if !self.search.query.is_empty() {
                    self.set_query(String::new());
                    None
                } else if self.esc_quits {
                    Some(Action::Quit)
                } else {
                    None
                }
            }
            Key::Char(c) if !c.is_whitespace() => {
                if self.screen != Screen::Search {
                    self.screen = Screen::Search;
                    self.rebuild_library();
                    self.refresh_search();
                }
                self.search.typing = true;
                self.search.osk = false;
                let mut query = self.search.query.clone();
                query.push(c);
                self.set_query(query);
                None
            }
            _ => None,
        }
    }

    pub(super) fn input_library(&mut self, input: Input) -> Option<Action> {
        if self.library_view.focus != Focus::Grid {
            self.input_library_header(input);
            self.sync_library();
            return None;
        }
        if input.key == Key::Up && self.library_view.nav.row() == 0 {
            self.library_view.focus = Focus::Chips;
            self.library_view.chip = 0;
            self.sync_library();
            return None;
        }
        if self.library_view.nav.apply(input) {
            self.sync_library();
            return None;
        }
        match input.key {
            Key::Enter | Key::Space => self.library_view.activate(self.library_view.selected()),
            Key::Escape | Key::Backspace => Some(Action::Back),
            _ => None,
        }
    }

    fn input_library_header(&mut self, input: Input) {
        let count = Status::ALL.len();
        let chip_count = 4;
        let view = &mut self.library_view;
        match view.focus {
            Focus::Status => match input.key {
                Key::Left | Key::Right => {
                    let at = view.status.index();
                    let next = if input.key == Key::Left {
                        (at + count - 1) % count
                    } else {
                        (at + 1) % count
                    };
                    view.pick_status(next);
                }
                Key::Down => view.focus = Focus::Chips,
                Key::Escape | Key::Backspace => view.focus = Focus::Grid,
                _ => {}
            },
            Focus::Chips => match input.key {
                Key::Left => view.chip = (view.chip + chip_count - 1) % chip_count,
                Key::Right => view.chip = (view.chip + 1) % chip_count,
                Key::Up => view.focus = Focus::Status,
                Key::Down => view.focus = Focus::Grid,
                Key::Enter | Key::Space => view.pick_chip(view.chip),
                Key::Escape | Key::Backspace => view.focus = Focus::Grid,
                _ => {}
            },
            Focus::Grid => {}
        }
    }

    pub(super) fn card_clicked(&mut self, row: usize, col: usize) {
        if self.ignore_input || self.screen != Screen::Home {
            return;
        }
        self.home.nav.select(row, col);
        let action = self.home.activate(row, col);
        self.after_action(action);
    }

    pub(super) fn grid_clicked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Library {
            return;
        }
        let cols = self.library_view.cols;
        self.library_view.focus = Focus::Grid;
        self.library_view.nav.select(index / cols, index % cols);
        let action = self.library_view.activate(index);
        self.after_action(action);
    }

    pub(super) fn library_status_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Library {
            return;
        }
        self.library_view.pick_status(index);
        self.library_view.focus = Focus::Status;
        self.sync_library();
    }

    pub(super) fn library_chip_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Library {
            return;
        }
        self.library_view.pick_chip(index);
        self.library_view.focus = Focus::Chips;
        self.library_view.chip = index.min(3);
        self.sync_library();
    }

    pub(super) fn search_cards(&self) -> Vec<Card> {
        let needle = self.search.query.trim().to_lowercase();
        let facets = &self.search.facets;
        let season = self.search.season.clone();
        self.library_view
            .entries
            .iter()
            .filter(|e| needle.is_empty() || e.title.to_lowercase().contains(&needle))
            .filter(|e| {
                facets
                    .genre
                    .is_none_or(|g| crate::meta::of(&e.title).genres.contains(&g))
            })
            .filter(|e| facets.year.is_none_or(|y| meta_year(&e.title) == y))
            .filter(|e| facets.format.is_none_or(|f| format_of(&e.title, e.episodes) == f))
            .filter(|e| match facets.status {
                Some(Status::Watching) => e.watching,
                Some(Status::Completed) => e.completed(),
                _ => true,
            })
            .filter(|e| !facets.season || crate::meta::of(&e.title).season == season)
            .map(|e| e.card.clone())
            .collect()
    }

    pub(super) fn sync_search(&self) {
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        let cards = self.search_cards();
        b.set_search_text(self.search.query.clone().into());
        b.set_search_caret(self.search.typing);
        b.set_search_scope(ModelRc::new(VecModel::from(vec![
            FilterItem {
                label: SharedString::from("All"),
                icon: Default::default(),
                count: SharedString::new(),
                on: self.search.scope == 0,
                disabled: false,
            },
            FilterItem {
                label: SharedString::from("This PC"),
                icon: icon("hard-drive"),
                count: SharedString::new(),
                on: self.search.scope == 1,
                disabled: false,
            },
            FilterItem {
                label: SharedString::from("AniList"),
                icon: icon("globe"),
                count: SharedString::new(),
                on: false,
                disabled: true,
            },
            FilterItem {
                label: SharedString::from("Extensions"),
                icon: icon("puzzle"),
                count: SharedString::new(),
                on: false,
                disabled: true,
            },
        ])));
        b.set_search_scope_index(self.search.scope as i32);
        b.set_search_chips(ModelRc::new(VecModel::from(self.search_chips())));
        b.set_search_filters(self.search.filters);
        b.set_search_head(
            if self.search.typing || self.search.query.is_empty() {
                "Results"
            } else {
                "On this PC"
            }
            .into(),
        );
        b.set_search_results(cards_model(&cards));
        b.set_search_selected(self.search.nav.index() as i32);
    }

    fn search_chips(&self) -> Vec<FilterItem> {
        let facets = &self.search.facets;
        let mut chips = Vec::new();
        let mut chip = |label: String, on: bool, marker: Option<&str>| {
            chips.push(FilterItem {
                label: label.into(),
                icon: marker.map_or_else(Default::default, icon),
                count: SharedString::new(),
                on,
                disabled: false,
            });
        };
        chip(
            facets.genre.unwrap_or("Genre").to_string(),
            facets.genre.is_some(),
            None,
        );
        chip(
            facets.year.map_or("Year".to_string(), |y| y.to_string()),
            facets.year.is_some(),
            None,
        );
        chip(
            self.search.season.clone(),
            facets.season,
            facets.season.then_some("x"),
        );
        chip(
            facets.format.unwrap_or("Format").to_string(),
            facets.format.is_some(),
            None,
        );
        chip(
            facets.status.map_or("Status".to_string(), |s| s.label().to_string()),
            facets.status.is_some(),
            None,
        );
        chips
    }

    pub(super) fn refresh_search(&mut self) {
        let mut genres = Vec::new();
        let mut years = Vec::new();
        for entry in &self.library_view.entries {
            for genre in crate::meta::of(&entry.title).genres {
                if !genres.contains(&genre) {
                    genres.push(genre);
                }
            }
            let (_, year) = season_of(&entry.title);
            if !years.contains(&year) {
                years.push(year);
            }
        }
        years.sort_unstable();
        self.search.genres = genres;
        self.search.years = years;
        self.search.season = crate::meta::season_now();
        let len = self.search_cards().len();
        self.search.nav = ListNav::new(len);
    }

    pub(super) fn search_scope_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Search || index > 1 {
            return;
        }
        self.search.scope = index;
        self.show_screen();
    }

    pub(super) fn search_chip_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        match index {
            0 => {
                let at = self
                    .search
                    .facets
                    .genre
                    .and_then(|g| self.search.genres.iter().position(|x| *x == g));
                self.search.facets.genre = match at {
                    None => self.search.genres.first().copied(),
                    Some(i) if i + 1 < self.search.genres.len() => Some(self.search.genres[i + 1]),
                    _ => None,
                };
            }
            1 => {
                let at = self
                    .search
                    .facets
                    .year
                    .and_then(|y| self.search.years.iter().position(|x| *x == y));
                self.search.facets.year = match at {
                    None => self.search.years.first().copied(),
                    Some(i) if i + 1 < self.search.years.len() => Some(self.search.years[i + 1]),
                    _ => None,
                };
            }
            2 => self.search.facets.season = !self.search.facets.season,
            3 => {
                self.search.facets.format = match self.search.facets.format {
                    None => Some("TV"),
                    Some("TV") => Some("Movie"),
                    _ => None,
                };
            }
            4 => {
                self.search.facets.status = match self.search.facets.status {
                    None => Some(Status::Watching),
                    Some(Status::Watching) => Some(Status::Completed),
                    _ => None,
                };
            }
            _ => return,
        }
        let len = self.search_cards().len();
        self.search.nav = ListNav::new(len);
        self.show_screen();
    }

    pub(super) fn search_clear(&mut self) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        self.search.query.clear();
        self.search.nav = ListNav::new(0);
        self.show_screen();
    }

    pub(super) fn search_focus(&mut self) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        self.search.typing = true;
        self.search.osk = true;
        self.show_screen();
    }

    pub(super) fn search_filters_toggled(&mut self) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        self.search.filters = !self.search.filters;
        self.show_screen();
    }

    pub(super) fn search_result(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        self.search.nav.select(index);
        let Some(card) = self.library_view.entries.get(self.matched_entry(index)) else {
            return;
        };
        let action = Action::OpenSeries(card.series);
        self.after_action(Some(action));
    }

    fn matched_entry(&self, index: usize) -> usize {
        let card = &self.search_cards()[index.min(self.search_cards().len().saturating_sub(1))];
        self.library_view
            .entries
            .iter()
            .position(|e| e.card.title == card.title)
            .unwrap_or(0)
    }

    pub(super) fn input_search_screen(&mut self, input: Input) -> Option<Action> {
        self.search.nav = ListNav::new(self.search_cards().len());
        let mut query = self.search.query.clone();
        match input.key {
            Key::Char(c) => {
                query.push(c);
                self.set_search_query(query);
                return None;
            }
            Key::Space => {
                query.push(' ');
                self.set_search_query(query);
                return None;
            }
            Key::Backspace => {
                if self.search.typing {
                    query.pop();
                    self.set_search_query(query);
                } else {
                    return Some(Action::Back);
                }
                return None;
            }
            Key::Escape => {
                if !query.is_empty() {
                    self.set_search_query(String::new());
                } else {
                    return Some(Action::Back);
                }
                return None;
            }
            Key::Enter => {
                if self.search.typing {
                    self.search.typing = false;
                    self.search.osk = false;
                    self.show_screen();
                    return None;
                }
                let cards = self.search_cards();
                let index = self.search.nav.index().min(cards.len().saturating_sub(1));
                if cards.is_empty() {
                    return None;
                }
                return Some(Action::OpenSeries(
                    self.library_view
                        .entries
                        .get(self.matched_entry(index))
                        .map_or(0, |e| e.series),
                ));
            }
            _ => {}
        }
        if self.search.typing && matches!(input.key, Key::Left | Key::Right) {
            self.search.typing = false;
            self.search.osk = false;
        }
        if self.search.nav.apply(input) {
            self.show_screen();
        }
        None
    }

    fn set_search_query(&mut self, query: String) {
        self.search.query = query;
        self.search.nav = ListNav::new(0);
        self.search.typing = true;
        self.show_screen();
    }

    pub(super) fn sync_files(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(browser) = &self.browser else { return };
        let b = ui.global::<Browse>();
        let here = browser.current_dir();
        let drives: Vec<DriveData> = browser
            .places
            .iter()
            .enumerate()
            .map(|(i, place)| {
                let readonly = place.path.starts_with("/run/animeos/mnt");
                DriveData {
                    name: place.name.clone().into(),
                    subtitle: place.path.display().to_string().into(),
                    tag: if readonly {
                        SharedString::from("Read-only")
                    } else {
                        SharedString::new()
                    },
                    tag_kind: SharedString::new(),
                    on: if browser.location == Location::Places {
                        i == browser.nav.index()
                    } else {
                        here.is_some_and(|dir| dir == place.path)
                    },
                    icon: icon("hard-drive"),
                }
            })
            .collect();
        let crumbs = browser
            .crumbs()
            .into_iter()
            .map(|(name, _)| SharedString::from(name))
            .collect::<Vec<_>>();
        let rows: Vec<FileData> = browser
            .entries
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                let (tag, tag_kind) = browser.watch_state(i, &*self.store);
                let size = human_size(entry.size);
                let (kind, meta) = match entry.kind {
                    EntryKind::Dir => (0, SharedString::from("Folder")),
                    EntryKind::Video => {
                        let label = crate::fmt::episode_label(&animeos_core::parse::parse_filename(
                            &entry.name,
                        ));
                        let meta = match label {
                            Some(label) => format!("{label} · {size}"),
                            None => size,
                        };
                        (1, meta.into())
                    }
                    EntryKind::Other => (2, size.into()),
                };
                FileData {
                    title: entry.name.clone().into(),
                    meta,
                    kind,
                    tag: tag.into(),
                    tag_kind: tag_kind.into(),
                }
            })
            .collect();
        b.set_files(FilesData {
            drives: ModelRc::new(VecModel::from(drives)),
            crumbs: ModelRc::new(VecModel::from(crumbs)),
            rows: ModelRc::new(VecModel::from(rows)),
            selected: browser.nav.index() as i32,
            places: browser.location == Location::Places,
        });
    }

    pub(super) fn input_files(&mut self, input: Input) -> Option<Action> {
        let places = self
            .browser
            .as_ref()
            .is_some_and(|b| b.location == Location::Places);
        if let Some(browser) = &mut self.browser {
            let moved = match (places, input.key) {
                (true, Key::Left) => browser.nav.up(),
                (true, Key::Right) => browser.nav.down(),
                _ => browser.nav.apply(input),
            };
            if moved {
                self.sync_files();
                return None;
            }
        }
        let index = self
            .browser
            .as_ref()
            .map_or(0, |b| b.nav.index());
        match input.key {
            Key::Enter | Key::Space => self.browser.as_mut()?.activate(index),
            Key::Escape | Key::Backspace => {
                let went_up = self.browser.as_mut().is_some_and(|b| b.go_up());
                if went_up {
                    self.sync_files();
                    None
                } else {
                    Some(Action::Back)
                }
            }
            _ => None,
        }
    }

    pub(super) fn files_drive(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
        let Some(browser) = &mut self.browser else { return };
        let Some(place) = browser.places.get(index) else {
            return;
        };
        browser.enter_dir(place.path.clone());
        self.sync_files();
    }

    pub(super) fn files_row(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
        let Some(browser) = &mut self.browser else { return };
        browser.nav.select(index);
        let action = browser.activate(index);
        self.after_action(action);
    }

    pub(super) fn files_crumb(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
        let Some(browser) = &mut self.browser else { return };
        let Some((_, path)) = browser.crumbs().into_iter().nth(index) else {
            return;
        };
        browser.enter_dir(path);
        self.sync_files();
    }

    pub(super) fn files_add_folder(&mut self) {
        if self.ignore_input {
            return;
        }
        let Some(dir) = self.browser.as_ref().and_then(|b| b.current_dir()) else {
            return;
        };
        self.handle(Action::AddFolder(dir.to_path_buf()));
    }

    pub(super) fn files_refresh(&mut self) {
        if self.ignore_input {
            return;
        }
        self.handle(Action::RefreshDrives);
    }

    pub(super) fn places(&self) -> Vec<Place> {
        let mut places = drives::places();
        for folder in self.store.folders().unwrap_or_default() {
            if places.iter().any(|p| p.path == folder) {
                continue;
            }
            let name = folder
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| folder.display().to_string());
            places.push(Place { name, path: folder });
        }
        places
    }

    pub(super) fn hero_action(&mut self, col: usize) {
        self.card_clicked(0, col);
    }

    pub(super) fn input_series(&mut self, input: Input) -> Option<Action> {
        let key = {
            let Some(state) = self.series.as_mut() else {
                return Some(Action::Back);
            };
            let Some(series) = self.library.series.get(state.index) else {
                return Some(Action::Back);
            };
            series_key(state, series, input)
        };
        match key {
            SeriesKey::None => None,
            SeriesKey::Back => Some(Action::Back),
            SeriesKey::Sync => {
                self.sync_series();
                None
            }
            SeriesKey::Action => {
                let index = self.series.as_ref().map_or(0, |s| s.action);
                self.series_action(index);
                None
            }
            SeriesKey::Episode => {
                let local = self.series.as_ref().map_or(0, |s| s.local());
                self.series_episode_picked(local);
                None
            }
        }
    }

    pub(super) fn series_action(&mut self, index: usize) -> Option<Action> {
        if self.ignore_input || self.screen != Screen::Series {
            return None;
        }
        let Some(state) = self.series.as_mut() else { return None };
        let Some(series) = self.library.series.get(state.index) else {
            return None;
        };
        state.action = index;
        match index {
            0 => {
                let current = state.current();
                state.jump_to(current, series);
                let action = state.activate(state.local(), series);
                self.after_action(action);
                None
            }
            1 => {
                state.jump_to_current(series);
                self.sync_series();
                None
            }
            3 => {
                let title = series.title.clone();
                let index = state.index;
                self.open_mark_watched(&title, index);
                None
            }
            _ => {
                self.sync_series();
                None
            }
        }
    }

    pub(super) fn series_range_picked(&mut self, page: usize) {
        if self.ignore_input || self.screen != Screen::Series {
            return;
        }
        let Some(state) = self.series.as_mut() else { return };
        let Some(series) = self.library.series.get(state.index) else {
            return;
        };
        state.pick_range(page, &*series);
        self.sync_series();
    }

    pub(super) fn series_episode_picked(&mut self, local: usize) {
        if self.ignore_input || self.screen != Screen::Series {
            return;
        }
        let Some(state) = self.series.as_mut() else { return };
        let Some(series) = self.library.series.get(state.index) else {
            return;
        };
        state.focus = SeriesFocus::Episodes;
        if state.is_current_page(state.range * PER_PAGE + local, series) {
            state.nav.select(state.range * PER_PAGE + local);
        }
        let action = state.activate(local, series);
        self.after_action(action);
    }

    pub(super) fn series_back(&mut self) {
        if self.ignore_input || self.screen != Screen::Series {
            return;
        }
        self.handle(Action::Back);
    }

    fn open_mark_watched(&mut self, title: &str, index: usize) {
        self.overlays.push_modal(
            Modal::new(
                Kind::Info,
                "circle-check",
                format!("Mark {title} as watched?"),
                "Mark all watched",
                Some(Action::MarkSeriesWatched(index)),
            )
            .body("Every episode counts as watched.")
            .secondary("Cancel", None)
            .key("mark-watched"),
        );
        self.sync_overlays();
    }

    pub(super) fn mark_series_watched(&mut self, index: usize) {
        let Some(series) = self.library.series.get(index) else { return };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        for episode in &series.episodes {
            let key = episode.file.key();
            let known = self.store.watch(&key).ok().flatten().map_or(0.0, |r| r.duration);
            let duration = known.max(1.0);
            let record = animeos_store::WatchRecord {
                key,
                title: crate::fmt::display_title(&episode.file.path),
                position: duration,
                duration,
                updated_at: now,
            };
            if self.store.save_watch(&record).is_err() {
                self.save_failed = true;
            }
        }
        if let Some(state) = &mut self.series {
            let nav = state.nav.index();
            *state = SeriesState::open(index, series, &*self.store);
            state.nav.select(nav);
        }
        self.rebuild_library();
        self.rebuild_home();
        self.sync_series();
    }

}

enum SeriesKey {
    None,
    Sync,
    Back,
    Action,
    Episode,
}

fn next_action(from: usize, forward: bool) -> usize {
    let mut at = from;
    for _ in 0..4 {
        at = if forward { (at + 1) % 4 } else { (at + 3) % 4 };
        if at != 2 {
            break;
        }
    }
    at
}

fn series_key(state: &mut SeriesState, series: &Series, input: Input) -> SeriesKey {
    match state.focus {
        SeriesFocus::Actions => match input.key {
            Key::Left => {
                state.action = next_action(state.action, false);
                SeriesKey::Sync
            }
            Key::Right => {
                state.action = next_action(state.action, true);
                SeriesKey::Sync
            }
            Key::Down => {
                state.focus = if state.range_shown(series) {
                    SeriesFocus::Range
                } else {
                    SeriesFocus::Episodes
                };
                SeriesKey::Sync
            }
            Key::Enter | Key::Space => SeriesKey::Action,
            Key::Escape | Key::Backspace => SeriesKey::Back,
            _ => SeriesKey::None,
        },
        SeriesFocus::Range => match input.key {
            Key::Left | Key::Right => {
                let pages = state.pages(series);
                let at = state.range;
                let next = if input.key == Key::Left {
                    (at + pages - 1) % pages
                } else {
                    (at + 1) % pages
                };
                state.pick_range(next, series);
                SeriesKey::Sync
            }
            Key::Up => {
                state.focus = SeriesFocus::Actions;
                SeriesKey::Sync
            }
            Key::Down => {
                state.focus = SeriesFocus::Episodes;
                SeriesKey::Sync
            }
            Key::Escape | Key::Backspace => SeriesKey::Back,
            _ => SeriesKey::None,
        },
        SeriesFocus::Episodes => match input.key {
            Key::Up if state.local() == 0 => {
                state.focus = if state.range_shown(series) {
                    SeriesFocus::Range
                } else {
                    SeriesFocus::Actions
                };
                SeriesKey::Sync
            }
            Key::Enter | Key::Space => SeriesKey::Episode,
            Key::Escape | Key::Backspace => SeriesKey::Back,
            _ => {
                if state.step(input, series) {
                    SeriesKey::Sync
                } else {
                    SeriesKey::None
                }
            }
        },
    }
}

