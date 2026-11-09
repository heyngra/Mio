use std::sync::Arc;

use std::path::{Path, PathBuf};
use std::time::Duration;

use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};

use mio_anilist::{ArtKind, Filter, Show};
use mio_core::library::{Episode, Series};
use mio_core::resume::ResumeState;
use mio_sources::drives::{self, Place};
use mio_sources::local::{DirEntry, EntryKind};

use super::picker::Pick;
use super::{App, ListFacet, ShelfKind};
use crate::art;
use crate::browser::{
    BrowserState, Location, folder_meta, human_size, languages_tag, quality_tag, video_meta,
};
use crate::calendar;
use crate::home::{Card, Cell, format_of};
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::library::{Filter as LibFilter, Focus, Sort, Streamed};
use crate::nav::ListNav;
use crate::overlays::{Kind, Modal};
use crate::screen::{Action, Screen};
use crate::series::{Focus as SeriesFocus, PER_PAGE, Remote, Row, SeriesState, remote_of};
use crate::{
    Browse, CardData, DriveData, EpisodeData, FileData, FilesData, FilterItem, HeroData,
    SeriesData, ShelfData, SourceData,
};

fn episode_number(episode: &Episode, index: usize) -> String {
    use mio_core::parse::Kind;
    match (&episode.parsed.kind, &episode.parsed.episode) {
        (Kind::Special(label), Some(e)) => format!("{label} {}", e.number),
        (Kind::Special(label), None) => label.clone(),
        (Kind::Episode, Some(e)) => e.number.to_string(),
        (Kind::Episode, None) => (index + 1).to_string(),
    }
}

fn card_data(card: &Card, show: Option<&Show>, art: Image, badge: (i32, SharedString)) -> CardData {
    let (c1, c2) = art::colors(&card.art);
    let title = match show {
        Some(show) if card.title == card.art => show.title().to_string(),
        _ => card.title.clone(),
    };
    CardData {
        title: title.into(),
        meta: card.meta.clone().into(),
        sub: card.sub.clone().into(),
        on_art: card.on_art.clone().into(),
        count: card.count as i32,
        fresh: card.fresh,
        progress: card.progress.unwrap_or(-1.0),
        source: icon(card.source),
        folder: false,
        art,
        c1: art::color(c1),
        c2: art::color(c2),
        initials: art::initials(&card.art).into(),
        list_status: badge.0,
        list_progress: badge.1,
    }
}

const GENRES: [&str; 19] = [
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
const FORMATS: [&str; 6] = ["TV", "Movie", "OVA", "ONA", "Special", "TV Short"];
const SEASONS: [&str; 4] = ["WINTER", "SPRING", "SUMMER", "FALL"];
const SEARCH_DELAY_MS: u64 = 450;

pub(super) fn series_facts(show: &Show, files: usize) -> Vec<String> {
    let head = [show.format_label().to_string(), show.season_label()]
        .into_iter()
        .filter(|f| !f.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let length = [
        episode_count(show, files),
        show.duration
            .map_or_else(String::new, |m| format!("{m} min")),
    ]
    .into_iter()
    .filter(|f| !f.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    [head, length, show.studio.clone()]
        .into_iter()
        .filter(|f| !f.is_empty())
        .collect()
}

const HERO_TURN: std::time::Duration = std::time::Duration::from_secs(8);

fn show_facts(show: &Show, episodes: usize) -> Vec<String> {
    [
        show.format_label().to_string(),
        show.season_label(),
        episode_count(show, episodes),
        show.studio.clone(),
    ]
    .into_iter()
    .filter(|f| !f.is_empty())
    .collect()
}

fn episode_count(show: &Show, files: usize) -> String {
    match (show.is_movie(), show.episodes.map_or(files, |n| n as usize)) {
        (true, _) | (_, 0) => String::new(),
        (_, 1) => "1 episode".to_string(),
        (_, n) => format!("{n} episodes"),
    }
}

pub(super) fn strings(list: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        list.into_iter().map(SharedString::from).collect::<Vec<_>>(),
    ))
}

impl App {
    fn cards_model(&self, cards: &[Card], cells: &[Cell], wide: bool) -> ModelRc<CardData> {
        let data: Vec<CardData> = cards
            .iter()
            .enumerate()
            .map(|(i, card)| {
                let (show, art) = self.card_art(card, cells.get(i), wide);
                let id = show.map(|s| s.id).or(match cells.get(i) {
                    Some(Cell::Show(id)) => Some(*id),
                    _ => None,
                });
                let badge = if wide {
                    (0, SharedString::new())
                } else {
                    self.list_badge(id)
                };
                card_data(card, show, art, badge)
            })
            .collect();
        ModelRc::new(VecModel::from(data))
    }

    fn card_art(&self, card: &Card, cell: Option<&Cell>, wide: bool) -> (Option<&Show>, Image) {
        let series = match cell {
            Some(Cell::Series(i)) => Some(*i),
            Some(Cell::Continue { series, .. }) => *series,
            _ => None,
        }
        .and_then(|i| self.library.series.get(i));
        let by_id = match cell {
            Some(Cell::Show(id) | Cell::NextUp { show: id, .. }) => self.meta.by_id(*id),
            Some(Cell::Continue {
                record,
                series: None,
            }) => record
                .key
                .parse_al()
                .and_then(|(id, _)| self.meta.by_id(id)),
            _ => None,
        };
        let show = by_id
            .or_else(|| series.and_then(|s| self.meta.series(s)))
            .or_else(|| self.meta.titled(&card.art));
        let Some(show) = show else {
            let cover = match cell {
                Some(Cell::Show(id)) => self
                    .list_entry(*id)
                    .map(|e| e.cover.as_str())
                    .filter(|c| !c.is_empty()),
                _ => None,
            };
            return (
                None,
                cover.map_or_else(Image::default, |url| self.meta.image(url, ArtKind::Cover)),
            );
        };
        if !wide {
            return (Some(show), self.meta.image(&show.cover, ArtKind::Cover));
        }
        let still = match (cell, series) {
            (Some(Cell::Continue { record, .. }), Some(series)) => series
                .episodes
                .iter()
                .find(|e| e.file.key() == record.key)
                .and_then(|e| self.meta.episode(series, e))
                .and_then(|(_, info)| info)
                .map(|info| info.image.as_str())
                .filter(|url| !url.is_empty()),
            (Some(Cell::NextUp { episode, .. }), _) => show
                .episode(*episode)
                .map(|info| info.image.as_str())
                .filter(|url| !url.is_empty()),
            _ => None,
        };
        let art = match still {
            Some(url) => self.meta.image(url, ArtKind::Still),
            None if !show.banner.is_empty() => self.meta.image(&show.banner, ArtKind::Still),
            None => self.meta.image(&show.cover, ArtKind::Cover),
        };
        (Some(show), art)
    }

    fn hero_data(&self, h: &crate::home::Hero) -> HeroData {
        let (c1, c2) = art::colors(&h.title);
        let series = h.series.and_then(|i| self.library.series.get(i));
        let show = match h.show {
            Some(id) => self.meta.full(id),
            None => series.and_then(|s| self.meta.series(s)),
        };
        let episodes = series.map_or(0, |s| s.episodes.len());
        HeroData {
            kicker: h.kicker.into(),
            title: show.map_or(h.title.as_str(), Show::title).into(),
            score: show
                .map_or_else(|| h.score.clone(), Show::score_label)
                .into(),
            facts: strings(show.map_or_else(|| h.facts.clone(), |s| show_facts(s, episodes))),
            genres: strings(match show {
                Some(s) => s.genres.iter().take(4).cloned().collect::<Vec<_>>(),
                None => h.genres.iter().map(|g| g.to_string()).collect(),
            }),
            desc: show
                .map_or(h.desc.as_str(), |s| s.description.as_str())
                .into(),
            play: h.play.clone().into(),
            banner: show.map_or_else(Image::default, |s| {
                self.meta.image(&s.banner, ArtKind::Banner)
            }),
            c1: art::color(c1),
            c2: art::color(c2),
            initials: art::initials(&h.title).into(),
            series: h.series.is_some(),
            more: h.show.is_none(),
            dots: if self.home.slides.len() > 1 {
                self.home.slides.len() as i32
            } else {
                0
            },
            dot: self.home.slide as i32,
        }
    }

    pub(super) fn sync_home(&self) {
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        match &self.home.hero {
            Some(h) => {
                b.set_has_hero(true);
                b.set_hero(self.hero_data(h));
                let slides: Vec<HeroData> =
                    self.home.slides.iter().map(|h| self.hero_data(h)).collect();
                b.set_hero_slides(ModelRc::new(VecModel::from(slides)));
            }
            None => b.set_has_hero(false),
        }
        self.arm_hero_timer(false);
        let shelves: Vec<ShelfData> = self
            .home
            .shelves
            .iter()
            .map(|s| ShelfData {
                title: s.title.clone().into(),
                tag: s.tag.into(),
                tag_icon: icon(s.tag_icon),
                tag_accent: s.tag_accent,
                more: s.more.into(),
                wide: s.wide,
                cards: self.cards_model(&s.cards, &s.cells, s.wide),
            })
            .collect();
        crate::models::sync_shelves(b.get_shelves(), shelves, |m| b.set_shelves(m));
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
        let cells = view.cells();
        let grid = slint::Model::iter(&self.cards_model(&view.cards, &cells, false)).collect();
        crate::models::sync(b.get_grid(), grid, |m| b.set_grid(m));
        b.set_grid_selected(view.selected() as i32);
        let chips: Vec<FilterItem> = view
            .filters()
            .into_iter()
            .map(|f| {
                let on = view.is_on(f);
                let (glyph, count) = match f {
                    LibFilter::OnPc => ("hard-drive", Some(view.count(f))),
                    LibFilter::Streamed => ("magnet", Some(view.count(f))),
                    LibFilter::List(_) => ("", Some(view.count(f))),
                    LibFilter::Airing => ("calendar", Some(view.count(f))),
                    LibFilter::Movies => ("", None),
                    LibFilter::Genre => ("sliders-horizontal", None),
                };
                let glyph = if on && !matches!(f, LibFilter::Genre | LibFilter::List(_)) {
                    "check"
                } else {
                    glyph
                };
                FilterItem {
                    label: if f == LibFilter::Genre {
                        view.genre_label()
                    } else {
                        f.label()
                    }
                    .into(),
                    icon: if glyph.is_empty() {
                        Default::default()
                    } else {
                        icon(glyph)
                    },
                    count: count.map_or_else(SharedString::new, |n| n.to_string().into()),
                    on,
                    disabled: false,
                    dot: if let LibFilter::List(status) = f {
                        super::accountsui::badge_status(status)
                    } else {
                        0
                    },
                }
            })
            .collect();
        let split = chips.len().saturating_sub(2);
        b.set_lib_chips(ModelRc::new(VecModel::from(chips[..split].to_vec())));
        b.set_lib_chips2(ModelRc::new(VecModel::from(chips[split..].to_vec())));
        b.set_lib_sort(FilterItem {
            label: view.sort_label().into(),
            icon: icon("arrow-up-down"),
            count: SharedString::new(),
            on: view.sort != Sort::default(),
            disabled: false,
            dot: 0,
        });
        b.set_lib_focus(match view.focus {
            Focus::Grid => 0,
            Focus::Chips => 1,
        });
        b.set_lib_focus_index(view.chip as i32);
    }

    pub(super) fn sync_series(&self) {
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

    pub(super) fn series_remote(&self, series: &Series) -> Vec<Remote> {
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
                let id = self.meta.season_entry(series, season)?.id;
                let show = self.meta.full(id).filter(|s| s.full && !s.is_movie())?;
                remote_of(season, show)
            })
            .collect()
    }

    pub(super) fn series_rows_changed(&mut self) {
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

    fn series_data(&self) -> Option<SeriesData> {
        let state = self.series.as_ref()?;
        let series = self.library.series.get(state.index)?;
        let (c1, c2) = art::colors(&series.title);
        let total = series.episodes.len();
        let watched = state.watched();
        let current = state.current();
        let (first, last) = state.page();
        let show = self.meta.series(series);
        let banner = show.map_or_else(Image::default, |s| {
            self.meta.image(&s.banner, ArtKind::Banner)
        });
        let cover = show.map_or_else(Image::default, |s| {
            self.meta.image(&s.cover, ArtKind::Cover)
        });

        let facts: Vec<String> = match show {
            Some(show) => series_facts(show, total),
            None => vec![
                crate::home::format_of(total).to_string(),
                match total {
                    1 => "1 episode".to_string(),
                    n => format!("{n} episodes"),
                },
            ],
        };
        let sources = self.series_sources(series);
        let pages = state.pages();
        let ranges: Vec<FilterItem> = (0..pages)
            .map(|page| {
                let start = page * PER_PAGE + 1;
                let end = ((page + 1) * PER_PAGE).min(state.rows.len());
                FilterItem {
                    label: format!("{start}–{end}").into(),
                    icon: slint::Image::default(),
                    count: SharedString::new(),
                    on: page == state.range,
                    disabled: false,
                    dot: 0,
                }
            })
            .collect();
        self.ask_series_details(series);
        let episodes: Vec<EpisodeData> = (first..last)
            .map(|i| {
                let (quality, audio) = match state.rows[i] {
                    Row::Local(at) => self
                        .file_info
                        .get(&series.episodes[at].file.path)
                        .map_or_else(Default::default, |info| {
                            (quality_tag(info), languages_tag(info))
                        }),
                    _ => Default::default(),
                };
                let (number, season_show, info) = match state.rows[i] {
                    Row::Local(at) => {
                        let episode = &series.episodes[at];
                        let (season_show, info) = self
                            .meta
                            .episode(series, episode)
                            .map_or((None, None), |(s, info)| (Some(s), info));
                        (episode_number(episode, at), season_show, info)
                    }
                    Row::Remote {
                        show: id,
                        episode: n,
                    } => {
                        let season_show = self.meta.by_id(id);
                        (
                            n.to_string(),
                            season_show,
                            season_show.and_then(|s| s.episode(n)),
                        )
                    }
                };
                let minutes = info
                    .and_then(|e| e.minutes)
                    .or(season_show.and_then(|s| s.duration))
                    .map_or_else(SharedString::new, |m| format!("{m} min").into());
                EpisodeData {
                    number: number.into(),
                    thumb: info.map_or_else(Image::default, |e| {
                        self.meta.image(&e.image, ArtKind::Still)
                    }),
                    warn: SharedString::new(),
                    label: info.map_or_else(SharedString::new, |e| e.title.as_str().into()),
                    synopsis: info.map_or_else(SharedString::new, |e| e.synopsis.as_str().into()),
                    minutes,
                    quality: quality.into(),
                    audio: audio.into(),
                    left: state.left(i).into(),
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

        let (list_status, list_line, my_score) =
            self.list_summary(show.map(|s| s.id), show.and_then(|s| s.episodes));
        let account = show.is_some() && !self.list_accounts().is_empty();
        Some(SeriesData {
            list_status,
            list_line: if account && list_status == 0 {
                "Add to list".into()
            } else {
                list_line
            },
            my_score,
            account,
            favourite: show.map_or(0, |s| self.favourite_state(s.id)),
            title: show.map_or(series.title.as_str(), Show::title).into(),
            banner,
            cover,
            native: show.map_or_else(String::new, Show::alt_titles).into(),
            score: show.map_or_else(String::new, Show::score_label).into(),
            facts: strings(facts),
            genres: strings(
                show.into_iter()
                    .flat_map(|s| s.genres.iter().take(3).cloned()),
            ),
            synopsis: show.map_or("", |s| s.description.as_str()).into(),
            primary: match state.rows.get(current) {
                None => SharedString::from("Continue"),
                Some(Row::Local(at)) => format!(
                    "Continue episode {}",
                    episode_number(&series.episodes[*at], *at)
                )
                .into(),
                Some(Row::Remote { episode, .. }) => format!("Continue episode {episode}").into(),
            },
            progress: format!("Watching · {watched} / {}", state.rows.len()).into(),
            c1: art::color(c1),
            c2: art::color(c2),
            initials: art::initials(&series.title).into(),
            sources: ModelRc::new(VecModel::from(sources)),
            tabs: self.tab_items(state.tab, show, Some(series.episodes.len())),
            files: ModelRc::new(VecModel::from(
                series
                    .episodes
                    .iter()
                    .map(|e| self.series_file(e))
                    .collect::<Vec<FileData>>(),
            )),
            ranges: ModelRc::new(VecModel::from(ranges)),
            range: state.range as i32,
            range_shown: state.range_shown(),
            episodes: ModelRc::new(VecModel::from(episodes)),
            local: true,
            play: false,
            tab: state.tab as i32,
            related: ModelRc::new(VecModel::from(
                show.map_or_else(Vec::new, |s| self.related_cards(s)),
            )),
            characters: ModelRc::new(VecModel::from(
                show.map_or_else(Vec::new, |s| self.character_data(s)),
            )),
            note: match state.tab {
                1 => self.tab_note(1, show, show.map_or(0, |s| s.related.len())),
                2 => self.tab_note(2, show, show.map_or(0, |s| s.characters.len())),
                _ => "",
            }
            .into(),
        })
    }

    pub(super) fn series_tab_picked(&mut self, tab: usize) {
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

    fn series_tab_len(&self, tab: usize) -> usize {
        let show = self
            .series
            .as_ref()
            .and_then(|s| self.library.series.get(s.index))
            .and_then(|s| self.meta.series(s));
        match tab {
            1 => show.map_or(0, |s| s.related.len()),
            2 => show.map_or(0, |s| s.characters.len()),
            3 => self
                .series
                .as_ref()
                .and_then(|s| self.library.series.get(s.index))
                .map_or(0, |s| s.episodes.len()),
            _ => 0,
        }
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
        };
        let (tag, tag_kind) = crate::browser::watch_tag(path, &*self.store);
        let watched = tag_kind == "ok";
        FileData {
            title: name.into(),
            meta: video_meta(&entry, self.file_info.get(path)).into(),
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

    fn ask_series_details(&self, series: &Series) {
        let Some(prober) = &self.prober else { return };
        let key = series.episodes.first().map(|e| e.file.path.clone());
        if *self.probed_dir.borrow() == key {
            return;
        }
        self.probed_dir.replace(key);
        prober.want(
            series
                .episodes
                .iter()
                .map(|e| e.file.path.clone())
                .filter(|p| !self.file_info.contains_key(p))
                .collect(),
        );
    }

    pub(super) fn series_related_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Series {
            return;
        }
        let id = self
            .series
            .as_ref()
            .and_then(|s| self.library.series.get(s.index))
            .and_then(|s| self.meta.series(s))
            .and_then(|s| s.related.get(index))
            .map(|r| r.show.id);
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

    fn input_series_grid(&mut self, input: Input) -> Option<Action> {
        let (tab, len) = {
            let state = self.series.as_ref()?;
            (state.tab, self.series_tab_len(state.tab))
        };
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
            key => match super::preview::grid_step(state.other.index(), len, cols, key) {
                Some(next) => state.other.select(next),
                None => state.focus = SeriesFocus::Tabs,
            },
        }
        self.sync_series();
        None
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
                    if series.episodes.len() == 1 {
                        "file"
                    } else {
                        "files"
                    }
                )
                .into(),
            });
        }
        if self.has_sources() {
            let show = self.meta.series(series);
            let names = show
                .and_then(|s| self.find_answered.get(&s.id))
                .cloned()
                .unwrap_or_else(|| self.enabled_source_names());
            let episodes = show
                .and_then(|s| s.episodes)
                .unwrap_or(series.episodes.len() as u32);
            out.push(SourceData {
                title: "Torrent sources".into(),
                subtitle: format!("{} · {episodes} episodes", names.join(", ")).into(),
            });
        } else {
            out.push(SourceData {
                title: "No torrent sources".into(),
                subtitle: "Add one in Settings → Extensions".into(),
            });
        }
        out
    }

    pub(super) fn series_source_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Series || index == 0 {
            return;
        }
        self.series_action(2);
    }

    pub(super) fn rebuild_library(&mut self) {
        self.library_view.rebuild(&self.library, &*self.store);
        self.annotate_library();
    }

    pub(super) fn refresh_streamed(&mut self) {
        self.torrent_history_load();
        let shows: Vec<Streamed> = self
            .torrents
            .history
            .iter()
            .filter(|e| e.show != 0)
            .map(|e| {
                let show = self.meta.full(e.show);
                let local = self.meta.local_series(&self.library, e.show);
                let episodes = if local.is_none() {
                    show.and_then(|s| s.aired()).unwrap_or(0)
                } else {
                    0
                };
                let watched = (1..=episodes)
                    .take_while(|&n| self.episode_watched(e.show, n))
                    .count();
                Streamed {
                    show: e.show,
                    title: show.map_or_else(|| e.title.clone(), |s| s.title().to_string()),
                    meta: show.map(|s| self.show_line(s)).unwrap_or_default(),
                    local,
                    genres: show.map(|s| s.genres.clone()).unwrap_or_default(),
                    movie: show.map(|s| s.is_movie()),
                    airing: show.is_some_and(|s| s.status == "RELEASING"),
                    episodes: episodes as usize,
                    watched,
                }
            })
            .collect();
        self.library_view.set_streamed(shows);
    }

    pub(super) fn episode_watched(&self, show: i64, episode: u32) -> bool {
        if self.list_watched(show, episode) {
            return true;
        }
        let record = self
            .store
            .watch(&mio_core::media::MediaKey::al(show, episode))
            .ok()
            .flatten();
        let progress = record.map(|r| mio_core::resume::Progress {
            position: r.position,
            duration: r.duration,
        });
        mio_core::resume::classify(progress) == mio_core::resume::ResumeState::Watched
    }

    pub(super) fn annotate_library(&mut self) {
        let (library, meta) = (&self.library, &self.meta);
        self.library_view.annotate(|i| {
            library
                .series
                .get(i)
                .and_then(|s| meta.series(s))
                .map_or((Vec::new(), None), |s| {
                    (s.genres.clone(), Some(s.is_movie()))
                })
        });
        self.refresh_library_list();
        self.refresh_streamed();
    }

    fn library_genre_chip(&mut self) {
        if self.library_view.genre.is_some() {
            self.library_view.set_genre(None);
            self.sync_library();
            return;
        }
        let genres = self.library_view.genres();
        if genres.is_empty() {
            self.push_toast(
                crate::overlays::Toast::new(Kind::Info, "tag", "No genres yet")
                    .body("They come from AniList once Mio is online."),
            );
            return;
        }
        self.open_picker(Pick::LibraryGenre, "Genre", genres, 0);
    }

    pub(super) fn library_genre_picked(&mut self, genre: &str) {
        self.library_view.set_genre(Some(genre.to_string()));
        self.library_view.focus = Focus::Chips;
        self.sync_library();
    }

    pub(super) fn library_show_torrents(&mut self) {
        self.refresh_streamed();
        self.library_view.show_streamed();
        self.library_view.focus = Focus::Grid;
    }

    pub(super) fn grid_cols(&mut self, cols: usize) {
        self.library_view.set_cols(cols);
        if self.screen == Screen::Library {
            self.sync_library();
        }
    }

    pub(super) fn input_home(&mut self, input: Input) -> Option<Action> {
        if let Some(step) = self.home.slide_dir(input.key) {
            self.request_turn(step);
            return None;
        }
        if self.home.nav.apply(input) {
            self.sync_home();
            return None;
        }
        match input.key {
            Key::Enter | Key::Space => self.home.activate(self.home.nav.row(), self.home.nav.col()),
            Key::Escape | Key::Backspace => {
                if self.home.history {
                    self.toggle_history(false);
                    None
                } else if !self.search.query.is_empty() {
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
            self.sync_library();
            return None;
        }
        if self.library_view.nav.apply(input) {
            self.sync_library();
            return None;
        }
        match input.key {
            Key::Enter | Key::Space => self.library_view.activate(self.library_view.selected()),
            Key::Menu | Key::Char('m' | 'M') => {
                self.library_held(self.library_view.selected());
                None
            }
            Key::Escape | Key::Backspace => Some(Action::Back),
            _ => None,
        }
    }

    fn input_library_header(&mut self, input: Input) {
        let view = &mut self.library_view;
        let count = view.filters().len() + 1;
        match input.key {
            Key::Left => view.chip = (view.chip + count - 1) % count,
            Key::Right => view.chip = (view.chip + 1) % count,
            Key::Down => view.focus = Focus::Grid,
            Key::Enter | Key::Space if view.is_genre(view.chip) => self.library_genre_chip(),
            Key::Enter | Key::Space => {
                let chip = view.chip;
                view.pick_chip(chip);
            }
            Key::Escape | Key::Backspace => view.focus = Focus::Grid,
            _ => {}
        }
    }

    pub(super) fn toggle_history(&mut self, on: bool) {
        if self.ignore_input || self.screen != Screen::Home || self.home_history == on {
            return;
        }
        self.home_history = on;
        self.home = Default::default();
        self.rebuild_home();
        self.show_screen();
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

    pub(super) fn library_chip_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Library {
            return;
        }
        self.library_view.focus = Focus::Chips;
        self.library_view.chip = index.min(self.library_view.sort_index());
        if self.library_view.is_genre(index) {
            self.library_genre_chip();
            return;
        }
        self.library_view.pick_chip(index);
        self.sync_library();
    }

    fn search_entries(&self) -> Vec<usize> {
        let needle = self.search.query.trim().to_lowercase();
        let facets = &self.search.facets;
        self.library_view
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                let show = self
                    .library
                    .series
                    .get(e.series)
                    .and_then(|s| self.meta.series(s));
                let text = needle.is_empty()
                    || e.title.to_lowercase().contains(&needle)
                    || show.is_some_and(|s| {
                        [&s.english, &s.romaji, &s.native]
                            .iter()
                            .any(|t| t.to_lowercase().contains(&needle))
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
            .collect()
    }

    pub(super) fn search_cards(&self) -> Vec<Card> {
        self.search_entries()
            .into_iter()
            .map(|i| self.library_view.entries[i].card.clone())
            .collect()
    }

    fn anilist_filter(&self) -> Option<Filter> {
        let facets = &self.search.facets;
        if facets.list.is_some() && self.primary_list().is_none() {
            return None;
        }
        Some(Filter {
            search: self.search.query.trim().to_string(),
            genre: facets.genre.clone(),
            year: facets.season.as_ref().map(|(_, y)| *y).or(facets.year),
            season: facets.season.as_ref().map(|(s, _)| s.to_string()),
            format: facets.format.map(|f| {
                match f {
                    "Movie" => "MOVIE",
                    "Special" => "SPECIAL",
                    "TV Short" => "TV_SHORT",
                    other => other,
                }
                .to_string()
            }),
            status: facets.status.map(|s| s.anilist().to_string()),
            sort: Some("TRENDING_DESC".into()),
        })
    }

    fn search_kinds(&self) -> Vec<ShelfKind> {
        let mut kinds = Vec::new();
        if self.search.scope != 2 && !self.search_entries().is_empty() {
            kinds.push(ShelfKind::Local);
        }
        if self.search.scope != 1
            && !self.search.anilist.shows.is_empty()
            && self.anilist_filter().is_some()
        {
            kinds.push(ShelfKind::AniList);
        }
        kinds
    }

    fn shelf_len(&self, kind: ShelfKind) -> usize {
        match kind {
            ShelfKind::Local => self.search_entries().len(),
            ShelfKind::AniList => self.search.anilist.shows.len(),
        }
    }

    fn search_anilist_later(&mut self) {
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
            .is_some_and(|filter| self.meta.browse_cached(filter, 1));
        let delay = if self.search.query.is_empty() || cached {
            0
        } else {
            SEARCH_DELAY_MS
        };
        self.search_timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(delay),
            || {
                super::with_app(|app| app.search_anilist_page(1));
            },
        );
    }

    fn search_anilist_page(&mut self, page: u32) {
        let Some(filter) = self.search.anilist.filter.clone() else {
            return;
        };
        let token = self.meta.token();
        self.search.anilist.token = token;
        self.search.anilist.loading = true;
        self.meta.ask(mio_anilist::Ask::Browse {
            token,
            filter,
            page,
        });
        if self.screen == Screen::Search {
            self.sync_search();
        }
    }

    pub(super) fn search_token(&self) -> u64 {
        self.search.anilist.token
    }

    pub(super) fn search_browsed(&mut self, page: u32, shows: Vec<Arc<Show>>, more: bool) {
        let a = &mut self.search.anilist;
        a.token = 0;
        a.loading = false;
        a.failed = false;
        a.more = more;
        a.page = page;
        if page <= 1 {
            a.raw.clear();
        }
        a.raw.extend(shows.iter().cloned());
        for show in shows {
            self.meta.keep(show);
        }
        self.filter_anilist_results();
        let a = &self.search.anilist;
        if a.more && a.shows.len() < 14 && page < 6 && self.search.facets.list.is_some() {
            self.search_anilist_page(page + 1);
            return;
        }
        if self.screen == Screen::Search {
            self.sync_search();
        }
    }

    pub(super) fn filter_anilist_results(&mut self) {
        let want = self.search.facets.list;
        let shows: Vec<Arc<Show>> = self
            .search
            .anilist
            .raw
            .iter()
            .filter(|s| match want {
                None => true,
                Some(ListFacet::NotOnList) => self.list_entry(s.id).is_none(),
                Some(ListFacet::Status(st)) => {
                    self.list_entry(s.id).is_some_and(|e| e.status == st)
                }
            })
            .cloned()
            .collect();
        self.search.anilist.shows = shows;
    }

    pub(super) fn search_result_count(&self) -> Option<usize> {
        let kinds = self.search_kinds();
        if self.search.anilist.loading && self.search.scope != 1 && self.anilist_filter().is_some()
        {
            return None;
        }
        Some(kinds.iter().map(|k| self.shelf_len(*k)).sum())
    }

    pub(super) fn search_failed(&mut self) {
        self.search.anilist.loading = false;
        self.search.anilist.failed = true;
        if self.screen == Screen::Search {
            self.sync_search();
        }
    }

    fn anilist_cards(&self) -> Vec<CardData> {
        self.search
            .anilist
            .shows
            .iter()
            .map(|s| self.show_card(s, self.show_line(s)))
            .collect()
    }

    pub(super) fn show_line(&self, s: &Show) -> String {
        let mut facts = vec![s.format_label().to_string()];
        facts.extend(s.year.map(|y| y.to_string()));
        if self.meta.local_series(&self.library, s.id).is_some() {
            facts.push("On this PC".into());
        }
        facts
            .into_iter()
            .filter(|f| !f.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    }

    pub(super) fn show_card(&self, s: &Show, meta: String) -> CardData {
        let title = s.title().to_string();
        let (c1, c2) = art::colors(&title);
        let local = self.meta.local_series(&self.library, s.id).is_some();
        let badge = self.list_badge(Some(s.id));
        CardData {
            title: title.as_str().into(),
            meta: meta.into(),
            sub: SharedString::new(),
            on_art: SharedString::new(),
            count: 0,
            fresh: false,
            progress: -1.0,
            source: if local {
                icon("hard-drive")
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
    }

    pub(super) fn sync_search(&mut self) {
        self.search_anilist_later();
        if self.status_facet.is_some() {
            self.sync_status_facet();
        }
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        let kinds = self.search_kinds();
        b.set_search_text(self.search.query.clone().into());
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
        b.set_search_scope(ModelRc::new(VecModel::from(vec![
            scope("All", "", 0, false),
            scope("This PC", "hard-drive", 1, false),
            scope("AniList", "globe", 2, false),
        ])));
        b.set_search_scope_index(self.search.scope as i32);
        b.set_search_chips(ModelRc::new(VecModel::from(self.search_chips())));
        b.set_search_filters(self.search.filters);
        let browsing = self.search.query.trim().is_empty() && self.search.facets.is_empty();
        let shelves: Vec<ShelfData> = kinds
            .iter()
            .map(|kind| match kind {
                ShelfKind::Local => {
                    let cards = self.search_cards();
                    let cells: Vec<Cell> = self
                        .search_entries()
                        .into_iter()
                        .map(|i| Cell::Series(self.library_view.entries[i].series))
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
            "No connection to AniList. Results from this PC still show."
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

    fn search_chips(&self) -> Vec<FilterItem> {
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
                    (Some(s), Some(l)) => format!("{} · {}", s.label(), l.label()),
                },
                facets.status.is_some() || facets.list.is_some(),
            ),
        ]
    }

    pub(super) fn refresh_search(&mut self) {
        self.filter_anilist_results();
        let len = self
            .search_kinds()
            .first()
            .map_or(0, |k| self.shelf_len(*k));
        self.search.nav = ListNav::new(len);
        self.search.shelf = 0;
    }

    pub(super) fn search_scope_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Search || index > 2 {
            return;
        }
        self.search.scope = index;
        self.refresh_search();
        self.show_screen();
    }

    pub(super) fn search_chip_picked(&mut self, index: usize) {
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
        let now = mio_anilist::now();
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

    pub(super) fn search_facet_picked(&mut self, chip: usize, value: &str) {
        let facets = &mut self.search.facets;
        match chip {
            0 => facets.genre = Some(value.to_string()),
            1 => facets.year = value.parse().ok(),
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
            }
            3 => facets.format = FORMATS.iter().copied().find(|f| *f == value),
            _ => {}
        }
        self.refresh_search();
        self.show_screen();
    }

    pub(super) fn search_clear(&mut self) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        self.search.query.clear();
        self.refresh_search();
        self.show_screen();
    }

    pub(super) fn search_focus(&mut self) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        self.search.typing = true;
        self.search.osk = true;
        self.osk_kept = true;
        self.show_screen();
    }

    pub(super) fn search_filters_toggled(&mut self) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        self.search.filters = !self.search.filters;
        self.show_screen();
    }

    pub(super) fn search_result(&mut self, shelf: usize, index: usize) {
        if self.ignore_input || self.screen != Screen::Search {
            return;
        }
        let Some(kind) = self.search_kinds().get(shelf).copied() else {
            return;
        };
        self.search.shelf = shelf;
        self.search.nav = ListNav::new(self.shelf_len(kind));
        self.search.nav.select(index);
        match kind {
            ShelfKind::Local => {
                let entry = self.search_entries().get(index).copied();
                if let Some(series) = entry.map(|e| self.library_view.entries[e].series) {
                    self.view.series_back = Screen::Search;
                    self.after_action(Some(Action::OpenSeries(series)));
                }
            }
            ShelfKind::AniList => {
                if let Some(id) = self.search.anilist.shows.get(index).map(|s| s.id) {
                    self.open_show(id);
                }
            }
        }
    }

    pub(super) fn search_more(&mut self, shelf: usize) {
        if self.search_kinds().get(shelf) != Some(&ShelfKind::AniList) {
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
        self.open_shows(&title, subtitle, filter);
    }

    pub(super) fn input_search_screen(&mut self, input: Input) -> Option<Action> {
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
            Key::Enter | Key::Space => {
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
                    self.search.nav = ListNav::new(self.shelf_len(kinds[next]));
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
                if kinds[shelf] == ShelfKind::AniList && at + 4 >= self.search.anilist.shows.len() {
                    self.search_more(shelf);
                }
            }
            _ => return None,
        }
        self.show_screen();
        None
    }

    fn input_search_bar(&mut self, stop: usize, input: Input, results: bool) {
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
                self.search.nav = ListNav::new(self.shelf_len(kinds[0]));
            }
            Key::Enter | Key::Space if stop < 4 => self.search_scope_picked(stop),
            Key::Enter | Key::Space => self.search_chip_picked(stop - 4),
            _ => return,
        }
        self.show_screen();
    }

    fn set_search_query(&mut self, query: String) {
        self.search.query = query;
        self.refresh_search();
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
                let readonly = place.path.starts_with("/run/mio/mnt");
                DriveData {
                    name: place.name.clone().into(),
                    subtitle: if place.detail.is_empty() {
                        place.path.display().to_string().into()
                    } else {
                        place.detail.as_str().into()
                    },
                    progress: place.used.unwrap_or(-1.0),
                    tag: if place.locked {
                        SharedString::from("Locked")
                    } else if readonly {
                        SharedString::from("Read-only")
                    } else {
                        SharedString::new()
                    },
                    tag_kind: if place.locked {
                        SharedString::from("warn")
                    } else {
                        SharedString::new()
                    },
                    tag_icon: if place.locked {
                        icon("lock")
                    } else {
                        Default::default()
                    },
                    on: if browser.location == Location::Places {
                        i == browser.nav.index()
                    } else {
                        here.is_some_and(|dir| dir.starts_with(&place.path))
                    },
                    icon: icon("hard-drive"),
                }
            })
            .chain(self.stick_card())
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
            .map(|(i, entry)| self.file_row(browser, i, entry))
            .collect();
        self.ask_file_details(browser);
        b.set_files(FilesData {
            drives: ModelRc::new(VecModel::from(drives)),
            crumbs: ModelRc::new(VecModel::from(crumbs)),
            rows: ModelRc::new(VecModel::from(rows)),
            selected: browser.nav.index() as i32,
            places: browser.location == Location::Places,
            picking: browser.mode == crate::screen::BrowseMode::PickTorrent,
        });
    }

    fn stick_card(&self) -> Option<DriveData> {
        if !self.data.on_stick() {
            return None;
        }
        let (used, share) = self.stick_usage.unwrap_or((0, None));
        let saving = self.data.saving();
        Some(DriveData {
            name: "Mio stick".into(),
            subtitle: if used > 0 {
                format!("Settings and history · {} used", human_size(used)).into()
            } else {
                "Settings and history".into()
            },
            progress: share.unwrap_or(-1.0),
            tag: if saving { "Saving" } else { "Not saving" }.into(),
            tag_kind: if saving { "ok" } else { "warn" }.into(),
            tag_icon: Default::default(),
            on: false,
            icon: icon("usb"),
        })
    }

    fn file_row(&self, browser: &BrowserState, i: usize, entry: &DirEntry) -> FileData {
        let (tag, tag_kind) = browser.watch_state(i, &*self.store);
        let watched = tag_kind == "ok";
        let (kind, meta, accent) = match entry.kind {
            EntryKind::Dir => (0, folder_meta(entry), true),
            EntryKind::Video => (
                1,
                video_meta(entry, self.file_info.get(&entry.path)),
                !watched,
            ),
            EntryKind::Other => (2, human_size(entry.size), false),
        };
        FileData {
            title: entry.name.clone().into(),
            meta: meta.into(),
            kind,
            accent,
            tag: tag.into(),
            tag_kind: tag_kind.into(),
            tag_icon: if watched {
                icon("check")
            } else {
                Default::default()
            },
        }
    }

    fn ask_file_details(&self, browser: &BrowserState) {
        let Some(prober) = &self.prober else { return };
        let dir = browser.current_dir().map(Path::to_path_buf);
        if *self.probed_dir.borrow() == dir {
            return;
        }
        self.probed_dir.replace(dir);
        prober.want(
            browser
                .entries
                .iter()
                .filter(|e| e.kind == EntryKind::Video && !self.file_info.contains_key(&e.path))
                .map(|e| e.path.clone())
                .collect(),
        );
    }

    pub(super) fn file_details_ready(&mut self, path: PathBuf, info: mio_player::MediaInfo) {
        self.file_info.insert(path.clone(), info);
        if self.screen == Screen::Series && !self.details_timer.running() {
            self.details_timer.start(
                slint::TimerMode::SingleShot,
                Duration::from_millis(300),
                || {
                    super::with_app(|a| {
                        if a.screen == Screen::Series {
                            a.sync_series();
                        }
                    });
                },
            );
        }
        if self.screen != Screen::Browser {
            return;
        }
        let Some(ui) = self.ui() else { return };
        let Some(browser) = &self.browser else { return };
        let Some(i) = browser.entries.iter().position(|e| e.path == path) else {
            return;
        };
        let row = self.file_row(browser, i, &browser.entries[i]);
        ui.global::<Browse>().get_files().rows.set_row_data(i, row);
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
        let index = self.browser.as_ref().map_or(0, |b| b.nav.index());
        match input.key {
            Key::Enter | Key::Space
                if places
                    && self
                        .browser
                        .as_ref()?
                        .places
                        .get(index)
                        .is_some_and(|p| p.locked) =>
            {
                self.locked_drive_toast();
                None
            }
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
        let Some(browser) = &mut self.browser else {
            return;
        };
        if index == browser.places.len() {
            self.open_storage_settings();
            return;
        }
        let Some(place) = browser.places.get(index) else {
            return;
        };
        if place.locked {
            self.locked_drive_toast();
            return;
        }
        browser.enter_dir(place.path.clone());
        self.sync_files();
    }

    fn open_storage_settings(&mut self) {
        self.handle(Action::OpenSettings);
        if let Some(storage) = crate::settings::Category::ALL
            .iter()
            .position(|c| *c == crate::settings::Category::Storage)
        {
            self.settings.select_category(storage);
            self.show_screen();
        }
    }

    fn locked_drive_toast(&mut self) {
        self.push_toast(
            crate::overlays::Toast::new(Kind::Info, "lock", "This drive is encrypted").body(
                "Windows encrypted it with BitLocker or Device encryption, so Mio cannot read it. Turn                  encryption off in Windows to play from it here.",
            ),
        );
    }

    pub(super) fn files_row(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
        let Some(browser) = &mut self.browser else {
            return;
        };
        browser.nav.select(index);
        let action = browser.activate(index);
        self.after_action(action);
    }

    pub(super) fn files_crumb(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
        let Some(browser) = &mut self.browser else {
            return;
        };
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
            places.push(Place {
                name,
                path: folder,
                locked: false,
                detail: String::new(),
                used: None,
            });
        }
        places
    }

    pub(super) fn arm_hero_timer(&self, restart: bool) {
        let turning = self.screen == Screen::Home
            && !self.home.searching
            && !self.home.history
            && self.home.slides.len() > 1;
        if !turning {
            self.hero_timer.stop();
        } else if restart || !self.hero_timer.running() {
            self.hero_timer
                .start(slint::TimerMode::Repeated, HERO_TURN, || {
                    super::with_app(App::turn_hero);
                });
        }
    }

    fn turn_hero(&mut self) {
        if self.screen != Screen::Home || self.ignore_input || self.card_menu.is_some() {
            return;
        }
        self.request_turn(1);
    }

    fn request_turn(&self, step: i32) {
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        b.set_hero_go_dir(step);
        b.set_hero_go(b.get_hero_go().wrapping_add(1));
    }

    pub(super) fn hero_slide(&mut self, i: usize) {
        if self.screen != Screen::Home {
            return;
        }
        self.home.goto_slide(i);
        self.sync_home();
        self.arm_hero_timer(true);
    }

    pub(super) fn hero_action(&mut self, col: usize) {
        self.card_clicked(0, col);
    }

    pub(super) fn input_series(&mut self, input: Input) -> Option<Action> {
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
            .and_then(|s| self.meta.series(s))
            .map(|s| s.id);
        let mut order = vec![0, 1];
        if show.is_some_and(|id| !self.list_accounts().is_empty() && self.list_entry(id).is_some())
        {
            order.push(4);
        }
        if show.is_some_and(|id| self.favourite_state(id) > 0) {
            order.push(5);
        }
        order.push(3);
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

    pub(super) fn series_action(&mut self, index: usize) -> Option<Action> {
        if self.ignore_input || self.screen != Screen::Series {
            return None;
        }
        let state = self.series.as_mut()?;
        let series = self.library.series.get(state.index)?;
        state.action = index;
        match index {
            0 => {
                let current = state.current();
                state.jump_to(current);
                let action = state.activate(state.local(), series);
                self.after_action(action);
                None
            }
            1 => {
                let show = self.meta.series(series).map(|s| super::listui::ListTarget {
                    show: s.id,
                    mal: s.id_mal,
                    episodes: s.episodes,
                });
                match show {
                    Some(target) if !self.list_accounts().is_empty() => self.open_list_menu(target),
                    _ => {
                        if let Some(state) = self.series.as_mut() {
                            state.jump_to_current();
                        }
                        self.sync_series();
                    }
                }
                None
            }
            4 => {
                if let Some(target) = self.meta.series(series).map(|s| super::listui::ListTarget {
                    show: s.id,
                    mal: s.id_mal,
                    episodes: s.episodes,
                }) {
                    self.open_edit(target);
                }
                None
            }
            5 => {
                if let Some(id) = self.meta.series(series).map(|s| s.id) {
                    self.toggle_favourite(id);
                }
                None
            }
            2 => {
                let index = state.index;
                if let Some((show, episode)) = self.find_next_missing(index) {
                    self.open_find(show, episode, false);
                } else if !self.has_sources() {
                    self.open_extensions_settings();
                }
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
        let Some(state) = self.series.as_mut() else {
            return;
        };
        state.pick_range(page);
        self.sync_series();
    }

    pub(super) fn series_synopsis_picked(&mut self) {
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

    pub(super) fn synopsis_long(&self) -> bool {
        self.ui()
            .is_some_and(|ui| ui.global::<Browse>().get_series_synopsis_long())
    }

    pub(super) fn series_episode_picked(&mut self, local: usize) {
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

    pub(super) fn series_back(&mut self) {
        if self.ignore_input || !matches!(self.screen, Screen::Series | Screen::Preview) {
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
            .secondary("Cancel", None)
            .key("mark-watched"),
        );
        self.sync_overlays();
    }

    pub(super) fn mark_series_watched(&mut self, index: usize) {
        let Some(series) = self.library.series.get(index) else {
            return;
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        for episode in &series.episodes {
            let key = episode.file.key();
            let known = self
                .store
                .watch(&key)
                .ok()
                .flatten()
                .map_or(0.0, |r| r.duration);
            let duration = known.max(1.0);
            let record = mio_store::WatchRecord {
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
        let remote = self
            .library
            .series
            .get(index)
            .map(|s| self.series_remote(s))
            .unwrap_or_default();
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

enum SeriesKey {
    None,
    Sync,
    Back,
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

fn series_key(state: &mut SeriesState, input: Input, long: bool, order: &[usize]) -> SeriesKey {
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

    fn series() -> Series {
        let library = build_library((1..=3).map(|n| FileEntry {
            path: PathBuf::from(format!("D:/anime/[G] Show - {n:02}.mkv")),
            size: 1,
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
