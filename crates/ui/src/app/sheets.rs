use std::time::{Duration, Instant};

use mio_system::Power;
use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};

use super::playback::PAUSED_VIDEO;
use super::{App, post, with_app};
use crate::calendar;
use crate::grid::rows_step;
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::overlays::{Kind, Toast};
use crate::screen::{Action, Screen};
use crate::settings::{Category, Item};
use crate::{OutputData, Overlay, OverlayKind, TileData, ToastData};

const WIFI_TILE: i32 = 0;
const BT_TILE: i32 = 1;
const VPN_TILE: i32 = 2;
const KEEP_AWAKE: i32 = 110;
const NIGHT_LIGHT: i32 = 111;
const DIM_AFTER: Duration = Duration::from_secs(120);
const DIMMED_SHARE: u16 = 35;
const BRIGHTNESS: i32 = 100;
const VOLUME: i32 = 101;
const EJECT: i32 = 102;
const SLEEP: i32 = 103;
const RESTART: i32 = 104;
const POWER_OFF: i32 = 105;
const CLEAR_NOTES: i32 = 106;
const RESUME_NOTE: i32 = 107;

const BT_DEVICES: i32 = 3;

const SLIDER_STEP: i32 = 5;

impl App {
    pub(super) fn sheet(&self) -> OverlayKind {
        self.ui()
            .map_or(OverlayKind::None, |ui| ui.global::<Overlay>().get_open())
    }

    pub(super) fn open_status_sheet(&mut self, which: OverlayKind) {
        if self.ignore_input || self.onboarding.is_some() {
            return;
        }
        if self.sheet() == which {
            self.close_sheet();
            return;
        }
        self.modals.sheet_focus = 0;
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(which);
        }
        if which == OverlayKind::Quick {
            self.read_battery();
            self.sync_status();
        }
        self.sync_sheet();
    }

    pub(super) fn close_sheet(&mut self) {
        if self.partitions_busy() {
            return;
        }
        if self.sheet() == OverlayKind::Partition {
            self.partition_form_closed();
        }
        if matches!(
            self.sheet(),
            OverlayKind::AddTorrent | OverlayKind::TorrentFiles
        ) {
            self.torrent_sheet_closed();
        }
        if self.sheet() == OverlayKind::Find {
            self.find_closed();
        }
        if self.sheet() == OverlayKind::SignIn {
            self.sign_in_closed();
        }
        if self.sheet() == OverlayKind::NetworkShare {
            self.share_form_closed();
        }
        if self.sheet() == OverlayKind::WifiEnterprise {
            self.eap_form_closed();
        }
        if self.sheet() == OverlayKind::Pppoe {
            self.pppoe_form_closed();
        }
        if self.sheet() == OverlayKind::UnlockDrive {
            self.unlock_form_closed();
        }
        if self.sheet() == OverlayKind::BtPasskey {
            self.bt_entry_closed();
        }
        if self.sheet() == OverlayKind::AllowHosts {
            self.hosts_ask_closed();
        }
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::None);
        }
        self.sync_overlays();
    }

    pub(super) fn sheet_osk_typed(&mut self, text: &str) {
        match self.sheet() {
            OverlayKind::AddTorrent => self.torrent_osk_typed(text),
            OverlayKind::Repository => self.extension_osk_typed(text),
            OverlayKind::NetworkShare => self.share_osk_typed(text),
            OverlayKind::WifiEnterprise => self.eap_osk_typed(text),
            OverlayKind::Partition => self.partition_osk_typed(text),
            OverlayKind::Pppoe => self.pppoe_osk_typed(text),
            OverlayKind::UnlockDrive => self.unlock_osk_typed(text),
            OverlayKind::BtPasskey => self.bt_entry_osk_typed(text),
            _ => {}
        }
    }

    pub(super) fn sheet_osk_close(&mut self) {
        match self.sheet() {
            OverlayKind::AddTorrent => self.torrent_osk_close(),
            OverlayKind::Repository => self.extension_osk_close(),
            OverlayKind::NetworkShare => self.share_osk_close(),
            OverlayKind::WifiEnterprise => self.eap_osk_close(),
            OverlayKind::Partition => self.partition_osk_close(),
            OverlayKind::Pppoe => self.pppoe_osk_close(),
            OverlayKind::UnlockDrive => self.unlock_osk_close(),
            OverlayKind::BtPasskey => self.bt_entry_osk_close(),
            _ => {}
        }
    }

    fn quick_rows(&self) -> Vec<Vec<i32>> {
        let mut tiles = Vec::new();
        if self.has_wifi_tile() {
            tiles.push(WIFI_TILE);
        }
        if self.vpn.profiles.active().is_some() {
            tiles.push(VPN_TILE);
        }
        if self.bt_tile().is_some() {
            tiles.push(BT_TILE);
        }
        tiles.extend([KEEP_AWAKE, NIGHT_LIGHT]);
        let mut rows: Vec<Vec<i32>> = tiles.chunks(2).map(<[i32]>::to_vec).collect();
        if self.energy.backlight.is_some() {
            rows.push(vec![BRIGHTNESS]);
        }
        rows.push(vec![VOLUME]);
        if self.data.on_stick() {
            rows.push(vec![EJECT]);
        }
        rows.push(vec![SLEEP, RESTART, POWER_OFF]);
        if !self.overlays.notes().is_empty() {
            rows.push(vec![CLEAR_NOTES]);
        }
        if self.paused_note().is_some() {
            rows.push(vec![RESUME_NOTE]);
        }
        rows
    }

    fn paused_note(&self) -> Option<u32> {
        self.overlays
            .notes()
            .iter()
            .find(|n| n.toast.key == Some(PAUSED_VIDEO))
            .map(|n| n.id)
    }

    fn quick_stops(&self) -> Vec<i32> {
        self.quick_rows().concat()
    }

    fn quick_step(&mut self, key: Key) -> bool {
        let rows: Vec<usize> = self.quick_rows().iter().map(Vec::len).collect();
        let at = self.modals.sheet_focus;
        match rows_step(at, &rows, key) {
            Some(next) if next != at => {
                self.modals.sheet_focus = next;
                self.sync_sheet();
                true
            }
            _ => false,
        }
    }

    fn sound_stops(&self) -> Vec<i32> {
        let mut stops = vec![0];
        stops.extend((0..self.sound.visible().len()).map(super::stops::row));
        if self.bt_tile().is_some() {
            stops.push(BT_DEVICES);
        }
        if self.watching() {
            stops.extend([1, 2]);
        }
        stops
    }

    fn has_wifi_tile(&self) -> bool {
        cfg!(target_os = "linux")
    }

    fn sheet_stop(&self) -> i32 {
        match self.sheet() {
            OverlayKind::Quick => self
                .quick_stops()
                .get(self.modals.sheet_focus)
                .copied()
                .unwrap_or(-1),
            OverlayKind::Sound => self
                .sound_stops()
                .get(self.modals.sheet_focus)
                .copied()
                .unwrap_or(-1),
            OverlayKind::BtPasskey => self.bt_entry_focus(),
            OverlayKind::AllowHosts => self.hosts_ask_focus(),
            OverlayKind::Partition => self.partition_focus(),
            OverlayKind::Pppoe => self.pppoe_focus(),
            _ => -1,
        }
    }

    pub(super) fn sync_sheet(&mut self) {
        let Some(ui) = self.ui() else { return };
        let open = self.sheet();
        if open == OverlayKind::None || open == OverlayKind::Repository || open == OverlayKind::Find
        {
            return;
        }
        let status = self.status_info();
        let g = ui.global::<Overlay>();
        let tiles = if self.has_wifi_tile() {
            let (sub, on) = if self.pppoe.status.connected {
                ("PPPoE".to_string(), true)
            } else if self.net.wired && mio_system::routed() {
                ("Wired".to_string(), true)
            } else if self.net.status.label().is_empty() {
                ("Not connected".to_string(), false)
            } else {
                (
                    self.net.status.label().to_string(),
                    !self.net.status.offline(),
                )
            };
            vec![TileData {
                id: WIFI_TILE,
                icon: icon(status.link_icon()),
                title: "Wi-Fi".into(),
                sub: sub.into(),
                on,
            }]
        } else {
            Vec::new()
        };
        let mut tiles = tiles;
        if let Some((on, sub)) = mio_ui_state::vpn::tile_sub(&self.vpn.profiles, &self.vpn.machine)
        {
            tiles.push(TileData {
                id: VPN_TILE,
                icon: icon("shield-check"),
                title: "VPN".into(),
                sub: sub.into(),
                on,
            });
        }
        if let Some((on, sub)) = self.bt_tile() {
            tiles.push(TileData {
                id: BT_TILE,
                icon: icon(if on {
                    "bluetooth-connected"
                } else {
                    "bluetooth"
                }),
                title: "Bluetooth".into(),
                sub: sub.into(),
                on,
            });
        }
        tiles.push(TileData {
            id: KEEP_AWAKE,
            icon: icon("coffee"),
            title: "Keep awake".into(),
            sub: if self.energy.keep_awake.is_some() {
                "On"
            } else if self.energy.keep_awake_asked {
                "Turning on..."
            } else {
                "Off"
            }
            .into(),
            on: self.energy.keep_awake.is_some() || self.energy.keep_awake_asked,
        });
        tiles.push(TileData {
            id: NIGHT_LIGHT,
            icon: icon("sun-moon"),
            title: "Night light".into(),
            sub: self.prefs.night.tile_sub(super::night::minute_now()).into(),
            on: self.prefs.night.on,
        });
        let now = Instant::now();
        let notes: Vec<ToastData> = self
            .overlays
            .notes()
            .iter()
            .map(|n| ToastData {
                id: n.id as i32,
                kind: n.toast.kind.name().into(),
                icon: icon(n.toast.icon),
                title: n.toast.title.clone().into(),
                body: if n.toast.body.is_empty() {
                    crate::overlays::note_age(now.duration_since(n.at).as_secs()).into()
                } else {
                    n.toast.body.clone().into()
                },
                action: n
                    .toast
                    .action
                    .as_ref()
                    .filter(|_| n.toast.key == Some(PAUSED_VIDEO))
                    .map_or_else(SharedString::new, |(label, _)| label.clone().into()),
                dismiss: Default::default(),
            })
            .collect();
        ui.set_notes(ModelRc::new(VecModel::from(notes)));
        g.set_clock(status.time_text().into());
        g.set_battery_icon(match self.energy.battery {
            Some(_) => icon(status.battery_icon()),
            None => Image::default(),
        });
        g.set_battery_text(status.battery_text().into());
        g.set_battery_left(self.energy.eta.text(self.energy.battery).into());
        g.set_date(
            calendar::date_label(calendar::day_of(
                mio_util::time::unix_now(),
                calendar::local_offset(),
            ))
            .into(),
        );
        g.set_tiles(ModelRc::new(VecModel::from(tiles)));
        let brightness = self.brightness_now();
        g.set_show_brightness(brightness.is_some());
        g.set_brightness(brightness.map_or(0.0, |p| f32::from(p) / 100.0));
        g.set_brightness_text(brightness.map_or(String::new(), |p| format!("{p}%")).into());
        g.set_volume(if self.prefs.muted {
            0.0
        } else {
            f32::from(self.prefs.volume) / 100.0
        });
        g.set_volume_text(
            if self.prefs.muted {
                "Muted".to_string()
            } else {
                format!("{}%", self.prefs.volume)
            }
            .into(),
        );
        g.set_volume_icon(icon(crate::status::volume_icon(
            self.prefs.muted,
            self.prefs.volume,
        )));
        let outputs: Vec<OutputData> = self
            .sound
            .visible()
            .into_iter()
            .map(|o| OutputData {
                icon: icon(super::sound::output_icon(o)),
                title: o.title.clone().into(),
                sub: o.sub.clone().into(),
                battery: super::bluetooth::address_of_output(&o.id)
                    .and_then(|a| self.bt_battery(&a))
                    .map_or(-1, i32::from),
                selected: o.selected,
            })
            .collect();
        g.set_outputs(ModelRc::new(VecModel::from(outputs)));
        g.set_bt_devices(self.bt_tile().is_some());
        g.set_player_options(self.watching());
        g.set_boost_on(self.live.tune.boost_on());
        g.set_boost_level(self.live.tune.boost_fraction());
        g.set_boost_text(self.live.tune.boost_text().into());
        g.set_evener_on(self.live.tune.evener);
        g.set_output_name(
            self.sound
                .current()
                .map_or_else(String::new, |o| o.title.clone())
                .into(),
        );
        g.set_show_stick(self.data.on_stick());
        g.set_stick_state(
            if self.data.saving() {
                "Saving"
            } else {
                "Not saving"
            }
            .into(),
        );
        g.set_focused(self.sheet_stop());
    }

    pub(super) fn input_sheet(&mut self, input: Input) -> bool {
        let open = self.sheet();
        if open == OverlayKind::None {
            return false;
        }
        if matches!(open, OverlayKind::AddTorrent | OverlayKind::TorrentFiles) {
            return self.input_torrent_sheet(open, input);
        }
        if open == OverlayKind::Repository {
            return self.input_extension_sheet(input);
        }
        if open == OverlayKind::NetworkShare {
            return self.input_share_form(input);
        }
        if open == OverlayKind::WifiEnterprise {
            return self.input_eap_form(input);
        }
        if open == OverlayKind::Partition {
            return self.input_partition_form(input);
        }
        if open == OverlayKind::Pppoe {
            return self.input_pppoe_form(input);
        }
        if open == OverlayKind::UnlockDrive {
            return self.input_unlock_form(input);
        }
        if open == OverlayKind::BtPasskey {
            return self.input_bt_entry(input);
        }
        if open == OverlayKind::AllowHosts {
            return self.input_hosts_ask(input);
        }
        if open == OverlayKind::Find {
            return self.input_find(input);
        }
        match input.key {
            Key::Escape | Key::Backspace => self.close_sheet(),
            Key::Up | Key::Down if open == OverlayKind::Quick => {
                self.quick_step(input.key);
            }
            Key::Up | Key::Down if open == OverlayKind::Sound => {
                self.modals.sheet_focus = super::stops::step(
                    self.modals.sheet_focus,
                    self.sound_stops().len(),
                    input.key == Key::Down,
                );
                self.sync_sheet();
            }
            Key::Left | Key::Right if open == OverlayKind::Quick && self.quick_step(input.key) => {}
            Key::Left | Key::Right => {
                let delta = if input.key == Key::Right {
                    SLIDER_STEP
                } else {
                    -SLIDER_STEP
                };
                let stop = self.sheet_stop();
                if stop == BRIGHTNESS {
                    self.step_brightness(delta);
                    self.sync_sheet();
                } else if stop == 0 && open == OverlayKind::Sound || stop == VOLUME {
                    self.step_volume_by(delta);
                } else if stop == 1 && open == OverlayKind::Sound {
                    self.live.tune.step_boost(delta.signum());
                    self.boost_changed();
                }
            }
            Key::Enter | Key::Space if open == OverlayKind::SignIn => self.sign_in_enter(),
            Key::Enter | Key::Space if open == OverlayKind::Quick => {
                self.activate_stop(self.sheet_stop())
            }
            Key::Menu if open == OverlayKind::Quick => self.open_tile_page(self.sheet_stop()),
            Key::Enter | Key::Space if open == OverlayKind::Sound => {
                let stop = self.sheet_stop();
                if stop == 1 {
                    self.live.tune.boost = if self.live.tune.boost_on() {
                        100
                    } else {
                        crate::tune::BOOST_ON
                    };
                    self.boost_changed();
                } else if stop == BT_DEVICES {
                    self.open_settings_at(Category::Sound, None);
                } else if stop == 2 {
                    self.live.tune.evener = !self.live.tune.evener;
                    self.boost_changed();
                } else if let Some(row) = super::stops::row_of(stop) {
                    self.pick_output_at(row);
                }
            }
            _ => {}
        }
        true
    }

    fn step_volume_by(&mut self, delta: i32) {
        let fraction = (i32::from(self.prefs.volume) + delta).clamp(0, 100) as f32 / 100.0;
        self.set_volume_fraction(fraction);
        self.sync_sheet();
        self.sync_status();
    }

    fn activate_stop(&mut self, stop: i32) {
        match stop {
            BT_TILE => self.bt_pick(crate::settings::BtPick::Radio),
            KEEP_AWAKE => self.toggle_keep_awake(),
            NIGHT_LIGHT => self.toggle_night_light(),
            VPN_TILE => self.vpn_toggle(),
            WIFI_TILE => self.open_tile_page(WIFI_TILE),
            VOLUME => self.open_status_sheet(OverlayKind::Sound),
            EJECT => {
                self.close_sheet();
                self.eject_stick();
            }
            SLEEP => self.power(Power::Suspend),
            RESTART => self.power(Power::Reboot),
            POWER_OFF => self.power(Power::Off),
            RESUME_NOTE => {
                if let Some(id) = self.paused_note() {
                    self.note_action(id as i32);
                }
            }
            CLEAR_NOTES => {
                self.overlays.forget_notes();
                self.modals.sheet_focus = self.quick_stops().len() - 1;
                self.sync_sheet();
            }
            _ => {}
        }
    }

    pub(super) fn open_settings_at(&mut self, category: Category, item: Option<Item>) {
        self.close_sheet();
        self.handle(Action::OpenSettings);
        self.settings.open_at(category, item);
        self.show_screen();
    }

    pub(super) fn focused_tile_has_page(&self) -> bool {
        self.sheet() == OverlayKind::Quick && self.tile_page(self.sheet_stop()).is_some()
    }

    fn tile_page(&self, tile: i32) -> Option<(Category, Item)> {
        Some(match tile {
            WIFI_TILE => (Category::Network, Item::WifiRadio),
            VPN_TILE => (
                Category::Network,
                Item::VpnProfile(self.vpn.profiles.active),
            ),
            BT_TILE => (Category::Sound, Item::BtRadio),
            KEEP_AWAKE => (Category::Appearance, Item::DimIdle),
            NIGHT_LIGHT => (Category::Appearance, Item::NightLight),
            _ => return None,
        })
    }

    fn open_tile_page(&mut self, tile: i32) {
        if let Some((category, item)) = self.tile_page(tile) {
            self.open_settings_at(category, Some(item));
        }
    }

    pub(super) fn power(&mut self, power: Power) {
        if self.partitions_busy() {
            return;
        }
        self.save_before_power();
        self.handle(Action::Power(power));
    }

    pub(super) fn save_before_power(&mut self) {
        self.close_sheet();
        if self.watching() {
            self.save_progress(false);
        }
        self.save_prefs();
    }

    pub(super) fn set_brightness_fraction(&mut self, fraction: f32) {
        let Some(light) = &self.energy.backlight else {
            return;
        };
        let percent = (fraction * 100.0).round().clamp(1.0, 100.0) as u8;
        match light.set_percent(percent) {
            Ok(()) => {
                self.prefs.brightness = Some(percent);
                self.save_prefs_soon();
            }
            Err(e) => self.notice = format!("Could not change the brightness: {e:#}"),
        }
        if self.screen == Screen::Settings {
            self.sync_settings();
        }
        self.sync_sheet();
    }

    pub(super) fn boost_changed(&mut self) {
        self.live.tune.apply_boost(&self.player);
        if (self.prefs.boost, self.prefs.evener) != (self.live.tune.boost, self.live.tune.evener) {
            self.prefs.boost = self.live.tune.boost;
            self.prefs.evener = self.live.tune.evener;
            self.save_prefs_soon();
        }
        self.sync_sheet();
        if self.view.menu.is_some() {
            self.sync_menu();
        }
    }

    fn clear_toasts(&mut self) {
        self.overlays.forget_notes();
        self.sync_sheet();
    }

    fn note_action(&mut self, id: i32) {
        if let Some(action) = self.overlays.note_action(id as u32) {
            self.close_sheet();
            self.handle(action);
        }
    }

    fn note_dismiss(&mut self, id: i32) {
        self.overlays.forget_note(id as u32);
        self.sync_sheet();
    }

    fn toggle_keep_awake(&mut self) {
        self.energy.keep_awake_request = self.energy.keep_awake_request.wrapping_add(1);
        let request = self.energy.keep_awake_request;
        if self.energy.keep_awake_asked {
            self.energy.keep_awake_asked = false;
        } else if self.energy.keep_awake.take().is_none() {
            self.energy.keep_awake_asked = true;
            std::thread::spawn(move || {
                let held = mio_system::inhibit(mio_system::Inhibit::KeepAwake);
                post(move |app| {
                    if app.energy.keep_awake_request != request {
                        return;
                    }
                    app.energy.keep_awake_asked = false;
                    match held {
                        Ok(held) => app.energy.keep_awake = Some(held),
                        Err(error) => {
                            eprintln!("mio: cannot keep the machine awake: {error:#}");
                            app.push_toast(
                                Toast::new(Kind::Warn, "coffee", "Couldn't keep the device awake")
                                    .key("keep-awake"),
                            );
                        }
                    }
                    app.sync_sheet();
                });
            });
        }
        self.user_active();
        self.sync_sheet();
    }

    pub(super) fn user_active(&mut self) {
        self.second.stay = false;
        self.hero_turns.reset();
        self.arm_hero_timer(false);
        if let Some(percent) = self.energy.dimmed_from.take()
            && let Some(backlight) = &self.energy.backlight
        {
            let _ = backlight.set_percent(percent);
        }
        if !self.prefs.dim_idle || self.energy.backlight.is_none() {
            self.energy.dim_timer.stop();
            return;
        }
        let now = Instant::now();
        if self.energy.dim_timer.running()
            && self
                .energy
                .last_active
                .is_some_and(|at| now.duration_since(at) < Duration::from_secs(1))
        {
            return;
        }
        self.energy.last_active = Some(now);
        self.arm_dim();
    }

    fn arm_dim(&self) {
        self.energy
            .dim_timer
            .start(slint::TimerMode::SingleShot, DIM_AFTER, || {
                with_app(App::idle_reached);
            });
    }

    fn idle_reached(&mut self) {
        if !self.prefs.dim_idle || self.energy.keep_awake.is_some() {
            return;
        }
        if self.live.playing.is_some() && !self.live.state.paused {
            self.arm_dim();
            return;
        }
        let Some(backlight) = &self.energy.backlight else {
            return;
        };
        let Some(percent) = backlight.percent() else {
            return;
        };
        let dimmed = (u16::from(percent) * DIMMED_SHARE / 100).max(5) as u8;
        if dimmed < percent && backlight.set_percent(dimmed).is_ok() {
            self.energy.dimmed_from = Some(percent);
        }
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Overlay>();
    g.on_close(|| {
        with_app(App::close_sheet);
    });
    g.on_tile_tapped(|id| {
        with_app(move |a| a.activate_stop(id));
    });
    g.on_tile_held(|id| {
        with_app(move |a| a.open_tile_page(id));
    });
    g.on_brightness_changed(|v| {
        with_app(move |a| a.set_brightness_fraction(v));
    });
    g.on_volume_changed(|v| {
        with_app(move |a| {
            a.set_volume_fraction(v);
            a.sync_sheet();
            a.sync_status();
        });
    });
    g.on_boost_toggled(|on| {
        with_app(move |a| {
            a.live.tune.boost = if on { crate::tune::BOOST_ON } else { 100 };
            a.boost_changed();
        });
    });
    g.on_boost_changed(|v| {
        with_app(move |a| {
            a.live.tune.set_boost_fraction(v);
            if !a.live.tune.boost_on() {
                a.live.tune.boost = 110;
            }
            a.boost_changed();
        });
    });
    g.on_evener_toggled(|on| {
        with_app(move |a| {
            a.live.tune.evener = on;
            a.boost_changed();
        });
    });
    g.on_output_picked(|i| {
        with_app(move |a| a.pick_output_at(i.max(0) as usize));
    });
    g.on_bt_devices_tapped(|| {
        with_app(move |a| a.open_settings_at(Category::Sound, None));
    });
    g.on_eject(|| {
        with_app(move |a| a.activate_stop(EJECT));
    });
    g.on_sleep_now(|| {
        with_app(move |a| a.activate_stop(SLEEP));
    });
    g.on_restart_now(|| {
        with_app(move |a| a.activate_stop(RESTART));
    });
    g.on_power_off(|| {
        with_app(move |a| a.activate_stop(POWER_OFF));
    });
    g.on_clear_all(|| {
        with_app(App::clear_toasts);
    });
    ui.on_note_action(|id| {
        with_app(move |a| a.note_action(id));
    });
    ui.on_note_dismiss(|id| {
        with_app(move |a| a.note_dismiss(id));
    });
}
