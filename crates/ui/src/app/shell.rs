use std::time::{Duration, Instant};

use mio_system::{Battery, Power, battery, local_hm, millis_to_next_minute};
use slint::{ModelRc, SharedString, TimerMode, VecModel};

use super::playback::PAUSED_VIDEO;
use super::{App, with_app};

const MODAL_STEP: f32 = 60.0;
use crate::icons::{icon, spins};
use crate::input::{Input, Key};
use crate::overlays::{Kind, Modal, Toast};
use crate::screen::{Action, Screen};
use crate::settings::DataState;
use crate::status::{BATTERY_WARN, BatteryEta, Link, Status};
use crate::{ModalData, RailItem, StatusData, ToastData};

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

pub(super) struct Energy {
    pub(super) keep_awake: Option<mio_system::Inhibitor>,
    pub(super) keep_awake_asked: bool,
    pub(super) keep_awake_request: u64,
    pub(super) dim_timer: slint::Timer,
    pub(super) dimmed_from: Option<u8>,
    pub(super) last_active: Option<Instant>,
    pub(super) battery: Option<Battery>,
    pub(super) eta: BatteryEta,
    pub(super) stages: BatteryStages,
    pub(super) backlight: Option<mio_system::Backlight>,
    pub(super) clock_timer: slint::Timer,
}

impl Energy {
    pub(super) fn new(backlight: Option<mio_system::Backlight>) -> Self {
        Self {
            keep_awake: None,
            keep_awake_asked: false,
            keep_awake_request: 0,
            dim_timer: slint::Timer::default(),
            dimmed_from: None,
            last_active: None,
            battery: None,
            eta: BatteryEta::default(),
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
        self.read_battery();
        self.sync_previews_power();
        self.sync_status();
        self.arm_clock();
        if let Err(e) = mio_system::watch_battery(|| super::post(App::battery_changed)) {
            eprintln!("mio: cannot watch the battery: {e}");
        }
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

    pub(super) fn read_battery(&mut self) {
        self.energy.battery = battery();
        self.energy.eta.update(self.energy.battery);
    }

    pub(super) fn battery_changed(&mut self) {
        let before = self.energy.battery;
        self.read_battery();
        if self.energy.battery == before {
            return;
        }
        self.sync_previews_power();
        self.check_battery_stages();
        self.sync_status();
        self.sync_sheet();
    }

    fn check_battery_stages(&mut self) {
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
    }

    pub(super) fn clock_tick(&mut self) {
        self.arm_clock();
        if self.onboarding == Some(crate::onboarding::Step::Time)
            && self.screen == Screen::Onboarding
        {
            self.sync_onboarding();
        }
        self.read_battery();
        self.sync_previews_power();
        self.check_battery_stages();
        self.sync_status();
        self.sync_sheet();
        self.sync_timezone();
        self.sync_second_clock();
    }

    pub(super) fn status_info(&self) -> Status {
        let offline = self.net.status.offline();
        Status {
            volume: self.prefs.volume,
            muted: self.prefs.muted,
            link: if self.pppoe.status.connected || (self.net.wired && mio_system::routed()) {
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
            sleep: self.sleep_label().into(),
            time: s.time_text().into(),
        });
    }

    pub(super) fn push_toast(&mut self, toast: Toast) {
        let playing = self.video_on_main();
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
                if ui.get_modal().body.as_str() != m.body || !ui.get_modal_open() {
                    ui.set_modal_body_y(0.0);
                }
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
        self.sync_hints();
    }

    pub(super) fn toast_action(&mut self, id: i32) {
        let action = self.overlays.take_action(id as u32, Instant::now());
        self.sync_overlays();
        if let Some(action) = action {
            self.handle(action);
        }
    }

    pub(super) fn toast_shortcut(&mut self) -> bool {
        let Some(id) = self.overlays.action_toast().map(|s| s.id) else {
            return false;
        };
        self.toast_action(id as i32);
        true
    }

    pub(super) fn toast_dismiss(&mut self, id: i32) {
        let now = Instant::now();
        let gone = self.overlays.dismiss(id as u32, now);
        if gone.is_some_and(|t| t.key == Some(PAUSED_VIDEO)) {
            self.overlays.remove_toast(PAUSED_VIDEO, now);
        }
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
            Key::Up | Key::Down if self.scroll_modal_body(input.key == Key::Down) => return true,
            Key::Left | Key::Up => self.overlays.move_focus(-1),
            Key::Right | Key::Down => self.overlays.move_focus(1),
            Key::Enter | Key::Space => {
                let button = self.overlays.modal_focus as i32;
                self.modal_choice(button);
                return true;
            }
            Key::Escape | Key::Backspace => {
                let back = if self.overlays.modal().and_then(|m| m.key) == Some("screens") {
                    1
                } else {
                    self.overlays.safe_button()
                };
                self.modal_choice(back as i32);
                return true;
            }
            _ => {}
        }
        self.sync_overlays();
        true
    }

    fn scroll_modal_body(&self, down: bool) -> bool {
        let Some(ui) = self.ui() else {
            return false;
        };
        let room = ui.get_modal_body_room();
        if room < 1.0 {
            return false;
        }
        let y = ui.get_modal_body_y();
        let next = if down { y - MODAL_STEP } else { y + MODAL_STEP }.clamp(-room, 0.0);
        if (next - y).abs() < 0.5 {
            return false;
        }
        ui.set_modal_body_y(next);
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

    pub(super) fn rail_item(&self) -> RailItem {
        self.rail_of(self.screen, 0)
    }

    fn rail_of(&self, screen: Screen, depth: u8) -> RailItem {
        let follow = |back: Option<Screen>| match back {
            Some(
                back @ (Screen::Search
                | Screen::Library
                | Screen::Schedule
                | Screen::Shows
                | Screen::Series
                | Screen::Preview),
            ) if depth < 3 => self.rail_of(back, depth + 1),
            _ => RailItem::Home,
        };
        match screen {
            Screen::Home | Screen::Player => RailItem::Home,
            Screen::Search => RailItem::Search,
            Screen::Library => RailItem::Library,
            Screen::Schedule => RailItem::Schedule,
            Screen::Torrents => RailItem::Torrents,
            Screen::Browser => RailItem::Files,
            Screen::Series => follow(Some(self.view.series_back)),
            Screen::Preview => follow(self.preview.as_ref().map(|p| p.back)),
            Screen::Shows => match self.shows.as_ref().map(|s| s.back) {
                Some(Screen::Search) => RailItem::Search,
                _ => RailItem::Home,
            },
            Screen::Settings
            | Screen::Folders
            | Screen::Wifi
            | Screen::Keyboard
            | Screen::Theme
            | Screen::SignInStep
            | Screen::Onboarding
            | Screen::Timezone
            | Screen::ExtensionSource
            | Screen::ExtensionChoice => RailItem::Settings,
        }
    }

    pub(super) fn go_home(&mut self) {
        self.screen = Screen::Home;
        self.rebuild_home();
        self.show_screen();
    }

    pub(super) fn enter_search(&mut self) {
        if self.screen != Screen::Search {
            self.screen = Screen::Search;
            self.rebuild_library();
            self.refresh_search();
        }
        self.search.typing = true;
    }

    pub(super) fn leave_screen(&mut self) {
        match self.screen {
            Screen::Wifi => self.leave_wifi(),
            Screen::Player if !self.split() => self.leave_player(),
            _ => {}
        }
    }

    pub(super) fn navigate(&mut self, id: RailItem) {
        use crate::screen::BrowseMode;
        if self.ignore_input || self.onboarding.is_some() {
            return;
        }
        match id {
            RailItem::Home => {
                if self.screen == Screen::Home {
                    self.toggle_history(false);
                } else {
                    self.home_history = false;
                    self.leave_screen();
                    self.go_home();
                }
            }
            RailItem::Library => {
                if self.screen != Screen::Library {
                    self.leave_screen();
                    self.screen = Screen::Library;
                    self.rebuild_library();
                    self.show_screen();
                }
            }
            RailItem::Search => {
                self.leave_screen();
                self.enter_search();
                self.show_screen();
            }
            RailItem::Files => self.handle(Action::OpenBrowser(BrowseMode::Play)),
            RailItem::Schedule => self.open_page(Screen::Schedule),
            RailItem::Torrents => self.open_page(Screen::Torrents),
            RailItem::Settings => self.handle(Action::OpenSettings),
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
        Battery {
            percent,
            charging,
            flow: None,
        }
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
