use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};

use mio_anilist::{ArtKind, Show, relation_label};

use super::App;
use super::browse::{series_facts, strings};
use crate::art;
use crate::calendar;
use crate::input::{Input, Key};
use crate::nav::ListNav;
use crate::screen::Screen;
use crate::series::PER_PAGE;
use crate::{Browse, CardData, CharacterData, EpisodeData, FilterItem, SeriesData};

pub(super) const TABS: [&str; 3] = ["Episodes", "Related", "Characters"];
const POSTER_STEP: f32 = 198.0;
const PERSON_STEP: f32 = 320.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Tabs,
    Range,
    List,
    Synopsis,
}

impl Part {
    pub(super) fn ui(self) -> i32 {
        match self {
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
            nav: ListNav::new(0),
            synopsis_open: false,
            placed: false,
        }
    }
}

fn episode_count(show: &Show) -> usize {
    let known = show.episode_info.keys().next_back().copied().unwrap_or(0);
    show.aired().unwrap_or(known) as usize
}

pub(super) fn grid_step(index: usize, len: usize, cols: usize, key: Key) -> Option<usize> {
    let cols = cols.max(1);
    let last = len.saturating_sub(1);
    Some(match key {
        Key::Left => index.saturating_sub(1),
        Key::Right => (index + 1).min(last),
        Key::Up if index < cols => return None,
        Key::Up => index - cols,
        Key::Down if index + cols <= last => index + cols,
        Key::Down => index,
        _ => index,
    })
}

impl App {
    pub(super) fn open_show(&mut self, id: i64) {
        if let Some(index) = self.meta.local_series(&self.library, id) {
            self.view.series_back = self.screen;
            self.handle(crate::screen::Action::OpenSeries(index));
            return;
        }
        let _ = self.meta.open(id);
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
        let show = self.meta.by_id(id);
        let target = super::listui::ListTarget {
            show: id,
            mal: show.and_then(|s| s.id_mal),
            episodes: show.and_then(|s| s.episodes),
        };
        match index {
            1 => self.open_list_menu(target),
            4 => self.open_edit(target),
            5 => self.toggle_favourite(id),
            _ => {}
        }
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
                let title = r.show.title().to_string();
                let (c1, c2) = art::colors(&title);
                let facts: Vec<String> = [
                    relation_label(&r.relation),
                    r.show.format_label().to_string(),
                ]
                .into_iter()
                .chain(r.show.year.map(|y| y.to_string()))
                .filter(|f| !f.is_empty())
                .collect();
                let badge = self.list_badge(Some(r.show.id));
                CardData {
                    title: title.as_str().into(),
                    meta: facts.join(" · ").into(),
                    sub: SharedString::new(),
                    on_art: SharedString::new(),
                    count: 0,
                    fresh: false,
                    progress: -1.0,
                    source: if self.meta.local_series(&self.library, r.show.id).is_some() {
                        crate::icons::icon("hard-drive")
                    } else {
                        Image::default()
                    },
                    folder: false,
                    art: self.meta.image(&r.show.cover, ArtKind::Cover),
                    c1: art::color(c1),
                    c2: art::color(c2),
                    initials: art::initials(&title).into(),
                    list_status: badge.0,
                    list_progress: badge.1,
                }
            })
            .collect()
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
                image: self.meta.image(&c.image, ArtKind::Cover),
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

    pub(super) fn tab_note(&self, tab: usize, show: Option<&Show>, listed: usize) -> &'static str {
        match show {
            None if self.meta_offline => "No connection. The show appears once Mio is online.",
            None => "Loading...",
            Some(s) if listed == 0 && !s.full => {
                if self.meta_offline {
                    "No connection."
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
        let count = self.meta.full(id).map_or(0, episode_count);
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
        let show = self.meta.full(preview.id);
        let title = show.map_or("", Show::title).to_string();
        let (c1, c2) = art::colors(&title);
        let banner = show.map_or_else(Image::default, |s| {
            self.meta.image(&s.banner, ArtKind::Banner)
        });
        let cover = show.map_or_else(Image::default, |s| {
            self.meta.image(&s.cover, ArtKind::Cover)
        });
        let count = show.map_or(0, episode_count);
        let len = match preview.tab {
            1 => show.map_or(0, |s| s.related.len()),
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
        let now = mio_anilist::now();
        let episodes: Vec<EpisodeData> = match (preview.tab, show) {
            (0, Some(show)) => (first..last)
                .map(|i| {
                    let number = i as u32 + 1;
                    let info = show.episode(number);
                    EpisodeData {
                        number: number.to_string().into(),
                        thumb: info.map_or_else(Image::default, |e| {
                            self.meta.image(&e.image, ArtKind::Still)
                        }),
                        warn: SharedString::new(),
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
                            label: format!("Episode {next}").into(),
                            synopsis: SharedString::new(),
                            minutes: SharedString::new(),
                            quality: SharedString::new(),
                            audio: SharedString::new(),
                            left: calendar::airs_label(at, now, offset).into(),
                            watched: false,
                            current: false,
                            progress: -1.0,
                        }),
                )
                .collect(),
            _ => Vec::new(),
        };
        let ranges: Vec<FilterItem> = (0..pages)
            .map(|page| FilterItem {
                label: format!(
                    "{}–{}",
                    page * PER_PAGE + 1,
                    ((page + 1) * PER_PAGE).min(count)
                )
                .into(),
                icon: Image::default(),
                count: SharedString::new(),
                on: page == range,
                disabled: false,
                dot: 0,
            })
            .collect();
        let listed = if preview.tab == 0 {
            episodes.len()
        } else {
            len
        };
        let note = self.tab_note(preview.tab, show, listed);
        let (list_status, list_line, my_score) =
            self.list_summary(show.map(|s| s.id), show.and_then(|s| s.episodes));
        let account = show.is_some() && !self.list_accounts().is_empty();
        let data = SeriesData {
            list_status,
            list_line: if account && list_status == 0 {
                "Add to list".into()
            } else {
                list_line
            },
            my_score,
            account,
            favourite: show.map_or(0, |s| self.favourite_state(s.id)),
            title: title.as_str().into(),
            banner,
            cover,
            native: show.map_or_else(String::new, Show::alt_titles).into(),
            score: show.map_or_else(String::new, Show::score_label).into(),
            facts: strings(show.map_or_else(Vec::new, |s| series_facts(s, count))),
            genres: strings(
                show.into_iter()
                    .flat_map(|s| s.genres.iter().take(3).cloned()),
            ),
            synopsis: show.map_or("", |s| s.description.as_str()).into(),
            primary: SharedString::new(),
            progress: SharedString::new(),
            c1: art::color(c1),
            c2: art::color(c2),
            initials: art::initials(&title).into(),
            sources: ModelRc::new(VecModel::from(Vec::new())),
            tabs: self.tab_items(preview.tab, show, None),
            files: Default::default(),
            ranges: ModelRc::new(VecModel::from(ranges)),
            range: range as i32,
            range_shown: preview.tab == 0 && count > PER_PAGE,
            episodes: ModelRc::new(VecModel::from(episodes)),
            local: false,
            play: preview.tab == 0 && self.has_sources(),
            tab: preview.tab as i32,
            related: ModelRc::new(VecModel::from(
                show.map_or_else(Vec::new, |s| self.related_cards(s)),
            )),
            characters: ModelRc::new(VecModel::from(
                show.map_or_else(Vec::new, |s| self.character_data(s)),
            )),
            note: note.into(),
        };
        let selected = if preview.tab == 0 {
            preview.nav.index().saturating_sub(range * PER_PAGE)
        } else {
            preview.nav.index()
        };
        let part = preview.part.ui();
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
                .by_id(id)
                .and_then(|s| s.related.get(index))
                .map(|r| r.show.id);
            if let Some(related) = related {
                self.open_show(related);
                return;
            }
        }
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
            .and_then(|p| self.meta.by_id(p.id))
            .map_or(0, episode_count);
        let long = self.synopsis_long();
        let Some(preview) = &mut self.preview else {
            return None;
        };
        match preview.part {
            Part::Tabs => match input.key {
                Key::Left => preview.tab = preview.tab.saturating_sub(1),
                Key::Right => preview.tab = (preview.tab + 1).min(TABS.len() - 1),
                Key::Up if long => preview.part = Part::Synopsis,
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
                Key::Down => preview.part = Part::Tabs,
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
                if input.key == Key::Up && up_leaves {
                    preview.part = if preview.tab == 0 && count > PER_PAGE {
                        Part::Range
                    } else {
                        Part::Tabs
                    };
                } else {
                    preview
                        .nav
                        .select(grid_step(index, preview.nav.len(), cols, input.key)?);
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
    fn grid_steps_move_by_rows_and_stop_at_the_edges() {
        assert_eq!(grid_step(0, 10, 4, Key::Right), Some(1));
        assert_eq!(grid_step(9, 10, 4, Key::Right), Some(9));
        assert_eq!(grid_step(1, 10, 4, Key::Down), Some(5));
        assert_eq!(grid_step(7, 10, 4, Key::Down), Some(7));
        assert_eq!(grid_step(5, 10, 4, Key::Up), Some(1));
        assert_eq!(grid_step(2, 10, 4, Key::Up), None);
    }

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
