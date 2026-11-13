use std::collections::{HashMap, HashSet};
use std::path::Path;

use mio_system::bluetooth::{self, Bluetooth, Device, DeviceKind, Event, KEYS_DIR, Snapshot};

use super::{App, post};
use crate::overlays::{Kind as ToastKind, Toast};
use crate::screen::Screen;
use crate::settings::{BtPick, BtRow, BtView, Category};

const RADIO: &str = "bluetooth_radio";

#[derive(Default)]
pub(super) struct BtState {
    bt: Option<Bluetooth>,
    snap: Snapshot,
    radio_on: bool,
    pairing: Option<String>,
    connecting: Option<String>,
    failed_pair: HashSet<String>,
    failed_connect: HashSet<String>,
    scanning: bool,
    saved: HashMap<String, String>,
    held: Vec<Device>,
    reconnected: bool,
}

fn icon(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Headphones => "headphones",
        DeviceKind::Headset => "headset",
        DeviceKind::Speaker => "speaker",
        DeviceKind::Other => "bluetooth",
    }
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
            in_section = line == "[LinkKey]";
        } else if in_section && let Some(key) = line.strip_prefix("Key=") {
            return key;
        }
    }
    ""
}

fn restore_keys(saved: Vec<(String, String)>) -> bool {
    let mut wrote = false;
    for (name, info) in saved {
        let Some((adapter, device)) = bluetooth::key_parts(&name) else {
            continue;
        };
        let dir = Path::new(KEYS_DIR).join(adapter).join(device);
        if dir.join("info").exists() {
            continue;
        }
        if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(dir.join("info"), info).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    dir.join("info"),
                    std::fs::Permissions::from_mode(0o600),
                );
            }
            wrote = true;
        }
    }
    wrote
}

impl App {
    pub(super) fn init_bluetooth(&mut self) {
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
            if restore_keys(saved) {
                let _ = std::process::Command::new("systemctl")
                    .args(["restart", "bluetooth.service"])
                    .status();
                bluetooth::wait_ready(
                    &mio_system::Cancel::new(),
                    std::time::Duration::from_millis(800),
                );
            }
            post(App::start_bluetooth);
        });
    }

    fn start_bluetooth(&mut self) {
        self.btstate.bt = Bluetooth::start(Box::new(|e| post(move |app| app.bt_event(e))));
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
        match event {
            Event::Changed(snap) => {
                if snap.adapter.is_some()
                    && snap.powered != self.btstate.radio_on
                    && let Some(bt) = &self.btstate.bt
                {
                    bt.power(self.btstate.radio_on);
                }
                for d in &snap.devices {
                    if d.connected {
                        self.btstate.failed_connect.remove(&d.address);
                        if self.btstate.connecting.as_deref() == Some(d.address.as_str()) {
                            self.btstate.connecting = None;
                        }
                    }
                }
                self.btstate.snap = snap;
                self.bt_reconnect();
                self.save_bt_keys();
                self.bt_discovery();
            }
            Event::Paired(address) => {
                self.btstate.pairing = None;
                self.btstate.failed_pair.remove(&address);
                self.btstate.connecting = Some(address);
                self.save_bt_keys();
            }
            Event::PairFailed(address) => {
                self.btstate.pairing = None;
                self.btstate.failed_pair.insert(address);
            }
            Event::ConnectFailed(address) => {
                if self.btstate.connecting.as_deref() == Some(address.as_str()) {
                    self.btstate.connecting = None;
                }
                self.btstate.failed_connect.insert(address);
            }
        }
        self.sync_bt_ui();
    }

    fn bt_reconnect(&mut self) {
        let s = &mut self.btstate;
        if !s.snap.powered {
            s.reconnected = false;
            return;
        }
        if s.reconnected {
            return;
        }
        s.reconnected = true;
        let Some(bt) = &s.bt else { return };
        for d in s
            .snap
            .devices
            .iter()
            .filter(|d| d.audio && d.paired && !d.connected)
        {
            bt.reconnect(&d.address);
        }
    }

    fn save_bt_keys(&mut self) {
        let Some(adapter) = self.btstate.snap.adapter.clone() else {
            return;
        };
        let paired: Vec<String> = self
            .btstate
            .snap
            .devices
            .iter()
            .filter(|d| d.paired)
            .map(|d| d.address.clone())
            .collect();
        for address in paired {
            let key = bluetooth::saved_key(&adapter, &address);
            let path = Path::new(KEYS_DIR)
                .join(&adapter)
                .join(&address)
                .join("info");
            let Ok(info) = std::fs::read_to_string(&path) else {
                continue;
            };
            let link = link_key(&info);
            if link.is_empty() || self.btstate.saved.get(&key).map(String::as_str) == Some(link) {
                continue;
            }
            if self.store.set_setting(&key, &info).is_ok() {
                self.btstate.saved.insert(key, link.to_owned());
            } else {
                self.save_failed = true;
            }
        }
    }

    pub(super) fn bt_page_open(&self) -> bool {
        self.screen == Screen::Settings
            && self.settings.in_page
            && self.settings.category() == Category::Sound
    }

    pub(super) fn bt_discovery(&mut self) {
        let want = self.bt_page_open() && self.btstate.snap.powered;
        if want != self.btstate.scanning
            && let Some(bt) = &self.btstate.bt
        {
            bt.discover(want);
            self.btstate.scanning = want;
        }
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
                let busy = d.connected || s.connecting.as_deref() == Some(d.address.as_str());
                BtRow {
                    icon: icon(d.kind),
                    name: d.name.clone(),
                    sub: if busy {
                        "Connecting".into()
                    } else if s.failed_connect.contains(&d.address) {
                        "Couldn't connect · device off or out of range".into()
                    } else {
                        "Not connected".into()
                    },
                    busy,
                }
            })
            .collect();
        let found = self
            .bt_devices(false)
            .into_iter()
            .map(|d| {
                let busy = s.pairing.as_deref() == Some(d.address.as_str());
                BtRow {
                    icon: icon(d.kind),
                    name: d.name.clone(),
                    sub: if busy {
                        "Pairing".into()
                    } else if s.failed_pair.contains(&d.address) {
                        "Pairing failed · put the device in pairing mode".into()
                    } else {
                        String::new()
                    },
                    busy,
                }
            })
            .collect();
        BtView {
            present: s.bt.is_some() && s.snap.adapter.is_some(),
            powered: s.snap.powered,
            searching: s.snap.discovering,
            paired,
            found,
        }
    }

    fn bt_devices(&self, paired: bool) -> Vec<&Device> {
        let s = &self.btstate;
        let mut list: Vec<&Device> = s
            .snap
            .devices
            .iter()
            .filter(|d| d.audio)
            .filter(|d| {
                if paired {
                    d.paired && !self.bt_has_output(d)
                } else {
                    !d.paired
                }
            })
            .collect();
        if !paired {
            list.extend(s.held.iter().filter(|h| {
                !s.snap
                    .devices
                    .iter()
                    .any(|d| d.address.eq_ignore_ascii_case(&h.address))
            }));
        }
        list
    }

    fn hold_found(&mut self) {
        let s = &mut self.btstate;
        let wanted = |a: &str| s.pairing.as_deref() == Some(a) || s.failed_pair.contains(a);
        let mut held: Vec<Device> = s
            .held
            .iter()
            .filter(|d| wanted(&d.address))
            .cloned()
            .collect();
        for d in s.snap.devices.iter().filter(|d| d.audio && !d.paired) {
            if wanted(&d.address) {
                held.retain(|h| h.address != d.address);
                held.push(d.clone());
            }
        }
        s.held = held;
    }

    fn bt_has_output(&self, d: &Device) -> bool {
        d.connected
            && self.sound.outputs().iter().any(|o| {
                address_of_output(&o.id).is_some_and(|a| a.eq_ignore_ascii_case(&d.address))
            })
    }

    pub(super) fn bt_pick(&mut self, pick: BtPick) {
        let Some(bt) = &self.btstate.bt else { return };
        match pick {
            BtPick::Radio => {
                let on = !self.btstate.snap.powered;
                bt.power(on);
                self.btstate.radio_on = on;
                if self
                    .store
                    .set_setting(RADIO, if on { "on" } else { "off" })
                    .is_err()
                {
                    self.save_failed = true;
                }
            }
            BtPick::Paired(i) => {
                if let Some(address) = self.bt_devices(true).get(i).map(|d| d.address.clone()) {
                    self.btstate.failed_connect.remove(&address);
                    self.btstate.connecting = Some(address.clone());
                    if let Some(bt) = &self.btstate.bt {
                        bt.connect(&address);
                    }
                }
            }
            BtPick::Found(i) => {
                if self.btstate.pairing.is_some() {
                    return;
                }
                if let Some(address) = self.bt_devices(false).get(i).map(|d| d.address.clone()) {
                    self.btstate.failed_pair.remove(&address);
                    self.btstate.pairing = Some(address.clone());
                    if let Some(bt) = &self.btstate.bt {
                        bt.pair(&address);
                    }
                }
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
        self.hold_found();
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
