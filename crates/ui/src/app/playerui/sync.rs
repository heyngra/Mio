use super::super::torrents::buffer_pill;
use super::super::{App, TICK, with_app};
use super::STALL_AFTER;
use super::WATCH_EVERY;
use super::skip_label;
use crate::art;
use crate::fmt;
use crate::icons::icon;
use crate::status::volume_icon;
use crate::{Player, Seg};
use mio_core::chapters::{auto_skip_target, skip};
use mio_core::chapters::{chapter_at, segments};
use mio_core::upnext::{card_at, card_change};
use slint::{ComponentHandle, ModelRc, TimerMode, VecModel};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

impl App {
    pub(super) fn auto_skip(&mut self, position: f64) {
        if !self.prefs.auto_skip || self.live.state.paused {
            return;
        }
        let Some(to) = auto_skip_target(&self.view.skips, position) else {
            return;
        };
        if self.view.auto_skipped != Some(to.to_bits()) {
            self.view.auto_skipped = Some(to.to_bits());
            self.player.seek_absolute(to);
        }
    }

    pub(crate) fn sync_player(&mut self) {
        self.sync_player_slow();
        self.sync_player_fast();
        self.sync_hints();
    }

    pub(crate) fn auto_skip_now(&mut self) {
        if self.screen == crate::screen::Screen::Player {
            let position = self.player.position().unwrap_or(0.0);
            self.auto_skip(position);
        }
    }

    fn sync_player_slow(&mut self) {
        let Some(ui) = self.ui() else { return };
        let Some((title, subtitle)) = self.live.playing.as_ref().map(|p| p.header.clone()) else {
            return;
        };
        let p = ui.global::<Player>();
        let controls = self.overlay_visible();
        p.set_title(title.into());
        p.set_subtitle(subtitle.into());
        p.set_paused(self.live.state.paused);
        p.set_loading(!self.live.state.loaded);
        p.set_error(self.live.state.error.clone().unwrap_or_default().into());
        p.set_controls(controls);
        self.sync_speed(&p);
        self.sync_sleep(&p);
        p.set_volume(self.prefs.volume as f32 / 100.0);
        p.set_muted(self.prefs.muted);
        p.set_volume_icon(icon(volume_icon(self.prefs.muted, self.prefs.volume)));
        let (release, status, ready) = self.upnext.card();
        p.set_next_release(release.into());
        p.set_next_status(status.into());
        p.set_next_ready(ready);
        p.set_has_next(self.live.playing.as_ref().is_some_and(|p| p.next.is_some()));
        p.set_has_episodes(self.has_episodes());
        p.set_has_subs(!self.live.state.sub_tracks.is_empty());
        p.set_buffering(
            self.live.state.loaded && (self.live.state.buffering || self.view.seek_slow),
        );
        p.set_buffer_percent(if self.live.state.buffering {
            self.live.state.buffer_percent as i32
        } else {
            0
        });
        let duration = self.live.state.duration;
        let key = (self.live.state.chapters.len(), duration.to_bits());
        if self.view.segs_key != Some(key) {
            self.view.segs_key = Some(key);
            let segs: Vec<Seg> = segments(&self.live.state.chapters, duration)
                .into_iter()
                .map(|(start, end)| Seg { start, end })
                .collect();
            p.set_segs(ModelRc::new(VecModel::from(segs)));
        }
        self.raise_subtitles(controls);
    }

    pub(crate) fn sync_player_fast(&mut self) {
        let Some(ui) = self.ui() else { return };
        if self.live.playing.is_none() {
            return;
        }
        let p = ui.global::<Player>();
        let position = self.player.position().unwrap_or(0.0);
        let duration = self.live.state.duration;
        let fraction = match self.view.scrub {
            Some(f) => f,
            None if duration > 0.0 => (position / duration).clamp(0.0, 1.0) as f32,
            None => 0.0,
        };
        p.set_position(fraction);
        let mpv_until = self.player.buffered_until();
        let stream = self.stream_buffer();
        let buffered = match &stream {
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
            chapter_at(&self.live.state.chapters, position)
                .map(|c| c.title.clone())
                .unwrap_or_default()
                .into(),
        );
        p.set_skip_visible(skip(&self.view.skips, position).is_some() && !self.prefs.auto_skip);
        p.set_skip_label(skip_label(&self.view.skips, position).into());
        let (speed, peers) = stream
            .as_ref()
            .map_or_else(Default::default, |s| buffer_pill(s.down_bps, s.peers));
        p.set_buffer_speed(speed.into());
        p.set_buffer_peers(peers.into());
        p.set_buffer_vpn(
            stream
                .map_or("", |_| mio_ui_state::vpn::buffer_chip(self.vpn_route()))
                .into(),
        );
        let stats = if self.show_stats {
            self.stats_text()
        } else {
            String::new()
        };
        p.set_stats(stats.into());

        let next = self.live.playing.as_ref().and_then(|p| p.next.clone());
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
                let (skipped, play) = self
                    .live
                    .playing
                    .as_ref()
                    .and_then(|p| p.skipped.as_ref())
                    .map(super::super::upnext::Skipped::label)
                    .unwrap_or_default();
                p.set_next_skipped(skipped.into());
                p.set_next_skipped_play(play.into());
            }
            _ => p.set_next_open(false),
        }
    }

    pub(super) fn raise_subtitles(&mut self, controls: bool) {
        if self.view.raised != Some(controls) {
            self.view.raised = Some(controls);
            self.player.set_property(
                "sub-pos",
                self.live.tune.sub_pos_value(controls).to_string(),
            );
        }
    }

    pub(crate) fn apply_tune(&mut self) {
        let controls = self.overlay_visible();
        self.view.raised = Some(controls);
        self.live.tune.apply(&self.player, controls);
    }

    pub(crate) fn next_card(&self) -> Option<(f32, f32)> {
        self.live.playing.as_ref()?.next.as_ref()?;
        if self.view.next_cancelled || !self.live.state.loaded {
            return None;
        }
        let position = if self.live.state.ended {
            self.live.state.duration
        } else {
            self.player.position().unwrap_or(0.0)
        };
        card_at(
            position,
            self.live.state.duration,
            &self.view.skips,
            self.prefs.card_lead(),
        )
        .map(|card| (card.left as f32, card.fraction as f32))
    }

    pub(super) fn next_wait(&self) -> Option<Duration> {
        self.live.playing.as_ref()?.next.as_ref()?;
        if self.view.next_cancelled
            || self.screen != crate::screen::Screen::Player
            || !self.live.state.loaded
            || self.live.state.paused
            || self.live.state.ended
        {
            return None;
        }
        let position = self.player.position().unwrap_or(0.0);
        card_change(
            position,
            self.live.state.duration,
            &self.view.skips,
            self.prefs.card_lead(),
        )
        .map(Duration::from_secs_f64)
    }

    pub(crate) fn retime(&mut self) {
        let playing = self.live.state.loaded && !self.live.state.paused && !self.live.state.ended;
        let card = self.next_card().is_some();
        let needed = self.screen == crate::screen::Screen::Player
            && playing
            && (card || self.overlay_visible() || self.show_stats);
        if needed && !self.live.tick_timer.running() {
            self.live.tick_timer.start(TimerMode::Repeated, TICK, || {
                with_app(App::tick);
            });
        } else if !needed {
            self.live.tick_timer.stop();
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
        self.wake_for_next();
        self.arm_sleep_label();
        self.upnext_arm();
        self.retime_torrents();
    }

    pub(super) fn check_video(&mut self) {
        let playing = self.live.state.loaded && !self.live.state.paused && !self.live.state.ended;
        if let Some(p) = &self.live.playing
            && playing
            && p.last_save.elapsed() >= fmt::SAVE_EVERY
        {
            self.save_progress(false);
        }
        if playing && !self.view.skips.is_empty() {
            self.auto_skip_now();
            if let Some(ui) = self.ui() {
                let p = ui.global::<Player>();
                let position = self.player.position().unwrap_or(0.0);
                let want_visible =
                    skip(&self.view.skips, position).is_some() && !self.prefs.auto_skip;
                if p.get_skip_visible() != want_visible {
                    p.set_skip_visible(want_visible);
                }
                if want_visible {
                    let label = skip_label(&self.view.skips, position);
                    if p.get_skip_label().as_str() != label {
                        p.set_skip_label(label.into());
                    }
                }
            }
        }
        let draws = self.counters.video_draws.load(Ordering::Relaxed);
        let position = self.player.position().unwrap_or(0.0);
        let moving = self.live.state.loaded
            && !self.live.state.paused
            && !self.live.state.ended
            && !self.live.state.buffering
            && !self.live.state.seeking;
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

    pub(super) fn wake_for_next(&mut self) {
        let Some(wait) = self.next_wait() else {
            self.view.next.stop();
            return;
        };
        self.view.next.arm(
            wait,
            |app| &mut app.view.next,
            |app| {
                app.auto_skip_now();
                app.sync_player();
                app.retime();
            },
        );
    }

    pub(super) fn next_card_text(
        &self,
        next: &super::super::Next,
    ) -> (String, String, slint::Image) {
        let known = self.next_episode_of(next).and_then(|(show, episode)| {
            let show = self.meta.data.by_id(show)?;
            let info = show.episode(episode)?;
            Some((show.title().to_string(), episode, info))
        });
        if let Some((show, episode, info)) = known.filter(|(_, _, info)| !info.title.is_empty()) {
            let thumb = self
                .meta
                .data
                .image(&info.image, mio_anilist::ArtKind::Still);
            return (show, format!("Episode {episode}, {}", info.title), thumb);
        }
        let series = self.live.playing.as_ref().and_then(|p| p.series);
        let (show, episode) = match next {
            super::super::Next::File(path) => {
                let key = mio_core::media::MediaKey::from_path(path);
                let series = series
                    .filter(|i| {
                        self.library
                            .series
                            .get(*i)
                            .is_some_and(|s| s.episodes.iter().any(|e| e.file.is_key(&key)))
                    })
                    .or_else(|| self.library.series_of(&key));
                self.header_for(path, series)
            }
            super::super::Next::Stream(file) => self.torrent_next_header(*file),
            super::super::Next::Find { show, episode } => {
                let title = self
                    .meta
                    .data
                    .by_id(*show)
                    .map_or_else(String::new, |s| s.title().to_string());
                (title, format!("E{episode}"))
            }
        };
        let title = if episode.is_empty() {
            show.clone()
        } else {
            format!("{episode}, {show}")
        };
        (show, title, slint::Image::default())
    }

    pub(super) fn next_episode_of(&self, next: &super::super::Next) -> Option<(i64, u32)> {
        match next {
            super::super::Next::Find { show, episode } => Some((*show, *episode)),
            super::super::Next::Stream(file) => self.torrent_next_key(*file)?.parse_al(),
            super::super::Next::File(_) => None,
        }
    }
}
