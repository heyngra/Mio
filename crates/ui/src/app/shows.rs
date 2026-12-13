use std::sync::Arc;

use mio_anilist::{Ask, Filter, Show};
use slint::ComponentHandle;

use super::{App, ListFacet};
use crate::Browse;
use crate::grid::grid_step;
use crate::input::{Input, Key};
use crate::screen::{Action, Screen};

const POSTER_STEP: f32 = 198.0;

pub(super) struct ShowsState {
    pub title: String,
    pub subtitle: String,
    filter: Filter,
    list_facet: Option<ListFacet>,
    pub list: Vec<Arc<Show>>,
    page: u32,
    more: bool,
    pub token: u64,
    failed: Option<bool>,
    stale: bool,
    remote: bool,
    selected: Option<usize>,
    button_focused: bool,
    pub back: Screen,
}

impl App {
    pub(super) fn clear_show_metadata(&mut self) {
        if let Some(state) = &mut self.shows {
            state.token = 0;
            state.list.clear();
            state.failed = None;
            state.stale = false;
            state.selected = None;
            state.more = state.remote;
            state.button_focused = state.remote;
            if state.remote {
                state.page = 0;
            }
        }
    }

    pub(super) fn open_shows(&mut self, title: &str, subtitle: &str, filter: Filter) {
        self.open_shows_filtered(title, subtitle, filter, None, 0);
    }

    pub(super) fn open_shows_filtered(
        &mut self,
        title: &str,
        subtitle: &str,
        filter: Filter,
        list_facet: Option<ListFacet>,
        already_checked: u32,
    ) {
        let back = if self.screen == Screen::Shows {
            self.shows.as_ref().map_or(Screen::Home, |s| s.back)
        } else {
            self.screen
        };
        if let Some(ui) = self.ui() {
            ui.global::<Browse>().set_shows_y(0.0);
        }
        self.shows = Some(ShowsState {
            title: title.to_string(),
            subtitle: subtitle.to_string(),
            filter,
            list_facet,
            list: Vec::new(),
            page: already_checked,
            more: true,
            token: 0,
            failed: None,
            stale: false,
            remote: true,
            selected: Some(0),
            button_focused: false,
            back,
        });
        self.shows_ask(already_checked.saturating_add(1));
        self.screen = Screen::Shows;
        self.show_screen();
    }

    pub(super) fn open_shows_list(&mut self, title: &str, list: Vec<Arc<Show>>) {
        let back = if self.screen == Screen::Shows {
            self.shows.as_ref().map_or(Screen::Home, |s| s.back)
        } else {
            self.screen
        };
        if let Some(ui) = self.ui() {
            ui.global::<Browse>().set_shows_y(0.0);
        }
        self.shows = Some(ShowsState {
            title: title.to_string(),
            subtitle: crate::fmt::count(list.len(), "show"),
            filter: Filter::default(),
            list_facet: None,
            list,
            page: 1,
            more: false,
            token: 0,
            failed: None,
            stale: false,
            remote: false,
            selected: Some(0),
            button_focused: false,
            back,
        });
        self.screen = Screen::Shows;
        self.show_screen();
    }

    fn shows_ask(&mut self, page: u32) {
        let token = self.meta.data.token();
        let Some(state) = &mut self.shows else { return };
        state.token = token;
        state.failed = None;
        let filter = state.filter.clone();
        self.meta.data.ask(Ask::Browse {
            token,
            filter,
            page,
        });
    }

    pub(super) fn shows_token(&self) -> u64 {
        self.shows.as_ref().map_or(0, |s| s.token)
    }

    pub(super) fn shows_browsed(
        &mut self,
        page: u32,
        shows: Vec<Arc<Show>>,
        more: bool,
        stale: bool,
    ) {
        let list_facet = self.shows.as_ref().and_then(|state| state.list_facet);
        let shows: Vec<_> = shows
            .into_iter()
            .filter_map(|show| {
                self.meta.data.keep(show.clone());
                self.matches_list_facet(show.id, list_facet).then_some(show)
            })
            .collect();
        let Some(state) = &mut self.shows else { return };
        state.token = 0;
        if page == 1 {
            state.list.clear();
        }
        for show in shows {
            if !state.list.iter().any(|s| s.id == show.id) {
                state.list.push(show);
            }
        }
        state.page = page;
        state.more = more;
        state.stale = stale || page > 1 && state.stale;
        if !state.list.is_empty() && state.button_focused {
            state.button_focused = false;
            state.selected = Some(0);
        } else if state.list.is_empty() && state.selected.is_some() {
            state.selected = None;
            state.button_focused = more;
        } else if !more {
            state.button_focused = false;
        }
        if self.screen == Screen::Shows {
            self.sync_shows();
        }
    }

    pub(super) fn shows_failed(&mut self, offline: bool) {
        let Some(state) = &mut self.shows else { return };
        state.token = 0;
        state.failed = Some(offline);
        if state.list.is_empty() {
            state.selected = None;
            state.button_focused = true;
        }
        if self.screen == Screen::Shows {
            self.sync_shows();
        }
    }

    pub(super) fn shows_seen(&mut self, seen: usize) {
        if self.screen != Screen::Shows {
            return;
        }
        let cols = self.page_cols(POSTER_STEP);
        let Some(state) = &self.shows else { return };
        if state.more
            && state.failed.is_none()
            && state.token == 0
            && !state.list.is_empty()
            && seen + cols * 2 >= state.list.len()
        {
            let page = state.page + 1;
            self.shows_ask(page);
        }
    }

    pub(super) fn shows_next(&mut self) {
        if self.ignore_input || self.screen != Screen::Shows {
            return;
        }
        if let Some(state) = &self.shows
            && state.token == 0
            && (state.more || state.failed.is_some())
        {
            self.shows_ask(state.page + 1);
            self.sync_shows();
        }
    }

    pub(super) fn shows_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Shows {
            return;
        }
        let Some(state) = &mut self.shows else { return };
        let Some(id) = state.list.get(index).map(|s| s.id) else {
            return;
        };
        state.selected = Some(index);
        self.open_show(id);
    }

    pub(super) fn shows_back(&mut self) {
        if self.ignore_input || self.screen != Screen::Shows {
            return;
        }
        self.handle(Action::Back);
    }

    pub(super) fn leave_shows(&mut self) {
        self.screen = self.shows.take().map_or(Screen::Home, |s| s.back);
        if self.screen == Screen::Home {
            self.rebuild_home();
        }
        self.show_screen();
    }

    pub(super) fn sync_shows(&self) {
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        let Some(state) = &self.shows else { return };
        let cards: Vec<_> = state
            .list
            .iter()
            .map(|s| self.show_card(s, self.show_line(s)))
            .collect();
        let note = if state.failed == Some(true) {
            "You're offline. Reconnect and retry."
        } else if state.failed.is_some() {
            "Couldn't load results from AniList."
        } else if state.token != 0 {
            "Loading..."
        } else if state.list.is_empty() && state.more {
            "No matches on this page."
        } else if state.list.is_empty() {
            "Nothing on AniList fits that."
        } else if state.stale {
            "Showing saved AniList results."
        } else {
            ""
        };
        b.set_shows_title(state.title.as_str().into());
        b.set_shows_subtitle(state.subtitle.as_str().into());
        b.set_shows_selected(
            state
                .selected
                .map_or(-1, |i| i.min(cards.len().saturating_sub(1)) as i32),
        );
        b.set_shows_back_focused(state.selected.is_none() && !state.button_focused);
        b.set_shows_next_focused(state.button_focused);
        b.set_shows_next_label(
            (if state.token != 0 {
                ""
            } else if state.failed.is_some() {
                "Retry"
            } else if state.more {
                "Load more"
            } else {
                ""
            })
            .into(),
        );
        b.set_shows_note(note.into());
        crate::models::sync(b.get_shows_cards(), cards, |m| b.set_shows_cards(m));
    }

    pub(super) fn input_shows(&mut self, input: Input) -> Option<Action> {
        if input.is_back() {
            return Some(Action::Back);
        }
        let cols = self.page_cols(POSTER_STEP);
        let state = self.shows.as_mut()?;
        let len = state.list.len();
        let button = state.token == 0 && (state.more || state.failed.is_some());
        if state.button_focused {
            match input.key {
                Key::Left | Key::Up => state.button_focused = false,
                Key::Down if len > 0 => {
                    state.button_focused = false;
                    state.selected = Some(0);
                }
                Key::Enter | Key::Space => {
                    self.shows_next();
                    return None;
                }
                _ => return None,
            }
            self.sync_shows();
            return None;
        }
        match (state.selected, input.key) {
            (None, Key::Enter | Key::Space) => return Some(Action::Back),
            (None, Key::Right) if button => state.button_focused = true,
            (None, Key::Down) if len > 0 => state.selected = Some(0),
            (None, _) => return None,
            (Some(i), Key::Enter | Key::Space) => {
                self.shows_picked(i);
                return None;
            }
            (Some(i), Key::Up) if i < cols => {
                state.selected = None;
                state.button_focused = button;
            }
            (Some(i), key) => {
                let next = grid_step(i.min(len.saturating_sub(1)), len, cols, key)?;
                state.selected = Some(next);
                self.shows_seen(next + 1);
            }
        }
        self.sync_shows();
        None
    }
}

pub(super) fn home_lists(
    now: i64,
    offset: impl crate::calendar::Offset,
) -> Vec<(&'static str, String, Filter)> {
    use crate::calendar::{day_of, season_label, season_of, shift_season};
    let (season, year) = season_of(day_of(now, offset));
    let (next, next_year) = shift_season(season, year, 1);
    let sorted = |sort: &str| Filter {
        sort: Some(sort.into()),
        ..Filter::default()
    };
    let in_season = |season: &str, year: i64| Filter {
        season: Some(season.into()),
        year: Some(year as u32),
        sort: Some("POPULARITY_DESC".into()),
        ..Filter::default()
    };
    let genre = |genre: &str| Filter {
        genre: Some(genre.into()),
        sort: Some("TRENDING_DESC".into()),
        ..Filter::default()
    };
    vec![
        (
            "Trending now",
            "Trending on AniList".into(),
            sorted("TRENDING_DESC"),
        ),
        (
            "Popular this season",
            season_label(season, year),
            in_season(season, year),
        ),
        (
            "Coming next season",
            season_label(next, next_year),
            in_season(next, next_year),
        ),
        (
            "All-time popular",
            "The most members on AniList".into(),
            sorted("POPULARITY_DESC"),
        ),
        (
            "Top rated",
            "The best scores on AniList".into(),
            sorted("SCORE_DESC"),
        ),
        ("Romance", "Trending romance".into(), genre("Romance")),
        ("Action", "Trending action".into(), genre("Action")),
        ("Comedy", "Trending comedy".into(), genre("Comedy")),
        ("Fantasy", "Trending fantasy".into(), genre("Fantasy")),
    ]
}

impl App {
    pub(super) fn ask_home_lists(&mut self) {
        let failed_lately = self
            .meta
            .lists_failed
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(60));
        if self.meta.lists_token != 0
            || failed_lately
            || self
                .meta
                .lists_at
                .is_some_and(|at| at.elapsed() < HOME_REFRESH)
        {
            return;
        }
        let token = self.meta.data.token();
        self.meta.lists_token = token;
        let filters = home_lists(mio_util::time::unix_now(), crate::calendar::local_offset())
            .into_iter()
            .map(|(_, _, f)| f)
            .collect();
        self.meta.data.ask(Ask::Shelves {
            token,
            key: "home".into(),
            filters,
        });
    }

    pub(super) fn home_lists_loaded(&mut self, lists: Vec<Vec<Arc<Show>>>, fresh: bool) {
        if fresh {
            self.meta.lists_token = 0;
            self.meta.lists_at = Some(std::time::Instant::now());
        }
        for show in lists.iter().flatten() {
            self.meta.data.keep(show.clone());
        }
        self.meta.lists = lists;
        if self.screen == Screen::Home {
            self.rebuild_home();
            self.sync_home();
        }
    }

    pub(super) fn home_lists_failed(&mut self) {
        self.meta.lists_token = 0;
        self.meta.lists_failed = Some(std::time::Instant::now());
    }

    pub(super) fn airing_heroes(&self) -> Vec<crate::home::Hero> {
        let mut heroes: Vec<crate::home::Hero> = Vec::new();
        let lists = [1, 0]
            .into_iter()
            .filter_map(|list| self.meta.lists.get(list))
            .flatten();
        for show in lists.filter(|s| s.status == "RELEASING") {
            if heroes.len() == crate::home::HERO_SLIDES {
                break;
            }
            if heroes.iter().any(|h| h.show == Some(show.id)) {
                continue;
            }
            let watched = self.list_entry(show.id).map_or(0, |e| e.progress);
            let episode = show
                .known_episodes()
                .map_or(watched + 1, |aired| (watched + 1).min(aired))
                .max(1);
            heroes.push(crate::home::Hero {
                title: show.title().to_string(),
                score: String::new(),
                facts: Vec::new(),
                genres: Vec::new(),
                desc: String::new(),
                play: if episode > 1 {
                    format!("Episode {episode}")
                } else {
                    "Play".into()
                },
                series: None,
                path: std::path::PathBuf::new(),
                record: None,
                show: Some(show.id),
                episode,
            });
        }
        heroes
    }

    pub(super) fn anilist_shelves(&self) -> Vec<crate::home::Shelf> {
        let lists = home_lists(mio_util::time::unix_now(), crate::calendar::local_offset());
        let rows = crate::home::shelf_rows(lists.iter().map(|(_, _, f)| f).zip(&self.meta.lists));
        lists
            .iter()
            .zip(rows)
            .filter(|(_, shows)| !shows.is_empty())
            .map(|((title, _, _), shows)| {
                shows_shelf(self, title, shows.into_iter(), crate::home::More::List)
            })
            .collect()
    }

    pub(super) fn sequels_shelf(&mut self) -> Option<crate::home::Shelf> {
        let mut sequels: Vec<Show> = Vec::new();
        for series in &self.library.series {
            let Some(show) = self.meta.data.series(series) else {
                continue;
            };
            for related in show.related.iter().filter(|r| r.relation == "SEQUEL") {
                let s = &related.show;
                let out = matches!(s.status.as_str(), "FINISHED" | "RELEASING");
                let anime = !matches!(s.format.as_str(), "MANGA" | "NOVEL" | "ONE_SHOT" | "");
                if out && anime && sequels.iter().all(|q| q.id != s.id) {
                    sequels.push(s.clone());
                }
            }
        }
        sequels.retain(|s| self.meta.data.local_series(&self.library, s.id).is_none());
        if sequels.is_empty() {
            return None;
        }
        for s in &sequels {
            self.meta.data.keep(Arc::new(s.clone()));
        }
        Some(shows_shelf(
            self,
            "Sequels you missed",
            sequels.iter(),
            crate::home::More::None,
        ))
    }

    pub(super) fn open_home_list(&mut self, title: &str) -> bool {
        let lists = home_lists(mio_util::time::unix_now(), crate::calendar::local_offset());
        let Some((title, subtitle, filter)) = lists.into_iter().find(|(t, _, _)| *t == title)
        else {
            return false;
        };
        self.open_shows(title, &subtitle, filter);
        true
    }
}

const HOME_REFRESH: std::time::Duration = std::time::Duration::from_secs(3 * 3600);

fn shows_shelf<'a>(
    app: &App,
    title: &str,
    shows: impl Iterator<Item = &'a Show>,
    more: crate::home::More,
) -> crate::home::Shelf {
    let shows: Vec<&Show> = shows.collect();
    crate::home::Shelf {
        kind: crate::home::ShelfKind::Other,
        title: title.to_string(),
        wide: false,
        tag: "",
        tag_icon: "",
        tag_accent: false,
        more,
        cells: shows
            .iter()
            .map(|s| crate::home::Cell::Show(s.id))
            .collect(),
        cards: shows
            .iter()
            .map(|s| crate::home::Card {
                title: s.title().to_string(),
                meta: app.show_line(s),
                art: s.title().to_string(),
                ..crate::home::Card::default()
            })
            .collect(),
    }
}
