use std::time::{Duration, Instant};

use mio_system::Power;
use slint::{ComponentHandle, ModelRc, TimerMode, VecModel};

use super::super::{App, with_app};
use super::Popup;
use crate::input::{Input, Key};
use crate::nav::ListNav;
use crate::screen::Action;
use crate::sleep::{CHOICES, CardChoice, SleepTimer};
use crate::{Player, SleepRow, fmt};

const CARD_TICK: Duration = Duration::from_secs(1);
const LABEL_SLACK: Duration = Duration::from_millis(20);
const SAVED: &str = "/run/mio/sleep-timer";

fn unix_now() -> u64 {
    mio_util::time::unix_now().max(0) as u64
}

impl App {
    fn episode_left(&self) -> Option<Duration> {
        let duration = self.live.state.duration;
        let position = self.player.position()?;
        (duration > 0.0)
            .then(|| Duration::from_secs_f64((duration - position).max(0.0) / self.live.tune.speed))
    }

    pub(in crate::app) fn sleep_choices(&self) -> (Vec<String>, usize) {
        let items = self
            .live
            .sleep
            .rows(Instant::now(), self.episode_left())
            .into_iter()
            .map(|r| crate::fmt::dots([r.label.to_owned(), r.trailing]))
            .collect();
        (items, self.live.sleep.choice())
    }

    pub(crate) fn sleep_label(&self) -> String {
        self.live
            .sleep
            .minutes_left(Instant::now(), self.episode_left())
            .map_or_else(String::new, |m| format!("{m} min"))
    }

    pub(crate) fn toggle_sleep_menu(&mut self) {
        if matches!(self.view.popup, Some(Popup::Sleep(_))) {
            self.close_popup();
            return;
        }
        if self.view.menu.take().is_some() {
            self.view.sub_files = None;
            self.sync_menu();
        }
        let mut nav = ListNav::new(CHOICES.len());
        nav.select(self.live.sleep.choice());
        self.view.popup = Some(Popup::Sleep(nav));
        self.sync_player();
        self.retime();
    }

    pub(crate) fn restore_sleep(&mut self) {
        let Ok(saved) = std::fs::read_to_string(SAVED) else {
            return;
        };
        self.live.sleep = SleepTimer::restore(&saved, Instant::now(), unix_now());
        self.arm_sleep();
    }

    fn save_sleep(&self) {
        let _ = match self.live.sleep.saved(Instant::now(), unix_now()) {
            Some(text) => std::fs::write(SAVED, text),
            None => std::fs::write(SAVED, ""),
        };
    }

    pub(crate) fn sleep_pick(&mut self, choice: usize) {
        self.live.sleep.pick(choice, Instant::now());
        self.arm_sleep();
        self.sync_status();
        self.close_popup();
    }

    fn arm_sleep(&mut self) {
        self.save_sleep();
        match self.live.sleep.until_deadline(Instant::now()) {
            Some(wait) => self
                .live
                .sleep_timer
                .start(TimerMode::SingleShot, wait, || {
                    with_app(App::sleep_due);
                }),
            None => self.live.sleep_timer.stop(),
        }
    }

    pub(crate) fn arm_sleep_label(&mut self) {
        let shown = self.watching() && self.overlay_visible();
        match self.live.sleep.label_wait(Instant::now()).filter(|_| shown) {
            Some(wait) => {
                self.live.sleep_label_timer.start(
                    TimerMode::SingleShot,
                    wait + LABEL_SLACK,
                    || {
                        with_app(|app: &mut App| {
                            app.sync_status();
                            app.sync_player();
                            app.arm_sleep_label();
                        });
                    },
                );
                self.sync_status();
            }
            None => self.live.sleep_label_timer.stop(),
        }
    }

    fn sleep_due(&mut self) {
        if !self.live.sleep.active() || self.live.sleep.ends_with_episode() {
            return;
        }
        if self.watching() {
            self.go_to_sleep();
        } else {
            self.sleep_now();
        }
    }

    pub(crate) fn go_to_sleep(&mut self) {
        let ended = self.live.state.ended;
        let position = if ended {
            self.live.state.duration
        } else {
            self.player.position().unwrap_or(0.0)
        };
        self.player.set_pause(true);
        self.save_progress(ended);
        self.live.sleep.start_card(Instant::now());
        self.save_sleep();
        self.live.sleep_timer.stop();
        self.live.sleep_label_timer.stop();
        self.view.popup = None;
        self.view.overlay_shown = false;
        let episode = self
            .live
            .playing
            .as_ref()
            .and_then(|p| p.header.1.split(", ").next())
            .filter(|e| !e.is_empty())
            .map(str::to_owned);
        let note = match episode {
            Some(episode) => format!("Paused at {} in {episode}", fmt::time(position)),
            None => format!("Paused at {}", fmt::time(position)),
        };
        if let Some(ui) = self.ui() {
            ui.global::<Player>().set_sleep_note(note.into());
        }
        self.live
            .sleep_card_timer
            .start(TimerMode::Repeated, CARD_TICK, || {
                with_app(App::sleep_card_tick);
            });
        self.sync_status();
        self.sync_player();
        self.retime();
    }

    fn sleep_card_tick(&mut self) {
        if self.live.sleep.card_left(Instant::now()) == Some(Duration::ZERO) {
            self.sleep_now();
        } else {
            self.sync_player();
        }
    }

    pub(crate) fn clear_sleep(&mut self) {
        self.live.sleep.clear();
        self.save_sleep();
        self.live.sleep_timer.stop();
        self.live.sleep_label_timer.stop();
        self.live.sleep_card_timer.stop();
    }

    pub(crate) fn sleep_now(&mut self) {
        self.clear_sleep();
        self.sync_player();
        self.sync_status();
        self.power(Power::Suspend);
    }

    pub(crate) fn keep_watching(&mut self) {
        self.clear_sleep();
        self.sync_status();
        let next = self.live.playing.as_ref().is_some_and(|p| p.next.is_some());
        if !self.live.state.ended {
            self.player.set_pause(false);
        } else if next && self.prefs.autoplay_next {
            self.play_next();
            return;
        }
        self.poke_overlay(true);
    }

    pub(super) fn sync_sleep(&self, p: &Player) {
        let now = Instant::now();
        p.set_sleep_on(self.live.sleep.active());
        match &self.view.popup {
            Some(Popup::Sleep(nav)) => {
                let rows: Vec<SleepRow> = self
                    .live
                    .sleep
                    .rows(now, self.episode_left())
                    .into_iter()
                    .map(|r| SleepRow {
                        label: r.label.into(),
                        trailing: r.trailing.into(),
                        on: r.on,
                    })
                    .collect();
                p.set_sleep_rows(ModelRc::new(VecModel::from(rows)));
                p.set_sleep_focus(nav.index() as i32);
                p.set_sleep_open(true);
            }
            _ => p.set_sleep_open(false),
        }
        match self.live.sleep.card_seconds(now) {
            Some((seconds, fraction)) => {
                p.set_sleep_seconds(seconds as i32);
                p.set_sleep_fraction(fraction);
                p.set_sleep_card_focus(self.live.sleep.card_focus() as i32);
                p.set_sleep_card(true);
            }
            None => p.set_sleep_card(false),
        }
    }

    pub(crate) fn input_sleep_card(&mut self, input: Input) -> Option<Action> {
        match self.live.sleep.card_input(input.key) {
            Some(CardChoice::SleepNow) => self.sleep_now(),
            Some(CardChoice::KeepWatching) => self.keep_watching(),
            None => self.sync_player(),
        }
        None
    }

    pub(crate) fn input_sleep(&mut self, input: Input) -> Option<Action> {
        let Some(Popup::Sleep(nav)) = &mut self.view.popup else {
            return None;
        };
        match input.key {
            Key::Escape | Key::Backspace => self.close_popup(),
            Key::Char(c) if c.eq_ignore_ascii_case(&'z') => self.close_popup(),
            Key::Enter | Key::Space => {
                let choice = nav.index();
                self.sleep_pick(choice);
            }
            _ => {
                if nav.apply(input) {
                    self.sync_player();
                }
            }
        }
        None
    }
}
