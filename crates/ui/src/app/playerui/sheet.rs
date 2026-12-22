use super::super::App;
use super::super::wire::to_model;
use super::STILLS_AROUND;
use crate::browser::{BrowserState, Location};
use crate::fmt;
use crate::input::{Input, Key};
use crate::nav::ListNav;
use crate::rows::{Marker, Row};
use crate::screen::{Action, BrowseMode};
use crate::series::SeriesState;
use crate::tracks::Menu;
use crate::tune::{ASPECTS, SUB_POSITIONS, delay_text};
use crate::{OptionData, Player, StepData, SwitchData};
use mio_core::media::MediaKey;
use mio_core::resume::{Progress, ResumeState, classify};
use mio_sources::local::EntryKind;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

impl App {
    pub(crate) fn sync_menu(&self) {
        let Some(ui) = self.ui() else { return };
        let p = ui.global::<Player>();
        let Some((menu, nav)) = &self.view.menu else {
            p.set_sheet_open(false);
            return;
        };
        let (rows, heading, note) = self.sheet_rows(*menu);
        let (steps, options, switches) = self.sheet_controls(*menu);
        p.set_sheet_on(i32::from(self.second.sheet_on));
        p.set_sheet_tab(menu.tab());
        p.set_sheet_heading(heading.into());
        p.set_sheet_note(note.into());
        p.set_sheet_selected(nav.index() as i32);
        p.set_sheet_rows(self.rows_with_stills(&rows));
        p.set_sheet_steps(ModelRc::new(VecModel::from(steps)));
        p.set_sheet_options(ModelRc::new(VecModel::from(options)));
        p.set_sheet_switches(ModelRc::new(VecModel::from(switches)));
        p.set_sheet_open(true);
    }

    pub(in crate::app) fn rows_with_stills(&self, rows: &[Row]) -> ModelRc<crate::RowData> {
        let model = to_model(rows);
        for (i, row) in rows.iter().enumerate().filter(|(_, r)| !r.still.is_empty()) {
            let Some(mut data) = model.row_data(i) else {
                continue;
            };
            data.thumb = self
                .meta
                .data
                .image(&row.still, mio_anilist::ArtKind::Still);
            if row.marker != Marker::None {
                data.badge = data.icon.clone();
            }
            model.set_row_data(i, data);
        }
        model
    }

    pub(crate) fn stream_show(&self) -> Option<(i64, u32, &mio_anilist::Show)> {
        let playing = self.live.playing.as_ref().filter(|p| p.stream)?;
        let (id, episode) = playing.key.parse_al()?;
        let show = self.meta.data.by_id(id)?;
        (crate::stream::stream_episode_count(show.aired(), show.episodes, episode) > 1)
            .then_some((id, episode, show))
    }

    pub(in crate::app) fn has_episodes(&self) -> bool {
        self.live
            .playing
            .as_ref()
            .is_some_and(|p| p.series.is_some())
            || self.stream_show().is_some()
    }

    pub(super) fn available_menu(&self, menu: Menu) -> Menu {
        if menu != Menu::Episodes || self.has_episodes() {
            menu
        } else if self.live.state.sub_tracks.is_empty() {
            Menu::Audio
        } else {
            Menu::Subs
        }
    }

    pub(crate) fn episodes_changed(&mut self) {
        self.sync_player();
        self.sync_second();
        if matches!(&self.view.menu, Some((Menu::Episodes, _))) {
            self.sync_menu();
        }
    }

    pub(super) fn stream_episode_watched(&self, id: i64, episode: u32) -> bool {
        self.list_watched(id, episode)
            || self
                .store
                .watch(&MediaKey::al(id, episode))
                .ok()
                .flatten()
                .is_some_and(|r| {
                    matches!(
                        classify(Some(Progress {
                            position: r.position,
                            duration: r.duration,
                        })),
                        ResumeState::Watched
                    )
                })
    }

    pub(super) fn stream_episode_rows(&self) -> Option<(Vec<Row>, String, String)> {
        let (id, current, show) = self.stream_show()?;
        let count = crate::stream::stream_episode_count(show.aired(), show.episodes, current);
        let mut watched = 0;
        let rows = (1..=count)
            .map(|n| {
                let done = self.stream_episode_watched(id, n);
                watched += u32::from(done);
                let info = show.episode(n);
                let title = info
                    .map(|i| i.title.clone())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| format!("Episode {n}"));
                let mut row = Row::new(n as usize - 1, title).kicker(n.to_string());
                if let Some(info) = info.filter(|_| n.abs_diff(current) <= STILLS_AROUND) {
                    row = row.still(info.image.clone());
                }
                if n == current {
                    row.progress = self
                        .player
                        .position()
                        .filter(|_| self.live.state.duration > 0.0)
                        .map(|position| {
                            (position / self.live.state.duration).clamp(0.0, 1.0) as f32
                        });
                    row.marker(Marker::Accent).icon("audio-lines")
                } else if done && !row.still.is_empty() {
                    row.marker(Marker::Dim).icon("circle-check")
                } else if done {
                    row.marker(Marker::Done).icon("circle-check")
                } else {
                    row.icon("play")
                }
            })
            .collect();
        Some((
            rows,
            "Episodes".into(),
            format!("{watched} of {count} watched"),
        ))
    }

    pub(super) fn subtitle_file_rows(browser: &BrowserState) -> (Vec<Row>, String, String) {
        let mut rows = vec![Row::new(0, "Back").icon("chevron-left")];
        let mut heading = "Load from a drive".to_string();
        let mut note = String::new();
        match browser.location {
            Location::Places => {
                rows.extend(browser.places.iter().enumerate().map(|(i, place)| {
                    Row::new(i + 1, place.name.clone())
                        .subtitle(place.detail.clone())
                        .icon("hard-drive")
                }));
            }
            Location::Dir(_) => {
                rows.extend(browser.entries.iter().enumerate().map(|(i, entry)| {
                    let kind = if entry.kind == EntryKind::Dir {
                        "folder"
                    } else {
                        "captions"
                    };
                    Row::new(i + 1, entry.name.clone()).icon(kind)
                }));
                if let Some((name, _)) = browser.crumbs().pop() {
                    heading = name;
                }
                if browser.shows_loading() {
                    note = "Loading".to_string();
                } else if let Some(error) = &browser.error {
                    rows.push(
                        Row::new(1, "Retry folder")
                            .subtitle(error.clone())
                            .icon("refresh-cw"),
                    );
                } else if browser.more() {
                    rows.push(Row::new(rows.len(), "Show more").icon("chevron-down"));
                } else if !browser.loading && browser.entries.is_empty() {
                    note = "No subtitles here".to_string();
                }
            }
        }
        (rows, heading, note)
    }

    pub(super) fn open_subtitle_files(&mut self) {
        let places: Vec<_> = self.places().into_iter().filter(|p| !p.locked).collect();
        self.request_places();
        let mut browser = BrowserState::new(BrowseMode::PickSubtitle, places);
        browser.set_view(self.prefs.files_sort, self.prefs.files_hidden);
        let folder = self
            .live
            .playing
            .as_ref()
            .filter(|p| !p.stream)
            .and_then(|_| self.view.file_dir.clone());
        if let Some(dir) = folder {
            browser.enter_dir(dir);
        }
        self.view.sub_files = Some(browser);
        self.subtitle_files_moved();
    }

    pub(in crate::app) fn subtitle_places(&mut self, places: Vec<mio_sources::drives::Place>) {
        let Some(browser) = &mut self.view.sub_files else {
            return;
        };
        let at_places = browser.location == crate::browser::Location::Places;
        browser.set_places(places.into_iter().filter(|p| !p.locked).collect());
        if at_places {
            self.subtitle_files_moved();
        }
    }

    pub(in crate::app) fn subtitle_files_moved(&mut self) {
        let count = self
            .view
            .sub_files
            .as_ref()
            .map_or(0, |b| b.row_count() + 1);
        if let Some((_, nav)) = &mut self.view.menu {
            *nav = ListNav::new(count);
        }
        self.sync_menu();
    }

    pub(super) fn close_subtitle_files(&mut self) {
        self.view.sub_files = None;
        let nav = Menu::Subs.nav(&self.live.state);
        if let Some((_, current)) = &mut self.view.menu {
            *current = nav;
        }
        self.sync_menu();
    }

    pub(super) fn subtitle_files_back(&mut self) {
        if self
            .view
            .sub_files
            .as_mut()
            .is_some_and(BrowserState::go_up)
        {
            self.subtitle_files_moved();
        } else {
            self.close_subtitle_files();
        }
    }

    pub(super) fn subtitle_file_picked(&mut self, index: usize) {
        if index == 0 {
            self.subtitle_files_back();
            return;
        }
        let picked = self
            .view
            .sub_files
            .as_mut()
            .and_then(|b| b.activate(index - 1));
        match picked {
            Some(action @ Action::LoadSubtitle(_)) => {
                self.handle(action);
                self.close_subtitle_files();
            }
            _ => self.subtitle_files_moved(),
        }
    }

    pub(in crate::app) fn sheet_rows(&self, menu: Menu) -> (Vec<Row>, String, String) {
        if let Some(browser) = self.view.sub_files.as_ref().filter(|_| menu == Menu::Subs) {
            return Self::subtitle_file_rows(browser);
        }
        match menu {
            Menu::Episodes => {
                if let Some(stream) = self.stream_episode_rows() {
                    return stream;
                }
                let Some(series) = self
                    .live
                    .playing
                    .as_ref()
                    .and_then(|p| p.series)
                    .and_then(|i| self.library.series.get(i).map(|s| (i, s)))
                else {
                    return (
                        Vec::new(),
                        String::new(),
                        "This file is not part of a series".into(),
                    );
                };
                let mut state = SeriesState::open(
                    series.0,
                    series.1,
                    &*self.store,
                    self.series_remote(series.1),
                );
                state.apply_list(
                    series.1,
                    |e| super::super::listwrite::list_key(&self.meta.data, series.1, e),
                    |show, n| self.list_watched(show, n),
                    |show| {
                        self.list_entry(show).is_some_and(|e| {
                            matches!(
                                e.status,
                                mio_accounts::ListStatus::Watching
                                    | mio_accounts::ListStatus::Rewatching
                            )
                        })
                    },
                );
                let current = self.live.playing.as_ref().map(|p| &p.key);
                let watched = state
                    .states
                    .iter()
                    .filter(|s| matches!(s, ResumeState::Watched))
                    .count();
                let rows = series
                    .1
                    .episodes
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let label = fmt::episode_label(&e.parsed).unwrap_or_else(|| "File".into());
                        let row = Row::new(i, label).subtitle(fmt::file_name(&e.file.path));
                        if current.is_some_and(|k| e.file.is_key(k)) {
                            row.marker(Marker::Accent)
                                .icon("audio-lines")
                                .trailing("Playing")
                        } else if matches!(state.states.get(i), Some(ResumeState::Watched)) {
                            row.marker(Marker::Done).icon("circle-check")
                        } else {
                            row.icon("play")
                        }
                    })
                    .collect();
                (
                    rows,
                    format!("{watched} of {} watched", series.1.episodes.len()),
                    String::new(),
                )
            }
            Menu::Subs | Menu::Audio | Menu::Chapters => {
                let note = match menu {
                    Menu::Chapters => "This file has no chapters",
                    Menu::Audio => "No audio tracks",
                    _ => "",
                };
                let heading = if menu == Menu::Chapters {
                    "Chapters"
                } else {
                    ""
                };
                (menu.rows(&self.live.state), heading.into(), note.into())
            }
            Menu::Video => (
                Vec::new(),
                String::new(),
                format!(
                    "Hardware decoding: {}",
                    self.player
                        .hwdec_current()
                        .filter(|h| h != "no")
                        .unwrap_or_else(|| "off".into())
                ),
            ),
        }
    }

    pub(super) fn sheet_controls(
        &self,
        menu: Menu,
    ) -> (Vec<StepData>, Vec<OptionData>, Vec<SwitchData>) {
        if self.view.sub_files.is_some() {
            return (Vec::new(), Vec::new(), Vec::new());
        }
        let t = &self.live.tune;
        let step = |label: &str, value: String| StepData {
            label: label.into(),
            value: value.into(),
            sub: Default::default(),
            reset: false,
        };
        let switch = |label: &str, on: bool| SwitchData {
            label: label.into(),
            on,
        };
        let option = |label: &str, options: &[&str], current: usize| OptionData {
            label: label.into(),
            options: ModelRc::new(VecModel::from(
                options
                    .iter()
                    .map(|o| SharedString::from(*o))
                    .collect::<Vec<_>>(),
            )),
            current: current as i32,
        };
        match menu {
            Menu::Subs => (
                vec![
                    step("Delay", delay_text(t.sub_delay)),
                    step("Size", format!("{}%", t.sub_size)),
                ],
                vec![option("Position", &SUB_POSITIONS, t.sub_pos)],
                vec![switch("Override styling", t.override_styling)],
            ),
            Menu::Audio => (
                vec![
                    StepData {
                        sub: self.output_delay_label().into(),
                        reset: t.audio_delay != 0,
                        ..step("Delay", delay_text(t.audio_delay))
                    },
                    step("Volume boost", t.boost_text()),
                ],
                Vec::new(),
                Vec::new(),
            ),
            Menu::Video => (
                vec![step("Zoom", format!("{}%", t.zoom))],
                vec![option("Aspect", &ASPECTS, t.aspect)],
                vec![
                    switch("Deband", t.deband),
                    switch("Deinterlace", t.deinterlace),
                ],
            ),
            Menu::Episodes | Menu::Chapters => (Vec::new(), Vec::new(), Vec::new()),
        }
    }

    pub(crate) fn open_sheet(&mut self, menu: Menu) {
        let menu = self.available_menu(menu);
        if self.view.menu.is_none() {
            self.second.sheet_on = self.sheet_home();
        }
        self.view.sub_files = None;
        self.view.popup = None;
        if menu == Menu::Episodes
            && let Some((id, ..)) = self.stream_show()
        {
            self.meta.data.open(id);
        }
        let mut nav = menu.nav(&self.live.state);
        if menu == Menu::Episodes {
            let rows = self.sheet_rows(menu).0;
            nav = ListNav::new(rows.len());
            if let Some(at) = rows.iter().position(|r| r.marker == Marker::Accent) {
                nav.select(at);
            }
        }
        self.view.menu = Some((menu, nav));
        self.sync_menu();
        self.sync_player();
        self.retime();
    }

    pub(crate) fn toggle_menu(&mut self, menu: Menu) {
        let menu = self.available_menu(menu);
        if matches!(&self.view.menu, Some((m, _)) if *m == menu) {
            self.close_menu();
        } else {
            self.open_sheet(menu);
        }
    }

    pub(crate) fn tracks_changed(&mut self) {
        self.sync_second();
        if self.view.sub_files.is_some() {
            return;
        }
        let nav = match &self.view.menu {
            Some((menu @ (Menu::Subs | Menu::Audio), _)) => menu.nav(&self.live.state),
            _ => return,
        };
        if let Some((_, current)) = &mut self.view.menu {
            *current = nav;
        }
        self.sync_menu();
    }

    pub(crate) fn close_menu(&mut self) {
        self.view.menu = None;
        self.view.sub_files = None;
        self.sync_menu();
        self.poke_overlay(true);
    }

    pub(crate) fn pick(&mut self, index: usize) {
        let Some((menu, _)) = self.view.menu else {
            return;
        };
        if self.view.sub_files.is_some() {
            self.subtitle_file_picked(index);
            return;
        }
        if menu == Menu::Subs && index == self.live.state.sub_tracks.len() + 1 {
            self.open_subtitle_files();
            return;
        }
        let state = &self.live.state;
        match menu {
            Menu::Audio => self
                .player
                .set_audio_track(state.audio_tracks.get(index).map(|t| t.id)),
            Menu::Subs => {
                let id = state.sub_tracks.get(index).map(|t| t.id);
                self.show_chosen_subtitles(id);
                self.player.set_sub_track(id);
            }
            Menu::Chapters => {
                if let Some(ch) = state.chapters.get(index) {
                    self.player.seek_absolute(ch.start);
                }
                self.close_menu();
                return;
            }
            Menu::Episodes => {
                self.play_episode_at(index);
                return;
            }
            Menu::Video => {}
        }
        self.sync_menu();
    }

    pub(crate) fn play_episode_at(&mut self, index: usize) {
        if let Some((id, current, _)) = self.stream_show() {
            let episode = index as u32 + 1;
            self.close_menu();
            if episode != current && !self.torrent_play_episode(episode) {
                self.open_find(id, episode, false);
            }
            return;
        }
        let target = self
            .live
            .playing
            .as_ref()
            .and_then(|p| p.series)
            .and_then(|i| self.library.series.get(i).map(|s| (i, s)))
            .and_then(|(i, s)| s.episodes.get(index).map(|e| (i, e.file.path.clone())));
        if let Some((series, path)) = target {
            self.close_menu();
            self.start(path, Some(series));
        }
    }

    pub(crate) fn sheet_step(&mut self, index: usize, direction: i32) {
        let Some((menu, _)) = self.view.menu else {
            return;
        };
        match (menu, index) {
            (Menu::Subs, 0) => {
                self.live.tune.step_sub_delay(direction);
                self.player.set_property(
                    "sub-delay",
                    (self.live.tune.sub_delay as f64 / 1000.0).to_string(),
                );
            }
            (Menu::Subs, _) => {
                self.live.tune.step_sub_size(direction);
                self.player.set_property(
                    "sub-scale",
                    (self.live.tune.sub_size as f64 / 100.0).to_string(),
                );
            }
            (Menu::Audio, 1) => {
                self.live.tune.step_boost(direction);
                self.boost_changed();
            }
            (Menu::Audio, _) => {
                if direction == 0 {
                    self.live.tune.audio_delay = 0;
                } else {
                    self.live.tune.step_audio_delay(direction);
                }
                self.player.set_property(
                    "audio-delay",
                    (self.live.tune.audio_delay as f64 / 1000.0).to_string(),
                );
                self.output_delay_changed();
            }
            (Menu::Video, _) => {
                self.live.tune.step_zoom(direction);
                self.apply_tune();
            }
            _ => {}
        }
        self.sync_menu();
    }

    pub(crate) fn sheet_option(&mut self, index: usize, choice: usize) {
        match self.view.menu.as_ref().map(|(m, _)| *m) {
            Some(Menu::Subs) if index == 0 => {
                self.live.tune.sub_pos = choice.min(2);
                self.view.raised = None;
                self.raise_subtitles(self.overlay_visible());
            }
            Some(Menu::Video) if index == 0 => {
                self.live.tune.aspect = choice.min(ASPECTS.len() - 1);
                self.apply_tune();
            }
            _ => {}
        }
        self.sync_menu();
    }

    pub(crate) fn sheet_switch(&mut self, index: usize, on: bool) {
        match (self.view.menu.as_ref().map(|(m, _)| *m), index) {
            (Some(Menu::Subs), 0) => self.live.tune.override_styling = on,
            (Some(Menu::Video), 0) => self.live.tune.deband = on,
            (Some(Menu::Video), 1) => self.live.tune.deinterlace = on,
            _ => return,
        }
        self.apply_tune();
        self.sync_menu();
    }

    pub(crate) fn input_menu(&mut self, input: Input) -> Option<Action> {
        if input.is_back() {
            if self.view.sub_files.is_some() {
                self.subtitle_files_back();
            } else {
                self.close_menu();
            }
            return None;
        }
        let Some((menu, nav)) = &mut self.view.menu else {
            return None;
        };
        let menu = *menu;
        match input.key {
            Key::Enter | Key::Space => {
                let index = nav.index();
                self.pick(index);
            }
            Key::Left | Key::Right if menu != Menu::Chapters && self.view.sub_files.is_none() => {
                let delta = if input.key == Key::Right { 1 } else { 3 };
                let tab = (menu.tab() + delta) % 4;
                self.open_sheet(Menu::from_tab(tab));
            }
            Key::Char(c) if c.eq_ignore_ascii_case(&'c') && menu == Menu::Chapters => {
                self.close_menu()
            }
            _ => {
                if nav.apply(input) {
                    self.sync_menu();
                }
            }
        }
        None
    }
}
