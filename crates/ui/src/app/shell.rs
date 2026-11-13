use std::time::{Duration, Instant};

use mio_system::{Battery, Power, battery, local_hm, millis_to_next_minute, wired_up};
use slint::{ModelRc, SharedString, TimerMode, VecModel};

use super::{App, with_app};
use crate::icons::{icon, spins};
use crate::input::{Input, Key};
use crate::overlays::{Kind, Modal, Toast};
use crate::screen::{Action, Screen};
use crate::settings::DataState;
use crate::status::{BATTERY_WARN, Link, Status};
use crate::{ModalData, StatusData, ToastData};

const BATTERY_ASK: u8 = 7;
const BATTERY_SUSPEND: u8 = 3;

#[derive(Debug, Default, Clone, Copy)]
pub struct BatteryStages {
    warned: bool,
    asked: bool,
    suspended: bool,
}

impl BatteryStages {
    pub fn next(&mut self, battery: Battery) -> Option<BatteryStep> {
        if battery.charging || battery.percent > 20 {
            *self = Self::default();
            return None;
        }
        if battery.percent <= BATTERY_SUSPEND && !self.suspended {
            *self = Self {
                warned: true,
                asked: true,
                suspended: true,
            };
            return Some(BatteryStep::Suspend);
        }
        if battery.percent <= BATTERY_ASK && !self.asked {
            self.warned = true;
            self.asked = true;
            return Some(BatteryStep::Ask);
        }
        if battery.percent <= BATTERY_WARN && !self.warned {
            self.warned = true;
            return Some(BatteryStep::Warn);
        }
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryStep {
    Warn,
    Ask,
    Suspend,
}

pub(super) const SCHEDULE_AVAILABLE: bool = true;

pub(super) struct Energy {
    pub(super) keep_awake: Option<std::process::Child>,
    pub(super) dim_timer: slint::Timer,
    pub(super) dimmed_from: Option<u8>,
    pub(super) last_active: Option<Instant>,
    pub(super) battery: Option<Battery>,
    pub(super) stages: BatteryStages,
    pub(super) backlight: Option<mio_system::Backlight>,
    pub(super) clock_timer: slint::Timer,
}

impl Energy {
    pub(super) fn new(backlight: Option<mio_system::Backlight>) -> Self {
        Self {
            keep_awake: None,
            dim_timer: slint::Timer::default(),
            dimmed_from: None,
            last_active: None,
            battery: None,
            stages: BatteryStages::default(),
            backlight,
            clock_timer: slint::Timer::default(),
        }
    }
}

impl App {
    fn open_page(&mut self, screen: Screen) {
        self.leave_screen();
        self.screen = screen;
        self.show_screen();
    }

    pub(super) fn init_shell(&mut self) {
        self.apply_saved_timezone();
        self.energy.battery = battery();
        self.sync_status();
        self.arm_clock();
    }

    fn arm_clock(&self) {
        self.energy.clock_timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(millis_to_next_minute() + 50),
            || {
                with_app(App::clock_tick);
            },
        );
    }

    fn clock_tick(&mut self) {
        self.arm_clock();
        self.energy.battery = battery();
        if let Some(reading) = self.energy.battery {
            match self.energy.stages.next(reading) {
                Some(BatteryStep::Warn) => {
                    self.push_toast(
                        Toast::new(
                            Kind::Warn,
                            "battery-low",
                            format!("Battery at {}%", reading.percent),
                        )
                        .key("battery"),
                    );
                }
                Some(BatteryStep::Ask) => {
                    self.overlays.push_modal(
                        Modal::new(
                            Kind::Danger,
                            "battery-warning",
                            format!("Battery at {}%", reading.percent),
                            "Keep watching",
                            None,
                        )
                        .secondary("Sleep now", Some(Action::Power(Power::Suspend)))
                        .secondary_icon("moon")
                        .body("Sleeps at 3%.")
                        .key("battery"),
                    );
                    self.sync_overlays();
                }
                Some(BatteryStep::Suspend) => {
                    self.save_progress(false);
                    self.save_prefs();
                    self.handle(Action::Power(Power::Suspend));
                }
                None => {}
            }
        }
        self.sync_status();
        self.sync_sheet();
        self.sync_timezone();
    }

    pub(super) fn status_info(&self) -> Status {
        let offline = matches!(
            self.net.status.as_str(),
            "" | "Not connected" | "No Wi-Fi" | "Wi-Fi off"
        );
        Status {
            volume: self.prefs.volume,
            muted: self.prefs.muted,
            link: if wired_up() {
                Link::Wired
            } else if offline {
                Link::Offline
            } else {
                Link::Wifi
            },
            battery: self.energy.battery,
            not_saving: !self.data.saving(),
            torrent_speed: self.torrents.speed(),
            time: local_hm(),
        }
    }

    pub(super) fn sync_status(&self) {
        let Some(ui) = self.ui() else { return };
        let s = self.status_info();
        ui.set_status(StatusData {
            speed: s.speed_text().into(),
            private: self.prefs.private_mode,
            not_saving: s.not_saving,
            volume_icon: icon(match self.sound.current() {
                Some(o) if o.kind.is_personal() && !s.muted && s.volume > 0 => "headphones",
                _ => s.volume_icon(),
            }),
            wifi_icon: icon(s.link_icon()),
            battery_icon: icon(s.battery_icon()),
            battery_text: s.battery_text().into(),
            battery_low: s.battery_low(),
            time: s.time_text().into(),
        });
    }

    pub(super) fn push_toast(&mut self, toast: Toast) {
        let playing = self.screen == Screen::Player;
        self.overlays.toast(toast, Instant::now(), playing);
        self.sync_overlays();
    }

    pub(super) fn sync_overlays(&mut self) {
        let now = Instant::now();
        self.overlays.expire(now);
        let Some(ui) = self.ui() else { return };
        let toasts: Vec<ToastData> = self
            .overlays
            .visible()
            .map(|s| ToastData {
                id: s.id as i32,
                kind: s.toast.kind.name().into(),
                icon: icon(s.toast.icon),
                title: s.toast.title.clone().into(),
                body: s.toast.body.clone().into(),
                action: s
                    .toast
                    .action
                    .as_ref()
                    .map_or_else(SharedString::new, |(label, _)| label.clone().into()),
                dismiss: s.toast.dismiss.clone().into(),
            })
            .collect();
        ui.set_toasts(ModelRc::new(VecModel::from(toasts)));
        match self.overlays.modal() {
            Some(m) => {
                ui.set_modal(ModalData {
                    kind: m.kind.name().into(),
                    icon: icon(m.icon),
                    title: m.title.clone().into(),
                    body: m.body.clone().into(),
                    primary: m.primary.0.clone().into(),
                    secondary: m
                        .secondary
                        .as_ref()
                        .map_or_else(SharedString::new, |(label, _)| label.clone().into()),
                    secondary_icon: icon(m.secondary_icon),
                    danger: m.danger,
                    icon_spin: spins(m.icon),
                });
                ui.set_modal_focused(self.overlays.modal_focus as i32);
                ui.set_modal_open(true);
            }
            None => ui.set_modal_open(false),
        }
        match self.overlays.next_expiry(now) {
            Some(wait) => self.toast_timer.start(
                TimerMode::SingleShot,
                wait + Duration::from_millis(20),
                || {
                    with_app(App::sync_overlays);
                },
            ),
            None => self.toast_timer.stop(),
        }
    }

    pub(super) fn toast_action(&mut self, id: i32) {
        let action = self.overlays.take_action(id as u32, Instant::now());
        self.sync_overlays();
        if let Some(action) = action {
            self.handle(action);
        }
    }

    pub(super) fn toast_dismiss(&mut self, id: i32) {
        self.overlays.dismiss(id as u32, Instant::now());
        self.sync_overlays();
    }

    pub(super) fn modal_choice(&mut self, button: i32) {
        let action = self.overlays.choose(button as usize);
        self.sync_overlays();
        if let Some(action) = action {
            self.handle(action);
        }
    }

    pub(super) fn input_modal(&mut self, input: Input) -> bool {
        if !self.overlays.has_modal() {
            return false;
        }
        match input.key {
            Key::Left | Key::Up => self.overlays.move_focus(-1),
            Key::Right | Key::Down => self.overlays.move_focus(1),
            Key::Enter | Key::Space => {
                let button = self.overlays.modal_focus as i32;
                self.modal_choice(button);
                return true;
            }
            Key::Escape | Key::Backspace => {
                self.modal_choice(self.overlays.safe_button() as i32);
                return true;
            }
            _ => {}
        }
        self.sync_overlays();
        true
    }

    pub(super) fn announce_stick_removed(&mut self) {
        self.overlays.push_modal(
            Modal::new(
                Kind::Warn,
                "usb",
                "The USB stick was removed",
                "Keep watching",
                None,
            )
            .body("Progress is saved when you plug it back in.")
            .key("stick"),
        );
        self.sync_overlays();
        self.sync_status();
    }

    pub(super) fn announce_stick_full(&mut self) {
        self.overlays.push_modal(
            Modal::new(
                Kind::Warn,
                "usb",
                "The USB stick is full",
                "Keep watching",
                None,
            )
            .body("Nothing new is saved until there is room on it.")
            .key("stick-full"),
        );
        self.sync_overlays();
        self.sync_status();
    }

    pub(super) fn announce_stick_has_room(&mut self) {
        self.overlays.close_modal("stick-full");
        self.push_toast(Toast::new(Kind::Ok, "usb", "Saving again").key("stick-full"));
        self.sync_status();
    }

    pub(super) fn announce_stick_back(&mut self) {
        self.overlays.close_modal("stick");
        self.push_toast(Toast::new(Kind::Ok, "usb", "USB stick is back").key("stick"));
        self.sync_status();
    }

    pub(super) fn rail_index(&self) -> i32 {
        match self.screen {
            Screen::Home => 0,
            Screen::Search => 1,
            Screen::Library => 2,
            Screen::Schedule => 3,
            Screen::Torrents => 5,
            Screen::Series => self.series_back_rail(),
            Screen::Preview => match self.preview.as_ref().map(|p| p.back) {
                Some(Screen::Search) => 1,
                Some(Screen::Library) => 2,
                Some(Screen::Schedule) => 3,
                Some(Screen::Series) => self.series_back_rail(),
                Some(Screen::Shows) => self.shows_rail(),
                _ => 0,
            },
            Screen::Shows => self.shows_rail(),
            Screen::Browser => 4,
            Screen::Settings
            | Screen::Folders
            | Screen::Wifi
            | Screen::Keyboard
            | Screen::Theme
            | Screen::SignInStep
            | Screen::Timezone
            | Screen::ExtensionSource
            | Screen::ExtensionChoice => 6,
            Screen::Player => 0,
        }
    }

    fn series_back_rail(&self) -> i32 {
        match self.view.series_back {
            Screen::Library => 2,
            Screen::Search => 1,
            Screen::Schedule => 3,
            Screen::Preview => match self.preview.as_ref().map(|p| p.back) {
                Some(Screen::Search) => 1,
                Some(Screen::Library) => 2,
                Some(Screen::Schedule) => 3,
                Some(Screen::Shows) => self.shows_rail(),
                _ => 0,
            },
            Screen::Shows => self.shows_rail(),
            _ => 0,
        }
    }

    fn shows_rail(&self) -> i32 {
        match self.shows.as_ref().map(|s| s.back) {
            Some(Screen::Search) => 1,
            _ => 0,
        }
    }

    pub(super) fn leave_screen(&mut self) {
        match self.screen {
            Screen::Wifi => self.leave_wifi(),
            Screen::Player => self.stop(),
            _ => {}
        }
    }

    pub(super) fn navigate(&mut self, id: i32) {
        use crate::screen::BrowseMode;
        if self.ignore_input || self.onboarding.is_some() {
            return;
        }
        match id {
            0 => {
                if self.screen == Screen::Home {
                    self.toggle_history(false);
                } else {
                    self.home_history = false;
                    self.leave_screen();
                    self.screen = Screen::Home;
                    self.rebuild_home();
                    self.show_screen();
                }
            }
            2 => {
                if self.screen != Screen::Library {
                    self.leave_screen();
                    self.screen = Screen::Library;
                    self.rebuild_library();
                    self.show_screen();
                }
            }
            1 => {
                self.leave_screen();
                if self.screen != Screen::Search {
                    self.screen = Screen::Search;
                    self.rebuild_library();
                    self.refresh_search();
                }
                self.search.typing = true;
                self.show_screen();
            }
            4 => self.handle(Action::OpenBrowser(BrowseMode::Play)),
            3 if SCHEDULE_AVAILABLE => self.open_page(Screen::Schedule),
            5 => self.open_page(Screen::Torrents),
            6 => self.handle(Action::OpenSettings),
            _ => {}
        }
    }
}

pub fn data_toast(state: DataState) -> Option<Toast> {
    match state {
        DataState::Ejected => Some(Toast::new(
            Kind::Info,
            "usb",
            "You can remove the USB stick",
        )),
        DataState::NoRoom => Some(
            Toast::new(Kind::Warn, "usb", "Not saving")
                .body("This stick has no room for your data.")
                .logged(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bat(percent: u8, charging: bool) -> Battery {
        Battery { percent, charging }
    }

    #[test]
    fn each_battery_stage_appears_once() {
        let mut s = BatteryStages::default();
        assert_eq!(s.next(bat(30, false)), None);
        assert_eq!(s.next(bat(15, false)), Some(BatteryStep::Warn));
        assert_eq!(s.next(bat(14, false)), None);
        assert_eq!(s.next(bat(7, false)), Some(BatteryStep::Ask));
        assert_eq!(s.next(bat(6, false)), None);
        assert_eq!(s.next(bat(3, false)), Some(BatteryStep::Suspend));
        assert_eq!(s.next(bat(2, false)), None);
    }

    #[test]
    fn charging_starts_over() {
        let mut s = BatteryStages::default();
        s.next(bat(15, false));
        assert_eq!(s.next(bat(16, true)), None);
        assert_eq!(s.next(bat(15, false)), Some(BatteryStep::Warn));
    }

    #[test]
    fn a_drop_straight_to_the_last_level_suspends() {
        let mut s = BatteryStages::default();
        assert_eq!(s.next(bat(2, false)), Some(BatteryStep::Suspend));
    }
}
