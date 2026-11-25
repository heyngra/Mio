use super::super::picker::Pick;
use super::super::{App, ListFacet, ShelfKind};
use crate::art;
use crate::calendar;
use crate::home::{Card, Cell, format_of};
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::nav::ListNav;
use crate::screen::{Action, Screen};
use crate::{Browse, CardData, FilterItem, ShelfData};
use mio_anilist::{ArtKind, Filter, Show};
use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};
use std::sync::Arc;

pub(super) const GENRES: [&str; 19] = [
    "Action",
    "Adventure",
    "Comedy",
    "Drama",
    "Ecchi",
    "Fantasy",
    "Horror",
    "Mahou Shoujo",
    "Mecha",
    "Music",
    "Mystery",
    "Psychological",
    "Romance",
    "Sci-Fi",
    "Slice of Life",
    "Sports",
    "Supernatural",
    "Thriller",
    "Hentai",
];

pub(super) const FORMATS: [&str; 6] = ["TV", "Movie", "OVA", "ONA", "Special", "TV Short"];

pub(super) const SEASONS: [&str; 4] = ["WINTER", "SPRING", "SUMMER", "FALL"];

pub(super) const SEARCH_DELAY_MS: u64 = 450;

fn contains_lower(hay: &str, needle: &str) -> bool {
    if hay.is_ascii() && needle.is_ascii() {
        let (hay, needle) = (hay.as_bytes(), needle.as_bytes());
        return needle.is_empty()
            || hay
                .windows(needle.len())
                .any(|w| w.eq_ignore_ascii_case(needle));
    }
    hay.to_lowercase().contains(needle)
}

impl App {
    pub(super) fn search_suggestions(&self) -> Vec<String> {
        let query = self.search.query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let local = self
            .search_matches()
            .take_while(|_| self.search.scope != 2)
            .map(|i| self.library_view.entries[i].title.clone());
        let remote = self
            .search
            .anilist
            .shows
            .iter()
            .take_while(|_| self.search.scope != 1)
            .map(|show| show.title().to_string());
        let mut suggestions = Vec::new();
        for title in local.chain(remote) {
            let folded = title.to_lowercase();
            if folded != query
                && folded.contains(&query)
                && !suggestions
                    .iter()
                    .any(|s: &String| s.to_lowercase() == folded)
            {
                suggestions.push(title);
                if suggestions.len() == 3 {
                    break;
                }
            }
        }
        suggestions
    }

    pub(crate) fn search_suggestion_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Search || !self.search.osk {
            return;
        }
        if let Some(title) = self.search_suggestions().into_iter().nth(index) {
            self.set_search_query(title);
        }
    }

    pub(super) fn search_entries(&self) -> Vec<usize> {
        self.search_matches().collect()
    }

    fn search_matches(&self) -> impl Iterator<Item = usize> + '_ {
        let needle = self.search.query.trim().to_lowercase();
        let facets = &self.search.facets;
        self.library_view
            .entries
            .iter()
            .enumerate()
            .filter(move |(_, e)| {
                let show = self
                    .library
                    .series
                    .get(e.series)
                    .and_then(|s| self.meta.data.series(s));
                let text = needle.is_empty()
                    || contains_lower(&e.title, &needle)
                    || show.is_some_and(|s| {
                        [&s.english, &s.romaji, &s.native]
                            .iter()
                            .any(|t| contains_lower(t, &needle))
                    });
                let format = facets.format.is_none_or(|f| match show {
                    Some(s) => s.format_label() == f,
                    None => format_of(e.episodes) == f,
                });
                let genre = facets
                    .genre
                    .as_ref()
                    .is_none_or(|g| show.is_some_and(|s| s.genres.contains(g)));
                let year = facets
                    .year
                    .is_none_or(|y| show.is_some_and(|s| s.year == Some(y)));
                let season = facets.season.as_ref().is_none_or(|(name, y)| {
                    show.is_some_and(|s| s.season == *name && s.year == Some(*y))
                });
                let status = facets
                    .status
                    .is_none_or(|st| show.is_some_and(|s| s.status == st.anilist()));
                let list = facets.list.is_none_or(|l| match (l, e.list) {
                    (ListFacet::NotOnList, list) => list.is_none(),
                    (ListFacet::Status(want), Some(have)) => want == have,
                    (ListFacet::Status(mio_accounts::ListStatus::Watching), None) => e.watching,
                    (ListFacet::Status(mio_accounts::ListStatus::Completed), None) => {
                        crate::library::LibraryState::completed_entry(e)
                    }
                    _ => false,
                });
                text && format && genre && year && season && status && list
            })
            .map(|(i, _)| i)
    }

    pub(super) fn anilist_filter(&self) -> Option<Filter> {
        let facets = &self.search.facets;
        if facets.list.is_some() && self.primary_list().is_none() {
            return None;
        }
        Some(Filter {
            search: self.search.query.trim().to_string(),
            genre: facets.genre.clone(),
            year: facets.season.as_ref().map(|(_, y)| *y).or(facets.year),
            season: facets.season.as_ref().map(|(s, _)| s.to_string()),
            format: facets
                .format
                .map(|f| mio_anilist::format::from_label(f).to_string()),
            status: facets.status.map(|s| s.anilist().to_string()),
            sort: Some("TRENDING_DESC".into()),
        })
    }

    pub(super) fn search_kinds(&self) -> Vec<ShelfKind> {
        self.search_kinds_for(self.search.scope != 2 && self.search_matches().next().is_some())
    }

    fn search_kinds_for(&self, local: bool) -> Vec<ShelfKind> {
        let mut kinds = Vec::new();
        if local {
            kinds.push(ShelfKind::Local);
        }
        if self.search.scope != 1
            && (!self.search.anilist.shows.is_empty() || self.search.anilist.more)
            && self.anilist_filter().is_some()
        {
            kinds.push(ShelfKind::AniList);
        }
        kinds
    }

    pub(super) fn shelf_len(&self, kind: ShelfKind) -> usize {
        match kind {
            ShelfKind::Local => self.search_matches().count(),
            ShelfKind::AniList => self.search.anilist.shows.len(),
        }
    }

    fn search_targets(&self, kind: ShelfKind) -> usize {
        self.shelf_len(kind) + usize::from(kind == ShelfKind::AniList && self.search.anilist.more)
    }

    pub(super) fn search_anilist_later(&mut self) {
        let wanted = if self.search.scope == 1 {
            None
        } else {
            self.anilist_filter()
        };
        if wanted == self.search.anilist.filter {
            return;
        }
        self.search.anilist.filter = wanted;
        self.search.anilist.raw.clear();
        self.search.anilist.shows.clear();
        self.search.anilist.more = false;
        self.search.anilist.failed = false;
        self.search.anilist.stale = false;
        self.search.anilist.token = 0;
        if self.search.anilist.filter.is_none() {
            return;
        }
        self.search.anilist.loading = true;
        let cached = self
            .search
            .anilist
            .filter
            .as_ref()
            .is_some_and(|filter| self.meta.data.browse_cached(filter, 1));
        let delay = if self.search.query.is_empty() || cached {
            0
        } else {
            SEARCH_DELAY_MS
        };
        self.search_timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(delay),
            || {
                super::super::with_app(move |app| app.search_anilist_page(1));
            },
        );
    }

    pub(super) fn search_anilist_page(&mut self, page: u32) {
        let Some(filter) = self.search.anilist.filter.clone() else {
            return;
        };
        let token = self.meta.data.token();
        self.search.anilist.token = token;
        self.search.anilist.loading = true;
        self.meta.data.ask(mio_anilist::Ask::Browse {
            token,
            filter,
            page,
        });
        if self.screen == Screen::Search {
            self.sync_search();
        }
    }

    pub(crate) fn search_token(&self) -> u64 {
        self.search.anilist.token
    }

    pub(crate) fn search_browsed(
        &mut self,
        page: u32,
        shows: Vec<Arc<Show>>,
        more: bool,
        stale: bool,
    ) {
        let selected_shelf = self.search_kinds().get(self.search.shelf).copied();
        let a = &mut self.search.anilist;
        a.token = 0;
        a.loading = false;
        a.failed = false;
        a.stale = stale || page > 1 && a.stale;
        a.more = more;
        a.page = page;
        if page <= 1 {
            a.raw.clear();
        }
        a.raw.extend(shows.iter().cloned());
        for show in shows {
            self.meta.data.keep(show);
        }
        self.filter_anilist_results();
        let kinds = self.search_kinds();
        if let Some(index) = selected_shelf.and_then(|kind| kinds.iter().position(|k| *k == kind)) {
            self.search.shelf = index;
            self.search.nav.resize(self.search_targets(kinds[index]));
        } else {
            self.search.shelf = 0;
            self.search.nav = ListNav::new(kinds.first().map_or(0, |k| self.search_targets(*k)));
        }
        let a = &self.search.anilist;
        if a.more && a.shows.len() < 14 && page < 6 && self.search.facets.list.is_some() {
            self.search_anilist_page(page + 1);
            return;
        }
        if self.screen == Screen::Search {
            self.sync_search();
        }
    }

    pub(crate) fn filter_anilist_results(&mut self) {
        let want = self.search.facets.list;
        let shows: Vec<Arc<Show>> = self
            .search
            .anilist
            .raw
            .iter()
            .filter(|s| self.matches_list_facet(s.id, want))
            .cloned()
            .collect();
        self.search.anilist.shows = shows;
    }

    pub(in crate::app) fn matches_list_facet(&self, id: i64, want: Option<ListFacet>) -> bool {
        match want {
            None => true,
            Some(ListFacet::NotOnList) => self.list_entry(id).is_none(),
            Some(ListFacet::Status(st)) => self.list_entry(id).is_some_and(|e| e.status == st),
        }
    }

    pub(crate) fn search_result_count(&self) -> Option<usize> {
        let kinds = self.search_kinds();
        if self.search.anilist.loading && self.search.scope != 1 && self.anilist_filter().is_some()
        {
            return None;
        }
        Some(kinds.iter().map(|k| self.shelf_len(*k)).sum())
    }

    pub(crate) fn search_failed(&mut self) {
        self.search.anilist.loading = false;
        self.search.anilist.failed = true;
        if self.screen == Screen::Search {
            self.sync_search();
        }
    }

    pub(super) fn anilist_cards(&self) -> Vec<CardData> {
        self.search
            .anilist
            .shows
            .iter()
            .map(|s| self.show_card(s, self.show_line(s)))
            .collect()
    }

    pub(crate) fn show_line(&self, s: &Show) -> String {
        let mut facts = vec![s.format_label().to_string()];
        facts.extend(s.year.map(|y| y.to_string()));
        if self.meta.data.local_series(&self.library, s.id).is_some() {
            facts.push("On this PC".into());
        }
        crate::fmt::dots(facts)
    }

    pub(crate) fn show_card(&self, s: &Show, meta: String) -> CardData {
        let title = s.title().to_string();
        let (c1, c2) = art::colors(&title);
        let badge = self.list_badge(Some(s.id));
        CardData {
            title: title.as_str().into(),
            meta: meta.into(),
            sub: SharedString::new(),
            on_art: SharedString::new(),
            count: 0,
            progress: -1.0,
            folder: false,
            art: self.meta.data.image(&s.cover, ArtKind::Cover),
            c1: art::color(c1),
            c2: art::color(c2),
            initials: art::initials(&title).into(),
            list_status: badge.0,
            list_progress: badge.1,
        }
    }

    pub(crate) fn sync_search(&mut self) {
        self.search_anilist_later();
        if self.modals.status_facet.is_some() {
            self.sync_status_facet();
        }
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        let entries = self.search_entries();
        let kinds = self.search_kinds_for(self.search.scope != 2 && !entries.is_empty());
        b.set_search_text(self.search.query.clone().into());
        crate::models::sync(
            b.get_search_suggestions(),
            if self.search.osk {
                self.search_suggestions()
                    .into_iter()
                    .map(Into::into)
                    .collect()
            } else {
                Vec::new()
            },
            |model| b.set_search_suggestions(model),
        );
        b.set_search_caret(self.search.typing);
        let scope = |label: &str, glyph: &str, i: usize, disabled: bool| FilterItem {
            label: label.into(),
            icon: if glyph.is_empty() {
                Image::default()
            } else {
                icon(glyph)
            },
            count: SharedString::new(),
            on: self.search.scope == i,
            disabled,
            dot: 0,
        };
        crate::models::sync(
            b.get_search_scope(),
            vec![
                scope("All", "", 0, false),
                scope("This PC", "hard-drive", 1, false),
                scope("AniList", "globe", 2, false),
            ],
            |m| b.set_search_scope(m),
        );
        b.set_search_scope_index(self.search.scope as i32);
        crate::models::sync(b.get_search_chips(), self.search_chips(), |m| {
            b.set_search_chips(m)
        });
        b.set_search_filters(self.search.filters);
        let browsing = self.search.query.trim().is_empty() && self.search.facets.is_empty();
        let shelves: Vec<ShelfData> = kinds
            .iter()
            .map(|kind| match kind {
                ShelfKind::Local => {
                    let cards: Vec<Card> = entries
                        .iter()
                        .map(|&i| self.library_view.entries[i].card.clone())
                        .collect();
                    let cells: Vec<Cell> = entries
                        .iter()
                        .map(|&i| Cell::Series(self.library_view.entries[i].series))
                        .collect();
                    ShelfData {
                        title: "On this PC".into(),
                        tag: SharedString::new(),
                        tag_icon: Default::default(),
                        tag_accent: false,
                        more: SharedString::new(),
                        wide: false,
                        cards: self.cards_model(&cards, &cells, false),
                    }
                }
                ShelfKind::AniList => ShelfData {
                    title: if browsing {
                        "Trending on AniList".into()
                    } else {
                        "AniList".into()
                    },
                    tag: SharedString::new(),
                    tag_icon: Default::default(),
                    tag_accent: false,
                    more: if self.search.anilist.more {
                        "More results".into()
                    } else {
                        SharedString::new()
                    },
                    wide: false,
                    cards: ModelRc::new(VecModel::from(self.anilist_cards())),
                },
            })
            .collect();
        let anilist_shown = self.search.scope != 1 && self.anilist_filter().is_some();
        let note = if !anilist_shown {
            ""
        } else if self.search.anilist.loading && self.search.anilist.shows.is_empty() {
            "Searching AniList..."
        } else if self.search.anilist.failed && self.search.anilist.shows.is_empty() {
            "Couldn't reach AniList"
        } else if self.search.anilist.stale && !self.search.anilist.shows.is_empty() {
            "Showing saved AniList results."
        } else if self.search.anilist.shows.is_empty() && !browsing && !self.search.anilist.loading
        {
            "Nothing on AniList matches that."
        } else {
            ""
        };
        b.set_search_note(note.into());
        crate::models::sync_shelves(b.get_search_shelves(), shelves, |m| b.set_search_shelves(m));
        let shelf = self.search.shelf.min(kinds.len().saturating_sub(1));
        let on_shelves = !self.search.typing && self.search.bar.is_none() && !kinds.is_empty();
        b.set_search_shelf(if on_shelves { shelf as i32 } else { -1 });
        b.set_search_bar(self.search.bar.map_or(-1, |s| s as i32));
        b.set_search_selected(self.search.nav.index() as i32);
    }

    pub(super) fn search_chips(&self) -> Vec<FilterItem> {
        let facets = &self.search.facets;
        let chip = |label: String, on: bool| FilterItem {
            label: label.into(),
            icon: if on { icon("x") } else { Image::default() },
            count: SharedString::new(),
            on,
            disabled: false,
            dot: 0,
        };
        vec![
            chip(
                facets.genre.clone().unwrap_or_else(|| "Genre".into()),
                facets.genre.is_some(),
            ),
            chip(
                facets.year.map_or_else(|| "Year".into(), |y| y.to_string()),
                facets.year.is_some(),
            ),
            chip(
                facets.season.as_ref().map_or_else(
                    || "Season".into(),
                    |(s, y)| calendar::season_label(s, i64::from(*y)),
                ),
                facets.season.is_some(),
            ),
            chip(
                facets.format.unwrap_or("Format").to_string(),
                facets.format.is_some(),
            ),
            chip(
                match (facets.status, facets.list) {
                    (None, None) => "Status".to_string(),
                    (Some(s), None) => s.label().to_string(),
                    (None, Some(l)) => l.label().to_string(),
                    (Some(s), Some(l)) => format!("{}, {}", s.label(), l.label()),
                },
                facets.status.is_some() || facets.list.is_some(),
            ),
        ]
    }

    pub(crate) fn refresh_search(&mut self) {
        self.filter_anilist_results();
        let len = self
            .search_kinds()
            .first()
            .map_or(0, |k| self.search_targets(*k));
        self.search.nav = ListNav::new(len);
        self.search.shelf = 0;
    }

    pub(crate) fn search_scope_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Search || index > 2 {
            return;
        }
        self.search.scope = index;
        self.refresh_search();
        self.show_screen();
    }

    pub(crate) fn search_chip_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        let facets = &mut self.search.facets;
        let cleared = match index {
            0 => facets.genre.take().is_some(),
            1 => facets.year.take().is_some(),
            2 => facets.season.take().is_some(),
            3 => facets.format.take().is_some(),
            4 => facets.status.take().is_some() | facets.list.take().is_some(),
            _ => return,
        };
        if cleared {
            self.refresh_search();
            self.show_screen();
            return;
        }
        if index == 4 {
            self.open_status_facet();
            return;
        }
        let now = mio_util::time::unix_now();
        let today = calendar::day_of(now, calendar::local_offset());
        let (this_year, _, _) = calendar::civil(today);
        let (season, year) = calendar::season_of(today);
        let (title, items): (&str, Vec<String>) = match index {
            0 => ("Genre", GENRES.iter().map(|g| g.to_string()).collect()),
            1 => (
                "Year",
                (1970..=this_year + 1)
                    .rev()
                    .map(|y| y.to_string())
                    .collect(),
            ),
            2 => (
                "Season",
                (-4..=24)
                    .map(|back| {
                        let (s, y) = calendar::shift_season(season, year, 1 - back);
                        calendar::season_label(s, y)
                    })
                    .collect(),
            ),
            _ => ("Format", FORMATS.iter().map(|f| f.to_string()).collect()),
        };
        let start = if index == 2 { 1 } else { 0 };
        self.open_picker(Pick::Search(index), title, items, start);
    }

    pub(crate) fn search_facet_picked(&mut self, chip: usize, value: &str) {
        let facets = &mut self.search.facets;
        match chip {
            0 => facets.genre = Some(value.to_string()),
            1 => {
                facets.year = value.parse().ok();
                if let (Some(wanted), Some((_, have))) = (facets.year, facets.season)
                    && wanted != have
                {
                    facets.season = None;
                }
            }
            2 => {
                facets.season = value.split_once(' ').and_then(|(name, year)| {
                    Some((
                        SEASONS
                            .iter()
                            .find(|s| s.eq_ignore_ascii_case(name))?
                            .to_owned(),
                        year.parse().ok()?,
                    ))
                });
                if let (Some(have), Some((_, wanted))) = (facets.year, facets.season)
                    && wanted != have
                {
                    facets.year = None;
                }
            }
            3 => facets.format = FORMATS.iter().copied().find(|f| *f == value),
            _ => {}
        }
        self.refresh_search();
        self.show_screen();
    }

    pub(crate) fn search_clear(&mut self) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        self.search.query.clear();
        self.refresh_search();
        self.show_screen();
    }

    pub(crate) fn search_focus(&mut self) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        self.search.typing = true;
        self.search.osk = true;
        self.choices.osk_kept = true;
        self.show_screen();
    }

    pub(crate) fn search_filters_toggled(&mut self) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        self.search.filters = !self.search.filters;
        self.show_screen();
    }

    pub(crate) fn search_result(&mut self, shelf: usize, index: usize) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        let Some(kind) = self.search_kinds().get(shelf).copied() else {
            return;
        };
        self.search.shelf = shelf;
        self.search.nav = ListNav::new(self.search_targets(kind));
        self.search.nav.select(index);
        match kind {
            ShelfKind::Local => {
                let entry = self.search_matches().nth(index);
                if let Some(series) = entry.map(|e| self.library_view.entries[e].series) {
                    self.view.series_back = Screen::Search;
                    self.after_action(Some(Action::OpenSeries(series)));
                }
            }
            ShelfKind::AniList => {
                if let Some(id) = self.search.anilist.shows.get(index).map(|s| s.id) {
                    self.open_show(id);
                } else if index == self.search.anilist.shows.len() {
                    self.search_more(shelf);
                }
            }
        }
    }

    pub(crate) fn search_more(&mut self, shelf: usize) {
        if !self.search.anilist.more || self.search_kinds().get(shelf) != Some(&ShelfKind::AniList)
        {
            return;
        }
        let query = self.search.query.trim().to_string();
        let title = if query.is_empty() {
            "Trending on AniList".to_string()
        } else {
            format!("\u{201c}{query}\u{201d}")
        };
        let subtitle = if query.is_empty() {
            "With the search filters"
        } else {
            "Results on AniList"
        };
        let Some(filter) = self.anilist_filter() else {
            return;
        };
        self.search.typing = false;
        self.search.osk = false;
        let already_checked = if self.search.anilist.shows.is_empty() {
            self.search.anilist.page
        } else {
            0
        };
        self.open_shows_filtered(
            &title,
            subtitle,
            filter,
            self.search.facets.list,
            already_checked,
        );
    }

    pub(crate) fn input_search_screen(&mut self, input: Input) -> Option<Action> {
        let mut query = self.search.query.clone();
        match input.key {
            Key::Char(c) => {
                query.push(c);
                self.set_search_query(query);
                return None;
            }
            Key::Space if self.search.typing => {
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
            Key::Enter if self.search.typing => {
                self.search.typing = false;
                self.search.osk = false;
                self.show_screen();
                return None;
            }
            Key::Enter | Key::Space if self.search.bar.is_none() => {
                let (shelf, index) = (self.search.shelf, self.search.nav.index());
                self.search_result(shelf, index);
                return None;
            }
            _ => {}
        }
        let kinds = self.search_kinds();
        if self.search.typing {
            if input.key != Key::Down {
                return None;
            }
            self.search.typing = false;
            self.search.osk = false;
            self.search.bar = Some(self.search.scope);
            self.show_screen();
            return None;
        }
        if let Some(stop) = self.search.bar {
            self.input_search_bar(stop, input, !kinds.is_empty());
            return None;
        }
        if kinds.is_empty() {
            return None;
        }
        let shelf = self.search.shelf.min(kinds.len() - 1);
        match input.key {
            Key::Up if shelf == 0 => self.search.bar = Some(self.search.scope),
            Key::Up | Key::Down => {
                let next = if input.key == Key::Up {
                    shelf - 1
                } else {
                    (shelf + 1).min(kinds.len() - 1)
                };
                if next != shelf {
                    let at = self.search.nav.index();
                    self.search.shelf = next;
                    self.search.nav = ListNav::new(self.search_targets(kinds[next]));
                    self.search.nav.select(at);
                }
            }
            Key::Left => {
                let at = self.search.nav.index();
                self.search.nav.select(at.saturating_sub(1));
            }
            Key::Right => {
                let at = self.search.nav.index();
                self.search.nav.select(at + 1);
            }
            _ => return None,
        }
        self.show_screen();
        None
    }

    pub(super) fn input_search_bar(&mut self, stop: usize, input: Input, results: bool) {
        let last = if self.search.filters {
            4 + self.search_chips().len() - 1
        } else {
            2
        };
        match input.key {
            Key::Left => self.search.bar = Some(if stop == 4 { 2 } else { stop.saturating_sub(1) }),
            Key::Right => {
                self.search.bar = Some(if stop == 2 {
                    4.min(last)
                } else {
                    (stop + 1).min(last)
                })
            }
            Key::Up => {
                self.search.bar = None;
                self.search.typing = true;
            }
            Key::Down if results => {
                self.search.bar = None;
                let kinds = self.search_kinds();
                self.search.shelf = 0;
                self.search.nav = ListNav::new(self.search_targets(kinds[0]));
            }
            Key::Enter | Key::Space if stop < 4 => self.search_scope_picked(stop),
            Key::Enter | Key::Space => self.search_chip_picked(stop - 4),
            _ => return,
        }
        self.show_screen();
    }

    pub(super) fn set_search_query(&mut self, query: String) {
        self.search.query = query;
        self.refresh_search();
        self.search.typing = true;
        self.show_screen();
    }
}
