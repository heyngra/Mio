use slint::{ComponentHandle, Image, SharedString};

use mio_anilist::{ArtKind, Show, relation_label};

use super::App;
use crate::Browse;
use crate::calendar;
use crate::screen::Screen;
use crate::series::{SeriesNav, SeriesState};
use crate::{CardData, CharacterData, EpisodeData, FilterItem, SeriesData};

pub(super) const TABS: [&str; 3] = ["Episodes", "Related", "Characters"];
enum Detail {
    Local(String, SeriesNav),
    Online(Preview),
}

pub(super) struct DetailPage {
    detail: Detail,
    y: f32,
    related_x: f32,
    recommended_x: f32,
}

pub(super) struct Preview {
    pub id: i64,
    pub back: Screen,
    pub controls: SeriesNav,
    placed: bool,
}

impl Preview {
    fn new(id: i64, back: Screen) -> Self {
        Self {
            id,
            back,
            controls: SeriesNav {
                action: 2,
                ..SeriesNav::default()
            },
            placed: false,
        }
    }
}

pub(super) fn episode_count(show: &Show) -> usize {
    let known = show.episode_info.keys().next_back().copied().unwrap_or(0);
    show.aired().unwrap_or(known) as usize
}

impl App {
    fn enter_detail(&mut self) -> Screen {
        let back = match self.screen {
            Screen::Preview => self.preview.as_ref().map_or(Screen::Home, |p| p.back),
            Screen::Series => self.view.series_back,
            screen => screen,
        };
        let previous = match self.screen {
            Screen::Preview => self.preview.take().map(Detail::Online),
            Screen::Series => self.series.take().and_then(|state| {
                let key = self.library.series.get(state.index)?.key.clone();
                Some(Detail::Local(key, state.controls))
            }),
            _ => {
                self.detail_history.clear();
                None
            }
        };
        if let Some(ui) = self.ui() {
            let b = ui.global::<Browse>();
            if let Some(detail) = previous {
                self.detail_history.push(DetailPage {
                    detail,
                    y: b.get_series_y(),
                    related_x: b.get_related_x(),
                    recommended_x: b.get_recommended_x(),
                });
            }
            b.set_series_y(0.0);
            b.set_related_x(0.0);
            b.set_recommended_x(0.0);
        }
        back
    }

    fn load_local_series(&mut self, index: usize) {
        let series = &self.library.series[index];
        let remote = self.series_remote(series);
        self.meta.data.open_series(series);
        self.series = Some(SeriesState::open(index, series, &*self.store, remote));
        self.apply_series_list();
        self.screen = Screen::Series;
    }

    pub(super) fn open_local_series(&mut self, index: usize) {
        if index < self.library.series.len() {
            self.view.series_back = self.enter_detail();
            self.load_local_series(index);
            if let Some(show) = self.meta.data.series(&self.library.series[index]) {
                self.refetch_entry(show.id);
            }
        }
        self.show_screen();
    }

    pub(super) fn open_show(&mut self, id: i64) {
        if let Some(index) = self.meta.data.local_series(&self.library, id) {
            self.open_local_series(index);
            return;
        }
        let back = self.enter_detail();
        let _ = self.meta.data.open(id);
        self.preview = Some(Preview::new(id, back));
        self.screen = Screen::Preview;
        self.ask_favourite(id);
        self.refetch_entry(id);
        self.show_screen();
    }

    pub(super) fn preview_find(&mut self, id: i64) {
        let count = self.meta.data.by_id(id).map_or(0, episode_count) as u32;
        let episode = (1..=count)
            .find(|n| !self.episode_watched(id, *n))
            .unwrap_or(1);
        self.open_find(id, episode, false);
    }

    pub(super) fn detail_back(&mut self) {
        let back = match self.screen {
            Screen::Preview => self.preview.take().map_or(Screen::Home, |p| p.back),
            _ => self.view.series_back,
        };
        while let Some(page) = self.detail_history.pop() {
            match page.detail {
                Detail::Online(preview) => {
                    let _ = self.meta.data.open(preview.id);
                    self.preview = Some(preview);
                    self.screen = Screen::Preview;
                }
                Detail::Local(key, mut controls) => {
                    let Some(index) = self.library.series.iter().position(|s| s.key == key) else {
                        continue;
                    };
                    self.view.series_back = back;
                    self.load_local_series(index);
                    if let Some(state) = &mut self.series {
                        controls.episodes.resize(state.rows.len());
                        state.controls = controls;
                    }
                }
            }
            self.show_screen();
            if let Some(ui) = self.ui() {
                let b = ui.global::<Browse>();
                b.set_series_y(page.y);
                b.set_related_x(page.related_x);
                b.set_recommended_x(page.recommended_x);
            }
            return;
        }
        if self.screen == Screen::Series {
            self.rebuild_home();
        }
        self.screen = back;
        self.show_screen();
    }

    pub(super) fn page_cols(&self, step: f32) -> usize {
        let Some(ui) = self.ui() else { return 1 };
        let window = ui.window();
        let width = window.size().width as f32 * ui.get_screen_w() / window.scale_factor().max(0.5);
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
    ) -> Vec<FilterItem> {
        let counts = [
            None,
            show.map(|s| s.related.len()),
            show.map(|s| s.characters.len()),
        ];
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
            .collect()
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

    pub(super) fn preview_data(&mut self, old: &SeriesData) -> Option<SeriesData> {
        let preview = self.preview.as_ref()?;
        let id = preview.id;
        let full = self.meta.data.full(id);
        let stand_in = full.is_none().then(|| self.stand_in(id)).flatten();
        let show = full.or(stand_in.as_ref());
        let count = show.map_or(0, episode_count);
        let len = self.show_tab_len(show, preview.controls.tab);
        let place = !preview.placed && preview.controls.tab == 0 && full.is_some() && count > 0;
        let first = (place && preview.controls.episodes.index() == 0).then(|| {
            (1..=count as u32)
                .find(|n| !self.episode_watched(id, *n))
                .map_or(0, |n| n as usize - 1)
        });

        let preview = self.preview.as_mut()?;
        preview.controls.episodes.resize(count);
        preview.controls.other.resize(len);
        preview.placed |= place;
        if let Some(first) = first {
            preview.controls.episodes.select(first);
        }

        let controls = &self.preview.as_ref()?.controls;
        let (first, last) = controls.page();
        let offset = calendar::local_offset();
        let now = mio_util::time::unix_now();
        let episodes: Vec<EpisodeData> = match (controls.tab, show) {
            (0, Some(show)) => (first..last)
                .map(|i| {
                    let number = i as u32 + 1;
                    let mut episode = self.episode_details(
                        show.episode(number),
                        Some(show),
                        number.to_string(),
                        None,
                        None,
                    );
                    if episode.label.is_empty() {
                        episode.label = format!("Episode {number}").into();
                    }
                    episode.watched = self.episode_watched(show.id, number);
                    episode.progress = -1.0;
                    episode
                })
                .chain(
                    show.next_episode
                        .zip(show.next_airing)
                        .filter(|_| last == count)
                        .map(|(next, at)| EpisodeData {
                            number: next.to_string().into(),
                            label: format!("Episode {next}").into(),
                            left: calendar::airs_label(at, now, offset).into(),
                            progress: -1.0,
                            ..EpisodeData::default()
                        }),
                )
                .collect(),
            _ => Vec::new(),
        };
        use crate::models::reuse;
        let source = self.torrent_source(
            Some(id),
            show.and_then(|show| show.episodes).unwrap_or(count as u32),
        );
        Some(SeriesData {
            sources: reuse(&old.sources, vec![source]),
            files: reuse(&old.files, Vec::new()),
            filler: show
                .is_some_and(|show| show.episode_info.values().any(|episode| episode.filler)),
            episodes: reuse(&old.episodes, episodes),
            play: controls.tab == 0 && self.has_sources(),
            ..self.series_view(old, controls, show, None, id)
        })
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
