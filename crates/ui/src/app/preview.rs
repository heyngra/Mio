use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};

use mio_anilist::{ArtKind, Show, relation_label};

use super::App;
use super::browse::{SeriesParts, next_action, range_items, series_facts};
use crate::calendar;
use crate::input::{Input, Key};
use crate::nav::ListNav;
use crate::screen::Screen;
use crate::series::PER_PAGE;
use crate::{Browse, CardData, CharacterData, EpisodeData, FilterItem};

pub(super) const TABS: [&str; 3] = ["Episodes", "Related", "Characters"];
const POSTER_STEP: f32 = 198.0;
const PERSON_STEP: f32 = 320.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Actions,
    Tabs,
    Range,
    List,
    Synopsis,
}

impl Part {
    pub(super) fn ui(self) -> i32 {
        match self {
            Part::Actions => 0,
            Part::Tabs => 3,
            Part::Range => 1,
            Part::List => 2,
            Part::Synopsis => 4,
        }
    }
}

pub(super) struct Preview {
    pub id: i64,
    pub stack: Vec<i64>,
    pub back: Screen,
    pub tab: usize,
    pub part: Part,
    pub action: usize,
    pub nav: ListNav,
    pub synopsis_open: bool,
    placed: bool,
}

impl Preview {
    fn new(id: i64, back: Screen) -> Self {
        Self {
            id,
            stack: Vec::new(),
            back,
            tab: 0,
            part: Part::List,
            action: 2,
            nav: ListNav::new(0),
            synopsis_open: false,
            placed: false,
        }
    }
}

pub(super) fn episode_count(show: &Show) -> usize {
    let known = show.episode_info.keys().next_back().copied().unwrap_or(0);
    show.aired().unwrap_or(known) as usize
}

impl App {
    pub(super) fn open_show(&mut self, id: i64) {
        if let Some(index) = self.meta.data.local_series(&self.library, id) {
            self.view.series_back = self.screen;
            self.handle(crate::screen::Action::OpenSeries(index));
            return;
        }
        let _ = self.meta.data.open(id);
        match &mut self.preview {
            Some(preview) if self.screen == Screen::Preview => {
                preview.stack.push(preview.id);
                *preview = Preview {
                    stack: std::mem::take(&mut preview.stack),
                    ..Preview::new(id, preview.back)
                };
            }
            _ => self.preview = Some(Preview::new(id, self.screen)),
        }
        self.screen = Screen::Preview;
        self.ask_favourite(id);
        self.refetch_entry(id);
        self.show_screen();
    }

    pub(super) fn preview_action(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Preview {
            return;
        }
        let Some(id) = self.preview.as_ref().map(|p| p.id) else {
            return;
        };
        if let Some(preview) = &mut self.preview {
            preview.action = index;
        }
        let show = self.meta.data.by_id(id);
        let target = super::listui::ListTarget::find(show, id);
        match index {
            1 => self.open_list_menu(target),
            2 => self.preview_find(id),
            3 => self.open_series_menu(),
            4 => self.open_edit(target),
            5 => self.toggle_favourite(id),
            _ => {}
        }
        self.sync_preview();
    }

    fn preview_find(&mut self, id: i64) {
        let count = self.meta.data.by_id(id).map_or(0, episode_count) as u32;
        let episode = (1..=count)
            .find(|n| !self.episode_watched(id, *n))
            .unwrap_or(1);
        self.open_find(id, episode, false);
    }

    pub(super) fn preview_source_picked(&mut self, _: usize) {
        self.preview_action(2);
    }

    pub(super) fn preview_back(&mut self) {
        let Some(preview) = &mut self.preview else {
            self.screen = Screen::Home;
            self.show_screen();
            return;
        };
        match preview.stack.pop() {
            Some(id) => {
                let stack = std::mem::take(&mut preview.stack);
                *preview = Preview {
                    stack,
                    ..Preview::new(id, preview.back)
                };
            }
            None => {
                self.screen = preview.back;
                self.preview = None;
            }
        }
        self.show_screen();
    }

    pub(super) fn page_cols(&self, step: f32) -> usize {
        let Some(ui) = self.ui() else { return 1 };
        let window = ui.window();
        let width = window.size().width as f32 / window.scale_factor().max(0.5);
        (((width - 80.0 + 20.0) / step).floor() as usize).max(1)
    }

    pub(super) fn related_cards(&self, show: &Show) -> Vec<CardData> {
        show.related
            .iter()
            .map(|r| {
                let s = &r.show;
                let when = match (s.season.is_empty(), s.year, s.episodes) {
                    (false, Some(year), _) => calendar::season_label(&s.season, i64::from(year)),
                    (_, _, Some(n)) if n > 1 => format!("{n} eps"),
                    (_, Some(year), _) => year.to_string(),
                    _ => s.format_label().to_string(),
                };
                self.show_card(s, crate::fmt::dots([relation_label(&r.relation), when]))
            })
            .collect()
    }

    pub(super) fn recommended_cards(&self, id: i64) -> Vec<CardData> {
        self.meta
            .data
            .recommended(id)
            .iter()
            .map(|s| {
                let facts = [s.format_label().to_string()]
                    .into_iter()
                    .chain(s.episodes.map(|n| format!("{n} eps")));
                self.show_card(s, crate::fmt::dots(facts))
            })
            .collect()
    }

    pub(super) fn related_rows(&self, show: &Show) -> [usize; 2] {
        [
            show.related.len(),
            self.meta.data.recommended(show.id).len(),
        ]
    }

    pub(super) fn related_id(&self, show: &Show, index: usize) -> Option<i64> {
        match index.checked_sub(show.related.len()) {
            None => show.related.get(index).map(|r| r.show.id),
            Some(at) => self.meta.data.recommended(show.id).get(at).map(|s| s.id),
        }
    }

    pub(super) fn character_data(&self, show: &Show) -> Vec<CharacterData> {
        show.characters
            .iter()
            .map(|c| CharacterData {
                name: c.name.as_str().into(),
                role: match c.role.as_str() {
                    "MAIN" => "Main",
                    "SUPPORTING" => "Supporting",
                    _ => "Background",
                }
                .into(),
                voice: c.voice.as_str().into(),
                image: self.meta.data.image(&c.image, ArtKind::Cover),
            })
            .collect()
    }

    pub(super) fn tab_items(
        &self,
        tab: usize,
        show: Option<&Show>,
        files: Option<usize>,
    ) -> ModelRc<FilterItem> {
        let counts = [
            None,
            show.map(|s| s.related.len()),
            show.map(|s| s.characters.len()),
        ];
        ModelRc::new(VecModel::from(
            TABS.iter()
                .zip(counts)
                .chain(files.filter(|n| *n > 0).map(|n| (&"Files", Some(n))))
                .enumerate()
                .map(|(i, (label, count))| FilterItem {
                    label: (*label).into(),
                    icon: Image::default(),
                    count: count
                        .filter(|n| *n > 0)
                        .map_or_else(SharedString::new, |n| n.to_string().into()),
                    on: i == tab,
                    disabled: false,
                    dot: 0,
                })
                .collect::<Vec<_>>(),
        ))
    }

    fn stand_in(&self, id: i64) -> Option<Show> {
        if !self.meta.data.missing(id) {
            return None;
        }
        let entry = self.accounts.lists.values().find_map(|l| l.get(id))?;
        let title = super::listhome::list_title(entry);
        Some(Show {
            id,
            id_mal: entry.mal.or((id < 0).then_some(-id)),
            romaji: title.clone(),
            english: title.clone(),
            native: title,
            format: entry.format.clone().unwrap_or_default(),
            status: if entry.episodes.is_some() {
                "FINISHED".into()
            } else {
                String::new()
            },
            episodes: entry.episodes,
            cover: entry.cover.clone(),
            ..Show::default()
        })
    }

    pub(super) fn tab_note(
        &self,
        tab: usize,
        id: i64,
        show: Option<&Show>,
        listed: usize,
    ) -> &'static str {
        let missing = |id: i64| self.meta.data.missing(id);
        match show {
            None if self.meta.offline => "You're offline",
            None if missing(id) => "Details unavailable",
            None => "Loading...",
            Some(s) if listed == 0 && !s.full => {
                if self.meta.offline {
                    "You're offline"
                } else if missing(s.id) {
                    "Details unavailable"
                } else {
                    "Loading..."
                }
            }
            Some(_) if listed > 0 => "",
            Some(_) => match tab {
                1 => "Nothing related on AniList.",
                2 => "AniList lists no characters for this show.",
                _ => "No episodes yet.",
            },
        }
    }

    fn place_preview(&mut self) {
        let Some(preview) = self.preview.as_ref().filter(|p| !p.placed && p.tab == 0) else {
            return;
        };
        let id = preview.id;
        let moved = preview.nav.index() != 0;
        let count = self.meta.data.full(id).map_or(0, episode_count);
        if count == 0 && !moved {
            return;
        }
        let first = (1..=count as u32)
            .find(|n| !self.episode_watched(id, *n))
            .map_or(0, |n| n as usize - 1);
        if let Some(preview) = self.preview.as_mut() {
            preview.placed = true;
            if !moved {
                preview.nav.resize(count);
                preview.nav.select(first);
            }
        }
    }

    pub(super) fn sync_preview(&mut self) {
        self.place_preview();
        let Some(ui) = self.ui() else { return };
        let Some(preview) = &self.preview else { return };
        let show = self.meta.data.full(preview.id);
        let stand_in = show.is_none().then(|| self.stand_in(preview.id)).flatten();
        let show = stand_in.as_ref().or(show);
        let title = show.map_or("", Show::title).to_string();
        let banner = show.map_or_else(Image::default, |s| {
            self.meta.data.image(&s.banner, ArtKind::Banner)
        });
        let cover = show.map_or_else(Image::default, |s| {
            self.meta.data.image(&s.cover, ArtKind::Cover)
        });
        let count = show.map_or(0, episode_count);
        let len = match preview.tab {
            1 => show.map_or(0, |s| self.related_rows(s).iter().sum()),
            2 => show.map_or(0, |s| s.characters.len()),
            _ => count,
        };
        let range = preview.nav.index() / PER_PAGE;
        let pages = count.div_ceil(PER_PAGE).max(1);
        let (first, last) = (
            (range * PER_PAGE).min(count),
            ((range + 1) * PER_PAGE).min(count),
        );
        let offset = calendar::local_offset();
        let now = mio_util::time::unix_now();
        let episodes: Vec<EpisodeData> = match (preview.tab, show) {
            (0, Some(show)) => (first..last)
                .map(|i| {
                    let number = i as u32 + 1;
                    let info = show.episode(number);
                    EpisodeData {
                        number: number.to_string().into(),
                        thumb: info.map_or_else(Image::default, |e| {
                            self.meta.data.image(&e.image, ArtKind::Still)
                        }),
                        warn: if info.is_some_and(|e| e.filler) {
                            "Filler".into()
                        } else {
                            SharedString::new()
                        },
                        tag: if info.is_some_and(|e| e.recap) {
                            "Recap".into()
                        } else {
                            SharedString::new()
                        },
                        faded: info.is_some_and(|e| e.filler) && self.prefs.dim_filler,
                        label: info
                            .map(|e| e.title.clone())
                            .filter(|t| !t.is_empty())
                            .unwrap_or_else(|| format!("Episode {number}"))
                            .into(),
                        synopsis: info
                            .map_or_else(SharedString::new, |e| e.synopsis.as_str().into()),
                        minutes: info
                            .and_then(|e| e.minutes)
                            .or(show.duration)
                            .map_or_else(SharedString::new, |m| format!("{m} min").into()),
                        quality: SharedString::new(),
                        audio: SharedString::new(),
                        left: SharedString::new(),
                        watched: self.episode_watched(show.id, number),
                        current: false,
                        progress: -1.0,
                        torrent: false,
                    }
                })
                .chain(
                    show.next_episode
                        .zip(show.next_airing)
                        .filter(|_| last == count)
                        .map(|(next, at)| EpisodeData {
                            number: next.to_string().into(),
                            thumb: Image::default(),
                            warn: SharedString::new(),
                            tag: SharedString::new(),
                            faded: false,
                            label: format!("Episode {next}").into(),
                            synopsis: SharedString::new(),
                            minutes: SharedString::new(),
                            quality: SharedString::new(),
                            audio: SharedString::new(),
                            left: calendar::airs_label(at, now, offset).into(),
                            watched: false,
                            current: false,
                            progress: -1.0,
                            torrent: false,
                        }),
                )
                .collect(),
            _ => Vec::new(),
        };
        let ranges = range_items(pages, range, count);
        let listed = if preview.tab == 0 {
            episodes.len()
        } else {
            len
        };
        let note = self.tab_note(preview.tab, preview.id, show, listed);
        let data = self.series_view(SeriesParts {
            show,
            title: &title,
            art_title: &title,
            banner,
            cover,
            facts: show.map_or_else(Vec::new, |s| series_facts(s, count)),
            primary: SharedString::new(),
            progress: SharedString::new(),
            sources: vec![self.torrent_source(
                Some(preview.id),
                show.and_then(|s| s.episodes).unwrap_or(count as u32),
            )],
            tabs: self.tab_items(preview.tab, show, None),
            files: Default::default(),
            ranges,
            range,
            range_shown: preview.tab == 0 && count > PER_PAGE,
            filler: show.is_some_and(|s| s.episode_info.values().any(|e| e.filler)),
            episodes,
            local: false,
            play: preview.tab == 0 && self.has_sources(),
            tab: preview.tab,
            note: note.into(),
        });
        let selected = if preview.tab == 0 {
            preview.nav.index().saturating_sub(range * PER_PAGE)
        } else {
            preview.nav.index()
        };
        let part = preview.part.ui();
        let action = preview.action;
        let synopsis_open = preview.synopsis_open;
        if let Some(preview) = &mut self.preview
            && preview.nav.len() != len
        {
            let at = preview.nav.index().min(len.saturating_sub(1));
            preview.nav = ListNav::new(len);
            preview.nav.select(at);
        }
        let b = ui.global::<Browse>();
        b.set_series(crate::models::series(&b.get_series(), data));
        b.set_series_focus(part);
        b.set_series_action(action as i32);
        b.set_series_synopsis_open(synopsis_open);
        b.set_series_episode(selected as i32);
    }

    pub(super) fn preview_synopsis_picked(&mut self) {
        if let Some(preview) = &mut self.preview {
            preview.synopsis_open = !preview.synopsis_open;
            preview.part = Part::Synopsis;
        }
        self.sync_preview();
    }

    pub(super) fn preview_tab_picked(&mut self, tab: usize) {
        if let Some(preview) = &mut self.preview {
            preview.tab = tab.min(TABS.len() - 1);
            preview.nav = ListNav::new(0);
            preview.part = Part::Tabs;
        }
        self.sync_preview();
    }

    pub(super) fn preview_range_picked(&mut self, page: usize) {
        if let Some(preview) = &mut self.preview {
            preview.nav.select(page * PER_PAGE);
            preview.part = Part::Range;
        }
        self.sync_preview();
    }

    pub(super) fn preview_item_picked(&mut self, index: usize) {
        let Some(preview) = &mut self.preview else {
            return;
        };
        let tab = preview.tab;
        let id = preview.id;
        preview.part = Part::List;
        if tab == 1 {
            let related = self
                .meta
                .data
                .by_id(id)
                .and_then(|s| self.related_id(s, index));
            if let Some(related) = related {
                self.open_show(related);
                return;
            }
        }
        let Some(preview) = &mut self.preview else {
            return;
        };
        let base = if tab == 0 {
            preview.nav.index() / PER_PAGE * PER_PAGE
        } else {
            0
        };
        preview.nav.select(base + index);
        if tab == 0 && self.has_sources() {
            self.open_find(id, (base + index) as u32 + 1, true);
            return;
        }
        self.sync_preview();
    }

    pub(super) fn input_preview(&mut self, input: Input) -> Option<crate::screen::Action> {
        if input.is_back() {
            self.preview_back();
            return None;
        }
        let cols = match self.preview.as_ref().map(|p| p.tab) {
            Some(1) => self.page_cols(POSTER_STEP),
            Some(2) => self.page_cols(PERSON_STEP),
            _ => 1,
        };
        let count = self
            .preview
            .as_ref()
            .and_then(|p| self.meta.data.by_id(p.id))
            .map_or(0, episode_count);
        let rows = self
            .preview
            .as_ref()
            .filter(|p| p.tab == 1)
            .and_then(|p| self.meta.data.by_id(p.id))
            .map(|s| self.related_rows(s))
            .unwrap_or_default();
        let long = self.synopsis_long();
        let order = self.action_order(self.preview.as_ref().map(|p| p.id), false);
        let Some(preview) = &mut self.preview else {
            return None;
        };
        match preview.part {
            Part::Actions => match input.key {
                Key::Left | Key::Right => {
                    preview.action = next_action(preview.action, input.key == Key::Right, &order);
                }
                Key::Up if long => preview.part = Part::Synopsis,
                Key::Down => preview.part = Part::Tabs,
                Key::Enter | Key::Space => {
                    let action = preview.action;
                    self.preview_action(action);
                    return None;
                }
                _ => return None,
            },
            Part::Tabs => match input.key {
                Key::Left => preview.tab = preview.tab.saturating_sub(1),
                Key::Right => preview.tab = (preview.tab + 1).min(TABS.len() - 1),
                Key::Up => preview.part = Part::Actions,
                Key::Down => {
                    preview.part = if preview.tab == 0 && count > PER_PAGE {
                        Part::Range
                    } else {
                        Part::List
                    };
                }
                _ => return None,
            },
            Part::Synopsis => match input.key {
                Key::Enter | Key::Space => preview.synopsis_open = !preview.synopsis_open,
                Key::Down => preview.part = Part::Actions,
                _ => return None,
            },
            Part::Range => {
                let pages = count.div_ceil(PER_PAGE).max(1);
                let page = preview.nav.index() / PER_PAGE;
                match input.key {
                    Key::Left => preview.nav.select(page.saturating_sub(1) * PER_PAGE),
                    Key::Right => preview.nav.select((page + 1).min(pages - 1) * PER_PAGE),
                    Key::Up => preview.part = Part::Tabs,
                    Key::Down => preview.part = Part::List,
                    _ => return None,
                }
            }
            Part::List => {
                if matches!(input.key, Key::Enter | Key::Space) {
                    let index = preview.nav.index();
                    let local = if preview.tab == 0 {
                        index % PER_PAGE
                    } else {
                        index
                    };
                    self.preview_item_picked(local);
                    return None;
                }
                let index = preview.nav.index();
                let page_top = index / PER_PAGE * PER_PAGE;
                let up_leaves = if preview.tab == 0 {
                    index == page_top
                } else {
                    index < cols
                };
                if preview.tab == 1 {
                    match crate::grid::rows_step(index, &rows, input.key) {
                        Some(next) => preview.nav.select(next),
                        None => preview.part = Part::Tabs,
                    }
                } else if input.key == Key::Up && up_leaves {
                    preview.part = if preview.tab == 0 && count > PER_PAGE {
                        Part::Range
                    } else {
                        Part::Tabs
                    };
                } else {
                    preview.nav.select(crate::grid::grid_step(
                        index,
                        preview.nav.len(),
                        cols,
                        input.key,
                    )?);
                }
            }
        }
        self.sync_preview();
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn airing_shows_list_the_aired_episodes() {
        let mut show = Show {
            status: "RELEASING".into(),
            episodes: Some(12),
            next_episode: Some(9),
            ..Show::default()
        };
        assert_eq!(episode_count(&show), 8);
        show.status = "NOT_YET_RELEASED".into();
        show.next_episode = None;
        assert_eq!(episode_count(&show), 0);
        show.status = "FINISHED".into();
        assert_eq!(episode_count(&show), 12);
        show.episodes = None;
        assert_eq!(episode_count(&show), 0);
    }
}
