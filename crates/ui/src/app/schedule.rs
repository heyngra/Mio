use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};

use mio_anilist::{Airing, ArtKind, Ask, Filter, Show};

use super::App;
use super::preview::grid_step;
use crate::art;
use crate::calendar::{
    self, day_label, day_of, monday_of, season_label, season_of, shift_season, start_of,
};
use crate::input::{Input, Key};
use crate::screen::Action;
use crate::{Browse, CardData, ScheduleDay, ScheduleShow};

const DAY: i64 = 86_400;
type Season = (&'static str, i64);
const POSTER_STEP: f32 = 198.0;
const BAR: usize = 6;
const HIDE_AIRED: usize = 2;
pub(super) const SORTS: [(&str, &str); 5] = [
    ("Popularity", "POPULARITY_DESC"),
    ("Score", "SCORE_DESC"),
    ("Trending", "TRENDING_DESC"),
    ("Favourites", "FAVOURITES_DESC"),
    ("Title", "TITLE_ROMAJI"),
];
const RETRY: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct ScheduleState {
    pub mode: usize,
    pub week: i64,
    pub season: i64,
    pub my_list: bool,
    pub hide_aired: bool,
    pub sort: usize,
    pub day: Option<usize>,
    pub show: usize,
    pub poster: usize,
    pub bar: Option<usize>,
    week_token: u64,
    airings: Option<(i64, Vec<Airing>)>,
    stale: bool,
    week_failed: Option<(i64, Instant)>,
    season_token: u64,
    shows: Option<(Season, Vec<Arc<Show>>, bool)>,
    season_page: u32,
    season_failed: Option<(Season, Instant)>,
}

fn failed_lately<T: PartialEq>(failed: &Option<(T, Instant)>, what: &T) -> bool {
    failed
        .as_ref()
        .is_some_and(|(f, at)| f == what && at.elapsed() < RETRY)
}

impl ScheduleState {
    pub(super) fn season_token(&self) -> u64 {
        self.season_token
    }

    pub(super) fn take_asks(&mut self) -> [u64; 2] {
        [
            std::mem::take(&mut self.week_token),
            std::mem::take(&mut self.season_token),
        ]
    }
}

fn week_start(week: i64, now: i64, offset: i64) -> (i64, i64) {
    let monday = monday_of(day_of(now, offset)) + 7 * week;
    (monday, start_of(monday, offset))
}

fn current_season(season: i64, now: i64, offset: i64) -> (&'static str, i64) {
    let (name, year) = season_of(day_of(now, offset));
    shift_season(name, year, season)
}

impl App {
    fn schedule_load(&mut self) {
        let now = mio_anilist::now();
        let offset = calendar::local_offset();
        let state = &mut self.schedule;
        if state.mode == 0 {
            let (_, from) = week_start(state.week, now, offset);
            if state.airings.as_ref().is_none_or(|(at, _)| *at != from)
                && state.week_token == 0
                && !failed_lately(&state.week_failed, &from)
            {
                state.week_token = self.meta.token();
                self.meta.ask(Ask::Schedule {
                    token: state.week_token,
                    from,
                    to: from + 7 * DAY,
                });
            }
        } else {
            let season = current_season(state.season, now, offset);
            if state.shows.as_ref().is_none_or(|(s, _, _)| *s != season)
                && state.season_token == 0
                && !failed_lately(&state.season_failed, &season)
            {
                state.season_page = 1;
                self.ask_season(season, 1);
            }
        }
    }

    pub(super) fn schedule_season_seen(&mut self, seen: usize) {
        if self.screen == crate::screen::Screen::Schedule {
            self.season_near(seen);
        }
    }

    fn season_near(&mut self, seen: usize) {
        let state = &self.schedule;
        if state.mode != 1 || state.my_list || state.season_token != 0 {
            return;
        }
        let Some((season, list, true)) = &state.shows else {
            return;
        };
        let (season, len) = (*season, list.len());
        if seen + self.page_cols(POSTER_STEP) * 2 >= len {
            let page = self.schedule.season_page + 1;
            self.ask_season(season, page);
        }
    }

    fn ask_season(&mut self, (season, year): (&'static str, i64), page: u32) {
        let token = self.meta.token();
        self.schedule.season_token = token;
        self.meta.ask(Ask::Browse {
            token,
            filter: Filter {
                season: Some(season.to_string()),
                year: Some(year as u32),
                sort: Some(SORTS[self.schedule.sort].1.into()),
                ..Filter::default()
            },
            page,
        });
    }

    pub(super) fn schedule_loaded(
        &mut self,
        token: u64,
        airings: Vec<Airing>,
        done: bool,
        stale: bool,
    ) {
        if token != self.schedule.week_token {
            return;
        }
        if done {
            self.schedule.week_token = 0;
        }
        let now = mio_anilist::now();
        let offset = calendar::local_offset();
        let (_, from) = week_start(self.schedule.week, now, offset);
        for airing in &airings {
            self.meta.keep(Arc::new(airing.show.clone()));
        }
        self.schedule.airings = Some((from, airings));
        self.schedule.stale = stale;
        if self.schedule.day.is_none() {
            self.schedule.day = Some(calendar::weekday(day_of(now, offset)));
        }
        self.redraw_schedule();
    }

    pub(super) fn schedule_season_loaded(&mut self, page: u32, shows: Vec<Arc<Show>>, more: bool) {
        self.schedule.season_token = 0;
        let now = mio_anilist::now();
        let season = current_season(self.schedule.season, now, calendar::local_offset());
        for show in &shows {
            self.meta.keep(show.clone());
        }
        match &mut self.schedule.shows {
            Some((s, list, has_more)) if *s == season && page > 1 => {
                list.extend(shows);
                *has_more = more;
            }
            _ => self.schedule.shows = Some((season, shows, more)),
        }
        self.schedule.season_page = page;
        self.redraw_schedule();
    }

    pub(super) fn schedule_failed(&mut self, token: u64) {
        let now = mio_anilist::now();
        let offset = calendar::local_offset();
        if token == self.schedule.week_token {
            self.schedule.week_token = 0;
            self.schedule.week_failed = Some((
                week_start(self.schedule.week, now, offset).1,
                Instant::now(),
            ));
        } else if token == self.schedule.season_token {
            self.schedule.season_token = 0;
            self.schedule.season_failed = Some((
                current_season(self.schedule.season, now, offset),
                Instant::now(),
            ));
        } else {
            return;
        }
        self.redraw_schedule();
    }

    fn redraw_schedule(&mut self) {
        if self.screen == crate::screen::Screen::Schedule {
            self.sync_schedule();
        }
    }

    fn schedule_days(&self, now: i64, offset: i64) -> Vec<Vec<&Airing>> {
        let mut days: Vec<Vec<&Airing>> = vec![Vec::new(); 7];
        let Some((from, airings)) = &self.schedule.airings else {
            return days;
        };
        let monday = day_of(*from, offset);
        for airing in airings {
            let day = day_of(airing.at, offset) - monday;
            if !(0..7).contains(&day) {
                continue;
            }
            if self.schedule.hide_aired && airing.at <= now {
                continue;
            }
            if self.schedule.my_list && !self.schedule_mine(airing.show.id) {
                continue;
            }
            days[day as usize].push(airing);
        }
        days
    }

    fn season_shows(&self) -> Vec<&Show> {
        if self.schedule.my_list {
            let (season, year) = current_season(
                self.schedule.season,
                mio_anilist::now(),
                calendar::local_offset(),
            );
            let mine: Vec<&Show> = match self.primary_list() {
                Some(list) => list
                    .entries
                    .iter()
                    .filter(|e| {
                        matches!(
                            e.status,
                            mio_accounts::ListStatus::Watching
                                | mio_accounts::ListStatus::Rewatching
                        )
                    })
                    .filter_map(|e| self.meta.by_id(e.media))
                    .collect(),
                None => self
                    .library
                    .series
                    .iter()
                    .filter_map(|s| self.meta.series(s))
                    .collect(),
            };
            let mut shows: Vec<&Show> = mine
                .into_iter()
                .filter(|s| s.season == season && s.year == Some(year as u32))
                .collect();
            let mut seen = std::collections::HashSet::new();
            shows.retain(|s| seen.insert(s.id));
            let key = |s: &Show| match self.schedule.sort {
                1 => s.score,
                3 => s.favourites,
                _ => s.popularity,
            };
            if self.schedule.sort == 4 {
                shows.sort_by_key(|s| s.title().to_lowercase());
            } else {
                shows.sort_by_key(|s| std::cmp::Reverse(key(s)));
            }
            return shows;
        }
        self.schedule
            .shows
            .as_ref()
            .map_or_else(Vec::new, |(_, list, _)| list.iter().map(|s| &**s).collect())
    }

    pub(super) fn sync_schedule(&mut self) {
        self.schedule_load();
        let Some(ui) = self.ui() else { return };
        let now = mio_anilist::now();
        let offset = calendar::local_offset();
        let state = &self.schedule;
        let b = ui.global::<Browse>();
        let (monday, _) = week_start(state.week, now, offset);
        let today = day_of(now, offset);
        let days = self.schedule_days(now, offset);
        let ui_days: Vec<ScheduleDay> = days
            .iter()
            .enumerate()
            .map(|(d, list)| ScheduleDay {
                label: day_label(monday + d as i64).into(),
                today: monday + d as i64 == today,
                shows: ModelRc::new(VecModel::from(
                    list.iter()
                        .map(|a| ScheduleShow {
                            title: a.show.title().into(),
                            cover: self.meta.image(&a.show.cover, ArtKind::Cover),
                            tag: if a.at <= now {
                                "Aired".into()
                            } else {
                                calendar::time_label(a.at, offset).into()
                            },
                            aired: a.at <= now,
                            episode: format!("E{}", a.episode).into(),
                            mine: self.schedule_mine(a.show.id),
                        })
                        .collect::<Vec<_>>(),
                )),
            })
            .collect();
        let state_sort = self.schedule.sort;
        let season_cards: Vec<CardData> = self
            .season_shows()
            .iter()
            .map(|s| {
                let title = s.title().to_string();
                let (c1, c2) = art::colors(&title);
                let airs = match (s.next_episode, s.next_airing) {
                    (Some(n), Some(at)) => {
                        format!("E{n} {}", calendar::airs_label(at, now, offset))
                    }
                    _ => [s.format_label().to_string(), s.studio.clone()]
                        .into_iter()
                        .filter(|f| !f.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · "),
                };
                let by = match state_sort {
                    1 => s.score.map(|n| format!("{n}%")),
                    3 => s.favourites.map(|n| format!("{} favs", short_count(n))),
                    4 => None,
                    _ => s.popularity.map(|n| format!("{} members", short_count(n))),
                };
                let meta = by.map_or(airs.clone(), |by| format!("{by} · {airs}"));
                let badge = self.list_badge(Some(s.id));
                CardData {
                    title: title.as_str().into(),
                    meta: meta.into(),
                    sub: SharedString::new(),
                    on_art: SharedString::new(),
                    count: 0,
                    fresh: false,
                    progress: -1.0,
                    source: if self.meta.local_series(&self.library, s.id).is_some() {
                        crate::icons::icon("hard-drive")
                    } else {
                        Image::default()
                    },
                    folder: false,
                    art: self.meta.image(&s.cover, ArtKind::Cover),
                    c1: art::color(c1),
                    c2: art::color(c2),
                    initials: art::initials(&title).into(),
                    list_status: badge.0,
                    list_progress: badge.1,
                }
            })
            .collect();
        let heading = if state.mode == 0 {
            let (season, year) = season_of(monday + 3);
            let mut text = format!(
                "{} · week {}",
                season_label(season, year),
                calendar::iso_week(monday)
            );
            if state.stale {
                text.push_str(" · offline, saved earlier");
            }
            text
        } else {
            let (season, year) = current_season(state.season, now, offset);
            season_label(season, year)
        };
        let listed = self.primary_list().is_some();
        let note = if state.mode == 0 {
            match &state.airings {
                Some((from, _)) if *from == start_of(monday, offset) => {
                    if days.iter().all(Vec::is_empty) {
                        if state.my_list {
                            if listed {
                                "None of your shows air this week."
                            } else {
                                "None of the shows on this PC air this week."
                            }
                        } else {
                            "Nothing airs this week."
                        }
                    } else {
                        ""
                    }
                }
                _ if state
                    .week_failed
                    .is_some_and(|(f, _)| f == start_of(monday, offset)) =>
                {
                    "No connection. The schedule appears once Mio is online."
                }
                _ => "Loading...",
            }
        } else if state.shows.is_none() && !state.my_list {
            if state.season_token == 0 && state.season_failed.is_some() {
                "No connection. The season appears once Mio is online."
            } else {
                "Loading..."
            }
        } else if season_cards.is_empty() {
            if listed {
                "None of your shows air this season."
            } else {
                "None of the shows on this PC air this season."
            }
        } else {
            ""
        };
        b.set_schedule_bar(state.bar.map_or(-1, |s| s as i32));
        b.set_schedule_week(heading.into());
        b.set_schedule_mode(state.mode as i32);
        b.set_schedule_my_list(state.my_list);
        b.set_schedule_listed(listed);
        b.set_schedule_hide_aired(state.hide_aired);
        b.set_schedule_sort(SORTS[state.sort].0.into());
        b.set_schedule_note(note.into());
        let (sel_day, sel_show) = match (state.mode, state.day) {
            (0, Some(day)) if !days[day].is_empty() => {
                (day as i32, state.show.min(days[day].len() - 1) as i32)
            }
            (0, _) => (-1, -1),
            _ => (
                -1,
                state.poster.min(season_cards.len().saturating_sub(1)) as i32,
            ),
        };
        b.set_schedule_sel_day(sel_day);
        b.set_schedule_sel_show(sel_show);
        crate::models::sync(b.get_schedule_days(), ui_days, |m| b.set_schedule_days(m));
        crate::models::sync(b.get_schedule_season(), season_cards, |m| {
            b.set_schedule_season(m)
        });
    }

    pub(super) fn schedule_sort_clicked(&mut self) {
        let items = SORTS.iter().map(|(label, _)| label.to_string()).collect();
        self.open_picker(
            super::picker::Pick::ScheduleSort,
            "Sort by",
            items,
            self.schedule.sort,
        );
    }

    pub(super) fn schedule_sort_picked(&mut self, index: usize) {
        if index == self.schedule.sort || index >= SORTS.len() {
            return;
        }
        let state = &mut self.schedule;
        state.sort = index;
        state.poster = 0;
        state.shows = None;
        state.season_token = 0;
        state.season_failed = None;
        self.sync_schedule();
    }

    pub(super) fn schedule_mode_picked(&mut self, mode: usize) {
        self.schedule.mode = mode.min(1);
        self.sync_schedule();
    }

    pub(super) fn schedule_toggle(&mut self, my_list: bool) {
        if my_list {
            self.schedule.my_list = !self.schedule.my_list;
        } else {
            self.schedule.hide_aired = !self.schedule.hide_aired;
        }
        self.schedule.show = 0;
        self.schedule.poster = 0;
        self.sync_schedule();
    }

    pub(super) fn schedule_shift(&mut self, by: i64) {
        let state = &mut self.schedule;
        if state.mode == 0 {
            state.week = if by == 0 { 0 } else { state.week + by };
            state.week_token = 0;
        } else {
            state.season = if by == 0 { 0 } else { state.season + by };
            state.season_token = 0;
            state.poster = 0;
        }
        state.show = 0;
        self.sync_schedule();
    }

    pub(super) fn schedule_show_clicked(&mut self, day: usize, index: usize) {
        let now = mio_anilist::now();
        let id = self
            .schedule_days(now, calendar::local_offset())
            .get(day)
            .and_then(|list| list.get(index))
            .map(|a| a.show.id);
        self.schedule.day = Some(day);
        self.schedule.show = index;
        if let Some(id) = id {
            self.open_show(id);
        }
    }

    pub(super) fn schedule_poster_clicked(&mut self, index: usize) {
        self.schedule.poster = index;
        if let Some(id) = self.season_shows().get(index).map(|s| s.id) {
            self.open_show(id);
        }
    }

    fn input_schedule_bar(&mut self, stop: usize, input: Input) -> Option<Action> {
        let skip = |_: usize, _: usize| false;
        let mode = self.schedule.mode;
        match input.key {
            Key::Left => {
                let mut next = stop.saturating_sub(1);
                if skip(next, mode) {
                    next -= 1;
                }
                self.schedule.bar = Some(next);
            }
            Key::Right => {
                let mut next = (stop + 1).min(BAR - 1);
                if skip(next, mode) {
                    next += 1;
                }
                self.schedule.bar = Some(next);
            }
            Key::Down => self.schedule.bar = None,
            Key::Enter | Key::Space => {
                match stop {
                    0 => self.schedule_mode_picked(1 - mode),
                    1 => self.schedule_toggle(true),
                    HIDE_AIRED if mode == 1 => self.schedule_sort_clicked(),
                    HIDE_AIRED => self.schedule_toggle(false),
                    3 => self.schedule_shift(-1),
                    4 => self.schedule_shift(0),
                    _ => self.schedule_shift(1),
                }
                return None;
            }
            _ => return None,
        }
        self.sync_schedule();
        None
    }

    pub(super) fn input_schedule(&mut self, input: Input) -> Option<Action> {
        if input.is_back() {
            return Some(Action::Back);
        }
        if let Some(stop) = self.schedule.bar {
            return self.input_schedule_bar(stop, input);
        }
        match input.key {
            Key::PageUp => {
                self.schedule_shift(-1);
                return None;
            }
            Key::PageDown => {
                self.schedule_shift(1);
                return None;
            }
            Key::Home => {
                self.schedule_shift(0);
                return None;
            }
            _ => {}
        }
        if self.schedule.mode == 1 {
            let len = self.season_shows().len();
            match input.key {
                Key::Enter | Key::Space => self.schedule_poster_clicked(self.schedule.poster),
                key => {
                    let cols = self.page_cols(POSTER_STEP);
                    if key == Key::Up && (self.schedule.poster < cols || len == 0) {
                        self.schedule.bar = Some(0);
                        self.sync_schedule();
                    } else if let Some(next) = grid_step(self.schedule.poster, len, cols, key) {
                        self.schedule.poster = next;
                        self.season_near(next + 1);
                        self.sync_schedule();
                    }
                }
            }
            return None;
        }
        let days: Vec<usize> = self
            .schedule_days(mio_anilist::now(), calendar::local_offset())
            .iter()
            .map(Vec::len)
            .collect();
        let state = &mut self.schedule;
        let day = state.day.unwrap_or(0);
        match input.key {
            Key::Enter | Key::Space => {
                let (day, show) = (day, state.show);
                self.schedule_show_clicked(day, show);
                return None;
            }
            Key::Left | Key::Right => {
                let step: isize = if input.key == Key::Left { -1 } else { 1 };
                let mut next = day as isize + step;
                while (0..7).contains(&next) && days[next as usize] == 0 {
                    next += step;
                }
                if (0..7).contains(&next) {
                    state.day = Some(next as usize);
                    state.show = state.show.min(days[next as usize] - 1);
                }
            }
            Key::Up if state.show == 0 || days.iter().all(|n| *n == 0) => state.bar = Some(0),
            Key::Up => state.show -= 1,
            Key::Down => state.show = (state.show + 1).min(days[day].saturating_sub(1)),
            _ => return None,
        }
        self.sync_schedule();
        None
    }
}

impl App {
    fn schedule_mine(&self, show: i64) -> bool {
        match self.primary_list() {
            Some(list) => list.get(show).is_some_and(|e| {
                matches!(
                    e.status,
                    mio_accounts::ListStatus::Watching | mio_accounts::ListStatus::Rewatching
                )
            }),
            None => self.meta.local_series(&self.library, show).is_some(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weeks_start_on_the_local_monday() {
        let now = 1_793_188_800;
        let (monday, from) = week_start(0, now, 3600);
        assert_eq!(calendar::civil(monday), (2026, 10, 26));
        assert_eq!(from, monday * DAY - 3600);
        let (next, _) = week_start(1, now, 0);
        assert_eq!(next, monday + 7);
        assert_eq!(current_season(1, now, 0), ("WINTER", 2027));
    }
}

fn short_count(n: u32) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..100_000 => format!("{:.1}k", n as f32 / 1_000.0).replace(".0k", "k"),
        100_000..1_000_000 => format!("{}k", n / 1_000),
        _ => format!("{:.1}M", n as f32 / 1_000_000.0).replace(".0M", "M"),
    }
}

#[cfg(test)]
mod count_tests {
    use super::short_count;

    #[test]
    fn counts_are_short() {
        assert_eq!(short_count(950), "950");
        assert_eq!(short_count(12_345), "12.3k");
        assert_eq!(short_count(2_000), "2k");
        assert_eq!(short_count(345_678), "345k");
        assert_eq!(short_count(1_234_567), "1.2M");
    }
}
