use super::*;
use crate::overlays::{Kind, Modal, Toast};
use crate::tracks::{language, mpv_languages, track_in};
use mio_core::resume::{ResumeState, classify};
use mio_ui_state::prefs::OpenEpisode;

const RESUME_MODAL: &str = "resume";
pub(super) const PAUSED_VIDEO: &str = "paused-video";
const PAUSED_TOAST: Duration = Duration::from_secs(10);
const HELD_FOR: Duration = Duration::from_secs(30 * 60);

impl super::PlayerLive {
    pub(super) fn start_thumbnails(&self) -> Option<&mio_player::Thumbnailer> {
        self.thumbs
            .get_or_init(|| {
                mio_player::Thumbnailer::new(|frame| super::post(move |app| app.thumb_ready(frame)))
                    .map_err(|e| eprintln!("mio: no seek previews: {e:#}"))
                    .ok()
            })
            .as_ref()
    }

    pub(super) fn thumbnails(&self) -> Option<&mio_player::Thumbnailer> {
        self.thumbs.get().and_then(Option::as_ref)
    }
}

impl App {
    pub(super) fn start(&mut self, path: PathBuf, series: Option<usize>) {
        self.files.clear_pending_details();
        let key = MediaKey(path.to_string_lossy().into_owned());
        if self.reopen_paused(&key) {
            return;
        }
        if key.parse_torrent().is_some() || key.parse_al().is_some() {
            self.torrent_resume_key(&key);
            return;
        }
        if mio_core::library::torrent_source(&path).is_some() {
            self.play_library_torrent(path);
            return;
        }
        self.begin(Playable::File(path), series);
    }

    pub(super) fn begin(&mut self, what: Playable, series: Option<usize>) {
        self.hero_timer.stop();
        self.save_progress(false);
        self.release_hold();
        let (path, stream) = match what {
            Playable::File(path) => (path, None),
            Playable::Stream(spec) => (PathBuf::from(&spec.title), Some(spec)),
        };
        let key = match &stream {
            Some(s) => s.key.clone(),
            None => MediaKey::from_path(&path),
        };
        let start = match (self.prefs.open_episode, self.store.watch(&key)) {
            (OpenEpisode::Start, _) => 0.0,
            (_, Ok(Some(r))) => resume_position(Some(Progress {
                position: r.position,
                duration: r.duration,
            })),
            _ => 0.0,
        };
        let ask = self.prefs.open_episode == OpenEpisode::Ask && start > 0.0;
        self.overlays.close_modal(RESUME_MODAL);
        self.player.set_sub_visibility(self.prefs.subtitles);
        self.live.thumb_cache.clear();
        self.apply_languages();
        self.player.set_pause(ask);
        let previews_paused = self.previews_paused();
        if let Some(thumbs) = self.live.start_thumbnails() {
            thumbs.set_paused(previews_paused);
            if stream.is_some() {
                let ram = self.torrents.thumbnail_url();
                thumbs.open_source(ram.as_deref());
            } else {
                thumbs.open(Some(&path));
            }
        }
        let loaded = match &stream {
            Some(s) => self
                .player
                .load_stream(&s.url, start, self.torrents.mpv_cache()),
            None => self.player.load(&path, start),
        };
        if let Err(e) = loaded {
            eprintln!("mio: cannot load {}: {e:#}", path.display());
        }
        let series = match &stream {
            Some(s) => self.library.series_of(&s.key),
            None => series.or_else(|| self.find_series(&path)),
        };
        let next = series
            .and_then(|i| {
                self.library
                    .series
                    .get(i)
                    .map(|s| (s, self.series_remote(s)))
            })
            .and_then(|(s, remote)| {
                Some(match crate::series::next_row(s, &remote, &path)? {
                    crate::series::Row::Local(i) => Next::File(s.episodes[i].file.path.clone()),
                    crate::series::Row::Remote { show, episode } => Next::Find { show, episode },
                })
            });
        let next = match &stream {
            Some(s) => s
                .next
                .map(Next::Stream)
                .or_else(|| self.stream_next_find(&s.key))
                .or_else(|| self.sequel_next(&s.key, series)),
            None => next.or_else(|| self.sequel_next(&key, series)),
        };
        let (next, skipped) = self.skip_filler(next, series, &path);
        self.upnext_reset(stream.is_none());
        let stay = std::mem::take(&mut self.second.stay) && self.split();
        let back_to = if self.live.playing.is_some() && (self.screen == Screen::Player || stay) {
            self.view.back_to
        } else {
            self.screen
        };
        self.view = PlayerView {
            back_to,
            series_back: self.view.series_back,
            overlay_shown: true,
            pointer_pos: self.view.pointer_pos,
            touch_input: self.view.touch_input,
            file_dir: path.parent().map(Path::to_path_buf),
            ..PlayerView::new()
        };
        let header = match &stream {
            Some(s) => s.header.clone(),
            None => self.header_for(&path, series),
        };
        self.live.playing = Some(Playing {
            title: fmt::display_title(&path),
            header,
            series,
            key,
            next,
            stream: stream.is_some(),
            last_save: Instant::now(),
            ended_handled: false,
            was_paused: false,
            listed: false,
            chain_asked: false,
            earned: false,
            skipped,
        });
        self.live.state = Arc::default();
        if !stay {
            self.screen = Screen::Player;
        }
        self.sync_surfaces();
        self.view.auto_skipped = None;
        self.live.tune = crate::tune::Tune {
            audio_delay: self.sound.delay_now(),
            speed: crate::tune::SPEEDS[self.prefs.default_speed],
            boost: self.live.tune.boost,
            evener: self.live.tune.evener,
            ..self.prefs.tune()
        };
        self.apply_tune();
        self.sync_menu();
        self.sync_player();
        self.poke_overlay(true);
        if ask {
            self.ask_resume(start);
        }
    }

    fn ask_resume(&mut self, start: f64) {
        self.overlays.push_modal(
            Modal::new(
                Kind::Info,
                "history",
                format!("Resume from {}?", fmt::time(start)),
                "Resume",
                Some(Action::ResumeHere),
            )
            .secondary("Start from the beginning", Some(Action::StartOver))
            .key(RESUME_MODAL),
        );
        self.sync_overlays();
    }

    fn apply_languages(&self) {
        let p = &self.prefs;
        self.player
            .set_property("alang", mpv_languages(p.audio_language.as_deref()));
        self.player
            .set_property("slang", mpv_languages(p.subtitle_language.as_deref()));
    }

    pub(super) fn follow_languages(&self) {
        let s = &self.live.state;
        if let Some(id) = self
            .prefs
            .audio_language
            .as_deref()
            .and_then(language)
            .and_then(|l| track_in(&s.audio_tracks, s.audio_id, l))
        {
            self.player.set_audio_track(Some(id));
        }
        if let Some(id) = self
            .prefs
            .subtitle_language
            .as_deref()
            .and_then(language)
            .and_then(|l| track_in(&s.sub_tracks, s.sub_id, l))
        {
            self.player.set_sub_track(Some(id));
        }
    }

    pub(super) fn header_for(&self, path: &Path, series: Option<usize>) -> (String, String) {
        let episode = series
            .and_then(|i| self.library.series.get(i))
            .and_then(|s| {
                let key = MediaKey::from_path(path);
                s.episodes.iter().find(|e| e.file.is_key(&key)).map(|e| {
                    let label = fmt::episode_label(&e.parsed);
                    match self.meta.data.episode(s, e) {
                        Some((show, info)) => {
                            let name = info.map(|i| i.title.as_str()).filter(|t| !t.is_empty());
                            let label = label.map(|l| fmt::spelled_label(&l));
                            let label = match (label, name) {
                                (Some(label), Some(name)) => Some(format!("{label}, {name}")),
                                (label, name) => label.or(name.map(str::to_string)),
                            };
                            (show.title().to_string(), label)
                        }
                        None => (s.title.clone(), label),
                    }
                })
            });
        match episode {
            Some((title, Some(label))) => (title, label),
            Some((title, None)) => (title, String::new()),
            None => (fmt::display_title(path), String::new()),
        }
    }

    pub(super) fn stop(&mut self) {
        self.torrents.cancel_pending();
        self.second.stay = false;
        let to = if self.screen != Screen::Player {
            self.screen
        } else {
            self.view.back_to
        };
        self.end_playback(to);
        self.show_screen();
        self.restart_for_stick();
    }

    pub(super) fn parked(&self) -> bool {
        self.live.playing.is_some() && self.screen != Screen::Player && !self.split()
    }

    pub(super) fn hold_left_playback(&mut self) {
        if self.rail_item() != crate::RailItem::Settings {
            self.live.under_settings = false;
        }
        if self.parked() && !self.live.held {
            self.park(self.screen);
        }
    }

    pub(super) fn leave_player(&mut self) {
        if !self.can_hold() {
            self.stop();
            return;
        }
        self.torrents.cancel_pending();
        self.second.stay = false;
        self.upnext_reset(true);
        self.view.next.stop();
        self.clear_sleep();
        self.park(self.view.back_to);
        self.show_ask();
        self.show_undo();
        self.sync_status();
        self.refresh_after_playback();
        self.show_screen();
    }

    fn can_hold(&self) -> bool {
        let state = &self.live.state;
        let progress = Progress {
            position: self.player.position().unwrap_or(0.0),
            duration: state.duration,
        };
        self.live.playing.is_some()
            && !self.stick_back_waiting
            && state.loaded
            && !state.ended
            && state.error.is_none()
            && !matches!(classify(Some(progress)), ResumeState::Watched)
    }

    fn hold(&mut self) {
        self.live.held = true;
        self.live
            .held_timer
            .start(TimerMode::SingleShot, HELD_FOR, || {
                with_app(App::hold_expired);
            });
        let Some(playing) = &self.live.playing else {
            return;
        };
        let (title, label) = playing.header.clone();
        let at = fmt::time(self.player.position().unwrap_or(0.0));
        let body = if label.is_empty() {
            format!("Paused at {at}")
        } else {
            format!("{label}, paused at {at}")
        };
        let on_page = self.screen == Screen::Torrents && playing.stream;
        let now = Instant::now();
        self.overlays.remove_toast(PAUSED_VIDEO, now);
        self.overlays.toast(
            Toast::new(Kind::Info, "pause", title)
                .body(body)
                .action("Resume", Action::ResumePaused)
                .lasting(PAUSED_TOAST)
                .logged()
                .key(PAUSED_VIDEO),
            now,
            on_page,
        );
        self.sync_overlays();
    }

    fn release_hold(&mut self) {
        self.live.held = false;
        self.live.held_timer.stop();
        if self.overlays.remove_toast(PAUSED_VIDEO, Instant::now()) {
            self.sync_overlays();
            self.sync_sheet();
        }
    }

    fn hold_expired(&mut self) {
        if self.parked() {
            self.end_playback(self.screen);
            self.show_screen();
            self.restart_for_stick();
        }
    }

    pub(super) fn resume_paused(&mut self) {
        if !self.parked() {
            if self.split() && self.live.playing.is_some() {
                self.release_hold();
                self.player.set_pause(false);
            }
            return;
        }
        if self.rail_item() != crate::RailItem::Settings {
            self.view.back_to = self.screen;
        }
        self.torrents.cancel_pending();
        self.unpark();
        self.player.set_pause(false);
    }

    fn paused_is(&self, key: &MediaKey) -> bool {
        self.parked()
            && self
                .live
                .playing
                .as_ref()
                .is_some_and(|p| self.aliases.same(&p.key, key))
    }

    pub(super) fn close_paused(&mut self, key: &MediaKey) {
        if self.paused_is(key) {
            self.end_playback(self.screen);
        }
    }

    pub(super) fn reopen_paused(&mut self, key: &MediaKey) -> bool {
        if !self.paused_is(key) || self.prefs.open_episode == OpenEpisode::Start {
            return false;
        }
        let ask = self.prefs.open_episode == OpenEpisode::Ask;
        self.resume_paused();
        if ask {
            self.player.set_pause(true);
            self.ask_resume(self.player.position().unwrap_or(0.0));
        }
        true
    }

    pub(super) fn park(&mut self, to: Screen) {
        self.save_progress(false);
        self.player.set_pause(true);
        self.view.popup = None;
        self.view.menu = None;
        self.view.sub_files = None;
        self.view.hold_timer.stop();
        self.live.overlay_timer.stop();
        self.screen = to;
        self.sync_surfaces();
        if let Some(ui) = self.ui() {
            let p = ui.global::<crate::Player>();
            p.set_scrub_open(false);
            p.set_hold(false);
        }
        self.sync_menu();
        self.retime();
        self.hold();
    }

    pub(super) fn unpark(&mut self) {
        self.release_hold();
        self.live.under_settings = false;
        self.screen = Screen::Player;
        self.sync_surfaces();
        self.sync_status();
        self.show_screen();
        self.poke_overlay(true);
        self.retime();
    }

    pub(super) fn end_playback(&mut self, to: Screen) {
        self.save_progress(false);
        if let Some(p) = &self.live.playing {
            eprintln!(
                "mio: stopped {} at {:.0} of {:.0} s",
                p.key.0,
                self.player.position().unwrap_or(0.0),
                self.live.state.duration
            );
        }
        self.player.stop();
        self.release_hold();
        if self.overlays.close_modal(RESUME_MODAL) {
            self.sync_overlays();
        }
        if let Some(thumbs) = self.live.thumbnails() {
            thumbs.open(None);
        }
        self.live.thumb_cache.clear();
        self.upnext_reset(true);
        self.live.playing = None;
        self.live.overlay_timer.stop();
        self.live.tick_timer.stop();
        self.view.watch_timer.stop();
        self.view.next.stop();
        self.view.popup = None;
        self.view.menu = None;
        self.view.sub_files = None;
        self.clear_sleep();
        self.screen = to;
        self.show_ask();
        self.show_undo();
        self.sync_surfaces();
        if let Some(ui) = self.ui() {
            let p = ui.global::<crate::Player>();
            p.set_sheet_open(false);
            p.set_next_open(false);
            p.set_scrub_open(false);
            p.set_hold(false);
            p.set_speed_open(false);
            p.set_sleep_open(false);
            p.set_sleep_card(false);
            p.set_sleep_on(false);
        }
        self.sync_status();
        self.refresh_after_playback();
    }

    pub(super) fn refresh_after_playback(&mut self) {
        self.rebuild_home();
        let remote = self
            .series
            .as_ref()
            .and_then(|s| self.library.series.get(s.index))
            .map(|series| self.series_remote(series))
            .unwrap_or_default();
        if let Some(s) = &mut self.series {
            let index = s.index;
            if let Some(series) = self.library.series.get(index) {
                let mut controls = std::mem::take(&mut s.controls);
                *s = SeriesState::open(index, series, &*self.store, remote);
                controls.episodes.resize(s.rows.len());
                s.controls = controls;
            }
        }
        self.apply_series_list();
    }

    pub(super) fn save_progress(&mut self, ended: bool) {
        if self.live.held && self.parked() {
            return;
        }
        let Some(playing) = &mut self.live.playing else {
            return;
        };
        let duration = self.live.state.duration;
        let position = if ended {
            duration
        } else {
            self.player.position().unwrap_or(0.0)
        };
        playing.last_save = Instant::now();
        if !playing.earned {
            let ending = mio_core::chapters::ending(&self.view.skips).map(|c| c.start);
            playing.earned = mio_core::resume::earned(&self.player.runs(), duration, ending);
        }
        let position = mio_core::resume::saved_position(position, duration, playing.earned);
        let progress = Progress { position, duration };
        if !playing.earned && !worth_saving(progress) {
            return;
        }
        let record = WatchRecord {
            key: playing.key.clone(),
            title: playing.title.clone(),
            position,
            duration,
            updated_at: mio_util::time::unix_now(),
        };
        let result = self.store.save_watch(&record);
        self.persisted("progress", result);
        self.watched_point(position, duration);
    }

    pub(super) fn after_state(&mut self) {
        if !self.watching() {
            return;
        }
        let Some(playing) = &mut self.live.playing else {
            return;
        };
        let (paused, ended, loaded) = (
            self.live.state.paused,
            self.live.state.ended,
            self.live.state.loaded,
        );
        let pause_started = paused && !playing.was_paused;
        let resumed = !paused && playing.was_paused;
        playing.was_paused = paused;
        if (pause_started && !self.live.sleep.card_open()) || (resumed && self.view.overlay_shown) {
            self.poke_overlay(true);
        }
        let Some(playing) = &mut self.live.playing else {
            return;
        };
        let due = fmt::save_due(playing.last_save.elapsed(), paused, pause_started);
        let finished_now = ended && !playing.ended_handled;
        playing.ended_handled = ended;
        let has_next = playing.next.is_some();
        if finished_now {
            self.save_progress(true);
            if self.live.sleep.ends_with_episode() {
                self.go_to_sleep();
            } else if has_next && !self.view.next_cancelled && self.prefs.plays_next() {
                self.second.stay = self.screen != Screen::Player;
                self.play_next();
            }
        } else if loaded && due {
            self.save_progress(false);
            self.learn_decoding();
        }
    }

    pub(super) fn play_next(&mut self) {
        match self.live.playing.as_ref().and_then(|p| p.next.clone()) {
            Some(Next::File(path)) => self.start(path, None),
            Some(Next::Stream(file)) => self.torrent_play_next(file),
            Some(Next::Find { show, episode })
                if !self.torrent_play_show_episode(show, episode)
                    && !self.upnext_play(show, episode) =>
            {
                self.open_find(show, episode, true);
            }
            _ => {}
        }
    }

    pub(super) fn cancel_next(&mut self) {
        self.upnext_reset(true);
        self.view.next_cancelled = true;
        self.view.next.stop();
        self.sync_player();
        self.retime();
    }

    pub(super) fn next_shown(&self) -> bool {
        self.next_card().is_some() && !self.overlay_visible()
    }

    pub(super) fn skip(&mut self) {
        let position = self.player.position().unwrap_or(0.0);
        if let Some(to) = skip_target(&self.view.skips, position) {
            self.player.seek_absolute(to);
        }
    }

    pub(super) fn toggle_pause(&mut self) {
        self.player.set_pause(!self.live.state.paused);
        self.poke_overlay(true);
    }

    pub(super) fn play_previous(&mut self) {
        if let Some((id, current, _)) = self.stream_show() {
            if current > 1 && !self.torrent_play_episode(current - 1) {
                self.open_find(id, current - 1, false);
            }
            return;
        }
        let target = self.live.playing.as_ref().and_then(|p| {
            let index = p.series?;
            let series = self.library.series.get(index)?;
            let path = &series
                .episodes
                .iter()
                .find(|e| e.file.is_key(&p.key))?
                .file
                .path;
            let remote = self.series_remote(series);
            Some(match crate::series::prev_row(series, &remote, path)? {
                crate::series::Row::Local(i) => Next::File(series.episodes[i].file.path.clone()),
                crate::series::Row::Remote { show, episode } => Next::Find { show, episode },
            })
            .map(|row| (index, row))
        });
        match target {
            Some((series, Next::File(path))) => self.start(path, Some(series)),
            Some((_, Next::Find { show, episode })) => self.open_find(show, episode, false),
            _ => {}
        }
    }

    pub(super) fn button_action(&mut self, action: crate::buttons::ButtonAction) {
        use crate::buttons::ButtonAction;
        match action {
            ButtonAction::PlayPause => self.toggle_pause(),
            ButtonAction::NextEpisode => self.play_next(),
            ButtonAction::PreviousEpisode => self.play_previous(),
            ButtonAction::Forward | ButtonAction::Back => {
                self.poke_overlay(false);
                let step = if action == ButtonAction::Forward {
                    BUTTON_SEEK
                } else {
                    -BUTTON_SEEK
                };
                self.player.seek_relative(step);
            }
            ButtonAction::SkipOpening => self.skip(),
            ButtonAction::Nothing => {}
        }
    }

    pub(super) fn overlay_visible(&self) -> bool {
        (self.view.menu.is_some() && self.second.sheet_on == super::secondui::SHEET_PLAYER)
            || self.view.popup.is_some()
            || self.view.overlay_shown
    }

    pub(super) fn poke_overlay(&mut self, force: bool) {
        let now = Instant::now();
        let was_shown = self.view.overlay_shown;
        if !force && was_shown && now.saturating_duration_since(self.view.last_poke) < POKE_THROTTLE
        {
            return;
        }
        self.view.tap_timer.stop();
        self.view.last_poke = now;
        if !was_shown {
            self.view.shown_at = now;
        }
        self.view.overlay_shown = true;
        self.view.hide_guard.clear();
        self.live
            .overlay_timer
            .start(TimerMode::SingleShot, OVERLAY_TIMEOUT, || {
                with_app(App::hide_overlay);
            });
        self.sync_player();
        self.retime();
    }

    pub(super) fn hide_overlay(&mut self) {
        if self.view.scrub.is_some() || self.view.gesture.pressed() {
            return;
        }
        self.view.tap_timer.stop();
        self.view.overlay_shown = false;
        self.view
            .hide_guard
            .hidden(Instant::now(), self.view.pointer_pos, false);
        self.reset_bar();
        self.sync_player();
        self.retime();
    }

    pub(super) fn tick(&mut self) {
        if !self.follows_playback() {
            return;
        }
        let playing = self.live.state.loaded && !self.live.state.paused && !self.live.state.ended;
        if let Some(p) = &self.live.playing
            && playing
            && p.last_save.elapsed() >= fmt::SAVE_EVERY
        {
            self.save_progress(false);
        }
        self.feed_torrent_position();
        self.auto_skip_now();
        self.sync_player_fast();
    }

    pub(super) fn stats_text(&mut self) -> String {
        let draws = self.counters.video_draws.load(Ordering::Relaxed);
        let (t0, d0, _) = self.view.stats_window;
        if t0.elapsed() >= Duration::from_secs(1) {
            let rate = (draws - d0) as f64 / t0.elapsed().as_secs_f64();
            self.view.stats_window = (Instant::now(), draws, rate);
        }
        let fps = self.view.stats_window.2;
        format!(
            "draw {fps:.1} fps | video {} fps | display {} Hz | hwdec {} | ui passes {}",
            self.player
                .container_fps()
                .map_or("?".into(), |v| format!("{v:.2}")),
            Some(f64::from_bits(self.live.display_hz.load(Ordering::Acquire)))
                .filter(|v| !v.is_nan())
                .map_or("?".into(), |v| format!("{v:.2}")),
            self.player.hwdec_current().unwrap_or_default(),
            self.counters.ui_passes.load(Ordering::Relaxed),
        )
    }

    pub(super) fn set_touch_input(&mut self, touch: bool) {
        self.view.touch_input = touch;
    }

    pub(super) fn cursor_moved(&mut self, x: f32, y: f32) {
        self.view.touch_input = false;
        self.view.pointer_pos = Some((x, y));
        if self.ignore_input || !self.watching() {
            return;
        }
        let on_video = self.video_on_main()
            || self
                .ui()
                .is_some_and(|ui| ui.global::<crate::Player>().get_over_video());
        if !on_video {
            return;
        }
        self.wake_on_pointer_move();
    }

    pub(super) fn pointer_moved(&mut self) {
        if self.ignore_input || !self.watching() {
            return;
        }
        self.wake_on_pointer_move();
    }

    fn wake_on_pointer_move(&mut self) {
        if self.view.overlay_shown {
            self.poke_overlay(false);
            return;
        }
        if self
            .view
            .hide_guard
            .should_wake(Instant::now(), self.view.pointer_pos)
        {
            self.poke_overlay(false);
        }
    }

    pub(super) fn set_volume_fraction(&mut self, fraction: f32) {
        self.prefs.volume = (fraction * 100.0).round().clamp(0.0, 100.0) as u8;
        self.prefs.muted = false;
        self.volume_changed();
    }

    pub(super) fn step_volume(&mut self, delta: i32) {
        self.prefs.step_volume(delta);
        self.volume_changed();
    }

    pub(super) fn toggle_mute(&mut self) {
        self.prefs.muted = !self.prefs.muted;
        self.volume_changed();
    }

    pub(super) fn volume_changed(&mut self) {
        self.apply_prefs_to_player();
        self.save_prefs_soon();
        if self.screen == Screen::Settings {
            self.sync_settings();
        }
        if self.watching() {
            self.poke_overlay(true);
        }
        self.sync_second();
        self.sync_status();
        self.sync_sheet();
    }

    pub(super) fn apply_prefs_to_player(&mut self) {
        let t = &mut self.live.tune;
        if (t.boost, t.evener) != (self.prefs.boost, self.prefs.evener) {
            (t.boost, t.evener) = (self.prefs.boost, self.prefs.evener);
            t.apply_boost(&self.player);
        }
        self.apply_player_volume();
        if self.sound.has_sink() {
            self.sink_volume_changed();
        }
        self.player.set_sub_visibility(self.prefs.subtitles);
        if self.video_sync_fixed {
            return;
        }
        let smoothing = self.prefs.smoothing;
        self.player
            .set_property("video-sync", smoothing.video_sync());
        let interpolation = if smoothing.interpolation() {
            "yes"
        } else {
            "no"
        };
        self.player.set_property("interpolation", interpolation);
    }

    pub(super) fn apply_player_volume(&self) {
        if self.sound.has_sink() {
            self.player.set_volume(100.0);
            self.player.set_mute(false);
        } else {
            self.player.set_volume(self.prefs.volume as f64);
            self.player.set_mute(self.prefs.muted);
        }
    }

    pub(super) fn save_prefs_soon(&self) {
        self.prefs_timer
            .start(TimerMode::SingleShot, PREFS_SAVE_DELAY, || {
                with_app(App::save_prefs);
            });
    }

    pub(super) fn save_prefs(&mut self) {
        mio_core::resume::set_watched_percent(self.prefs.mark_watched);
        self.prefs.save(&*self.store);
        let adult = self.prefs.mal_adult;
        if self.accounts.mal_adult.replace(adult) != Some(adult)
            && self.accounts.list.primary == Some(mio_accounts::Provider::Mal)
        {
            self.lists_touched();
        }
        self.save_sound();
        self.sync_previews_power();
        self.sync_status();
    }

    pub(super) fn input_player(&mut self, input: Input) -> Option<Action> {
        if self.live.sleep.card_open() {
            return self.input_sleep_card(input);
        }
        if self.view.menu.is_some() {
            return self.input_menu(input);
        }
        match self.view.popup {
            Some(playerui::Popup::Speed(_)) => return self.input_speed(input),
            Some(playerui::Popup::Sleep(_)) => return self.input_sleep(input),
            None => {}
        }
        if let Some(direction) = playerui::speed_key(input.key) {
            self.speed_step(direction);
            return None;
        }
        let card_key = matches!(
            input.key,
            Key::Enter | Key::Escape | Key::Backspace | Key::Char('c' | 'C' | 'k' | 'K')
        );
        if !(card_key && self.next_shown()) {
            self.poke_overlay(false);
        }
        let step = if input.shift {
            SEEK_STEP_LONG
        } else {
            SEEK_STEP
        };
        match input.key {
            Key::Space => self.toggle_pause(),
            Key::Enter => {
                if self.next_shown() {
                    self.play_next();
                } else {
                    self.toggle_pause();
                }
            }
            Key::Left => self.player.seek_relative(-step),
            Key::Right => self.player.seek_relative(step),
            Key::Up => self.step_volume(i32::from(self.prefs.volume_step)),
            Key::Down => self.step_volume(-i32::from(self.prefs.volume_step)),
            Key::Escape | Key::Backspace => {
                if self.next_shown() {
                    self.cancel_next();
                } else {
                    return Some(Action::Back);
                }
            }
            Key::Char(c) => match c.to_ascii_lowercase() {
                'm' => self.toggle_mute(),
                'a' => self.cycle_audio(),
                'v' => self.cycle_subs(),
                'c' if self.next_shown() && self.next_can_change() => self.next_change(),
                'k' if self.skipped_label().is_some() => self.play_skipped(),
                'c' => self.toggle_menu(Menu::Chapters),
                'e' => self.toggle_menu(Menu::Episodes),
                's' => self.skip(),
                'n' => self.play_next(),
                'p' => self.toggle_speed_menu(),
                'z' => self.toggle_sleep_menu(),
                'f' => self.toggle_fullscreen(),
                'i' => {
                    self.show_stats = !self.show_stats;
                    self.sync_player();
                    self.retime();
                }
                'q' if self.esc_quits => return Some(Action::Quit),
                _ => {}
            },
            _ => {}
        }
        None
    }

    pub(super) fn cycle_audio(&self) {
        let s = &self.live.state;
        if !s.audio_tracks.is_empty() {
            self.player
                .set_audio_track(next_in_cycle(&s.audio_tracks, s.audio_id, false));
        }
    }

    pub(super) fn show_chosen_subtitles(&self, id: Option<i64>) {
        if id.is_some() {
            self.player.set_sub_visibility(true);
        }
    }

    pub(super) fn cycle_subs(&self) {
        let s = &self.live.state;
        if !s.sub_tracks.is_empty() {
            let id = next_in_cycle(&s.sub_tracks, s.sub_id, true);
            self.show_chosen_subtitles(id);
            self.player.set_sub_track(id);
        }
    }

    pub(super) fn toggle_fullscreen(&self) {
        if let Some(ui) = self.ui() {
            let window = ui.window();
            window.set_fullscreen(!window.is_fullscreen());
        }
    }
}
