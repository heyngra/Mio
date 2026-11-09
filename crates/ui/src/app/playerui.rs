use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use mio_core::chapters::{Chapter, Skip, ending, opening, skip, skip_target};
use mio_core::media::MediaKey;
use mio_core::resume::{Progress, ResumeState, classify};
use slint::{ComponentHandle, Model, ModelRc, SharedString, TimerMode, VecModel};

use super::torrents::buffer_pill;
use super::{App, NEXT_LEAD, OVERLAY_TIMEOUT, POKE_THROTTLE, TICK, to_model, with_app};
use crate::art;
use crate::fmt;
use crate::gesture::{self, Context, Level, Outcome, Preview, TapEffect, ToggleEffect, Update};
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::nav::ListNav;
use crate::rows::{Marker, Row};
use mio_sources::local::EntryKind;

use crate::browser::{BrowserState, Location};
use crate::screen::{Action, BrowseMode};
use crate::series::SeriesState;
use crate::status::volume_icon;
use crate::tracks::Menu;
use crate::tune::{ASPECTS, SUB_POSITIONS, delay_text};
use crate::{OptionData, Player, Seg, StepData, SwitchData};

const SLOW_SEEK: Duration = Duration::from_millis(400);
const HUD_TIME: Duration = Duration::from_millis(800);
const WATCH_EVERY: Duration = Duration::from_secs(1);
const STALL_AFTER: f64 = 2.0;
const STILLS_AROUND: u32 = 12;

pub fn chapter_at(chapters: &[Chapter], position: f64) -> Option<&Chapter> {
    chapters
        .iter()
        .find(|c| position >= c.start && position < c.end)
        .or_else(|| chapters.last().filter(|c| position >= c.start))
}

pub fn segments(chapters: &[Chapter], duration: f64) -> Vec<(f32, f32)> {
    if duration <= 0.0 || chapters.is_empty() {
        return vec![(0.0, 1.0)];
    }
    let mut out: Vec<(f32, f32)> = chapters
        .iter()
        .map(|c| {
            (
                (c.start / duration).clamp(0.0, 1.0) as f32,
                (c.end / duration).clamp(0.0, 1.0) as f32,
            )
        })
        .filter(|(a, b)| b > a)
        .collect();
    if let Some(first) = out.first_mut() {
        first.0 = 0.0;
    }
    if let Some(last) = out.last_mut() {
        last.1 = 1.0;
    }
    if out.is_empty() {
        out.push((0.0, 1.0));
    }
    out
}

fn skip_label(chapters: &[Chapter], position: f64) -> &'static str {
    match skip(chapters, position) {
        Some((_, Skip::Ending)) => "Skip ending",
        _ => "Skip opening",
    }
}

impl App {
    fn auto_skip(&mut self, position: f64) {
        if !self.prefs.auto_skip || self.pstate.paused {
            return;
        }
        let Some(to) = skip_target(&self.pstate.chapters, position) else {
            return;
        };
        if self.view.auto_skipped != Some(to.to_bits()) {
            self.view.auto_skipped = Some(to.to_bits());
            self.player.seek_absolute(to);
        }
    }

    pub(super) fn sync_player(&mut self) {
        let Some(ui) = self.ui() else { return };
        let Some((title, subtitle)) = self.playing.as_ref().map(|p| p.header.clone()) else {
            return;
        };
        let p = ui.global::<Player>();
        let position = self.player.position().unwrap_or(0.0);
        let duration = self.pstate.duration;
        let fraction = match self.view.scrub {
            Some(f) => f,
            None if duration > 0.0 => (position / duration).clamp(0.0, 1.0) as f32,
            None => 0.0,
        };
        let controls = self.overlay_visible();
        p.set_title(title.into());
        p.set_subtitle(subtitle.into());
        p.set_paused(self.pstate.paused);
        p.set_loading(!self.pstate.loaded);
        p.set_error(self.pstate.error.clone().unwrap_or_default().into());
        p.set_controls(controls);
        p.set_position(fraction);
        let mpv_until = self.player.buffered_until();
        let buffered = match self.stream_buffer() {
            Some(held) => crate::stream::buffered_fraction(
                position,
                duration,
                held.file_size,
                held.ahead,
                mpv_until,
            ),
            None => match mpv_until {
                Some(t) if duration > 0.0 => (t / duration).clamp(0.0, 1.0) as f32,
                _ => fraction,
            },
        };
        p.set_buffered(buffered.max(fraction));
        p.set_time_now(fmt::time(position).into());
        p.set_time_total(fmt::time(duration).into());
        p.set_chapter(
            chapter_at(&self.pstate.chapters, position)
                .map(|c| c.title.clone())
                .unwrap_or_default()
                .into(),
        );
        p.set_speed(self.tune.speed_label().into());
        p.set_volume(self.prefs.volume as f32 / 100.0);
        p.set_muted(self.prefs.muted);
        p.set_volume_icon(icon(volume_icon(self.prefs.muted, self.prefs.volume)));
        let (release, status, ready) = self.upnext.card();
        p.set_next_release(release.into());
        p.set_next_status(status.into());
        p.set_next_ready(ready);
        p.set_has_next(self.playing.as_ref().is_some_and(|p| p.next.is_some()));
        p.set_has_episodes(self.has_episodes());
        p.set_has_subs(!self.pstate.sub_tracks.is_empty());
        p.set_skip_visible(
            skip(&self.pstate.chapters, position).is_some() && !self.prefs.auto_skip,
        );
        p.set_skip_label(skip_label(&self.pstate.chapters, position).into());
        self.auto_skip(position);
        p.set_buffering(self.pstate.loaded && (self.pstate.buffering || self.view.seek_slow));
        p.set_buffer_percent(if self.pstate.buffering {
            self.pstate.buffer_percent as i32
        } else {
            0
        });
        let (speed, peers) = self
            .stream_buffer()
            .map_or_else(Default::default, |s| buffer_pill(s.down_bps, s.peers));
        p.set_buffer_speed(speed.into());
        p.set_buffer_peers(peers.into());
        let stats = if self.show_stats {
            self.stats_text()
        } else {
            String::new()
        };
        p.set_stats(stats.into());

        let key = (self.pstate.chapters.len(), duration.to_bits());
        if self.view.segs_key != Some(key) {
            self.view.segs_key = Some(key);
            let segs: Vec<Seg> = segments(&self.pstate.chapters, duration)
                .into_iter()
                .map(|(start, end)| Seg { start, end })
                .collect();
            p.set_segs(ModelRc::new(VecModel::from(segs)));
        }

        let next = self.playing.as_ref().and_then(|p| p.next.clone());
        match (self.next_card(), next) {
            (Some((left, fraction)), Some(next)) => {
                let (show, title, thumb) = self.next_card_text(&next);
                let (c1, c2) = art::colors(&show);
                p.set_next_thumb(thumb);
                p.set_next_open(true);
                p.set_next_seconds(left.ceil() as i32);
                p.set_next_fraction(fraction);
                p.set_next_title(title.into());
                p.set_next_c1(art::color(c1));
                p.set_next_c2(art::color(c2));
                p.set_next_initials(art::initials(&show).into());
            }
            _ => p.set_next_open(false),
        }
        self.raise_subtitles(controls);
    }

    fn raise_subtitles(&mut self, controls: bool) {
        if self.view.raised != Some(controls) {
            self.view.raised = Some(controls);
            self.player
                .set_property("sub-pos", self.tune.sub_pos_value(controls).to_string());
        }
    }

    pub(super) fn apply_tune(&mut self) {
        let controls = self.overlay_visible();
        self.view.raised = Some(controls);
        self.tune.apply(&self.player, controls);
    }

    pub(super) fn sync_menu(&self) {
        let Some(ui) = self.ui() else { return };
        let p = ui.global::<Player>();
        let Some((menu, nav)) = &self.view.menu else {
            p.set_sheet_open(false);
            return;
        };
        let (rows, heading, note) = self.sheet_rows(*menu);
        let (steps, options, switches) = self.sheet_controls(*menu);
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

    fn rows_with_stills(&self, rows: &[Row]) -> ModelRc<crate::RowData> {
        let model = to_model(rows);
        for (i, row) in rows.iter().enumerate().filter(|(_, r)| !r.still.is_empty()) {
            let Some(mut data) = model.row_data(i) else {
                continue;
            };
            data.thumb = self.meta.image(&row.still, mio_anilist::ArtKind::Still);
            if row.marker != Marker::None {
                data.badge = data.icon.clone();
            }
            model.set_row_data(i, data);
        }
        model
    }

    fn stream_show(&self) -> Option<(i64, u32, &mio_anilist::Show)> {
        let playing = self.playing.as_ref().filter(|p| p.stream)?;
        let (id, episode) = playing.key.parse_al()?;
        let show = self.meta.by_id(id)?;
        (crate::stream::stream_episode_count(show.aired(), show.episodes, episode) > 1)
            .then_some((id, episode, show))
    }

    fn has_episodes(&self) -> bool {
        self.playing.as_ref().is_some_and(|p| p.series.is_some()) || self.stream_show().is_some()
    }

    fn available_menu(&self, menu: Menu) -> Menu {
        if menu != Menu::Episodes || self.has_episodes() {
            menu
        } else if self.pstate.sub_tracks.is_empty() {
            Menu::Audio
        } else {
            Menu::Subs
        }
    }

    pub(super) fn episodes_changed(&mut self) {
        self.sync_player();
        if matches!(&self.view.menu, Some((Menu::Episodes, _))) {
            self.sync_menu();
        }
    }

    fn stream_episode_watched(&self, id: i64, episode: u32) -> bool {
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

    fn stream_episode_rows(&self) -> Option<(Vec<Row>, String, String)> {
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
                let minutes = info
                    .and_then(|i| i.minutes)
                    .map_or_else(String::new, |m| format!("{m} min"));
                let kicker = if n == current {
                    format!("EPISODE {n} · PLAYING")
                } else {
                    format!("EPISODE {n}")
                };
                let mut row = Row::new(n as usize - 1, title)
                    .kicker(kicker)
                    .subtitle(minutes);
                if let Some(info) = info.filter(|_| n.abs_diff(current) <= STILLS_AROUND) {
                    row = row.still(info.image.clone());
                }
                if n == current {
                    row.progress = self
                        .player
                        .position()
                        .filter(|_| self.pstate.duration > 0.0)
                        .map(|position| (position / self.pstate.duration).clamp(0.0, 1.0) as f32);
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

    fn subtitle_file_rows(browser: &BrowserState) -> (Vec<Row>, String, String) {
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
                if browser.entries.is_empty() {
                    note = "No subtitles here".to_string();
                }
            }
        }
        (rows, heading, note)
    }

    fn open_subtitle_files(&mut self) {
        let places: Vec<_> = self.places().into_iter().filter(|p| !p.locked).collect();
        let mut browser = BrowserState::new(BrowseMode::PickSubtitle, places);
        let folder = self
            .playing
            .as_ref()
            .filter(|p| !p.stream)
            .and_then(|_| self.view.file_dir.clone())
            .filter(|dir| dir.is_dir());
        if let Some(dir) = folder {
            browser.enter_dir(dir);
        }
        self.view.sub_files = Some(browser);
        self.subtitle_files_moved();
    }

    fn subtitle_files_moved(&mut self) {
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

    fn close_subtitle_files(&mut self) {
        self.view.sub_files = None;
        let nav = Menu::Subs.nav(&self.pstate);
        if let Some((_, current)) = &mut self.view.menu {
            *current = nav;
        }
        self.sync_menu();
    }

    fn subtitle_files_back(&mut self) {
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

    fn subtitle_file_picked(&mut self, index: usize) {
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

    fn sheet_rows(&self, menu: Menu) -> (Vec<Row>, String, String) {
        if let Some(browser) = self.view.sub_files.as_ref().filter(|_| menu == Menu::Subs) {
            return Self::subtitle_file_rows(browser);
        }
        match menu {
            Menu::Episodes => {
                if let Some(stream) = self.stream_episode_rows() {
                    return stream;
                }
                let Some(series) = self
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
                    |e| super::listwrite::list_key(&self.meta, series.1, e),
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
                let current = self.playing.as_ref().map(|p| &p.key);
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
                        if Some(&e.file.key()) == current {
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
                (menu.rows(&self.pstate), heading.into(), note.into())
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

    fn sheet_controls(&self, menu: Menu) -> (Vec<StepData>, Vec<OptionData>, Vec<SwitchData>) {
        if self.view.sub_files.is_some() {
            return (Vec::new(), Vec::new(), Vec::new());
        }
        let t = &self.tune;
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

    pub(super) fn open_sheet(&mut self, menu: Menu) {
        let menu = self.available_menu(menu);
        self.view.sub_files = None;
        if menu == Menu::Episodes
            && let Some((id, ..)) = self.stream_show()
        {
            self.meta.open(id);
        }
        let mut nav = menu.nav(&self.pstate);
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

    pub(super) fn toggle_menu(&mut self, menu: Menu) {
        let menu = self.available_menu(menu);
        if matches!(&self.view.menu, Some((m, _)) if *m == menu) {
            self.close_menu();
        } else {
            self.open_sheet(menu);
        }
    }

    pub(super) fn tracks_changed(&mut self) {
        if self.view.sub_files.is_some() {
            return;
        }
        let nav = match &self.view.menu {
            Some((menu @ (Menu::Subs | Menu::Audio), _)) => menu.nav(&self.pstate),
            _ => return,
        };
        if let Some((_, current)) = &mut self.view.menu {
            *current = nav;
        }
        self.sync_menu();
    }

    pub(super) fn close_menu(&mut self) {
        self.view.menu = None;
        self.view.sub_files = None;
        self.sync_menu();
        self.poke_overlay(true);
    }

    pub(super) fn pick(&mut self, index: usize) {
        let Some((menu, _)) = self.view.menu else {
            return;
        };
        if self.view.sub_files.is_some() {
            self.subtitle_file_picked(index);
            return;
        }
        if menu == Menu::Subs && index == self.pstate.sub_tracks.len() + 1 {
            self.open_subtitle_files();
            return;
        }
        let state = &self.pstate;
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
                if let Some((id, current, _)) = self.stream_show() {
                    let episode = index as u32 + 1;
                    self.close_menu();
                    if episode != current && !self.torrent_play_episode(episode) {
                        self.open_find(id, episode, false);
                    }
                    return;
                }
                let target = self
                    .playing
                    .as_ref()
                    .and_then(|p| p.series)
                    .and_then(|i| self.library.series.get(i).map(|s| (i, s)))
                    .and_then(|(i, s)| s.episodes.get(index).map(|e| (i, e.file.path.clone())));
                if let Some((series, path)) = target {
                    self.close_menu();
                    self.start(path, Some(series));
                }
                return;
            }
            Menu::Video => {}
        }
        self.sync_menu();
    }

    pub(super) fn sheet_step(&mut self, index: usize, direction: i32) {
        let Some((menu, _)) = self.view.menu else {
            return;
        };
        match (menu, index) {
            (Menu::Subs, 0) => {
                self.tune.step_sub_delay(direction);
                self.player.set_property(
                    "sub-delay",
                    (self.tune.sub_delay as f64 / 1000.0).to_string(),
                );
            }
            (Menu::Subs, _) => {
                self.tune.step_sub_size(direction);
                self.player
                    .set_property("sub-scale", (self.tune.sub_size as f64 / 100.0).to_string());
            }
            (Menu::Audio, 1) => {
                self.tune.step_boost(direction);
                self.tune.apply_boost(&self.player);
                self.sync_sheet();
            }
            (Menu::Audio, _) => {
                if direction == 0 {
                    self.tune.audio_delay = 0;
                } else {
                    self.tune.step_audio_delay(direction);
                }
                self.player.set_property(
                    "audio-delay",
                    (self.tune.audio_delay as f64 / 1000.0).to_string(),
                );
                self.output_delay_changed();
            }
            (Menu::Video, _) => {
                self.tune.step_zoom(direction);
                self.apply_tune();
            }
            _ => {}
        }
        self.sync_menu();
    }

    pub(super) fn sheet_option(&mut self, index: usize, choice: usize) {
        match self.view.menu.as_ref().map(|(m, _)| *m) {
            Some(Menu::Subs) if index == 0 => {
                self.tune.sub_pos = choice.min(2);
                self.view.raised = None;
                self.raise_subtitles(self.overlay_visible());
            }
            Some(Menu::Video) if index == 0 => {
                self.tune.aspect = choice.min(ASPECTS.len() - 1);
                self.apply_tune();
            }
            _ => {}
        }
        self.sync_menu();
    }

    pub(super) fn sheet_switch(&mut self, index: usize, on: bool) {
        match (self.view.menu.as_ref().map(|(m, _)| *m), index) {
            (Some(Menu::Subs), 0) => self.tune.override_styling = on,
            (Some(Menu::Video), 0) => self.tune.deband = on,
            (Some(Menu::Video), 1) => self.tune.deinterlace = on,
            _ => return,
        }
        self.apply_tune();
        self.sync_menu();
    }

    pub(super) fn input_menu(&mut self, input: Input) -> Option<Action> {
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

    fn gesture_context(&self) -> Context {
        Context {
            position: self.player.position().unwrap_or(0.0),
            duration: self.pstate.duration,
            volume: self.prefs.volume as f32 / 100.0,
            brightness: self
                .backlight
                .as_ref()
                .and_then(|b| b.percent())
                .map(|p| p as f32 / 100.0),
        }
    }

    pub(super) fn video_down(&mut self, x: f32, y: f32) {
        if self.ignore_input {
            return;
        }
        if self.view.menu.is_some() {
            self.close_menu();
            return;
        }
        self.view.gesture.down(x, y);
        self.view
            .hold_timer
            .start(TimerMode::SingleShot, gesture::HOLD_AFTER, || {
                with_app(App::hold_started);
            });
    }

    fn hold_started(&mut self) {
        if self.view.gesture.hold() {
            self.player.set_property("speed", "2");
            if let Some(ui) = self.ui() {
                ui.global::<Player>().set_hold(true);
            }
        }
    }

    pub(super) fn video_move(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if self.ignore_input || !self.view.gesture.pressed() {
            return;
        }
        let ctx = self.gesture_context();
        let Some(update) = self.view.gesture.moved(x, y, w, h, ctx) else {
            return;
        };
        self.view.hold_timer.stop();
        match update {
            Update::Seek(preview) => self.show_scrub(preview.target, Some(preview)),
            Update::Level(kind, value) => self.apply_level(kind, value),
        }
    }

    pub(super) fn video_up(&mut self, x: f32, w: f32) {
        self.view.hold_timer.stop();
        if self.ignore_input {
            return;
        }
        match self.view.gesture.up(x, w) {
            Outcome::Nothing => {}
            Outcome::Tap(zone) => self.tapped(zone),
            Outcome::Seek(target) => {
                self.hide_scrub();
                self.player.seek_absolute(target);
                self.poke_overlay(true);
            }
            Outcome::Cancelled => self.hide_scrub(),
            Outcome::LevelDone => self.schedule_hud_hide(),
            Outcome::HoldEnded => {
                self.player
                    .set_property("speed", self.tune.speed_value().to_string());
                if let Some(ui) = self.ui() {
                    ui.global::<Player>().set_hold(false);
                }
            }
        }
    }

    pub(super) fn video_cancel(&mut self) {
        self.view.hold_timer.stop();
        let was_held = self.view.gesture.pressed();
        self.view.gesture.cancel();
        if was_held {
            self.player
                .set_property("speed", self.tune.speed_value().to_string());
        }
        self.hide_scrub();
        if let Some(ui) = self.ui() {
            ui.global::<Player>().set_hold(false);
        }
    }

    fn tapped(&mut self, zone: gesture::Zone) {
        if self.view.menu.is_some() {
            self.close_menu();
            return;
        }
        match self.view.taps.tap(zone, Instant::now()) {
            TapEffect::Toggle => self.toggle_controls(),
            TapEffect::Wait => {
                self.view
                    .tap_timer
                    .start(TimerMode::SingleShot, gesture::DOUBLE_TAP, || {
                        with_app(App::toggle_controls);
                    });
            }
            TapEffect::Jump { steps, total } => {
                self.view.tap_timer.stop();
                self.player.seek_relative(steps as f64 * gesture::JUMP_SECS);
                let seconds = (total as f64 - 1.0).max(1.0) * gesture::JUMP_SECS;
                self.show_jump(steps, seconds);
            }
        }
    }

    fn toggle_controls(&mut self) {
        let just_now = self.view.last_poke.elapsed() < POKE_THROTTLE;
        match gesture::toggle_controls(self.view.overlay_shown, just_now, self.view.menu.is_some())
        {
            ToggleEffect::CloseSheet => self.close_menu(),
            ToggleEffect::Hide => {
                self.view.overlay_shown = false;
                self.overlay_timer.stop();
                self.sync_player();
                self.retime();
            }
            ToggleEffect::Show => self.poke_overlay(true),
        }
    }

    pub(super) fn jump(&mut self, direction: i32) {
        self.player
            .seek_relative(direction as f64 * gesture::JUMP_SECS);
        self.poke_overlay(true);
    }

    fn show_jump(&mut self, side: i32, seconds: f64) {
        if let Some(ui) = self.ui() {
            let p = ui.global::<Player>();
            p.set_jump_side(side);
            p.set_jump_text(format!("{seconds:.0} seconds").into());
        }
        self.schedule_hud_hide();
    }

    fn apply_level(&mut self, kind: Level, value: f32) {
        let text = format!("{}%", (value * 100.0).round() as i32);
        match kind {
            Level::Volume => {
                self.prefs.volume = (value * 100.0).round() as u8;
                self.prefs.muted = false;
                self.apply_prefs_to_player();
                self.prefs_timer
                    .start(TimerMode::SingleShot, super::PREFS_SAVE_DELAY, || {
                        with_app(App::save_prefs);
                    });
            }
            Level::Brightness => {
                if let Some(b) = &self.backlight {
                    let _ = b.set_percent((value * 100.0).round() as u8);
                }
            }
        }
        if let Some(ui) = self.ui() {
            let p = ui.global::<Player>();
            p.set_level_kind(
                match kind {
                    Level::Volume => "volume",
                    Level::Brightness => "brightness",
                }
                .into(),
            );
            p.set_level_value(value);
            p.set_level_text(text.into());
            p.set_volume(self.prefs.volume as f32 / 100.0);
            p.set_volume_icon(icon(volume_icon(self.prefs.muted, self.prefs.volume)));
        }
        self.view.hud_timer.stop();
    }

    fn schedule_hud_hide(&mut self) {
        self.view
            .hud_timer
            .start(TimerMode::SingleShot, HUD_TIME, || {
                with_app(App::hide_hud);
            });
    }

    fn hide_hud(&mut self) {
        if let Some(ui) = self.ui() {
            let p = ui.global::<Player>();
            p.set_jump_side(0);
            p.set_level_kind(SharedString::new());
        }
        self.sync_player();
    }

    pub(super) fn follow_seek(&mut self, started: bool) {
        if !self.pstate.seeking {
            self.view.seek_timer.stop();
            self.view.seek_slow = false;
        } else if started {
            self.view
                .seek_timer
                .start(TimerMode::SingleShot, SLOW_SEEK, || {
                    with_app(|app| {
                        app.view.seek_slow = app.pstate.seeking;
                        app.sync_player();
                    });
                });
        }
    }

    pub(super) fn show_scrub(&mut self, target: f64, preview: Option<Preview>) {
        let Some(ui) = self.ui() else { return };
        let duration = self.pstate.duration.max(1.0);
        let position = self.player.position().unwrap_or(0.0);
        let p = ui.global::<Player>();
        p.set_scrub_pos((target / duration).clamp(0.0, 1.0) as f32);
        p.set_scrub_ghost((position / duration).clamp(0.0, 1.0) as f32);
        p.set_scrub_time(fmt::time(target).into());
        p.set_scrub_delta(fmt::signed_time(target - position).into());
        p.set_scrub_chapter(
            chapter_at(&self.pstate.chapters, target)
                .map(|c| c.title.clone())
                .unwrap_or_default()
                .into(),
        );
        if let Some(thumbs) = &self.thumbs {
            thumbs.request(target);
        }
        p.set_scrub_fine(preview.is_some_and(|p| p.fine));
        p.set_scrub_cancel(preview.is_some_and(|p| p.cancel));
        p.set_scrub_open(true);
        self.view.last_poke = Instant::now();
        self.overlay_timer
            .start(TimerMode::SingleShot, OVERLAY_TIMEOUT, || {
                with_app(App::hide_overlay);
            });
    }

    pub(super) fn hide_scrub(&mut self) {
        if let Some(ui) = self.ui() {
            let p = ui.global::<Player>();
            p.set_scrub_open(false);
            p.set_scrub_image(slint::Image::default());
        }
    }

    pub(super) fn thumb_ready(&mut self, frame: mio_player::Frame) {
        let buffer = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::clone_from_slice(
            &frame.rgb,
            frame.width,
            frame.height,
        );
        let image = slint::Image::from_rgb8(buffer);
        if self.card_menu_frame(&image) {
            return;
        }
        let Some(ui) = self.ui() else { return };
        let p = ui.global::<Player>();
        if p.get_scrub_open() {
            p.set_scrub_image(image);
        }
    }

    pub(super) fn seek_scrub(&mut self, fraction: f32) {
        if self.ignore_input {
            return;
        }
        self.view.scrub = Some(fraction);
        self.show_scrub(fraction as f64 * self.pstate.duration, None);
        self.sync_player();
    }

    pub(super) fn seek_commit(&mut self, fraction: f32) {
        self.hide_scrub();
        if self.view.scrub.take().is_some() && self.pstate.duration > 0.0 {
            self.player
                .seek_absolute(fraction as f64 * self.pstate.duration);
        }
        self.poke_overlay(true);
    }

    pub(super) fn cycle_speed(&mut self) {
        self.tune.cycle_speed();
        self.player
            .set_property("speed", self.tune.speed_value().to_string());
        self.poke_overlay(true);
    }

    fn next_lead(&self) -> f64 {
        let duration = self.pstate.duration;
        let mut lead = NEXT_LEAD.as_secs_f64().min(duration / 2.0);
        if let Some(ending) = ending(&self.pstate.chapters) {
            lead = lead.max(duration - ending.start);
        }
        lead.max(1.0)
    }

    pub(super) fn next_card(&self) -> Option<(f32, f32)> {
        self.playing.as_ref()?.next.as_ref()?;
        if self.view.next_cancelled || !self.pstate.loaded || self.pstate.duration <= 0.0 {
            return None;
        }
        let position = if self.pstate.ended {
            self.pstate.duration
        } else {
            self.player.position().unwrap_or(0.0)
        };
        let left = (self.pstate.duration - position).max(0.0);
        let lead = self.next_lead();
        (left <= lead).then(|| (left as f32, (1.0 - (left / lead) as f32).clamp(0.0, 1.0)))
    }

    fn next_wait(&self) -> Option<Duration> {
        self.playing.as_ref()?.next.as_ref()?;
        if self.view.next_cancelled
            || !self.pstate.loaded
            || self.pstate.paused
            || self.pstate.ended
            || self.pstate.duration <= 0.0
        {
            return None;
        }
        let left = self.pstate.duration - self.player.position().unwrap_or(0.0);
        let wait = left - self.next_lead();
        (wait > 0.0).then(|| Duration::from_secs_f64(wait))
    }

    pub(super) fn retime(&mut self) {
        let playing = self.pstate.loaded && !self.pstate.paused && !self.pstate.ended;
        let card = self.next_card().is_some();
        let needed = self.screen == crate::screen::Screen::Player
            && (card
                || (playing
                    && (self.overlay_visible()
                        || self.show_stats
                        || opening(&self.pstate.chapters).is_some())));
        if needed && !self.tick_timer.running() {
            self.tick_timer.start(TimerMode::Repeated, TICK, || {
                with_app(App::tick);
            });
        } else if !needed {
            self.tick_timer.stop();
        }
        let watch = self.screen == crate::screen::Screen::Player && playing;
        if watch && !self.view.watch_timer.running() {
            self.view.watch = (
                self.counters.video_draws.load(Ordering::Relaxed),
                self.player.position().unwrap_or(0.0),
                None,
            );
            self.view
                .watch_timer
                .start(TimerMode::Repeated, WATCH_EVERY, || {
                    with_app(App::check_video);
                });
        } else if !watch {
            self.view.watch_timer.stop();
        }
        self.wake_for_next(card);
        self.upnext_arm();
        self.retime_torrents();
    }

    fn check_video(&mut self) {
        let draws = self.counters.video_draws.load(Ordering::Relaxed);
        let position = self.player.position().unwrap_or(0.0);
        let moving = self.pstate.loaded
            && !self.pstate.paused
            && !self.pstate.ended
            && !self.pstate.buffering
            && !self.pstate.seeking;
        let (seen, from, since) = self.view.watch;
        if draws != seen || !moving {
            if let Some(since) = since {
                eprintln!(
                    "mio: video drawing again after {:.1} s",
                    since.elapsed().as_secs_f64()
                );
            }
            self.view.watch = (draws, position, None);
            return;
        }
        if self.player.frame_pending()
            && let Some(ui) = self.ui()
        {
            ui.window().request_redraw();
        }
        if since.is_none() && position - from >= STALL_AFTER {
            self.view.watch.2 = Some(Instant::now());
            eprintln!(
                "mio: no video frames while playback moved {:.1} s (frame pending {}, ui passes {}, controls {}, hwdec {}, output {})",
                position - from,
                self.player.frame_pending(),
                self.counters.ui_passes.load(Ordering::Relaxed),
                self.overlay_visible(),
                self.player.hwdec_current().unwrap_or_default(),
                self.output_delay_label(),
            );
        }
    }

    fn wake_for_next(&mut self, card: bool) {
        let wait = if card { None } else { self.next_wait() };
        let Some(wait) = wait else {
            self.view.next_at = None;
            self.view.next_timer.stop();
            return;
        };
        let at = Instant::now() + wait;
        if self.view.next_at.is_some_and(|old| {
            at.saturating_duration_since(old) < Duration::from_millis(500)
                && old.saturating_duration_since(at) < Duration::from_millis(500)
        }) {
            return;
        }
        self.view.next_at = Some(at);
        self.view.next_timer.start(TimerMode::SingleShot, wait, || {
            with_app(|app| {
                app.sync_player();
                app.retime();
            });
        });
    }
}

impl App {
    fn next_card_text(&self, next: &super::Next) -> (String, String, slint::Image) {
        let known = self.next_episode_of(next).and_then(|(show, episode)| {
            let show = self.meta.by_id(show)?;
            let info = show.episode(episode)?;
            Some((show.title().to_string(), episode, info))
        });
        if let Some((show, episode, info)) = known.filter(|(_, _, info)| !info.title.is_empty()) {
            let thumb = self.meta.image(&info.image, mio_anilist::ArtKind::Still);
            return (show, format!("Episode {episode} · {}", info.title), thumb);
        }
        let series = self.playing.as_ref().and_then(|p| p.series);
        let (show, episode) = match next {
            super::Next::File(path) => self.header_for(path, series),
            super::Next::Stream(file) => self.torrent_next_header(*file),
            super::Next::Find { show, episode } => {
                let title = self
                    .meta
                    .by_id(*show)
                    .map_or_else(String::new, |s| s.title().to_string());
                (title, format!("E{episode}"))
            }
        };
        let title = if episode.is_empty() {
            show.clone()
        } else {
            format!("{episode} · {show}")
        };
        (show, title, slint::Image::default())
    }

    fn next_episode_of(&self, next: &super::Next) -> Option<(i64, u32)> {
        match next {
            super::Next::Find { show, episode } => Some((*show, *episode)),
            super::Next::Stream(file) => self.torrent_next_key(*file)?.parse_al(),
            super::Next::File(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(title: &str, start: f64, end: f64) -> Chapter {
        Chapter {
            title: title.into(),
            start,
            end,
        }
    }

    #[test]
    fn segments_cover_the_whole_bar() {
        let chapters = vec![ch("Opening", 10.0, 100.0), ch("Part A", 100.0, 900.0)];
        let segs = segments(&chapters, 1000.0);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].0, 0.0);
        assert_eq!(segs[1].1, 1.0);
    }

    #[test]
    fn no_chapters_is_one_segment() {
        assert_eq!(segments(&[], 1000.0), vec![(0.0, 1.0)]);
        assert_eq!(segments(&[ch("a", 0.0, 1.0)], 0.0), vec![(0.0, 1.0)]);
    }

    #[test]
    fn the_chapter_at_a_position() {
        let chapters = vec![ch("A", 0.0, 10.0), ch("B", 10.0, 20.0)];
        assert_eq!(chapter_at(&chapters, 5.0).unwrap().title, "A");
        assert_eq!(chapter_at(&chapters, 10.0).unwrap().title, "B");
        assert_eq!(chapter_at(&chapters, 25.0).unwrap().title, "B");
        assert!(chapter_at(&[], 1.0).is_none());
    }

    #[test]
    fn endings_get_their_own_skip_label() {
        let chapters = vec![ch("Opening", 0.0, 90.0), ch("Ending", 1300.0, 1390.0)];
        assert_eq!(skip_label(&chapters, 10.0), "Skip opening");
        assert_eq!(skip_label(&chapters, 1310.0), "Skip ending");
    }
}
