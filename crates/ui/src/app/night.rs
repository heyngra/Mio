use std::time::Duration;

use mio_system::{local_hm, millis_to_next_minute};
use mio_ui_state::nightlight::{FADE_STEP_MS, FADE_STEPS, NEUTRAL, Whitepoint, fade_step};
use slint::TimerMode;

use super::{App, with_app};
use crate::gamma::Gamma;

pub(super) struct Night {
    gamma: Gamma,
    shown: Whitepoint,
    from: Whitepoint,
    target: Whitepoint,
    step: u32,
    fade: slint::Timer,
    boundary: slint::Timer,
}

impl Default for Night {
    fn default() -> Self {
        Self {
            gamma: Default::default(),
            shown: NEUTRAL,
            from: NEUTRAL,
            target: NEUTRAL,
            step: FADE_STEPS,
            fade: slint::Timer::default(),
            boundary: slint::Timer::default(),
        }
    }
}

pub(super) fn minute_now() -> u16 {
    let (h, m) = local_hm();
    u16::from(h) * 60 + u16::from(m)
}

impl App {
    pub(super) fn apply_night_light(&mut self, fade: bool) {
        let minute = minute_now();
        let light = self.prefs.night;
        match light.minutes_to_change(minute) {
            Some(wait) => self.night.boundary.start(
                TimerMode::SingleShot,
                Duration::from_millis(u64::from(wait - 1) * 60_000 + millis_to_next_minute() + 50),
                || {
                    with_app(|a| a.apply_night_light(true));
                },
            ),
            None => self.night.boundary.stop(),
        }
        let target = light.target_at(minute);
        if target == self.night.target {
            return;
        }
        let night = &mut self.night;
        night.target = target;
        night.from = night.shown;
        night.step = if fade && !self.prefs.reduce_motion {
            0
        } else {
            FADE_STEPS - 1
        };
        self.night_fade_tick();
        if self.night.step < FADE_STEPS {
            self.night.fade.start(
                TimerMode::Repeated,
                Duration::from_millis(FADE_STEP_MS),
                || {
                    with_app(App::night_fade_tick);
                },
            );
        }
    }

    fn night_fade_tick(&mut self) {
        let night = &mut self.night;
        night.step += 1;
        night.shown = fade_step(night.from, night.target, night.step);
        let done = night.step >= FADE_STEPS;
        night
            .gamma
            .set((!done || night.shown != NEUTRAL).then_some(night.shown));
        if done {
            night.fade.stop();
        }
    }

    pub(super) fn night_light_resumed(&mut self) {
        if self.night.shown != NEUTRAL {
            self.night.gamma.set(Some(self.night.shown));
        }
        self.apply_night_light(true);
    }

    pub(super) fn toggle_night_light(&mut self) {
        self.prefs.night.on = !self.prefs.night.on;
        self.night_light_changed(true);
    }

    pub(super) fn night_light_changed(&mut self, fade: bool) {
        self.apply_night_light(fade);
        self.save_prefs_soon();
        if self.screen == crate::screen::Screen::Settings {
            self.sync_settings();
        }
        self.sync_sheet();
    }
}
