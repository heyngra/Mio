pub(super) mod entry;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use mio_system::bluetooth::{self, Bluetooth, Device, DeviceKind, Event, Snapshot};
use mio_system::keys::KeySource;
use slint::{Timer, TimerMode};

use super::picker::Pick;
use super::{App, post, with_app};
use crate::bluetooth::{PadsView, Pairing, pads_view, paired_pads};
use crate::buttons::{self, Button, ButtonAction, DeviceButtons};
use crate::overlays::{Kind as ToastKind, Modal, Toast};
use crate::screen::Action;
use crate::screen::Screen;
use crate::settings::{BtDevice, BtPick, BtRow, BtView, Category, DevicePick, Item};

const RADIO: &str = "bluetooth_radio";
const DELAY_STEP: i32 = 50;
const BLUETOOTH_TICK: Duration = Duration::from_secs(4);
const SCAN_TICKS: u8 = 3;

#[derive(Default)]
pub(super) struct BtState {
    bt: Option<Bluetooth>,
    snap: Snapshot,
    radio_on: bool,
    power_pending: bool,
    links: Pairing,
    pad_list: bool,
    scanning: bool,
    scan_tick: u8,
    timer: Timer,
    saved: HashMap<String, String>,
    buttons: HashMap<String, DeviceButtons>,
    firmware_missing: Option<String>,
    passkey_for: Option<String>,
    entry: entry::Entry,
    checked_adapters: HashSet<String>,
    awaiting_first_adapter: bool,
    restoring: bool,
}

const PASSKEY: &str = "bt-passkey";

pub fn spaced(code: &str) -> String {
    if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code.to_owned()
    }
}

fn icon(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Headphones => "headphones",
        DeviceKind::Headset => "headset",
        DeviceKind::Speaker => "speaker",
        DeviceKind::Other => "bluetooth",
    }
}

fn delays() -> impl Iterator<Item = i32> {
    (-6..=10).map(|i| i * DELAY_STEP)
}

pub(super) fn address_of_output(id: &str) -> Option<String> {
    let rest = id.strip_prefix("bluez_output.")?;
    let mac = rest.split('.').next()?;
    (mac.len() == 17).then(|| mac.replace('_', ":"))
}

fn link_key(info: &str) -> &str {
    let mut in_section = false;
    for line in info.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = matches!(
                line,
                "[LinkKey]" | "[LongTermKey]" | "[PeripheralLongTermKey]" | "[SlaveLongTermKey]"
            );
        } else if in_section && let Some(key) = line.strip_prefix("Key=") {
            return key;
        }
    }
    ""
}

impl App {
    pub(super) fn init_bluetooth(&mut self) {
        self.btstate.buttons = buttons::load(&*self.store);
        if !cfg!(target_os = "linux") || !bluetooth::adapter_present() {
            return;
        }
        self.btstate.radio_on = self
            .store
            .setting(RADIO)
            .ok()
            .flatten()
            .is_some_and(|v| v == "on");
        let saved = self.store.settings_with_prefix("bt.").unwrap_or_default();
        self.btstate.saved = saved
            .iter()
            .map(|(k, v)| (k.clone(), link_key(v).to_owned()))
            .collect();
        std::thread::spawn(move || {
            if bluetooth::restore_keys(saved) {
                bluetooth::wait_ready(
                    &mio_system::Cancel::new(),
                    std::time::Duration::from_millis(800),
                );
            }
            post(App::start_bluetooth);
        });
    }

    fn start_bluetooth(&mut self) {
        self.btstate.awaiting_first_adapter = true;
        self.btstate.bt = Bluetooth::start(Box::new(|e| post(move |app| app.bt_event(e))));
    }

    fn restore_bt_adapter(&mut self) {
        self.btstate.restoring = true;
        self.bt_discovery();
        let saved = self.store.settings_with_prefix("bt.").unwrap_or_default();
        std::thread::spawn(move || {
            let restarted = bluetooth::restore_keys(saved);
            if restarted {
                bluetooth::wait_ready(
                    &mio_system::Cancel::new(),
                    std::time::Duration::from_millis(800),
                );
            }
            post(move |app| app.bt_restored(restarted));
        });
    }

    fn bt_restored(&mut self, restarted: bool) {
        self.btstate.restoring = false;
        if restarted {
            self.btstate.bt = None;
            self.start_bluetooth();
            return;
        }
        self.bt_event(Event::Changed(self.btstate.snap.clone()));
    }

    fn bt_event(&mut self, event: Event) {
        match &event {
            Event::Changed(s) => {
                let devices: Vec<String> = s
                    .devices
                    .iter()
                    .filter(|d| d.audio)
                    .map(|d| {
                        format!(
                            "{} {}{}{}",
                            d.name,
                            d.address,
                            if d.paired { " paired" } else { "" },
                            if d.connected { " connected" } else { "" }
                        )
                    })
                    .collect();
                eprintln!(
                    "mio: bluetooth: powered={} discovering={} [{}]",
                    s.powered,
                    s.discovering,
                    devices.join(", ")
                );
            }
            other => eprintln!("mio: bluetooth: {other:?}"),
        }
        if let Event::Changed(snap) = &event {
            self.btstate.snap = snap.clone();
        }
        self.btstate.links.event(&event, &self.btstate.snap);
        match event {
            Event::Changed(snap) => {
                match snap.adapter.as_deref().filter(|a| !a.is_empty()) {
                    None => {
                        self.btstate.checked_adapters.clear();
                        self.btstate.awaiting_first_adapter = false;
                    }
                    Some(addr) => {
                        let key = addr.to_ascii_uppercase();
                        if self.btstate.awaiting_first_adapter {
                            self.btstate.awaiting_first_adapter = false;
                            self.btstate.checked_adapters.insert(key);
                        } else if !self.btstate.restoring
                            && !self.btstate.checked_adapters.contains(&key)
                        {
                            self.btstate.checked_adapters.insert(key);
                            self.restore_bt_adapter();
                            self.sync_bt_ui();
                            return;
                        }
                    }
                }
                if self.btstate.restoring {
                    self.sync_bt_ui();
                    return;
                }
                if snap.adapter.is_some()
                    && !self.btstate.power_pending
                    && snap.powered != self.btstate.radio_on
                    && let Some(bt) = &self.btstate.bt
                {
                    bt.power(self.btstate.radio_on, false);
                }
                if self.settings.device.is_some() && self.open_device().is_none() {
                    self.close_bt_device();
                }
                self.save_bt_keys(false);
                self.bt_discovery();
            }
            Event::Paired(_) => {
                self.close_passkey();
                self.close_bt_entry();
                self.save_bt_keys(true);
                self.bt_discovery();
            }
            Event::PairFailed(_) | Event::PasskeyDone => {
                self.close_passkey();
                self.close_bt_entry();
                self.bt_discovery();
            }
            Event::PowerSucceeded => self.btstate.power_pending = false,
            Event::PowerFailed { on, reason } => {
                self.btstate.power_pending = false;
                if on == self.btstate.radio_on && on != self.btstate.snap.powered {
                    self.btstate.radio_on = self.btstate.snap.powered;
                    self.persisted(
                        "the Bluetooth radio",
                        self.store.set_flag(RADIO, self.btstate.radio_on),
                    );
                    self.push_toast(
                        Toast::new(
                            ToastKind::Warn,
                            "bluetooth",
                            "Could not change Bluetooth power",
                        )
                        .body(reason),
                    );
                }
            }
            Event::PasskeyAsked(address) => self.passkey_asked(address),
            Event::ConnectSucceeded(_) | Event::ConnectFailed(_) => {
                self.bt_discovery();
            }
            Event::Passkey {
                address,
                code,
                typed,
            } => self.show_passkey(address, &code, typed),
        }
        self.sync_bt_ui();
    }

    fn show_passkey(&mut self, address: String, code: &str, typed: Option<u16>) {
        let name = self
            .btstate
            .snap
            .devices
            .iter()
            .find(|d| d.address.eq_ignore_ascii_case(&address))
            .map_or_else(|| address.clone(), |d| d.name.clone());
        let mut body = format!("Type {} on {name}, then Enter", spaced(code));
        if let Some(n) = typed.filter(|n| *n > 0) {
            body.push_str(&format!(
                "
{n} of {} typed",
                code.len()
            ));
        }
        self.overlays.replace_modal(
            Modal::new(
                ToastKind::Info,
                "keyboard",
                spaced(code),
                "Cancel",
                Some(Action::CancelBtPairing),
            )
            .body(body)
            .key(PASSKEY),
        );
        self.btstate.passkey_for = Some(address);
        self.sync_overlays();
    }

    fn close_passkey(&mut self) {
        self.btstate.passkey_for = None;
        if self.overlays.close_modal(PASSKEY) {
            self.sync_overlays();
        }
    }

    pub(super) fn cancel_bt_pairing(&mut self) {
        if let (Some(address), Some(bt)) = (self.btstate.passkey_for.take(), &self.btstate.bt) {
            bt.cancel_pairing(&address);
        }
        self.close_passkey();
    }

    pub(super) fn bt_resumed(&mut self) {
        self.btstate.scan_tick = 0;
        self.bt_discovery();
        self.bt_reconnect();
    }

    fn bt_reconnect(&mut self) {
        if !self.btstate.timer.running() || self.btstate.links.busy() {
            return;
        }
        let Some(bt) = &self.btstate.bt else { return };
        let mut devices: Vec<_> = self
            .btstate
            .snap
            .devices
            .iter()
            .filter(|d| d.paired && !d.connected && !d.address.is_empty())
            .collect();
        if !devices.is_empty() {
            devices.sort_by_key(|d| (!d.audio, self.sound.device_rank(&d.address)));
            bt.reconnect_all(devices.into_iter().map(|d| d.address.clone()).collect());
        }
    }

    fn save_bt_keys(&mut self, force: bool) {
        let Some(adapter) = self.btstate.snap.adapter.clone() else {
            return;
        };
        let paired: Vec<String> = self
            .btstate
            .snap
            .devices
            .iter()
            .filter(|d| d.paired)
            .filter(|d| {
                force
                    || !self
                        .btstate
                        .saved
                        .contains_key(&bluetooth::saved_key(&adapter, &d.address))
            })
            .map(|d| d.address.clone())
            .collect();
        if paired.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            let keys = bluetooth::read_keys(&adapter, paired);
            post(move |app| app.store_bt_keys(&adapter, keys));
        });
    }

    fn store_bt_keys(&mut self, adapter: &str, keys: Vec<(String, String)>) {
        for (address, info) in keys {
            let key = bluetooth::saved_key(adapter, &address);
            let link = link_key(&info);
            if link.is_empty() || self.btstate.saved.get(&key).map(String::as_str) == Some(link) {
                continue;
            }
            if self.store.set_setting(&key, &info).is_ok() {
                self.btstate.saved.insert(key, link.to_owned());
            }
        }
    }

    pub(super) fn bt_page_open(&self) -> bool {
        self.screen == Screen::Settings
            && self.settings.in_page
            && self.settings.category() == Category::Sound
            && self.settings.device.is_none()
    }

    fn pads_page_open(&self) -> bool {
        self.screen == Screen::Settings
            && self.settings.in_page
            && self.settings.category() == Category::Input
    }

    pub(super) fn bt_discovery(&mut self) {
        if !self.pads_page_open() {
            self.btstate.pad_list = false;
        }
        let active = self.btstate.radio_on
            && self.btstate.snap.powered
            && self.btstate.snap.adapter.is_some()
            && !self.btstate.restoring
            && self.btstate.bt.is_some();
        let starting = active && !self.btstate.timer.running();
        if starting {
            self.btstate.scan_tick = 0;
            self.btstate
                .timer
                .start(TimerMode::Repeated, BLUETOOTH_TICK, || {
                    with_app(App::bt_tick);
                });
        } else if !active {
            self.btstate.timer.stop();
        }
        let want = active
            && !self.btstate.links.busy()
            && (self.btstate.pad_list
                || self.bt_page_open()
                || self.btstate.scan_tick < SCAN_TICKS);
        if want != self.btstate.scanning
            && let Some(bt) = &self.btstate.bt
        {
            bt.discover(want);
            self.btstate.scanning = want;
        }
        if starting {
            self.bt_reconnect();
        }
    }

    fn bt_tick(&mut self) {
        self.btstate.scan_tick = (self.btstate.scan_tick + 1) % (SCAN_TICKS + 1);
        let was_scanning = self.btstate.scanning;
        self.bt_discovery();
        if was_scanning
            && self.btstate.scanning
            && !self.btstate.snap.discovering
            && let Some(bt) = &self.btstate.bt
        {
            bt.discover(true);
        }
        self.bt_reconnect();
    }

    pub(super) fn pads_view(&self) -> PadsView {
        let s = &self.btstate;
        pads_view(
            &s.snap,
            &s.links,
            s.bt.is_some() && s.snap.adapter.is_some(),
            s.pad_list,
        )
    }

    fn pad_address(&self, index: usize) -> Option<String> {
        paired_pads(&self.btstate.snap)
            .get(index)
            .map(|d| d.address.clone())
    }

    pub(super) fn bt_forget_pad(&mut self, index: usize) {
        if let Some(address) = self.pad_address(index) {
            self.bt_forget(&address);
        }
    }

    pub(super) fn bt_pad_picked(&mut self, index: usize, choice: usize) {
        let Some(address) = self.pad_address(index) else {
            return;
        };
        if choice == 1 {
            self.bt_forget(&address);
            return;
        }
        let Some(bt) = &self.btstate.bt else { return };
        let connected = self
            .btstate
            .snap
            .devices
            .iter()
            .any(|d| d.connected && d.address == address);
        if connected {
            bt.disconnect(&address);
        } else {
            bt.connect(&address);
            self.btstate.links.connect(&address);
            self.bt_discovery();
        }
        self.sync_bt_ui();
    }

    fn set_radio(&mut self, on: bool) {
        if self.btstate.power_pending {
            return;
        }
        let Some(bt) = &self.btstate.bt else { return };
        self.btstate.power_pending = true;
        bt.power(on, true);
        self.btstate.radio_on = on;
        self.bt_discovery();
        self.persisted("the Bluetooth radio", self.store.set_flag(RADIO, on));
    }

    pub(super) fn check_bt_firmware(&mut self) {
        if self.btstate.firmware_missing.is_some() {
            return;
        }
        self.btstate.firmware_missing = Some(String::new());
        std::thread::spawn(|| {
            if let Some(adapter) = bluetooth::firmware_missing() {
                post(move |app| {
                    app.btstate.firmware_missing = Some(adapter);
                    app.sync_bt_ui();
                });
            }
        });
    }

    pub(super) fn bt_view(&self) -> BtView {
        let s = &self.btstate;
        let audio = |d: &&Device| d.audio;
        let paired = s
            .snap
            .devices
            .iter()
            .filter(audio)
            .filter(|d| d.paired && !self.bt_has_output(d))
            .map(|d| {
                let busy = s.links.is_connecting(&d.address);
                BtRow {
                    icon: icon(d.kind),
                    name: d.name.clone(),
                    sub: if busy {
                        "Connecting".into()
                    } else if s.links.connect_failed(&d.address) {
                        "Couldn't connect".into()
                    } else if d.connected {
                        "Connected".into()
                    } else {
                        "Not connected".into()
                    },
                    value: String::new(),
                    busy,
                }
            })
            .collect();
        let found = self
            .bt_devices(false)
            .into_iter()
            .map(|d| {
                let busy = s.links.is_pairing(&d.address);
                BtRow {
                    icon: icon(d.kind),
                    name: d.name.clone(),
                    sub: if busy {
                        "Pairing".into()
                    } else if s.links.pair_failed(&d.address) {
                        "Pairing failed".into()
                    } else {
                        String::new()
                    },
                    value: String::new(),
                    busy,
                }
            })
            .collect();
        BtView {
            present: s.bt.is_some() && s.snap.adapter.is_some(),
            powered: s.snap.powered,
            searching: s.snap.discovering,
            busy: s.links.busy(),
            paired,
            found,
            firmware_missing: s.firmware_missing.clone().unwrap_or_default(),
            device: self.open_device().map(|d| BtDevice {
                name: d.name.clone(),
                connected: d.connected,
                busy: s.links.is_connecting(&d.address),
                battery: d.battery,
                buttons: self.device_buttons(&d.address),
                delay_ms: self.sound.device_delay(&d.address),
                latency_ms: self.sound.device_latency(&d.address),
                volume: self.bt_device_volume(&d.address),
            }),
        }
    }

    fn bt_devices(&self, paired: bool) -> Vec<&Device> {
        let s = &self.btstate;
        if !paired {
            return s.links.found(&s.snap, |d| d.audio);
        }
        s.snap
            .devices
            .iter()
            .filter(|d| d.audio && d.paired && !self.bt_has_output(d))
            .collect()
    }

    fn pair(&mut self, address: Option<String>) {
        let Some(address) = address else { return };
        if self.btstate.bt.is_some() && self.btstate.links.pair(&address) {
            self.bt_discovery();
            if let Some(bt) = &self.btstate.bt {
                bt.pair(&address);
            }
        }
    }

    fn bt_has_output(&self, d: &Device) -> bool {
        d.connected
            && self.sound.outputs().iter().any(|o| {
                address_of_output(&o.id).is_some_and(|a| a.eq_ignore_ascii_case(&d.address))
            })
    }

    pub(super) fn bt_pick(&mut self, pick: BtPick) {
        if self.btstate.bt.is_none() {
            return;
        }
        match pick {
            BtPick::Radio => self.set_radio(!self.btstate.snap.powered),
            BtPick::Refresh => {
                if self.btstate.timer.running()
                    && !self.btstate.links.busy()
                    && let Some(bt) = &self.btstate.bt
                {
                    if self.pads_page_open() {
                        self.btstate.pad_list = true;
                    }
                    self.btstate.scan_tick = 0;
                    self.btstate.scanning = true;
                    bt.refresh();
                }
            }
            BtPick::Paired(i) => {
                if let Some(address) = self.bt_devices(true).get(i).map(|d| d.address.clone()) {
                    self.open_bt_device(address);
                }
            }
            BtPick::Found(i) => {
                let address = self.bt_devices(false).get(i).map(|d| d.address.clone());
                self.pair(address);
            }
            BtPick::Scan => {
                if self.btstate.snap.powered {
                    self.btstate.pad_list = !self.btstate.pad_list;
                    if !self.btstate.pad_list {
                        self.btstate.scan_tick = SCAN_TICKS;
                    }
                } else {
                    self.set_radio(true);
                    self.btstate.pad_list = true;
                }
                self.bt_discovery();
            }
            BtPick::Pad(i) => {
                let Some(d) = paired_pads(&self.btstate.snap).get(i).copied() else {
                    return;
                };
                let first = if d.connected { "Disconnect" } else { "Connect" };
                let name = d.name.clone();
                self.open_picker(
                    Pick::BtPad(i),
                    &name,
                    vec![first.to_owned(), "Forget".to_owned()],
                    0,
                );
            }
            BtPick::PadFound(i) => {
                let s = &self.btstate;
                let address = s
                    .links
                    .found(&s.snap, Device::input)
                    .get(i)
                    .map(|d| d.address.clone());
                self.pair(address);
            }
        }
        self.sync_bt_ui();
    }

    pub(super) fn bt_forget_paired(&mut self, index: usize) {
        if let Some(address) = self.bt_devices(true).get(index).map(|d| d.address.clone()) {
            self.bt_forget(&address);
        }
    }

    pub(super) fn bt_forget(&mut self, address: &str) {
        let Some(bt) = &self.btstate.bt else { return };
        bt.forget(address);
        if let Some(adapter) = self.btstate.snap.adapter.clone() {
            let key = bluetooth::saved_key(&adapter, address);
            let _ = self.store.remove_setting(&key);
            self.btstate.saved.remove(&key);
        }
        let name = self
            .btstate
            .snap
            .devices
            .iter()
            .find(|d| d.address.eq_ignore_ascii_case(address))
            .map(|d| d.name.clone());
        if let Some(name) = name {
            self.push_toast(Toast::new(
                ToastKind::Info,
                "bluetooth",
                format!("Forgot {name}"),
            ));
        }
    }

    fn button_device(&self, source: &KeySource) -> Option<&Device> {
        self.btstate
            .snap
            .devices
            .iter()
            .filter(|d| d.audio)
            .find(|d| match &source.address {
                Some(address) => d.address.eq_ignore_ascii_case(address),
                None => source.bluetooth && d.name == source.name,
            })
    }

    pub(super) fn device_buttons(&self, address: &str) -> DeviceButtons {
        self.btstate
            .buttons
            .get(&address.to_ascii_uppercase())
            .copied()
            .unwrap_or_default()
    }

    pub(super) fn media_button(&mut self, button: Button, source: &KeySource) {
        let device = self
            .button_device(source)
            .map(|d| self.device_buttons(&d.address));
        let action = buttons::action_for(device.as_ref(), button);
        eprintln!(
            "mio: media button {button:?} from {:?} ({}): {action:?}",
            source.name,
            source.address.as_deref().unwrap_or("no address")
        );
        if self.watching() {
            self.button_action(action);
        }
    }

    fn open_device(&self) -> Option<&Device> {
        let address = self.settings.device.as_deref()?;
        self.btstate
            .snap
            .devices
            .iter()
            .find(|d| d.paired && d.address.eq_ignore_ascii_case(address))
    }

    fn open_bt_device(&mut self, address: String) {
        self.settings.open_device(Some(address));
        self.bt_discovery();
        self.sync_settings();
    }

    pub(super) fn close_bt_device(&mut self) {
        if self.settings.pad.is_some() {
            self.close_pad_page();
            return;
        }
        let Some(address) = self.settings.device.clone() else {
            return;
        };
        self.settings.open_device(None);
        let paired = self
            .bt_devices(true)
            .iter()
            .position(|d| d.address == address)
            .map(Item::BtPaired);
        let output = self
            .sound
            .visible()
            .iter()
            .position(|o| address_of_output(&o.id).is_some_and(|a| a == address))
            .map(Item::Output);
        if let Some(item) = paired.or(output) {
            self.settings.focus_item(item);
        }
        self.bt_discovery();
        self.sync_settings();
    }

    pub(super) fn open_output_device(&mut self, index: usize) -> bool {
        let address = self
            .sound
            .visible()
            .get(index)
            .filter(|o| o.selected)
            .and_then(|o| address_of_output(&o.id));
        let Some(address) = address else {
            return false;
        };
        self.open_bt_device(address);
        true
    }

    fn bt_device_volume(&self, address: &str) -> u8 {
        if self.sound.plays_on(address) {
            self.prefs.volume
        } else {
            self.sound
                .device_volume(address)
                .unwrap_or(self.prefs.volume)
        }
    }

    pub(super) fn set_bt_device_volume(&mut self, fraction: f32) {
        let Some(address) = self.settings.device.clone() else {
            return;
        };
        if self.sound.plays_on(&address) {
            self.set_volume_fraction(fraction);
            return;
        }
        let volume = (fraction * 100.0).round().clamp(0.0, 100.0) as u8;
        self.sound.set_device_volume(&address, volume);
        self.save_sound();
        self.sync_settings();
    }

    fn set_bt_device_delay(&mut self, address: &str, ms: i32) {
        let ms = ms.clamp(-10_000, 10_000);
        self.sound.set_device_delay(address, ms);
        if self.sound.plays_on(address) {
            self.live.tune.audio_delay = ms;
        }
        self.save_sound();
        self.sync_settings();
    }

    fn set_device_buttons(&mut self, address: &str, buttons: DeviceButtons) {
        self.btstate
            .buttons
            .insert(address.to_ascii_uppercase(), buttons);
        buttons::save(&*self.store, address, &buttons);
        self.sync_settings();
    }

    pub(super) fn bt_device_pick(&mut self, pick: DevicePick) {
        let Some(device) = self.open_device().cloned() else {
            return;
        };
        let address = device.address;
        let mut buttons = self.device_buttons(&address);
        match pick {
            DevicePick::Buttons => {
                buttons.enabled = !buttons.enabled;
                self.set_device_buttons(&address, buttons);
            }
            DevicePick::Button(i) if buttons.enabled => {
                let labels = ButtonAction::ALL.map(|a| a.title().to_owned()).to_vec();
                let current = ButtonAction::ALL
                    .iter()
                    .position(|a| *a == buttons.actions[i])
                    .unwrap_or(0);
                self.open_picker_at(
                    Pick::DeviceButton(i),
                    Button::ALL[i].title(),
                    labels,
                    current,
                );
            }
            DevicePick::Button(_) | DevicePick::Volume => {}
            DevicePick::Delay => {
                let delay = self.sound.device_delay(&address);
                let labels = delays().map(|ms| format!("{ms} ms")).collect();
                let current = delays().position(|ms| ms >= delay).unwrap_or(0);
                self.open_picker_at(Pick::DeviceDelay, "Audio delay", labels, current);
            }
            DevicePick::Connect => {
                let Some(bt) = &self.btstate.bt else { return };
                if device.connected {
                    bt.disconnect(&address);
                } else {
                    bt.connect(&address);
                    self.btstate.links.connect(&address);
                    self.bt_discovery();
                }
                self.sync_settings();
            }
            DevicePick::Forget => {
                self.bt_forget(&address);
                self.close_bt_device();
            }
        }
    }

    pub(super) fn bt_device_adjust(&mut self, pick: DevicePick, delta: i32) {
        let Some(address) = self.open_device().map(|d| d.address.clone()) else {
            return;
        };
        let mut buttons = self.device_buttons(&address);
        match pick {
            DevicePick::Buttons => {
                buttons.enabled = delta > 0;
                self.set_device_buttons(&address, buttons);
            }
            DevicePick::Button(i) if buttons.enabled => {
                let at = ButtonAction::ALL
                    .iter()
                    .position(|a| *a == buttons.actions[i])
                    .unwrap_or(0);
                let n = ButtonAction::ALL.len() as i32;
                buttons.actions[i] = ButtonAction::ALL[(at as i32 + delta).rem_euclid(n) as usize];
                self.set_device_buttons(&address, buttons);
            }
            DevicePick::Delay => {
                let ms = self.sound.device_delay(&address) + delta * DELAY_STEP;
                self.set_bt_device_delay(&address, ms);
            }
            DevicePick::Volume => {
                let step = delta * i32::from(self.prefs.volume_step);
                let volume = (i32::from(self.bt_device_volume(&address)) + step).clamp(0, 100);
                self.set_bt_device_volume(volume as f32 / 100.0);
            }
            DevicePick::Button(_) | DevicePick::Connect | DevicePick::Forget => {}
        }
    }

    pub(super) fn bt_device_button_chosen(&mut self, button: usize, index: usize) {
        let (Some(address), Some(action)) =
            (self.settings.device.clone(), ButtonAction::ALL.get(index))
        else {
            return;
        };
        let mut buttons = self.device_buttons(&address);
        buttons.actions[button] = *action;
        self.set_device_buttons(&address, buttons);
    }

    pub(super) fn bt_device_delay_chosen(&mut self, index: usize) {
        let (Some(address), Some(step)) = (self.settings.device.clone(), delays().nth(index))
        else {
            return;
        };
        self.set_bt_device_delay(&address, step);
    }

    pub(super) fn bt_snapshot(&self) -> &Snapshot {
        &self.btstate.snap
    }

    pub(super) fn bt_battery(&self, address: &str) -> Option<u8> {
        self.btstate
            .snap
            .devices
            .iter()
            .find(|d| d.address.eq_ignore_ascii_case(address))
            .and_then(|d| d.battery)
    }

    pub(super) fn bt_tile(&self) -> Option<(bool, String)> {
        let s = &self.btstate;
        s.snap.adapter.as_ref()?;
        let connected = s.snap.devices.iter().find(|d| d.connected && d.audio);
        Some((
            s.snap.powered,
            match (s.snap.powered, connected) {
                (false, _) => "Off".into(),
                (true, Some(d)) => d.name.clone(),
                (true, None) => "On".into(),
            },
        ))
    }

    fn sync_bt_ui(&mut self) {
        self.sync_sheet();
        if self.screen == Screen::Settings {
            self.sync_settings();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_keys_come_from_their_section() {
        let info = "[General]
Name=Buds
Key=nope

[LinkKey]
Key=ABCDEF
Type=4
";
        assert_eq!(link_key(info), "ABCDEF");
        let le = "[IdentityResolvingKey]\nKey=1111\n\n[LongTermKey]\nKey=2222\nAuthenticated=0\n";
        assert_eq!(link_key(le), "2222");
        assert_eq!(
            link_key(
                "[General]
Name=Buds
"
            ),
            ""
        );
    }

    #[test]
    fn output_ids_give_the_device_address() {
        assert_eq!(
            address_of_output("bluez_output.AA_BB_CC_DD_EE_FF.1").as_deref(),
            Some("AA:BB:CC:DD:EE:FF")
        );
        assert_eq!(address_of_output("alsa_output.pci|speaker"), None);
    }
}
