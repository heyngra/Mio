use super::super::{App, OVERLAY_TIMEOUT, POKE_THROTTLE, with_app};
use super::HUD_TIME;
use super::SLOW_SEEK;
use crate::Player;
use crate::fmt;
use crate::gesture::{self, Context, Level, Outcome, Preview, TapEffect, ToggleEffect, Update};
use crate::icons::icon;
use crate::status::volume_icon;
use mio_core::chapters::chapter_at;
use slint::{ComponentHandle, SharedString, TimerMode};
use std::time::Instant;

impl App {
    pub(super) fn gesture_context(&self) -> Context {
        Context {
            position: self.player.position().unwrap_or(0.0),
            duration: self.live.state.duration,
            volume: self.prefs.volume as f32 / 100.0,
            brightness: self
                .energy
                .backlight
                .as_ref()
                .and_then(|b| b.percent())
                .map(|p| p as f32 / 100.0),
        }
    }

    pub(crate) fn video_down(&mut self, x: f32, y: f32) {
        if self.ignore_input {
            return;
        }
        if self.view.menu.is_some() {
            self.close_menu();
            return;
        }
        self.view.gesture.down(x, y);
        if !self.view.touch_input || !self.prefs.touch_gestures {
            return;
        }
        self.view
            .hold_timer
            .start(TimerMode::SingleShot, gesture::HOLD_AFTER, || {
                with_app(App::hold_started);
            });
    }

    pub(super) fn hold_started(&mut self) {
        if self.view.gesture.hold() {
            self.player.set_property("speed", "2");
            if let Some(ui) = self.ui() {
                ui.global::<Player>().set_hold(true);
            }
        }
    }

    pub(crate) fn video_move(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if self.ignore_input
            || !self.view.gesture.pressed()
            || !self.view.touch_input
            || !self.prefs.touch_gestures
        {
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

    pub(crate) fn video_up(&mut self, x: f32, w: f32) {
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
                self.apply_speed();
                if let Some(ui) = self.ui() {
                    ui.global::<Player>().set_hold(false);
                }
            }
        }
    }

    pub(crate) fn video_cancel(&mut self) {
        self.view.hold_timer.stop();
        let was_held = self.view.gesture.pressed();
        self.view.gesture.cancel();
        if was_held {
            self.apply_speed();
        }
        self.hide_scrub();
        if let Some(ui) = self.ui() {
            ui.global::<Player>().set_hold(false);
        }
    }

    pub(super) fn tapped(&mut self, zone: gesture::Zone) {
        if self.view.menu.is_some() {
            self.close_menu();
            return;
        }
        if !self.view.touch_input || !self.prefs.touch_gestures {
            self.toggle_controls();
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

    pub(super) fn toggle_controls(&mut self) {
        self.view.tap_timer.stop();
        let just_now = self.view.shown_at.elapsed() < POKE_THROTTLE;
        match gesture::toggle_controls(self.view.overlay_shown, just_now, self.view.menu.is_some())
        {
            ToggleEffect::CloseSheet => self.close_menu(),
            ToggleEffect::Hide => {
                self.view.overlay_shown = false;
                self.view
                    .hide_guard
                    .hidden(Instant::now(), self.view.pointer_pos, true);
                self.live.overlay_timer.stop();
                self.sync_player();
                self.retime();
            }
            ToggleEffect::Show => self.poke_overlay(true),
        }
    }

    pub(crate) fn jump(&mut self, direction: i32) {
        self.player
            .seek_relative(direction as f64 * gesture::JUMP_SECS);
        self.poke_overlay(true);
    }

    pub(super) fn show_jump(&mut self, side: i32, seconds: f64) {
        if let Some(ui) = self.ui() {
            let p = ui.global::<Player>();
            p.set_jump_side(side);
            p.set_jump_text(format!("{seconds:.0} seconds").into());
        }
        self.schedule_hud_hide();
    }

    pub(super) fn apply_level(&mut self, kind: Level, value: f32) {
        let text = format!("{}%", (value * 100.0).round() as i32);
        match kind {
            Level::Volume => {
                self.prefs.volume = (value * 100.0).round() as u8;
                self.prefs.muted = false;
                self.apply_prefs_to_player();
                self.sync_status();
                self.save_prefs_soon();
            }
            Level::Brightness => {
                self.set_brightness_fraction(value);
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

    pub(super) fn schedule_hud_hide(&mut self) {
        self.view
            .hud_timer
            .start(TimerMode::SingleShot, HUD_TIME, || {
                with_app(App::hide_hud);
            });
    }

    pub(super) fn hide_hud(&mut self) {
        if let Some(ui) = self.ui() {
            let p = ui.global::<Player>();
            p.set_jump_side(0);
            p.set_level_kind(SharedString::new());
        }
        self.sync_player();
    }

    pub(crate) fn follow_seek(&mut self, started: bool) {
        if !self.live.state.seeking {
            self.view.seek_timer.stop();
            self.view.seek_slow = false;
        } else if started {
            self.view
                .seek_timer
                .start(TimerMode::SingleShot, SLOW_SEEK, || {
                    with_app(move |app| {
                        app.view.seek_slow = app.live.state.seeking;
                        app.sync_player();
                    });
                });
        }
    }

    pub(crate) fn show_scrub(&mut self, target: f64, preview: Option<Preview>) {
        let Some(ui) = self.ui() else { return };
        let duration = self.live.state.duration.max(1.0);
        let position = self.player.position().unwrap_or(0.0);
        let p = ui.global::<Player>();
        p.set_scrub_pos((target / duration).clamp(0.0, 1.0) as f32);
        p.set_scrub_ghost((position / duration).clamp(0.0, 1.0) as f32);
        p.set_scrub_time(fmt::time(target).into());
        p.set_scrub_delta(fmt::signed_time(target - position).into());
        p.set_scrub_chapter(
            chapter_at(&self.live.state.chapters, target)
                .map(|c| c.title.clone())
                .unwrap_or_default()
                .into(),
        );
        if self.previews_paused() {
            if let Some(image) = self.live.thumb_cache.nearest(target) {
                p.set_scrub_image(image.clone());
            }
        } else if let Some(thumbs) = self.live.thumbnails() {
            thumbs.request(target);
        }
        p.set_scrub_fine(preview.is_some_and(|p| p.fine));
        p.set_scrub_cancel(preview.is_some_and(|p| p.cancel));
        p.set_scrub_open(true);
        self.view.last_poke = Instant::now();
        self.live
            .overlay_timer
            .start(TimerMode::SingleShot, OVERLAY_TIMEOUT, || {
                with_app(App::hide_overlay);
            });
    }

    pub(crate) fn hide_scrub(&mut self) {
        if let Some(ui) = self.ui() {
            let p = ui.global::<Player>();
            p.set_scrub_open(false);
            p.set_scrub_image(slint::Image::default());
        }
    }

    pub(crate) fn thumb_ready(&mut self, frame: mio_player::Frame) {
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
            p.set_scrub_image(image.clone());
            self.live.thumb_cache.insert(frame.time, image);
        }
    }

    pub(crate) fn previews_paused(&self) -> bool {
        crate::thumbs::previews_paused(self.energy.battery, self.prefs.thumbs_on_low_battery)
    }

    pub(crate) fn sync_previews_power(&self) {
        if let Some(thumbs) = self.live.thumbnails() {
            thumbs.set_paused(self.previews_paused());
        }
    }

    pub(crate) fn seek_scrub(&mut self, fraction: f32) {
        if self.ignore_input {
            return;
        }
        self.view.scrub = Some(fraction);
        self.show_scrub(fraction as f64 * self.live.state.duration, None);
        self.sync_player_fast();
    }

    pub(crate) fn seek_commit(&mut self, fraction: f32) {
        self.hide_scrub();
        if self.view.scrub.take().is_some() && self.live.state.duration > 0.0 {
            self.player
                .seek_absolute(fraction as f64 * self.live.state.duration);
        }
        self.poke_overlay(true);
    }
}
