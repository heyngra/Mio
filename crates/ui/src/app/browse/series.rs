use std::path::Path;

use super::super::App;
use super::cards::episode_number;
use super::cards::series_facts;
use super::cards::strings;
use crate::art;
use crate::browser::{languages_tag, quality_tag, video_meta};
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::nav::ListNav;
use crate::overlays::{Kind, Modal};
use crate::screen::{Action, Screen};
use crate::series::{Focus as SeriesFocus, PER_PAGE, Remote, Row, SeriesState, remote_of};
use crate::{Browse, EpisodeData, FileData, FilterItem, SeriesData, SourceData};
use mio_anilist::{ArtKind, Show};
use mio_core::library::{Episode, Series, torrent_source};
use mio_core::resume::ResumeState;
use mio_sources::local::{DirEntry, EntryKind};
use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};

pub(crate) struct SeriesParts<'a> {
    pub show: Option<&'a Show>,
    pub title: &'a str,
    pub art_title: &'a str,
    pub banner: Image,
    pub cover: Image,
    pub facts: Vec<String>,
    pub primary: SharedString,
    pub progress: SharedString,
    pub sources: Vec<SourceData>,
    pub tabs: ModelRc<FilterItem>,
    pub files: ModelRc<FileData>,
    pub ranges: Vec<FilterItem>,
    pub range: usize,
    pub range_shown: bool,
    pub filler: bool,
    pub episodes: Vec<EpisodeData>,
    pub local: bool,
    pub play: bool,
    pub tab: usize,
    pub note: SharedString,
}

pub(crate) fn range_items(pages: usize, on: usize, total: usize) -> Vec<FilterItem> {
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
    pub(crate) fn sync_series(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(data) = self.series_data() else {
            return;
        };
        let state = self.series.as_ref();
        let ui_data = ui.global::<Browse>();
        ui_data.set_series(crate::models::series(&ui_data.get_series(), data));
        ui_data.set_series_focus(match state.map(|s| s.focus) {
            Some(SeriesFocus::Actions) => 0,
            Some(SeriesFocus::Range) => 1,
            Some(SeriesFocus::Tabs) => 3,
            Some(SeriesFocus::Synopsis) => 4,
            _ => 2,
        });
        ui_data.set_series_synopsis_open(state.is_some_and(|s| s.synopsis_open));
        ui_data.set_series_action(state.map_or(0, |s| s.action as i32));
        ui_data.set_series_episode(state.map_or(0, |s| if s.tab == 0 { s.local() } else { s.other.index() } as i32));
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

    pub(super) fn series_data(&self) -> Option<SeriesData> {
        let state = self.series.as_ref()?;
        let series = self.library.series.get(state.index)?;
        let total = series.episodes.len();
        let watched = state.watched();
        let current = self.series_start()?;
        let (first, last) = state.page();
        let show = self.meta.data.series(series);
        let banner = show.map_or_else(Image::default, |s| {
            self.meta.data.image(&s.banner, ArtKind::Banner)
        });
        let cover = show.map_or_else(Image::default, |s| {
            self.meta.data.image(&s.cover, ArtKind::Cover)
        });

        let facts: Vec<String> = match show {
            Some(show) => series_facts(show, total),
            None => vec![
                crate::home::format_of(total).to_string(),
                crate::fmt::count(total, "episode"),
            ],
        };
        let sources = self.series_sources(series);
        let ranges = range_items(state.pages(), state.range, state.rows.len());
        if state.tab == 3 {
            let start = state.other.index().saturating_sub(8);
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
                let filler = info.is_some_and(|e| e.filler);
                let minutes = file_minutes
                    .or(info.and_then(|e| e.minutes))
                    .or(season_show.and_then(|s| s.duration))
                    .map_or_else(SharedString::new, |m| format!("{m} min").into());
                EpisodeData {
                    number: number.into(),
                    thumb: match (info.map(|e| e.image.as_str()), movie) {
                        (Some(image), _) if !image.is_empty() => {
                            self.meta.data.image(image, ArtKind::Still)
                        }
                        (_, Some(show)) => self.meta.data.image(&show.banner, ArtKind::Banner),
                        _ => Image::default(),
                    },
                    warn: if filler {
                        "Filler".into()
                    } else {
                        SharedString::new()
                    },
                    tag: if info.is_some_and(|e| e.recap) {
                        "Recap".into()
                    } else {
                        SharedString::new()
                    },
                    faded: filler && self.prefs.dim_filler,
                    label: match (info.map(|e| e.title.as_str()), movie) {
                        (Some(title), _) if !title.is_empty() => title.into(),
                        (_, Some(show)) => show.title().into(),
                        _ => SharedString::new(),
                    },
                    synopsis: match (info.map(|e| e.synopsis.as_str()), movie) {
                        (Some(synopsis), _) if !synopsis.is_empty() => synopsis.into(),
                        (_, Some(show)) => show.description.as_str().into(),
                        _ => SharedString::new(),
                    },
                    minutes,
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
                }
            })
            .collect();

        let (title, art_title) = (
            show.map_or(series.title.as_str(), Show::title),
            series.title.as_str(),
        );
        Some(
            self.series_view(SeriesParts {
                show,
                title,
                art_title,
                banner,
                cover,
                facts,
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
                    Some(Row::Remote { episode, .. }) => {
                        format!("Continue episode {episode}").into()
                    }
                },
                progress: format!("Watching {watched}/{}", state.rows.len()).into(),
                sources,
                tabs: self.tab_items(state.tab, show, Some(series.episodes.len())),
                files: ModelRc::new(VecModel::from(
                    series
                        .episodes
                        .iter()
                        .map(|e| self.series_file(e))
                        .collect::<Vec<FileData>>(),
                )),
                ranges,
                range: state.range,
                range_shown: state.range_shown(),
                filler: self.series_has_filler(series),
                episodes,
                local: true,
                play: false,
                tab: state.tab,
                note: match state.tab {
                    1 => self.tab_note(
                        1,
                        0,
                        show,
                        show.map_or(0, |s| self.related_rows(s).iter().sum()),
                    ),
                    2 => self.tab_note(2, 0, show, show.map_or(0, |s| s.characters.len())),
                    _ => "",
                }
                .into(),
            }),
        )
    }

    pub(crate) fn series_view(&self, p: SeriesParts) -> SeriesData {
        let show = p.show;
        let (c1, c2) = art::colors(p.art_title);
        let (list_status, list_line, my_score) =
            self.list_summary(show.map(|s| s.id), show.and_then(|s| s.episodes));
        let account = show.is_some() && !self.list_accounts().is_empty();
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
            title: p.title.into(),
            banner: p.banner,
            cover: p.cover,
            native: show.map_or_else(String::new, Show::alt_titles).into(),
            score: show.map_or_else(String::new, Show::score_label).into(),
            facts: strings(p.facts),
            genres: strings(
                show.into_iter()
                    .flat_map(|s| s.genres.iter().take(3).cloned()),
            ),
            synopsis: show.map_or("", |s| s.description.as_str()).into(),
            primary: p.primary,
            progress: p.progress,
            c1: art::color(c1),
            c2: art::color(c2),
            initials: art::initials(p.art_title).into(),
            sources: ModelRc::new(VecModel::from(p.sources)),
            tabs: p.tabs,
            files: p.files,
            ranges: ModelRc::new(VecModel::from(p.ranges)),
            range: p.range as i32,
            range_shown: p.range_shown,
            filler: p.filler,
            skip_filler: self.prefs.skip_filler,
            episodes: ModelRc::new(VecModel::from(p.episodes)),
            local: p.local,
            play: p.play,
            tab: p.tab as i32,
            related: ModelRc::new(VecModel::from(
                show.map_or_else(Vec::new, |s| self.related_cards(s)),
            )),
            related_hl: show
                .and_then(|s| s.related.iter().position(|r| r.relation == "SEQUEL"))
                .map_or(-1, |i| i as i32),
            recommended: ModelRc::new(VecModel::from(
                show.filter(|_| p.tab == 1)
                    .map_or_else(Vec::new, |s| self.recommended_cards(s.id)),
            )),
            characters: ModelRc::new(VecModel::from(
                show.map_or_else(Vec::new, |s| self.character_data(s)),
            )),
            note: p.note,
        }
    }

    pub(crate) fn series_tab_picked(&mut self, tab: usize) {
        if self.ignore_input || self.screen != Screen::Series {
            return;
        }
        let len = self.series_tab_len(tab);
        let Some(state) = self.series.as_mut() else {
            return;
        };
        state.tab = tab.min(3);
        state.focus = SeriesFocus::Tabs;
        state.other = ListNav::new(len);
        self.sync_series();
    }

    pub(super) fn series_tab_len(&self, tab: usize) -> usize {
        let show = self
            .series
            .as_ref()
            .and_then(|s| self.library.series.get(s.index))
            .and_then(|s| self.meta.data.series(s));
        match tab {
            1 => show.map_or(0, |s| self.related_rows(s).iter().sum()),
            2 => show.map_or(0, |s| s.characters.len()),
            3 => self
                .series
                .as_ref()
                .and_then(|s| self.library.series.get(s.index))
                .map_or(0, |s| s.episodes.len()),
            _ => 0,
        }
    }

    pub(super) fn series_file(&self, episode: &Episode) -> FileData {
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

    pub(crate) fn series_related_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Series {
            return;
        }
        let id = self
            .series
            .as_ref()
            .and_then(|s| self.library.series.get(s.index))
            .and_then(|s| self.meta.data.series(s))
            .and_then(|s| self.related_id(s, index));
        if let Some(state) = self.series.as_mut() {
            state.focus = SeriesFocus::Episodes;
            state.other.select(index);
        }
        let file = self.series.as_ref().filter(|s| s.tab == 3).and_then(|s| {
            let path = self.library.series.get(s.index)?.episodes.get(index)?;
            Some((path.file.path.clone(), s.index))
        });
        if let Some((path, series)) = file {
            self.handle(Action::Play {
                path,
                series: Some(series),
            });
            return;
        }
        if let Some(id) = id {
            self.open_show(id);
        }
    }

    pub(super) fn input_series_grid(&mut self, input: Input) -> Option<Action> {
        let (tab, len) = {
            let state = self.series.as_ref()?;
            (state.tab, self.series_tab_len(state.tab))
        };
        let rows = self
            .series
            .as_ref()
            .filter(|_| tab == 1)
            .and_then(|s| self.library.series.get(s.index))
            .and_then(|s| self.meta.data.series(s))
            .map(|s| self.related_rows(s))
            .unwrap_or_default();
        let cols = if tab == 3 {
            1
        } else {
            self.page_cols(if tab == 1 { 198.0 } else { 320.0 })
        };
        let state = self.series.as_mut()?;
        state.other.resize(len);
        match input.key {
            Key::Enter | Key::Space if tab == 1 || tab == 3 => {
                let index = state.other.index();
                self.series_related_picked(index);
                return None;
            }
            Key::Escape | Key::Backspace => return Some(Action::Back),
            key if tab == 1 => match crate::grid::rows_step(state.other.index(), &rows, key) {
                Some(next) => state.other.select(next),
                None => state.focus = SeriesFocus::Tabs,
            },
            key => match crate::grid::grid_step(state.other.index(), len, cols, key) {
                Some(next) => state.other.select(next),
                None => state.focus = SeriesFocus::Tabs,
            },
        }
        self.sync_series();
        None
    }

    pub(super) fn series_sources(&self, series: &Series) -> Vec<SourceData> {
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
        if self.ignore_input || self.screen != Screen::Series || index == 0 {
            return;
        }
        self.series_action(2);
    }

    pub(crate) fn input_series(&mut self, input: Input) -> Option<Action> {
        if self
            .series
            .as_ref()
            .is_some_and(|s| s.tab != 0 && s.focus == SeriesFocus::Episodes)
        {
            return self.input_series_grid(input);
        }
        let long = self.synopsis_long();
        let show = self
            .series
            .as_ref()
            .and_then(|s| self.library.series.get(s.index))
            .and_then(|s| self.meta.data.series(s))
            .map(|s| s.id);
        let order = self.action_order(show, true);
        let key = {
            let Some(state) = self.series.as_mut() else {
                return Some(Action::Back);
            };
            if self.library.series.get(state.index).is_none() {
                return Some(Action::Back);
            }
            series_key(state, input, long, &order)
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

    pub(crate) fn series_action(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Series {
            return;
        }
        let start = self.series_start().unwrap_or(0);
        let Some(state) = self.series.as_mut() else {
            return;
        };
        let Some(series) = self.library.series.get(state.index) else {
            return;
        };
        state.action = index;
        match index {
            0 => {
                state.jump_to(start);
                let action = state.activate(state.local(), series);
                self.after_action(action);
            }
            1 => {
                let show = self
                    .meta
                    .data
                    .series(series)
                    .map(super::super::listui::ListTarget::of);
                match show {
                    Some(target) if !self.list_accounts().is_empty() => self.open_list_menu(target),
                    _ => {
                        if let Some(state) = self.series.as_mut() {
                            state.jump_to_current();
                        }
                        self.sync_series();
                    }
                }
            }
            4 => {
                if let Some(target) = self
                    .meta
                    .data
                    .series(series)
                    .map(super::super::listui::ListTarget::of)
                {
                    self.open_edit(target);
                }
            }
            5 => {
                if let Some(id) = self.meta.data.series(series).map(|s| s.id) {
                    self.toggle_favourite(id);
                }
            }
            2 => {
                let index = state.index;
                if let Some((show, episode)) = self.find_next_missing(index) {
                    self.open_find(show, episode, false);
                } else if !self.has_sources() {
                    self.open_extensions_settings();
                }
            }
            3 => self.open_series_menu(),
            _ => {
                self.sync_series();
            }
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
        if self.screen == Screen::Preview {
            self.sync_preview();
        } else {
            self.sync_series();
        }
    }

    pub(crate) fn series_range_picked(&mut self, page: usize) {
        if self.ignore_input || self.screen != Screen::Series {
            return;
        }
        let Some(state) = self.series.as_mut() else {
            return;
        };
        state.pick_range(page);
        self.sync_series();
    }

    pub(crate) fn series_synopsis_picked(&mut self) {
        if self.ignore_input || self.screen != Screen::Series {
            return;
        }
        let Some(state) = self.series.as_mut() else {
            return;
        };
        state.synopsis_open = !state.synopsis_open;
        state.focus = SeriesFocus::Synopsis;
        self.sync_series();
    }

    pub(crate) fn synopsis_long(&self) -> bool {
        self.ui()
            .is_some_and(|ui| ui.global::<Browse>().get_series_synopsis_long())
    }

    pub(crate) fn series_episode_picked(&mut self, local: usize) {
        if self.ignore_input || self.screen != Screen::Series {
            return;
        }
        let Some(state) = self.series.as_mut() else {
            return;
        };
        let Some(series) = self.library.series.get(state.index) else {
            return;
        };
        state.focus = SeriesFocus::Episodes;
        if state.is_current_page(state.range * PER_PAGE + local) {
            state.nav.select(state.range * PER_PAGE + local);
        }
        let action = state.activate(local, series);
        self.after_action(action);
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
            let nav = state.nav.index();
            *state = SeriesState::open(index, series, &*self.store, remote);
            state.nav.select(nav);
        }
        self.apply_series_list();
        self.rebuild_library();
        self.rebuild_home();
        self.sync_series();
    }
}

pub(super) enum SeriesKey {
    None,
    Sync,
    Back,
    Action,
    Episode,
}

pub(crate) fn next_action(from: usize, forward: bool, order: &[usize]) -> usize {
    let at = order.iter().position(|a| *a == from).unwrap_or(0);
    let len = order.len();
    order[if forward {
        (at + 1) % len
    } else {
        (at + len - 1) % len
    }]
}

pub(super) fn series_key(
    state: &mut SeriesState,
    input: Input,
    long: bool,
    order: &[usize],
) -> SeriesKey {
    match state.focus {
        SeriesFocus::Actions => match input.key {
            Key::Left => {
                state.action = next_action(state.action, false, order);
                SeriesKey::Sync
            }
            Key::Right => {
                state.action = next_action(state.action, true, order);
                SeriesKey::Sync
            }
            Key::Up if long => {
                state.focus = SeriesFocus::Synopsis;
                SeriesKey::Sync
            }
            Key::Down => {
                state.focus = SeriesFocus::Tabs;
                SeriesKey::Sync
            }
            Key::Enter | Key::Space => SeriesKey::Action,
            Key::Escape | Key::Backspace => SeriesKey::Back,
            _ => SeriesKey::None,
        },
        SeriesFocus::Synopsis => match input.key {
            Key::Enter | Key::Space => {
                state.synopsis_open = !state.synopsis_open;
                SeriesKey::Sync
            }
            Key::Down => {
                state.focus = SeriesFocus::Actions;
                SeriesKey::Sync
            }
            Key::Escape | Key::Backspace => SeriesKey::Back,
            _ => SeriesKey::None,
        },
        SeriesFocus::Tabs => match input.key {
            Key::Left | Key::Right => {
                state.tab = if input.key == Key::Left {
                    state.tab.saturating_sub(1)
                } else {
                    (state.tab + 1).min(2)
                };
                state.other = ListNav::new(0);
                SeriesKey::Sync
            }
            Key::Up => {
                state.focus = SeriesFocus::Actions;
                SeriesKey::Sync
            }
            Key::Down => {
                state.focus = if state.tab == 0 && state.range_shown() {
                    SeriesFocus::Range
                } else {
                    SeriesFocus::Episodes
                };
                SeriesKey::Sync
            }
            Key::Escape | Key::Backspace => SeriesKey::Back,
            _ => SeriesKey::None,
        },
        SeriesFocus::Range => match input.key {
            Key::Left | Key::Right => {
                let pages = state.pages();
                let at = state.range;
                let next = if input.key == Key::Left {
                    (at + pages - 1) % pages
                } else {
                    (at + 1) % pages
                };
                state.pick_range(next);
                SeriesKey::Sync
            }
            Key::Up => {
                state.focus = SeriesFocus::Tabs;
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
                state.focus = if state.range_shown() {
                    SeriesFocus::Range
                } else {
                    SeriesFocus::Tabs
                };
                SeriesKey::Sync
            }
            Key::Enter | Key::Space => SeriesKey::Episode,
            Key::Escape | Key::Backspace => SeriesKey::Back,
            _ => {
                if state.step(input) {
                    SeriesKey::Sync
                } else {
                    SeriesKey::None
                }
            }
        },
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
        state.focus = SeriesFocus::Actions;
        series_key(&mut state, Input::plain(Key::Up), false, &[0, 1, 3]);
        assert_eq!(state.focus, SeriesFocus::Actions);
        series_key(&mut state, Input::plain(Key::Up), true, &[0, 1, 3]);
        assert_eq!(state.focus, SeriesFocus::Synopsis);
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
        assert_eq!(state.nav.index(), 4);
        state.apply_list(&show, |_| None, |_, _| false, |_| false);
        assert_eq!(state.watched(), 4);
    }

    #[test]
    fn enter_opens_and_closes_the_description_and_down_leaves_it() {
        let show = series();
        let mut state = SeriesState::open(0, &show, &MemoryStore::new(), Vec::new());
        state.focus = SeriesFocus::Synopsis;
        series_key(&mut state, Input::plain(Key::Enter), true, &[0, 1, 3]);
        assert!(state.synopsis_open);
        series_key(&mut state, Input::plain(Key::Space), true, &[0, 1, 3]);
        assert!(!state.synopsis_open);
        series_key(&mut state, Input::plain(Key::Down), true, &[0, 1, 3]);
        assert_eq!(state.focus, SeriesFocus::Actions);
    }
}
