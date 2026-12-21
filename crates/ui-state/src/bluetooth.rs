use std::collections::HashSet;

use mio_system::bluetooth::{Device, Event, Snapshot};
use mio_system::pad::PadInfo;

use crate::pad::family_name;
use crate::settings::BtRow;

#[derive(Debug, Default)]
pub struct Pairing {
    pairing: Option<String>,
    connecting: Option<String>,
    failed_pair: HashSet<String>,
    failed_connect: HashSet<String>,
    held: Vec<Device>,
}

impl Pairing {
    pub fn pair(&mut self, address: &str) -> bool {
        if self.pairing.is_some() {
            return false;
        }
        self.failed_pair.remove(address);
        self.pairing = Some(address.to_owned());
        true
    }

    pub fn connect(&mut self, address: &str) {
        self.failed_connect.remove(address);
        self.connecting = Some(address.to_owned());
    }

    pub fn event(&mut self, event: &Event, snap: &Snapshot) {
        match event {
            Event::Changed(_) => {
                for d in snap.devices.iter().filter(|d| d.connected) {
                    self.failed_connect.remove(&d.address);
                    if self.connecting.as_deref() == Some(d.address.as_str()) {
                        self.connecting = None;
                    }
                }
            }
            Event::Paired(address) => {
                self.pairing = None;
                self.failed_pair.remove(address);
                self.connecting = Some(address.clone());
            }
            Event::PairFailed(address) => {
                self.pairing = None;
                self.failed_pair.insert(address.clone());
            }
            Event::ConnectFailed(address) => {
                if self.connecting.as_deref() == Some(address.as_str()) {
                    self.connecting = None;
                }
                self.failed_connect.insert(address.clone());
            }
            Event::ConnectSucceeded(address) => {
                if self.connecting.as_deref() == Some(address.as_str()) {
                    self.connecting = None;
                }
                self.failed_connect.remove(address);
            }
            Event::Passkey { .. }
            | Event::PasskeyAsked(_)
            | Event::PasskeyDone
            | Event::PowerSucceeded
            | Event::PowerFailed { .. } => {}
        }
        self.hold(snap);
    }

    fn hold(&mut self, snap: &Snapshot) {
        let wanted = |a: &str| self.pairing.as_deref() == Some(a) || self.failed_pair.contains(a);
        let mut held: Vec<Device> = self
            .held
            .iter()
            .filter(|d| wanted(&d.address))
            .cloned()
            .collect();
        for d in snap.devices.iter().filter(|d| !d.paired) {
            if wanted(&d.address) {
                held.retain(|h| h.address != d.address);
                held.push(d.clone());
            }
        }
        self.held = held;
    }

    pub fn found<'a>(&'a self, snap: &'a Snapshot, role: fn(&Device) -> bool) -> Vec<&'a Device> {
        snap.devices
            .iter()
            .filter(|d| role(d) && !d.paired)
            .chain(self.held.iter().filter(|h| {
                role(h)
                    && !snap
                        .devices
                        .iter()
                        .any(|d| d.address.eq_ignore_ascii_case(&h.address))
            }))
            .collect()
    }

    pub fn is_pairing(&self, address: &str) -> bool {
        self.pairing.as_deref() == Some(address)
    }

    pub fn is_connecting(&self, address: &str) -> bool {
        self.connecting.as_deref() == Some(address)
    }

    pub fn busy(&self) -> bool {
        self.pairing.is_some() || self.connecting.is_some()
    }

    pub fn pair_failed(&self, address: &str) -> bool {
        self.failed_pair.contains(address)
    }

    pub fn connect_failed(&self, address: &str) -> bool {
        self.failed_connect.contains(address)
    }
}

pub fn paired_pads(snap: &Snapshot) -> Vec<&Device> {
    snap.devices
        .iter()
        .filter(|d| d.input() && d.paired)
        .collect()
}

fn input_icon(d: &Device) -> &'static str {
    if d.keyboard {
        "keyboard"
    } else if d.mouse {
        "mouse-pointer-click"
    } else {
        "gamepad-2"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PadScan {
    #[default]
    NoAdapter,
    Off,
    Ready,
    Searching,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PadsView {
    pub scan: PadScan,
    pub paired: Vec<BtRow>,
    pub found: Vec<BtRow>,
}

pub fn pads_view(snap: &Snapshot, pairing: &Pairing, present: bool, open: bool) -> PadsView {
    let scan = match (present, snap.powered, open) {
        (false, _, _) => PadScan::NoAdapter,
        (true, false, _) => PadScan::Off,
        (true, true, false) => PadScan::Ready,
        (true, true, true) => PadScan::Searching,
    };
    if !present {
        return PadsView::default();
    }
    let paired = paired_pads(snap)
        .into_iter()
        .map(|d| {
            let busy = !d.connected && pairing.is_connecting(&d.address);
            BtRow {
                icon: input_icon(d),
                name: d.name.clone(),
                sub: if d.connected {
                    "Connected".into()
                } else if busy {
                    "Connecting".into()
                } else if pairing.connect_failed(&d.address) {
                    "Couldn't connect".into()
                } else {
                    "Not connected".into()
                },
                value: d
                    .battery
                    .filter(|_| d.connected)
                    .map_or_else(String::new, |b| format!("{b}%")),
                busy,
            }
        })
        .collect();
    let found = if scan == PadScan::Searching {
        pairing
            .found(snap, Device::input)
            .into_iter()
            .map(|d| {
                let busy = pairing.is_pairing(&d.address);
                BtRow {
                    icon: input_icon(d),
                    name: d.name.clone(),
                    sub: if busy {
                        "Pairing".into()
                    } else if pairing.pair_failed(&d.address) {
                        "Pairing failed".into()
                    } else {
                        String::new()
                    },
                    value: String::new(),
                    busy,
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    PadsView {
        scan,
        paired,
        found,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamepadRow {
    pub name: String,
    pub family: &'static str,
    pub sub: String,
}

pub fn gamepad_rows(pads: &[PadInfo], snap: &Snapshot) -> Vec<GamepadRow> {
    pads.iter()
        .map(|p| {
            let device = p.address.as_deref().and_then(|a| {
                snap.devices
                    .iter()
                    .find(|d| d.address.eq_ignore_ascii_case(a))
            });
            GamepadRow {
                name: device.map_or_else(|| p.name.clone(), |d| d.name.clone()),
                family: family_name(p.family),
                sub: match (&p.address, device.and_then(|d| d.battery)) {
                    (None, _) => String::new(),
                    (Some(_), None) => "Bluetooth".into(),
                    (Some(_), Some(b)) => format!("Bluetooth, {b}%"),
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_system::bluetooth::DeviceKind;
    use mio_system::pad::Family;

    const PAD: &str = "AA:00:00:00:00:01";
    const BUDS: &str = "AA:00:00:00:00:02";

    fn device(address: &str, name: &str, pad: bool) -> Device {
        Device {
            address: address.into(),
            name: name.into(),
            kind: DeviceKind::Other,
            paired: false,
            connected: false,
            battery: None,
            audio: !pad,
            pad,
            keyboard: false,
            mouse: false,
        }
    }

    #[test]
    fn keyboards_and_mice_join_the_input_list() {
        let mut keys = device("AA:00:00:00:00:03", "K380", false);
        keys.audio = false;
        keys.keyboard = true;
        let mut mouse = device("AA:00:00:00:00:04", "MX", false);
        mouse.audio = false;
        mouse.mouse = true;
        let s = snap(vec![
            device(PAD, "Pad", true),
            keys,
            mouse,
            device(BUDS, "Buds", false),
        ]);
        let view = pads_view(&s, &Pairing::default(), true, true);
        let found: Vec<(&str, &str)> = view
            .found
            .iter()
            .map(|r| (r.name.as_str(), r.icon))
            .collect();
        assert_eq!(
            found,
            [
                ("Pad", "gamepad-2"),
                ("K380", "keyboard"),
                ("MX", "mouse-pointer-click")
            ]
        );
    }

    fn snap(devices: Vec<Device>) -> Snapshot {
        Snapshot {
            adapter: Some("00:11:22:33:44:55".into()),
            powered: true,
            discovering: true,
            devices,
        }
    }

    fn apply(pairing: &mut Pairing, current: &mut Snapshot, event: Event) {
        if let Event::Changed(s) = &event {
            *current = s.clone();
        }
        pairing.event(&event, current);
    }

    fn subs(rows: &[BtRow]) -> Vec<(&str, &str, bool)> {
        rows.iter()
            .map(|r| (r.name.as_str(), r.sub.as_str(), r.busy))
            .collect()
    }

    #[test]
    fn the_pad_list_shows_gamepads_and_the_sound_list_shows_audio() {
        let s = snap(vec![
            device(PAD, "Xbox Wireless Controller", true),
            device(BUDS, "Buds", false),
        ]);
        let pairing = Pairing::default();
        let view = pads_view(&s, &pairing, true, true);
        assert_eq!(subs(&view.found), [("Xbox Wireless Controller", "", false)]);
        let audio: Vec<&str> = pairing
            .found(&s, |d| d.audio)
            .iter()
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(audio, ["Buds"]);
    }

    #[test]
    fn found_pads_only_show_while_the_list_is_open() {
        let s = snap(vec![device(PAD, "Pad", true)]);
        let view = pads_view(&s, &Pairing::default(), true, false);
        assert_eq!(view.scan, PadScan::Ready);
        assert!(view.found.is_empty());
    }

    #[test]
    fn the_scan_row_reports_a_missing_adapter_and_the_radio_being_off() {
        let mut s = snap(vec![device(PAD, "Pad", true)]);
        assert_eq!(
            pads_view(&s, &Pairing::default(), false, true),
            PadsView::default()
        );
        s.powered = false;
        let view = pads_view(&s, &Pairing::default(), true, true);
        assert_eq!(view.scan, PadScan::Off);
        assert!(view.found.is_empty());
    }

    #[test]
    fn pairing_a_pad_goes_from_pairing_to_connected_with_its_battery() {
        let mut pairing = Pairing::default();
        let mut current = snap(vec![device(PAD, "DualSense", true)]);
        assert!(pairing.pair(PAD));
        assert!(!pairing.pair(BUDS));
        let view = pads_view(&current, &pairing, true, true);
        assert_eq!(subs(&view.found), [("DualSense", "Pairing", true)]);
        apply(&mut pairing, &mut current, Event::Paired(PAD.into()));
        let mut paired = device(PAD, "DualSense", true);
        paired.paired = true;
        apply(
            &mut pairing,
            &mut current,
            Event::Changed(snap(vec![paired.clone()])),
        );
        let view = pads_view(&current, &pairing, true, true);
        assert!(view.found.is_empty());
        assert_eq!(subs(&view.paired), [("DualSense", "Connecting", true)]);
        paired.connected = true;
        paired.battery = Some(80);
        apply(
            &mut pairing,
            &mut current,
            Event::Changed(snap(vec![paired])),
        );
        let view = pads_view(&current, &pairing, true, true);
        assert_eq!(subs(&view.paired), [("DualSense", "Connected", false)]);
        assert_eq!(view.paired[0].value, "80%");
    }

    #[test]
    fn a_connection_result_clears_the_spinner_without_another_snapshot() {
        let mut pairing = Pairing::default();
        let mut pad = device(PAD, "DualSense", true);
        pad.paired = true;
        pad.connected = true;
        let mut current = snap(vec![pad]);
        assert!(pairing.pair(PAD));
        apply(&mut pairing, &mut current, Event::Paired(PAD.into()));
        assert!(pairing.busy());
        apply(
            &mut pairing,
            &mut current,
            Event::ConnectSucceeded(PAD.into()),
        );
        assert!(!pairing.busy());
    }

    #[test]
    fn a_failed_pairing_stays_listed_after_the_pad_stops_advertising() {
        let mut pairing = Pairing::default();
        let mut current = snap(vec![device(PAD, "Pro Controller", true)]);
        pairing.pair(PAD);
        apply(&mut pairing, &mut current, Event::PairFailed(PAD.into()));
        apply(&mut pairing, &mut current, Event::Changed(snap(Vec::new())));
        let view = pads_view(&current, &pairing, true, true);
        assert_eq!(
            subs(&view.found),
            [("Pro Controller", "Pairing failed", false)]
        );
        assert!(pairing.pair(PAD));
        let view = pads_view(&current, &pairing, true, true);
        assert_eq!(subs(&view.found), [("Pro Controller", "Pairing", true)]);
    }

    #[test]
    fn a_paired_pad_that_does_not_answer_shows_it_could_not_connect() {
        let mut pairing = Pairing::default();
        let mut pad = device(PAD, "8BitDo Pro 2", true);
        pad.paired = true;
        let mut current = snap(vec![pad]);
        let view = pads_view(&current, &pairing, true, false);
        assert_eq!(
            subs(&view.paired),
            [("8BitDo Pro 2", "Not connected", false)]
        );
        pairing.connect(PAD);
        apply(&mut pairing, &mut current, Event::ConnectFailed(PAD.into()));
        let view = pads_view(&current, &pairing, true, false);
        assert_eq!(
            subs(&view.paired),
            [("8BitDo Pro 2", "Couldn't connect", false)]
        );
    }

    #[test]
    fn bluetooth_pads_take_their_name_and_battery_from_bluez() {
        let mut ds = device(PAD, "DualSense Wireless Controller", true);
        ds.battery = Some(40);
        let s = snap(vec![ds]);
        let pads = [
            PadInfo {
                id: 1,
                name: "Wireless Controller".into(),
                family: Family::PlayStation,
                address: Some(PAD.to_ascii_lowercase()),
            },
            PadInfo {
                id: 2,
                name: "Microsoft X-Box 360 pad".into(),
                family: Family::Xbox,
                address: None,
            },
        ];
        assert_eq!(
            gamepad_rows(&pads, &s),
            [
                GamepadRow {
                    name: "DualSense Wireless Controller".into(),
                    family: "PlayStation controller",
                    sub: "Bluetooth, 40%".into(),
                },
                GamepadRow {
                    name: "Microsoft X-Box 360 pad".into(),
                    family: "Xbox controller",
                    sub: String::new(),
                },
            ]
        );
    }
}
