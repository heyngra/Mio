use std::time::Duration;

use slint::{ComponentHandle, ModelRc, SharedString, TimerMode, VecModel};

use super::super::{App, with_app};
use super::Popup;
use crate::Player;
use crate::input::{Input, Key};
use crate::screen::Action;
use crate::speed::{self, Outcome, PRESETS, Row, SpeedMenu};
use crate::tune::speed_text;

const SPEED_SEND_EVERY: Duration = Duration::from_millis(80);

impl App {
    pub(crate) fn toggle_speed_menu(&mut self) {
        if matches!(self.view.popup, Some(Popup::Speed(_))) {
            self.close_popup();
            return;
        }
        if self.view.menu.take().is_some() {
            self.view.sub_files = None;
            self.sync_menu();
        }
        self.view.popup = Some(Popup::Speed(SpeedMenu::open(self.live.tune.speed)));
        if let Some(ui) = self.ui() {
            let p = ui.global::<Player>();
            let presets: Vec<SharedString> =
                PRESETS.iter().map(|s| speed_text(*s).into()).collect();
            p.set_speed_presets(ModelRc::new(VecModel::from(presets)));
            p.set_speed_low(speed_text(speed::MIN).into());
            p.set_speed_high(speed_text(speed::MAX).into());
            p.set_speed_tick(speed::fraction(1.0));
        }
        self.sync_player();
        self.retime();
    }

    pub(crate) fn close_popup(&mut self) {
        self.view.popup = None;
        self.poke_overlay(true);
    }

    pub(crate) fn apply_speed(&self) {
        self.player
            .set_property("speed", self.live.tune.speed.to_string());
    }

    fn set_speed(&mut self, value: f64, coalesce: bool) {
        let was_normal = speed::is_normal(self.live.tune.speed);
        self.live.tune.speed = speed::snap(value);
        if was_normal != speed::is_normal(self.live.tune.speed) {
            self.live.tune.apply_boost(&self.player);
        }
        if let Some(Popup::Speed(menu)) = &mut self.view.popup {
            menu.picked(self.live.tune.speed);
        }
        if !coalesce {
            self.view.speed_timer.stop();
            self.apply_speed();
        } else if !self.view.speed_timer.running() {
            self.view
                .speed_timer
                .start(TimerMode::SingleShot, SPEED_SEND_EVERY, || {
                    with_app(|app: &mut App| app.apply_speed());
                });
        }
        if self.view.popup.is_some() {
            self.sync_player();
        } else {
            self.poke_overlay(true);
        }
    }

    pub(crate) fn speed_scrub(&mut self, fraction: f32) {
        self.set_speed(speed::from_fraction(fraction), true);
    }

    pub(crate) fn speed_commit(&mut self, fraction: f32) {
        self.set_speed(speed::from_fraction(fraction), false);
    }

    pub(crate) fn speed_step(&mut self, direction: i32) {
        self.set_speed(speed::step(self.live.tune.speed, direction), false);
    }

    pub(crate) fn speed_pick(&mut self, index: usize) {
        if let Some(value) = PRESETS.get(index) {
            self.set_speed(*value, false);
        }
    }

    pub(super) fn sync_speed(&self, p: &Player) {
        let value = self.live.tune.speed;
        p.set_speed(speed_text(value).into());
        p.set_speed_normal(speed::is_normal(value));
        p.set_speed_fraction(speed::fraction(value));
        p.set_speed_preset(speed::preset_at(value).map_or(-1, |i| i as i32));
        let Some(Popup::Speed(menu)) = &self.view.popup else {
            p.set_speed_open(false);
            return;
        };
        p.set_speed_open(true);
        p.set_speed_row(match menu.row {
            Row::Slider => 0,
            Row::Presets => 1,
        });
        p.set_speed_focus(menu.preset as i32);
    }

    pub(crate) fn input_speed(&mut self, input: Input) -> Option<Action> {
        if let Some(direction) = speed_key(input.key) {
            self.speed_step(direction);
            return None;
        }
        let Some(Popup::Speed(menu)) = &mut self.view.popup else {
            return None;
        };
        match menu.input(input.key, self.live.tune.speed) {
            Outcome::Speed(value) => self.set_speed(value, false),
            Outcome::Moved => self.sync_player(),
            Outcome::Close => self.close_popup(),
            Outcome::Ignored => {}
        }
        None
    }
}

pub(crate) fn speed_key(key: Key) -> Option<i32> {
    match key {
        Key::Char('[') => Some(-1),
        Key::Char(']') => Some(1),
        _ => None,
    }
}
