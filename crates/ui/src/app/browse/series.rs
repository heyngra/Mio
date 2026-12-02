use std::path::Path;

use super::super::App;
use super::cards::episode_number;
use super::cards::series_facts;
use crate::art;
use crate::browser::{languages_tag, quality_tag, video_meta};
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::overlays::{Kind, Modal};
use crate::screen::{Action, Screen};
use crate::series::{Focus, PER_PAGE, Remote, Row, SeriesNav, SeriesState, remote_of};
use crate::{Browse, EpisodeData, FileData, FilterItem, SeriesData, SourceData};
use mio_anilist::{ArtKind, EpisodeInfo, Show};
use mio_core::library::{Episode, Series, torrent_source};
use mio_core::resume::ResumeState;
use mio_sources::local::{DirEntry, EntryKind};
use slint::{ComponentHandle, Image, SharedString};

fn range_items(pages: usize, on: usize, total: usize) -> Vec<FilterItem> {
    (0..pages)
        .map(|page| FilterItem {
            label: format!(
                "{}-{}",
                page * PER_PAGE + 1,
                ((page + 1) * PER_PAGE).min(total)
            )
            .into(),
            icon: Image::default(),
            count: SharedString::new(),
            on: page == on,
            disabled: false,
            dot: 0,
        })
        .collect()
}

impl App {
    pub(crate) fn sync_series(&mut self) {
        let Some(ui) = self.ui() else { return };
        let browse = ui.global::<Browse>();
        let old = browse.get_series();
        let data = match self.screen {
            Screen::Series => {
                if let Some(tab) = self.series.as_ref().map(|state| state.controls.tab) {
                    let len = self.series_tab_len(tab);
                    if let Some(state) = &mut self.series {
                        state.controls.other.resize(len);
                    }
                }
                self.series_data(&old)
            }
            Screen::Preview => self.preview_data(&old),
            _ => return,
        };
        if let Some(data) = data {
            browse.set_series(data);
            self.set_series_focus(&browse);
        }
    }

    fn set_series_focus(&self, browse: &Browse) {
        let Some(controls) = self.series_controls() else {
            return;
        };
        browse.set_series_focus(match controls.focus {
            Focus::Actions => 0,
            Focus::Range => 1,
            Focus::Episodes => 2,
            Focus::Tabs => 3,
            Focus::Synopsis => 4,
        });
        browse.set_series_synopsis_open(controls.synopsis_open);
        browse.set_series_action(controls.action as i32);
        browse.set_series_episode(controls.selected() as i32);
    }

    fn sync_series_focus(&self) {
        if let Some(ui) = self.ui() {
            self.set_series_focus(&ui.global::<Browse>());
        }
    }

    fn series_controls(&self) -> Option<&SeriesNav> {
        match self.screen {
            Screen::Series => self.series.as_ref().map(|state| &state.controls),
            Screen::Preview => self.preview.as_ref().map(|state| &state.controls),
            _ => None,
        }
    }

    fn series_controls_mut(&mut self) -> Option<&mut SeriesNav> {
        match self.screen {
            Screen::Series => self.series.as_mut().map(|state| &mut state.controls),
            Screen::Preview => self.preview.as_mut().map(|state| &mut state.controls),
            _ => None,
        }
    }

    fn local_series_show(&self) -> Option<&Show> {
        let series = self.library.series.get(self.series.as_ref()?.index)?;
        self.meta.data.series(series)
    }

    fn detail_show(&self) -> Option<&Show> {
        match self.screen {
            Screen::Series => self.local_series_show(),
            Screen::Preview => self.meta.data.by_id(self.preview.as_ref()?.id),
            _ => None,
        }
    }

    pub(crate) fn series_remote(&self, series: &Series) -> Vec<Remote> {
        if !self.has_sources() {
            return Vec::new();
        }
        let mut seasons: Vec<u32> = series
            .episodes
            .iter()
            .map(|e| e.parsed.season.unwrap_or(1).max(1))
            .collect();
        seasons.sort_unstable();
        seasons.dedup();
        seasons
            .into_iter()
            .filter_map(|season| {
                let id = self.meta.data.season_entry(series, season)?.id;
                let show = self
                    .meta
                    .data
                    .full(id)
                    .filter(|s| s.full && !s.is_movie())?;
                remote_of(season, show)
            })
            .collect()
    }

    pub(crate) fn series_rows_changed(&mut self) {
        let Some(index) = self.series.as_ref().map(|s| s.index) else {
            return;
        };
        let Some(series) = self.library.series.get(index) else {
            return;
        };
        let remote = self.series_remote(series);
        if let Some(state) = &mut self.series {
            state.reopen(series, &*self.store, remote);
        }
        self.apply_series_list();
    }

    fn row_number(&self, series: &Series, at: usize) -> String {
        let episode = &series.episodes[at];
        self.meta
            .data
            .entry_number(series, episode)
            .map_or_else(|| episode_number(episode, at), |n| n.to_string())
    }

    fn series_start(&self) -> Option<usize> {
        let state = self.series.as_ref()?;
        let series = self.library.series.get(state.index)?;
        let all_watched = !state.states.is_empty()
            && state
                .states
                .iter()
                .all(|s| matches!(s, ResumeState::Watched));
        if !all_watched {
            return Some(state.current());
        }
        Some(
            state
                .rows
                .iter()
                .position(|row| match row {
                    Row::Local(at) => self
                        .row_number(series, *at)
                        .chars()
                        .all(|c| c.is_ascii_digit()),
                    Row::Remote { .. } => true,
                })
                .unwrap_or(0),
        )
    }

    fn series_data(&self, old: &SeriesData) -> Option<SeriesData> {
        let state = self.series.as_ref()?;
        let series = self.library.series.get(state.index)?;
        let watched = state.watched();
        let current = self.series_start()?;
        let controls = &state.controls;
        let (first, last) = controls.page();
        let show = self.meta.data.series(series);
        if controls.tab == 3 {
            self.queue_series_file_details(state, series);
        } else {
            self.files.queue_details(
                state.rows[first..last]
                    .iter()
                    .filter_map(|row| match *row {
                        Row::Local(at) => Some(&series.episodes[at].file),
                        _ => None,
                    })
                    .filter(|file| torrent_source(&file.path).is_none())
                    .map(|file| (file.path.as_path(), file.size, file.modified)),
            );
        }
        let episodes: Vec<EpisodeData> = (first..last)
            .map(|i| {
                let probed = match state.rows[i] {
                    Row::Local(at) => {
                        let file = &series.episodes[at].file;
                        self.files.detail(&file.path, file.size, file.modified)
                    }
                    _ => None,
                };
                let (quality, audio) = probed.map_or_else(Default::default, |info| {
                    (quality_tag(info), languages_tag(info))
                });
                let file_minutes = probed
                    .and_then(|info| info.duration)
                    .filter(|d| *d > 0.0)
                    .map(|d| (d / 60.0).round().max(1.0) as u32);
                let (number, season_show, info) = match state.rows[i] {
                    Row::Local(at) => {
                        let episode = &series.episodes[at];
                        let (season_show, info) = self
                            .meta
                            .data
                            .episode(series, episode)
                            .map_or((None, None), |(s, info)| (Some(s), info));
                        (self.row_number(series, at), season_show, info)
                    }
                    Row::Remote {
                        show: id,
                        episode: n,
                    } => {
                        let season_show = self.meta.data.by_id(id);
                        (
                            n.to_string(),
                            season_show,
                            season_show.and_then(|s| s.episode(n)),
                        )
                    }
                };
                let movie = season_show.filter(|s| s.is_movie());
                let episode = self.episode_details(info, season_show, number, file_minutes, movie);
                EpisodeData {
                    quality: quality.into(),
                    audio: audio.into(),
                    left: state.left(i).into(),
                    torrent: match state.rows[i] {
                        Row::Local(at) => torrent_source(&series.episodes[at].file.path).is_some(),
                        Row::Remote { .. } => false,
                    },
                    watched: matches!(state.states.get(i), Some(ResumeState::Watched)),
                    current: i == current,
                    progress: if i == current {
                        state.progress(i)
                    } else {
                        -1.0
                    },
                    ..episode
                }
            })
            .collect();

        use crate::models::reuse;
        let files = if controls.tab == 3 {
            series
                .episodes
                .iter()
                .map(|episode| self.series_file(episode))
                .collect()
        } else {
            Vec::new()
        };
        Some(SeriesData {
            primary: match state.rows.get(current) {
                _ if !state.states.is_empty()
                    && state
                        .states
                        .iter()
                        .all(|s| matches!(s, ResumeState::Watched)) =>
                {
                    SharedString::from("Watch again")
                }
                None => SharedString::from("Continue"),
                Some(Row::Local(at)) => {
                    let number = self.row_number(series, *at);
                    if number.chars().all(|c| c.is_ascii_digit()) {
                        format!("Continue episode {number}").into()
                    } else if let Some(rest) = number.strip_prefix("SPECIAL") {
                        format!("Continue special{rest}").into()
                    } else {
                        format!("Continue {number}").into()
                    }
                }
                Some(Row::Remote { episode, .. }) => format!("Continue episode {episode}").into(),
            },
            progress: format!("Watching {watched}/{}", state.rows.len()).into(),
            sources: reuse(&old.sources, self.series_sources(series)),
            files: reuse(&old.files, files),
            filler: self.series_has_filler(series),
            episodes: reuse(&old.episodes, episodes),
            ..self.series_view(old, controls, show, Some(series), 0)
        })
    }

    pub(crate) fn episode_details(
        &self,
        info: Option<&EpisodeInfo>,
        show: Option<&Show>,
        number: String,
        file_minutes: Option<u32>,
        movie: Option<&Show>,
    ) -> EpisodeData {
        let filler = info.is_some_and(|episode| episode.filler);
        EpisodeData {
            number: number.into(),
            thumb: match info
                .map(|episode| episode.image.as_str())
                .filter(|image| !image.is_empty())
            {
                Some(image) => self.meta.data.image(image, ArtKind::Still),
                None => movie.map_or_else(Image::default, |show| {
                    self.meta.data.image(&show.banner, ArtKind::Banner)
                }),
            },
            warn: if filler {
                "Filler".into()
            } else {
                SharedString::new()
            },
            tag: if info.is_some_and(|episode| episode.recap) {
                "Recap".into()
            } else {
                SharedString::new()
            },
            faded: filler && self.prefs.dim_filler,
            label: info
                .map(|episode| episode.title.as_str())
                .filter(|title| !title.is_empty())
                .or_else(|| movie.map(Show::title))
                .unwrap_or_default()
                .into(),
            synopsis: info
                .map(|episode| episode.synopsis.as_str())
                .filter(|synopsis| !synopsis.is_empty())
                .or_else(|| movie.map(|show| show.description.as_str()))
                .unwrap_or_default()
                .into(),
            minutes: file_minutes
                .or(info.and_then(|episode| episode.minutes))
                .or(show.and_then(|show| show.duration))
                .map_or_else(SharedString::new, |minutes| format!("{minutes} min").into()),
            ..EpisodeData::default()
        }
    }

    pub(crate) fn series_view(
        &self,
        old: &SeriesData,
        controls: &SeriesNav,
        show: Option<&Show>,
        series: Option<&Series>,
        preview_id: i64,
    ) -> SeriesData {
        use crate::models::reuse;

        let local = series.is_some();
        let tab = controls.tab;
        let count = series.map_or(controls.episodes.len(), |series| series.episodes.len());
        let title = show.map_or_else(
            || series.map_or("", |series| series.title.as_str()),
            Show::title,
        );
        let art_title = series.map_or(title, |series| series.title.as_str());
        let (c1, c2) = art::colors(art_title);
        let (list_status, list_line, my_score) =
            self.list_summary(show.map(|s| s.id), show.and_then(|s| s.episodes));
        let account = show.is_some() && !self.list_accounts().is_empty();
        let facts = match show {
            Some(show) => series_facts(show, count),
            None if local => vec![
                crate::home::format_of(count).to_string(),
                crate::fmt::count(count, "episode"),
            ],
            None => Vec::new(),
        };
        let note = if local && matches!(tab, 0 | 3) {
            ""
        } else {
            let listed = if tab == 0 {
                count.max(usize::from(show.is_some_and(|show| {
                    show.next_episode.zip(show.next_airing).is_some()
                })))
            } else {
                controls.other.len()
            };
            self.tab_note(tab, preview_id, show, listed)
        };
        SeriesData {
            list_status,
            list_line: if account && list_status == 0 {
                "Add to list".into()
            } else {
                list_line
            },
            my_score,
            account,
            favourite: show.map_or(0, |s| self.favourite_state(s.id)),
            title: title.into(),
            banner: show.map_or_else(Image::default, |s| {
                self.meta.data.image(&s.banner, ArtKind::Banner)
            }),
            cover: show.map_or_else(Image::default, |s| {
                self.meta.data.image(&s.cover, ArtKind::Cover)
            }),
            native: show.map_or_else(String::new, Show::alt_titles).into(),
            score: show.map_or_else(String::new, Show::score_label).into(),
            facts: reuse(
                &old.facts,
                facts.into_iter().map(SharedString::from).collect(),
            ),
            genres: reuse(
                &old.genres,
                show.into_iter()
                    .flat_map(|s| s.genres.iter().take(3).map(|genre| genre.as_str().into()))
                    .collect(),
            ),
            synopsis: show.map_or("", |s| s.description.as_str()).into(),
            c1: art::color(c1),
            c2: art::color(c2),
            initials: art::initials(art_title).into(),
            tabs: reuse(&old.tabs, self.tab_items(tab, show, local.then_some(count))),
            ranges: reuse(
                &old.ranges,
                range_items(controls.pages(), controls.range(), controls.episodes.len()),
            ),
            range: controls.range() as i32,
            range_shown: (local || tab == 0) && controls.range_shown(),
            skip_filler: self.prefs.skip_filler,
            local,
            tab: tab as i32,
            related: reuse(
                &old.related,
                show.map_or_else(Vec::new, |s| self.related_cards(s)),
            ),
            related_hl: show
                .and_then(|s| s.related.iter().position(|r| r.relation == "SEQUEL"))
                .map_or(-1, |i| i as i32),
            recommended: reuse(
                &old.recommended,
                show.filter(|_| tab == 1)
                    .map_or_else(Vec::new, |s| self.recommended_cards(s.id)),
            ),
            characters: reuse(
                &old.characters,
                show.map_or_else(Vec::new, |s| self.character_data(s)),
            ),
            note: note.into(),
            ..SeriesData::default()
        }
    }

    pub(crate) fn series_tab_picked(&mut self, tab: usize) {
        if self.ignore_input {
            return;
        }
        let tab = tab.min(self.last_series_tab());
        let Some(controls) = self.series_controls_mut() else {
            return;
        };
        let old = (controls.tab, controls.range());
        controls.focus = Focus::Tabs;
        self.change_series_tab(tab);
        if self
            .series_controls()
            .is_some_and(|c| (c.tab, c.range()) != old)
        {
            self.sync_series();
        } else {
            self.sync_series_focus();
        }
    }

    fn last_series_tab(&self) -> usize {
        usize::from(
            self.screen == Screen::Series
                && self
                    .series
                    .as_ref()
                    .and_then(|state| self.library.series.get(state.index))
                    .is_some_and(|series| !series.episodes.is_empty()),
        ) + 2
    }

    fn change_series_tab(&mut self, tab: usize) {
        let preview = self.screen == Screen::Preview;
        if let Some(controls) = self.series_controls_mut() {
            controls.tab = tab;
            controls.other.select(0);
            if preview {
                controls.episodes.select(0);
            }
        }
    }

    pub(crate) fn show_tab_len(&self, show: Option<&Show>, tab: usize) -> usize {
        match tab {
            1 => show.map_or(0, |show| self.related_rows(show).iter().sum()),
            2 => show.map_or(0, |show| show.characters.len()),
            _ => 0,
        }
    }

    fn series_tab_len(&self, tab: usize) -> usize {
        if tab == 3 {
            self.series
                .as_ref()
                .and_then(|state| self.library.series.get(state.index))
                .map_or(0, |series| series.episodes.len())
        } else {
            self.show_tab_len(self.local_series_show(), tab)
        }
    }

    fn queue_series_file_details(&self, state: &SeriesState, series: &Series) {
        let start = state.controls.other.index().saturating_sub(8);
        self.files.queue_details(
            series
                .episodes
                .iter()
                .skip(start)
                .take(64)
                .map(|episode| &episode.file)
                .filter(|file| torrent_source(&file.path).is_none())
                .map(|file| (file.path.as_path(), file.size, file.modified)),
        );
    }

    fn series_file(&self, episode: &Episode) -> FileData {
        let path = &episode.file.path;
        let name = crate::fmt::file_name(path);
        let entry = DirEntry {
            name: name.clone(),
            path: path.clone(),
            kind: EntryKind::Video,
            size: episode.file.size,
            files: 0,
            folders: 0,
            counts_known: false,
            modified: episode.file.modified,
            hidden: false,
            unreadable: false,
        };
        let (tag, tag_kind) = crate::browser::watch_tag(path, &*self.store);
        let watched = tag_kind == "ok";
        FileData {
            title: name.into(),
            meta: video_meta(&entry, self.files.detail(path, entry.size, entry.modified)).into(),
            kind: 1,
            accent: !watched,
            tag: tag.into(),
            tag_kind: tag_kind.into(),
            tag_icon: if watched {
                icon("check")
            } else {
                Default::default()
            },
        }
    }

    fn series_sources(&self, series: &Series) -> Vec<SourceData> {
        let mut out = Vec::new();
        let roots = self.library_roots();
        let (streamed, local): (Vec<&Episode>, Vec<&Episode>) = series
            .episodes
            .iter()
            .partition(|e| torrent_source(&e.file.path).is_some());
        let in_torrents = if streamed.is_empty() {
            String::new()
        } else {
            format!(", {} via torrent", streamed.len())
        };
        if let Some(path) = local.first().map(|e| &e.file.path) {
            let name = crate::rematch::root_of(path, &roots)
                .map(|r| r.name.clone())
                .or_else(|| {
                    path.parent()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| "This PC".to_string());
            out.push(SourceData {
                local: true,
                title: name.into(),
                subtitle: format!(
                    "{}, {} {}{in_torrents}",
                    series.title,
                    local.len(),
                    if local.len() == 1 { "file" } else { "files" }
                )
                .into(),
            });
        } else {
            let sources: Vec<&Path> = streamed
                .iter()
                .filter_map(|e| torrent_source(&e.file.path))
                .collect();
            if let Some(first) = sources.first() {
                let title = if sources.iter().all(|s| s == first) {
                    crate::fmt::file_name(first)
                } else {
                    "Torrent files".to_string()
                };
                out.push(SourceData {
                    local: false,
                    title: title.into(),
                    subtitle: format!(
                        "{}, {}",
                        series.title,
                        crate::fmt::count(streamed.len(), "episode")
                    )
                    .into(),
                });
            }
        }
        let show = self.meta.data.series(series);
        out.push(
            self.torrent_source(
                show.map(|s| s.id),
                show.and_then(|s| s.episodes)
                    .unwrap_or(series.episodes.len() as u32),
            ),
        );
        out
    }

    pub(crate) fn torrent_source(&self, show: Option<i64>, episodes: u32) -> SourceData {
        if !self.has_sources() {
            return SourceData {
                title: "No torrent sources".into(),
                subtitle: "Add one in Settings → Extensions".into(),
                local: false,
            };
        }
        let names = show
            .and_then(|id| self.find.answered.get(&id))
            .cloned()
            .unwrap_or_else(|| self.enabled_source_names());
        SourceData {
            title: "Torrent sources".into(),
            subtitle: format!("{}, {episodes} episodes", names.join(", ")).into(),
            local: false,
        }
    }

    pub(crate) fn action_order(&self, show: Option<i64>, local: bool) -> Vec<usize> {
        let account = show.is_some() && !self.list_accounts().is_empty();
        let mut order = Vec::new();
        if local {
            order.push(0);
        }
        if local || account {
            order.push(1);
        }
        if show.is_some_and(|id| account && self.list_entry(id).is_some()) {
            order.push(4);
        }
        if show.is_some_and(|id| self.favourite_state(id) > 0) {
            order.push(5);
        }
        order.extend([2, 3]);
        order
    }

    pub(crate) fn series_source_picked(&mut self, index: usize) {
        if self.screen == Screen::Preview || index > 0 {
            self.series_action(2);
        }
    }

    pub(crate) fn input_series(&mut self, input: Input) -> Option<Action> {
        let Some(controls) = self.series_controls() else {
            return Some(Action::Back);
        };
        let local = self.screen == Screen::Series;
        if local
            && self
                .series
                .as_ref()
                .and_then(|s| self.library.series.get(s.index))
                .is_none()
        {
            return Some(Action::Back);
        }
        let tab = controls.tab;
        let focus = controls.focus;
        let order = if focus == Focus::Actions && matches!(input.key, Key::Left | Key::Right) {
            self.action_order(
                self.preview_id()
                    .or_else(|| self.detail_show().map(|show| show.id)),
                local,
            )
        } else {
            Vec::new()
        };
        let rows = if focus == Focus::Episodes && tab == 1 {
            self.detail_show()
                .map_or([0; 2], |show| self.related_rows(show))
        } else {
            [0; 2]
        };
        let cols = if focus == Focus::Episodes && tab == 2 {
            self.page_cols(320.0)
        } else {
            1
        };
        let long = focus == Focus::Actions && input.key == Key::Up && self.synopsis_long();
        let controls = self.series_controls_mut()?;
        match series_key(controls, input, local, long, &order, rows, cols) {
            SeriesKey::None => {}
            SeriesKey::Back => return Some(Action::Back),
            SeriesKey::Data => self.sync_series(),
            SeriesKey::Focus => {
                if tab == 3
                    && focus == Focus::Episodes
                    && let Some(state) = &self.series
                    && let Some(series) = self.library.series.get(state.index)
                {
                    self.queue_series_file_details(state, series);
                }
                self.sync_series_focus();
            }
            SeriesKey::Tab => {
                let next = if input.key == Key::Left {
                    tab.saturating_sub(1)
                } else {
                    (tab + 1).min(self.last_series_tab())
                };
                if next != tab {
                    self.change_series_tab(next);
                    self.sync_series();
                }
            }
            SeriesKey::Action => {
                let index = controls.action;
                self.series_action(index);
            }
            SeriesKey::Episode => {
                let index = controls.selected();
                self.series_item_picked(index);
            }
        }
        None
    }

    fn preview_id(&self) -> Option<i64> {
        self.preview
            .as_ref()
            .filter(|_| self.screen == Screen::Preview)
            .map(|p| p.id)
    }

    pub(crate) fn series_action(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
        let Some(controls) = self.series_controls_mut() else {
            return;
        };
        controls.action = index;
        self.sync_series_focus();
        let preview = self.preview_id();
        let show = self.detail_show();
        let target = match preview {
            Some(id) => Some(super::super::listui::ListTarget::find(show, id)),
            None => show.map(super::super::listui::ListTarget::of),
        };
        match index {
            0 if self.screen == Screen::Series => {
                let start = self.series_start().unwrap_or(0);
                if let Some(state) = &mut self.series
                    && let Some(series) = self.library.series.get(state.index)
                {
                    let range = state.controls.range();
                    state.controls.episodes.select(start);
                    match state.activate(start % PER_PAGE, series) {
                        Some(action) => self.handle(action),
                        None if state.controls.range() != range => self.sync_series(),
                        None => self.sync_series_focus(),
                    }
                }
            }
            1 => match target {
                Some(target) if !self.list_accounts().is_empty() => self.open_list_menu(target),
                _ if self.screen == Screen::Series => {
                    if let Some(state) = &mut self.series {
                        let range = state.controls.range();
                        state.jump_to_current();
                        if state.controls.range() != range {
                            self.sync_series();
                        } else {
                            self.sync_series_focus();
                        }
                    }
                }
                _ => {}
            },
            2 => {
                if let Some(id) = preview {
                    self.preview_find(id);
                } else if let Some((show, episode)) = self
                    .series
                    .as_ref()
                    .and_then(|s| self.find_next_missing(s.index))
                {
                    self.open_find(show, episode, false);
                } else if !self.has_sources() {
                    self.open_extensions_settings();
                }
            }
            3 => self.open_series_menu(),
            4 => {
                if let Some(target) = target {
                    self.open_edit(target);
                }
            }
            5 => {
                if let Some(id) = preview.or_else(|| show.map(|show| show.id)) {
                    self.toggle_favourite(id);
                }
            }
            _ => {}
        }
    }

    fn series_has_filler(&self, series: &Series) -> bool {
        let mut seasons: Vec<u32> = series
            .episodes
            .iter()
            .map(|e| e.parsed.season.unwrap_or(1).max(1))
            .collect();
        seasons.dedup();
        seasons.into_iter().any(|season| {
            self.meta
                .data
                .season_entry(series, season)
                .is_some_and(|s| s.episode_info.values().any(|e| e.filler))
        })
    }

    pub(crate) fn series_skip_filler(&mut self) {
        if self.ignore_input || !matches!(self.screen, Screen::Series | Screen::Preview) {
            return;
        }
        self.prefs.skip_filler = !self.prefs.skip_filler;
        self.save_prefs();
        self.sync_series();
    }

    pub(crate) fn series_range_picked(&mut self, page: usize) {
        if self.ignore_input {
            return;
        }
        if let Some(controls) = self.series_controls_mut() {
            let old = controls.range();
            controls.pick_range(page);
            if controls.range() != old {
                self.sync_series();
            } else {
                self.sync_series_focus();
            }
        }
    }

    pub(crate) fn series_synopsis_picked(&mut self) {
        if self.ignore_input {
            return;
        }
        if let Some(controls) = self.series_controls_mut() {
            controls.toggle_synopsis();
            self.sync_series_focus();
        }
    }

    pub(crate) fn synopsis_long(&self) -> bool {
        self.ui()
            .is_some_and(|ui| ui.global::<Browse>().get_series_synopsis_long())
    }

    pub(crate) fn series_item_picked(&mut self, local: usize) {
        if self.ignore_input {
            return;
        }
        let Some(controls) = self.series_controls_mut() else {
            return;
        };
        let tab = controls.tab;
        let index = controls.range() * PER_PAGE + local;
        controls.focus = Focus::Episodes;
        if tab != 0 {
            controls.other.select(local);
        } else if index < controls.page().1 {
            controls.episodes.select(index);
        }
        let action = match tab {
            0 => match self.preview_id() {
                Some(id) if self.has_sources() => Some(Action::Find {
                    show: id,
                    episode: index as u32 + 1,
                    auto: true,
                }),
                Some(_) => None,
                None => self
                    .series
                    .as_ref()
                    .and_then(|state| state.activate(local, self.library.series.get(state.index)?)),
            },
            1 => self
                .detail_show()
                .and_then(|show| self.related_id(show, local))
                .map(Action::OpenShow),
            3 => self.series.as_ref().and_then(|state| {
                let episode = self.library.series.get(state.index)?.episodes.get(local)?;
                Some(Action::Play {
                    path: episode.file.path.clone(),
                    series: Some(state.index),
                })
            }),
            _ => None,
        };
        if let Some(action) = action {
            self.handle(action);
        } else {
            self.sync_series_focus();
        }
    }

    pub(crate) fn series_back(&mut self) {
        if self.ignore_input || !matches!(self.screen, Screen::Series | Screen::Preview) {
            return;
        }
        self.handle(Action::Back);
    }

    pub(crate) fn open_mark_watched(&mut self, title: &str, action: Action) {
        self.overlays.push_modal(
            Modal::new(
                Kind::Info,
                "circle-check",
                format!("Mark {title} as watched?"),
                "Mark all watched",
                Some(action),
            )
            .secondary("Cancel", None)
            .key("mark-watched"),
        );
        self.sync_overlays();
    }

    pub(crate) fn mark_show_watched(&mut self, show: i64) {
        let Some(count) = self
            .meta
            .data
            .by_id(show)
            .map(super::super::preview::episode_count)
        else {
            return;
        };
        self.save_show_watched(show, count as u32);
        self.rebuild_home();
        self.show_screen();
    }

    fn save_show_watched(&mut self, show: i64, count: u32) {
        let title = self
            .meta
            .data
            .by_id(show)
            .map_or_else(String::new, |s| s.title().to_owned());
        let now = mio_util::time::unix_now();
        for episode in 1..=count {
            let key = mio_core::media::MediaKey::al(show, episode);
            let duration = self
                .store
                .watch(&key)
                .ok()
                .flatten()
                .map_or(0.0, |r| r.duration);
            let duration = mio_core::resume::watched_duration(duration);
            let record = mio_store::WatchRecord {
                key,
                title: title.clone(),
                position: duration,
                duration,
                updated_at: now,
            };
            self.persisted("progress", self.store.save_watch(&record));
        }
    }

    pub(crate) fn mark_series_watched(&mut self, index: usize) {
        let Some(series) = self.library.series.get(index) else {
            return;
        };
        let now = mio_util::time::unix_now();
        for episode in &series.episodes {
            let key = episode.file.key();
            let known = self
                .store
                .watch(&key)
                .ok()
                .flatten()
                .map_or(0.0, |r| r.duration);
            let duration = mio_core::resume::watched_duration(known);
            let record = mio_store::WatchRecord {
                key,
                title: crate::fmt::display_title(&episode.file.path),
                position: duration,
                duration,
                updated_at: now,
            };
            self.persisted("progress", self.store.save_watch(&record));
        }
        let remote = self
            .library
            .series
            .get(index)
            .map(|s| self.series_remote(s))
            .unwrap_or_default();
        for r in &remote {
            self.save_show_watched(r.show, r.count);
        }
        if let (Some(state), Some(series)) = (&mut self.series, self.library.series.get(index)) {
            let nav = state.controls.episodes.index();
            *state = SeriesState::open(index, series, &*self.store, remote);
            state.controls.episodes.select(nav);
        }
        self.apply_series_list();
        self.rebuild_library();
        self.rebuild_home();
        self.sync_series();
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SeriesKey {
    None,
    Focus,
    Data,
    Back,
    Tab,
    Action,
    Episode,
}

fn next_action(from: usize, forward: bool, order: &[usize]) -> usize {
    let at = order.iter().position(|a| *a == from).unwrap_or(0);
    let len = order.len();
    order[if forward {
        (at + 1) % len
    } else {
        (at + len - 1) % len
    }]
}

fn series_key(
    nav: &mut SeriesNav,
    input: Input,
    local: bool,
    long: bool,
    order: &[usize],
    rows: [usize; 2],
    cols: usize,
) -> SeriesKey {
    use Focus::*;
    use Key::*;

    if input.is_back() {
        return SeriesKey::Back;
    }
    let before = (nav.focus, nav.action, nav.selected(), nav.synopsis_open);
    let range = nav.range();
    let above_episodes = if nav.tab == 0 && nav.range_shown() {
        Range
    } else {
        Tabs
    };
    match (nav.focus, input.key) {
        (Actions, Left | Right) => nav.action = next_action(nav.action, input.key == Right, order),
        (Actions, Up) if long => nav.focus = Synopsis,
        (Actions, Down) => nav.focus = Tabs,
        (Actions, Enter | Space) => return SeriesKey::Action,
        (Synopsis, Enter | Space) => nav.toggle_synopsis(),
        (Synopsis, Down) | (Tabs, Up) => nav.focus = Actions,
        (Tabs, Left | Right) => return SeriesKey::Tab,
        (Tabs, Down) if above_episodes == Range => nav.focus = Range,
        (Tabs, Down) => nav.focus = Episodes,
        (Range, Left | Right) => {
            let delta = if input.key == Left { -1 } else { 1 };
            let next = if local {
                (range as isize + delta).rem_euclid(nav.pages() as isize) as usize
            } else {
                range.saturating_add_signed(delta)
            };
            nav.pick_range(next);
        }
        (Range, Up) => nav.focus = Tabs,
        (Range, Down) => nav.focus = Episodes,
        (Episodes, Enter | Space) if nav.tab != 2 => return SeriesKey::Episode,
        (Episodes, Up) if nav.tab == 0 && nav.selected() == 0 => nav.focus = above_episodes,
        (Episodes, _) if nav.tab == 0 && local => {
            nav.episodes.apply(input);
        }
        (Episodes, Left | Right | Up | Down) => {
            let list = if nav.tab == 0 {
                &mut nav.episodes
            } else {
                &mut nav.other
            };
            let next = if nav.tab == 1 {
                crate::grid::rows_step(list.index(), &rows, input.key)
            } else {
                crate::grid::grid_step(list.index(), list.len(), cols, input.key)
            };
            if let Some(next) = next {
                list.select(next);
            } else {
                nav.focus = Tabs;
            }
        }
        _ => {}
    }
    if range != nav.range() {
        SeriesKey::Data
    } else if before != (nav.focus, nav.action, nav.selected(), nav.synopsis_open) {
        SeriesKey::Focus
    } else {
        SeriesKey::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_core::library::build_library;
    use mio_core::media::FileEntry;
    use mio_store::MemoryStore;
    use std::path::PathBuf;

    pub(super) fn series() -> Series {
        let library = build_library((1..=3).map(|n| FileEntry {
            path: PathBuf::from(format!("D:/anime/[G] Show - {n:02}.mkv")),
            size: 1,
            modified: 0,
        }));
        library.series.into_iter().next().unwrap()
    }

    #[test]
    fn up_from_the_buttons_reaches_see_more_only_when_the_text_runs_long() {
        let show = series();
        let mut state = SeriesState::open(0, &show, &MemoryStore::new(), Vec::new());
        state.controls.focus = Focus::Actions;
        series_key(
            &mut state.controls,
            Input::plain(Key::Up),
            true,
            false,
            &[0, 1, 3],
            [0; 2],
            1,
        );
        assert_eq!(state.controls.focus, Focus::Actions);
        series_key(
            &mut state.controls,
            Input::plain(Key::Up),
            true,
            true,
            &[0, 1, 3],
            [0; 2],
            1,
        );
        assert_eq!(state.controls.focus, Focus::Synopsis);
    }

    #[test]
    fn only_a_page_change_requires_rebuilding_the_episode_model() {
        for local in [true, false] {
            let mut nav = SeriesNav {
                episodes: crate::nav::ListNav::new(PER_PAGE + 3),
                ..SeriesNav::default()
            };
            let step = |nav: &mut SeriesNav, key| {
                series_key(nav, Input::plain(key), local, false, &[], [0; 2], 1)
            };
            assert_eq!(step(&mut nav, Key::Down), SeriesKey::Focus);
            nav.episodes.select(PER_PAGE - 1);
            assert_eq!(step(&mut nav, Key::Down), SeriesKey::Data);
            assert_eq!((nav.range(), nav.selected()), (1, 0));
            assert_eq!(step(&mut nav, Key::Up), SeriesKey::Focus);
            assert_eq!(nav.focus, Focus::Range);
            assert_eq!(
                step(&mut nav, Key::Right),
                if local {
                    SeriesKey::Data
                } else {
                    SeriesKey::None
                }
            );
        }
    }

    #[test]
    fn list_progress_ticks_local_and_remote_episodes_and_moves_continue() {
        let show = series();
        let remote = vec![crate::series::Remote {
            season: 1,
            show: 42,
            count: 5,
        }];
        let store = MemoryStore::new();
        let mut state = SeriesState::open(0, &show, &store, remote);
        assert_eq!(state.rows.len(), 5);
        assert_eq!(state.current(), 0);
        state.apply_list(&show, |_| None, |id, n| id == 42 && n <= 4, |_| false);
        assert_eq!(state.watched(), 4);
        assert_eq!(state.current(), 4);
        assert_eq!(state.controls.episodes.index(), 4);
        state.apply_list(&show, |_| None, |_, _| false, |_| false);
        assert_eq!(state.watched(), 4);
    }

    #[test]
    fn enter_opens_and_closes_the_description_and_down_leaves_it() {
        let show = series();
        let mut state = SeriesState::open(0, &show, &MemoryStore::new(), Vec::new());
        state.controls.focus = Focus::Synopsis;
        series_key(
            &mut state.controls,
            Input::plain(Key::Enter),
            true,
            true,
            &[0, 1, 3],
            [0; 2],
            1,
        );
        assert!(state.controls.synopsis_open);
        series_key(
            &mut state.controls,
            Input::plain(Key::Space),
            true,
            true,
            &[0, 1, 3],
            [0; 2],
            1,
        );
        assert!(!state.controls.synopsis_open);
        series_key(
            &mut state.controls,
            Input::plain(Key::Down),
            true,
            true,
            &[0, 1, 3],
            [0; 2],
            1,
        );
        assert_eq!(state.controls.focus, Focus::Actions);
    }
}
