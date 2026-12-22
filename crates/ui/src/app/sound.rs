use std::collections::HashMap;
use std::time::{Duration, Instant};

use mio_store::Store;
use mio_system::audio::{self, Audio, Keeper, Kind, Level, Output, Reaction, Step};

use super::bluetooth::address_of_output;
use super::{App, post};
use crate::overlays::{Kind as ToastKind, Toast};
use crate::screen::{Action, Screen};

const ORDER: &str = "sound_order";
const VOLUMES: &str = "sound_volumes";
const PAUSE: &str = "pause_on_disconnect";
const DELAYS: &str = "sound_delays";
const SETTLE: Duration = Duration::from_secs(3);
const CABLE_SETTLE: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Sound {
    audio: Option<Audio>,
    outputs: Option<Vec<Output>>,
    order: Vec<String>,
    volumes: HashMap<String, u8>,
    delays: HashMap<String, i32>,
    delay_for: Option<String>,
    volume_for: Option<String>,
    pause_off: bool,
    since: Option<Instant>,
    keeper: Keeper,
    sink_mode: bool,
    arriving: Option<(String, bool)>,
    announcing: Option<(String, Option<String>)>,
    arrival: slint::Timer,
}

impl Sound {
    pub(super) fn has_sink(&self) -> bool {
        self.audio.is_some() && !self.outputs().is_empty()
    }

    pub(super) fn outputs(&self) -> &[Output] {
        self.outputs.as_deref().unwrap_or_default()
    }

    pub(super) fn visible(&self) -> Vec<&Output> {
        self.outputs().iter().filter(|o| o.available).collect()
    }

    pub(super) fn current(&self) -> Option<&Output> {
        self.outputs().iter().find(|o| o.selected)
    }

    pub(super) fn delay_now(&self) -> i32 {
        self.current().map_or(0, |o| {
            self.delays
                .get(&o.id)
                .copied()
                .unwrap_or_else(|| address_of_output(&o.id).map_or(0, |a| self.device_delay(&a)))
        })
    }

    fn device_key(&self, address: &str) -> String {
        self.outputs()
            .iter()
            .map(|o| &o.id)
            .chain(self.delays.keys())
            .chain(self.volumes.keys())
            .find(|id| of_device(id, address))
            .cloned()
            .unwrap_or_else(|| format!("bluez_output.{}", address.replace(':', "_")))
    }

    pub(super) fn plays_on(&self, address: &str) -> bool {
        self.current().is_some_and(|o| of_device(&o.id, address))
    }

    pub(super) fn device_delay(&self, address: &str) -> i32 {
        self.delays
            .iter()
            .find(|(id, _)| of_device(id, address))
            .map_or(0, |(_, v)| *v)
    }

    pub(super) fn device_latency(&self, address: &str) -> Option<u32> {
        self.outputs()
            .iter()
            .find(|o| of_device(&o.id, address))
            .and_then(|o| o.latency_ms)
            .filter(|ms| *ms > 0)
    }

    pub(super) fn set_device_delay(&mut self, address: &str, ms: i32) {
        let key = self.device_key(address);
        self.delays.retain(|id, _| !of_device(id, address));
        self.delays.insert(key, ms);
    }

    pub(super) fn device_volume(&self, address: &str) -> Option<u8> {
        self.volumes
            .iter()
            .find(|(id, _)| of_device(id, address))
            .map(|(_, v)| *v)
    }

    pub(super) fn device_rank(&self, address: &str) -> usize {
        self.order
            .iter()
            .position(|id| of_device(id, address))
            .unwrap_or(usize::MAX)
    }

    pub(super) fn set_device_volume(&mut self, address: &str, volume: u8) {
        let key = self.device_key(address);
        self.volumes.retain(|id, _| !of_device(id, address));
        self.volumes.insert(key, volume);
    }

    pub(super) fn pause_on_disconnect(&self) -> bool {
        !self.pause_off
    }

    fn load(&mut self, store: &dyn Store) {
        let get = |k: &str| store.setting(k).ok().flatten().unwrap_or_default();
        self.order = get(ORDER)
            .lines()
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect();
        self.volumes = get(VOLUMES)
            .lines()
            .filter_map(|l| {
                let (id, v) = l.rsplit_once('\t')?;
                Some((id.to_owned(), v.parse::<u8>().ok()?.min(100)))
            })
            .collect();
        self.delays = get(DELAYS)
            .lines()
            .filter_map(|l| {
                let (id, v) = l.rsplit_once('\t')?;
                Some((id.to_owned(), v.parse::<i32>().ok()?.clamp(-10_000, 10_000)))
            })
            .collect();
        self.pause_off = !store.flag(PAUSE, true);
        for id in &mut self.order {
            *id = by_card(id);
        }
        self.volumes = std::mem::take(&mut self.volumes)
            .into_iter()
            .map(|(id, v)| (by_card(&id), v))
            .collect();
        self.delays = std::mem::take(&mut self.delays)
            .into_iter()
            .map(|(id, v)| (by_card(&id), v))
            .collect();
    }

    fn save(&self, store: &dyn Store) {
        let mut volumes: Vec<String> = self
            .volumes
            .iter()
            .map(|(id, v)| format!("{id}\t{v}"))
            .collect();
        volumes.sort();
        let mut delays: Vec<String> = self
            .delays
            .iter()
            .filter(|(_, v)| **v != 0)
            .map(|(id, v)| format!("{id}\t{v}"))
            .collect();
        delays.sort();
        let _ = store.set_setting(DELAYS, &delays.join("\n"));
        let _ = store.set_setting(ORDER, &self.order.join("\n"));
        let _ = store.set_setting(VOLUMES, &volumes.join("\n"));
        let _ = store.set_flag(PAUSE, !self.pause_off);
    }
}

fn by_card(id: &str) -> String {
    let card = id.split_once('|').and_then(|(node, route)| {
        let (card, _profile) = node.strip_prefix("alsa_output.")?.rsplit_once('.')?;
        Some(format!("alsa_card.{card}|{route}"))
    });
    card.unwrap_or_else(|| id.to_owned())
}

fn of_device(id: &str, address: &str) -> bool {
    address_of_output(id).is_some_and(|a| a.eq_ignore_ascii_case(address))
}

pub(super) fn output_icon(o: &Output) -> &'static str {
    match o.kind {
        Kind::Headphones => "headphones",
        Kind::Headset => "headset",
        Kind::Hdmi => "monitor-speaker",
        Kind::Speakers | Kind::Speaker | Kind::Other => "speaker",
    }
}

impl App {
    pub(super) fn init_sound(&mut self) {
        self.sound.load(&*self.store);
        self.sound.audio =
            Audio::start(Box::new(|list| post(move |app| app.outputs_changed(list))));
    }

    fn outputs_changed(&mut self, list: Vec<Output>) {
        let summary: Vec<String> = list
            .iter()
            .map(|o| {
                format!(
                    "{}{}{}{}",
                    o.id,
                    o.latency_ms
                        .map_or_else(String::new, |ms| format!(" {ms}ms")),
                    if o.selected { " *" } else { "" },
                    if o.available { "" } else { " (unplugged)" }
                )
            })
            .collect();
        eprintln!("mio: audio outputs: {}", summary.join(", "));
        let was_sink_mode = self.sound.sink_mode;
        let started = *self.sound.since.get_or_insert_with(Instant::now);
        let settling = started.elapsed() < SETTLE;
        let before = if settling {
            None
        } else {
            self.sound.outputs.as_deref()
        };
        let reaction = audio::react(before, &list, &self.sound.order);
        self.sound.outputs = Some(list);
        self.sound.sink_mode = self.sound.has_sink();
        if self.sound.sink_mode != was_sink_mode {
            self.apply_player_volume();
        }
        match reaction {
            Reaction::Switch { id, announce } => {
                if self.sound.outputs().iter().any(|o| o.id == id && o.standby) {
                    self.switch_when_settled(id, announce);
                } else {
                    self.take_over(&id, announce);
                }
            }
            Reaction::Lost { title, fallback } => {
                self.cancel_switches();
                let paused = self.screen == Screen::Player
                    && !self.live.state.paused
                    && self.sound.pause_on_disconnect();
                if paused {
                    self.player.set_pause(true);
                }
                let mut body = String::new();
                if let Some(id) = fallback {
                    body = format!("Changed to {}", self.output_title(&id));
                    self.select_output(&id, false);
                }
                self.push_toast(
                    Toast::new(
                        ToastKind::Warn,
                        "headphones",
                        format!("{title} disconnected"),
                    )
                    .body(body),
                );
            }
            Reaction::Nothing => {}
        }
        self.announce_switched();
        if self.sound.current().is_none() {
            self.sound.volume_for = None;
            self.sound.keeper.forget();
        }
        if self.sound.current().map(|o| &o.id) != self.sound.volume_for.as_ref() {
            self.restore_output_volume();
        }
        self.read_sink_volume();
        self.follow_output_delay();
        if self.screen == Screen::Player && self.view.menu.is_some() {
            self.sync_menu();
        }
    }

    fn take_over(&mut self, id: &str, announce: bool) {
        self.cancel_switches();
        let back = self
            .sound
            .current()
            .filter(|c| c.id != id && c.available)
            .map(|c| c.id.clone());
        let waiting = self.sound.outputs().iter().any(|o| o.id == id && o.standby);
        self.select_output(id, announce);
        if announce {
            self.sound.announcing = Some((id.to_owned(), back));
            if !waiting {
                self.announce_switched();
            }
        }
    }

    fn announce_switched(&mut self) {
        let Some((id, _)) = &self.sound.announcing else {
            return;
        };
        if !self.sound.current().is_some_and(|c| c.id == *id) {
            return;
        }
        let Some((id, back)) = self.sound.announcing.take() else {
            return;
        };
        let mut toast = Toast::new(
            ToastKind::Ok,
            self.icon_for(&id),
            format!("Now playing on {}", self.output_title(&id)),
        );
        if let Some(back) = back {
            toast = toast.action("Switch back", Action::SelectOutput(back));
        }
        self.push_toast(toast);
    }

    fn cancel_switches(&mut self) {
        self.sound.arriving = None;
        self.sound.announcing = None;
        self.sound.arrival.stop();
    }

    fn switch_when_settled(&mut self, id: String, announce: bool) {
        self.sound.arriving = Some((id, announce));
        self.sound
            .arrival
            .start(slint::TimerMode::SingleShot, CABLE_SETTLE, || {
                super::with_app(App::switch_arrived);
            });
    }

    fn switch_arrived(&mut self) {
        let Some((id, announce)) = self.sound.arriving.take() else {
            return;
        };
        if self
            .sound
            .outputs()
            .iter()
            .any(|o| o.id == id && o.available && !o.selected)
        {
            self.take_over(&id, announce);
        }
    }

    fn follow_output_delay(&mut self) {
        let current = self.sound.current().map(|o| o.id.clone());
        if current == self.sound.delay_for {
            return;
        }
        self.sound.delay_for = current;
        self.live.tune.audio_delay = self.sound.delay_now();
        if self.screen == Screen::Player {
            self.player.set_property(
                "audio-delay",
                (self.live.tune.audio_delay as f64 / 1000.0).to_string(),
            );
            if self.view.menu.is_some() {
                self.sync_menu();
            }
        }
    }

    pub(super) fn output_delay_changed(&mut self) {
        if let Some(id) = self.sound.current().map(|o| o.id.clone()) {
            self.sound.delays.insert(id, self.live.tune.audio_delay);
            self.save_sound();
        }
    }

    pub(super) fn output_delay_label(&self) -> String {
        let Some(o) = self.sound.current() else {
            return String::new();
        };
        o.title.clone()
    }

    fn output_title(&self, id: &str) -> String {
        self.sound
            .outputs()
            .iter()
            .find(|o| o.id == id)
            .map_or_else(String::new, |o| o.title.clone())
    }

    fn icon_for(&self, id: &str) -> &'static str {
        self.sound
            .outputs()
            .iter()
            .find(|o| o.id == id)
            .map_or("volume-2", output_icon)
    }

    fn select_output(&mut self, id: &str, promote: bool) {
        let Some(audio) = &self.sound.audio else {
            return;
        };
        audio.select(id);
        if promote {
            audio::promote(&mut self.sound.order, id);
            self.save_sound();
        }
        if self.sound.outputs().iter().any(|o| o.id == id && o.standby) {
            return;
        }
        if let Some(list) = self.sound.outputs.as_mut() {
            for o in list.iter_mut() {
                o.selected = o.id == id;
            }
        }
        self.restore_output_volume();
        self.follow_output_delay();
    }

    fn restore_output_volume(&mut self) {
        let Some((current, now)) = self.sound.current().map(|o| (o.id.clone(), Level::of(o)))
        else {
            return;
        };
        self.sound.volume_for = Some(current.clone());
        let node = current.split('|').next().unwrap_or_default();
        let saved = match self
            .sound
            .volumes
            .get(&current)
            .or_else(|| self.sound.volumes.get(node))
            .copied()
            .or_else(|| address_of_output(&current).and_then(|a| self.sound.device_volume(&a)))
        {
            Some(v) => Some(v),
            None if self.sound.volumes.is_empty() => Some(self.prefs.volume),
            None => None,
        };
        let v = saved.unwrap_or(now.volume);
        self.sound.volumes.insert(current.clone(), v);
        self.prefs.volume = v;
        self.send_sink_volume(Some(current));
        self.save_sound();
        self.sync_sound_ui();
    }

    fn send_sink_volume(&mut self, id: Option<String>) {
        let level = Level {
            volume: self.prefs.volume,
            mute: self.prefs.muted,
        };
        if let Some(id) = &id {
            self.sound.keeper.want(id, level);
        }
        if let Some(audio) = &self.sound.audio {
            audio.set_volume(id.as_deref(), f32::from(level.volume) / 100.0, level.mute);
        }
    }

    fn read_sink_volume(&mut self) {
        let Some(c) = self.sound.current() else {
            self.sync_sound_ui();
            return;
        };
        let (id, seen) = (c.id.clone(), Level::of(c));
        match self.sound.keeper.observe(&id, seen, c.bluetooth) {
            Step::Keep => {}
            Step::Send(want) => {
                eprintln!(
                    "mio: audio: {id} is at {}%{}, applying {}%{}",
                    seen.volume,
                    if seen.mute { " muted" } else { "" },
                    want.volume,
                    if want.mute { " muted" } else { "" }
                );
                if let Some(audio) = &self.sound.audio {
                    audio.set_volume(Some(&id), f32::from(want.volume) / 100.0, want.mute);
                }
            }
            Step::Adopt(level) => {
                self.prefs.volume = level.volume;
                self.prefs.muted = level.mute;
                self.sound.volumes.insert(id, level.volume);
                self.save_sound();
            }
        }
        self.sync_sound_ui();
    }

    pub(super) fn sink_volume_changed(&mut self) {
        let id = self.sound.current().map(|o| o.id.clone());
        if let Some(id) = &id {
            self.sound.volumes.insert(id.clone(), self.prefs.volume);
        }
        self.send_sink_volume(id);
    }

    pub(super) fn choose_output(&mut self, id: &str) {
        let available = self
            .sound
            .outputs()
            .iter()
            .any(|o| o.id == id && o.available);
        if available {
            self.cancel_switches();
            self.select_output(id, true);
        }
    }

    pub(super) fn pick_output_at(&mut self, index: usize) {
        if let Some(id) = self.sound.visible().get(index).map(|o| o.id.clone()) {
            self.choose_output(&id);
        }
    }

    pub(super) fn toggle_pause_on_disconnect(&mut self) {
        self.sound.pause_off = !self.sound.pause_off;
        self.save_sound();
        if self.screen == Screen::Settings {
            self.sync_settings();
        }
    }

    pub(super) fn save_sound(&mut self) {
        self.sound.save(&*self.store);
    }

    fn sync_sound_ui(&mut self) {
        self.sync_status();
        self.sync_sheet();
        match self.screen {
            Screen::Settings => self.sync_settings(),
            Screen::Player => self.poke_overlay(false),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_store::MemoryStore;

    #[test]
    fn a_device_keeps_one_delay_and_volume_until_its_output_appears() {
        let mut sound = Sound::default();
        sound.set_device_delay("AA:BB:CC:DD:EE:FF", 180);
        sound.set_device_volume("AA:BB:CC:DD:EE:FF", 40);
        assert_eq!(sound.device_delay("aa:bb:cc:dd:ee:ff"), 180);
        sound
            .delays
            .insert("bluez_output.AA_BB_CC_DD_EE_FF.1".into(), 300);
        sound.set_device_delay("AA:BB:CC:DD:EE:FF", 100);
        assert_eq!(sound.delays.len(), 1);
        assert_eq!(sound.device_delay("AA:BB:CC:DD:EE:FF"), 100);
        assert_eq!(sound.device_volume("AA:BB:CC:DD:EE:FF"), Some(40));
        assert_eq!(sound.device_volume("11:22:33:44:55:66"), None);
    }

    #[test]
    fn a_device_reports_the_latency_of_its_output() {
        let output = |id: &str, latency_ms| Output {
            id: id.into(),
            title: String::new(),
            sub: String::new(),
            kind: Kind::Headphones,
            bluetooth: true,
            codec: None,
            available: true,
            standby: false,
            selected: false,
            volume: 1.0,
            mute: false,
            latency_ms,
        };
        let sound = Sound {
            outputs: Some(vec![
                output("bluez_output.AA_BB_CC_DD_EE_FF.1", Some(180)),
                output("bluez_output.11_22_33_44_55_66.1", Some(0)),
            ]),
            ..Sound::default()
        };
        assert_eq!(sound.device_latency("aa:bb:cc:dd:ee:ff"), Some(180));
        assert_eq!(sound.device_latency("11:22:33:44:55:66"), None);
        assert_eq!(sound.device_latency("01:02:03:04:05:06"), None);
    }

    #[test]
    fn outputs_saved_by_sink_are_read_by_card() {
        assert_eq!(
            by_card("alsa_output.pci-0000_00_1f.3.analog-stereo|analog-output-speaker"),
            "alsa_card.pci-0000_00_1f.3|analog-output-speaker"
        );
        assert_eq!(by_card("bluez_output.AA_BB.1"), "bluez_output.AA_BB.1");
        assert_eq!(
            by_card("alsa_card.pci|hdmi-output-0"),
            "alsa_card.pci|hdmi-output-0"
        );
    }

    #[test]
    fn delays_are_kept_per_output() {
        let store = MemoryStore::new();
        let mut sound = Sound::default();
        sound.delays.insert("bluez_output.AA".into(), 300);
        sound.delays.insert("alsa_output.pci".into(), 0);
        sound.save(&store);
        let mut back = Sound::default();
        back.load(&store);
        assert_eq!(back.delays.get("bluez_output.AA"), Some(&300));
        assert_eq!(back.delays.get("alsa_output.pci"), None);
    }
}
