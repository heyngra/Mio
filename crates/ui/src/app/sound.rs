use std::collections::HashMap;
use std::time::{Duration, Instant};

use mio_store::Store;
use mio_system::audio::{self, Audio, Kind, Output, Reaction};

use super::{App, post};
use crate::overlays::{Kind as ToastKind, Toast};
use crate::screen::{Action, Screen};

const ORDER: &str = "sound_order";
const KNOWN: &str = "sound_known";
const VOLUMES: &str = "sound_volumes";
const PAUSE: &str = "pause_on_disconnect";
const SETTLE: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct Sound {
    audio: Option<Audio>,
    outputs: Option<Vec<Output>>,
    order: Vec<String>,
    known: Vec<String>,
    volumes: HashMap<String, u8>,
    pause_off: bool,
    since: Option<Instant>,
}

impl Sound {
    pub(super) fn has_sink(&self) -> bool {
        self.audio.is_some() && self.current().is_some()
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

    pub(super) fn pause_on_disconnect(&self) -> bool {
        !self.pause_off
    }

    fn load(&mut self, store: &dyn Store) {
        let get = |k: &str| store.setting(k).ok().flatten().unwrap_or_default();
        let lines = |v: String| -> Vec<String> {
            v.lines()
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect()
        };
        self.order = lines(get(ORDER));
        self.known = lines(get(KNOWN));
        self.volumes = get(VOLUMES)
            .lines()
            .filter_map(|l| {
                let (id, v) = l.rsplit_once('\t')?;
                Some((id.to_owned(), v.parse::<u8>().ok()?.min(100)))
            })
            .collect();
        self.pause_off = get(PAUSE) == "off";
    }

    fn save(&self, store: &dyn Store) -> bool {
        let mut volumes: Vec<String> = self
            .volumes
            .iter()
            .map(|(id, v)| format!("{id}\t{v}"))
            .collect();
        volumes.sort();
        let mut ok = true;
        ok &= store.set_setting(ORDER, &self.order.join("\n")).is_ok();
        ok &= store.set_setting(KNOWN, &self.known.join("\n")).is_ok();
        ok &= store.set_setting(VOLUMES, &volumes.join("\n")).is_ok();
        ok &= store
            .set_setting(PAUSE, if self.pause_off { "off" } else { "on" })
            .is_ok();
        ok
    }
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
                    "{}{}{}",
                    o.id,
                    if o.selected { " *" } else { "" },
                    if o.available { "" } else { " (unplugged)" }
                )
            })
            .collect();
        eprintln!("mio: audio outputs: {}", summary.join(", "));
        let first = self.sound.outputs.is_none();
        let started = *self.sound.since.get_or_insert_with(Instant::now);
        let settling = started.elapsed() < SETTLE;
        let before = if settling {
            None
        } else {
            self.sound.outputs.as_deref()
        };
        let reaction = audio::react(before, &list, &self.sound.order, &self.sound.known);
        let mut learned = false;
        for o in list.iter().filter(|o| o.available) {
            if !self.sound.known.contains(&o.id) {
                self.sound.known.push(o.id.clone());
                learned = true;
            }
        }
        self.sound.outputs = Some(list);
        if first {
            self.player.set_volume(100.0);
            self.player.set_mute(false);
        }
        match reaction {
            Reaction::Switch { id, announce } => {
                let title = self.output_title(&id);
                let back = self
                    .sound
                    .current()
                    .filter(|c| c.id != id && c.available)
                    .map(|c| c.id.clone());
                self.select_output(&id, announce);
                if announce {
                    let mut toast = Toast::new(
                        ToastKind::Ok,
                        self.icon_for(&id),
                        format!("Now playing on {title}"),
                    );
                    if let Some(back) = back {
                        toast = toast.action("Switch back", Action::SelectOutput(back));
                    }
                    self.push_toast(toast);
                }
            }
            Reaction::Lost { title, fallback } => {
                let paused = self.screen == Screen::Player
                    && !self.pstate.paused
                    && self.sound.pause_on_disconnect();
                if paused {
                    self.player.set_pause(true);
                }
                let mut body = Vec::new();
                if paused {
                    body.push("Paused".to_owned());
                }
                if let Some(id) = fallback {
                    body.push(self.output_title(&id));
                    self.select_output(&id, false);
                }
                self.push_toast(
                    Toast::new(
                        ToastKind::Warn,
                        "headphones",
                        format!("{title} disconnected"),
                    )
                    .body(body.join(" · ")),
                );
            }
            Reaction::Nothing => {
                if first {
                    self.restore_output_volume();
                } else if learned {
                    self.save_sound();
                }
            }
        }
        self.read_sink_volume();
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
        }
        if let Some(list) = self.sound.outputs.as_mut() {
            for o in list.iter_mut() {
                o.selected = o.id == id;
            }
        }
        self.restore_output_volume();
    }

    fn restore_output_volume(&mut self) {
        let Some(current) = self.sound.current().map(|o| o.id.clone()) else {
            return;
        };
        let saved = match self.sound.volumes.get(&current) {
            Some(v) => Some(*v),
            None if self.sound.volumes.is_empty() => Some(self.prefs.volume),
            None => None,
        };
        if let Some(v) = saved {
            self.sound.volumes.insert(current, v);
            self.prefs.volume = v;
            if let Some(audio) = &self.sound.audio {
                audio.set_volume(f32::from(v) / 100.0, self.prefs.muted);
            }
        }
        self.save_sound();
        self.sync_sound_ui();
    }

    fn read_sink_volume(&mut self) {
        if let Some(c) = self.sound.current() {
            let v = (c.volume * 100.0).round().clamp(0.0, 100.0) as u8;
            let (id, mute) = (c.id.clone(), c.mute);
            if v != self.prefs.volume || mute != self.prefs.muted {
                self.prefs.volume = v;
                self.prefs.muted = mute;
                self.sound.volumes.insert(id, v);
            }
        }
        self.sync_sound_ui();
    }

    pub(super) fn sink_volume_changed(&mut self) {
        let Some(id) = self.sound.current().map(|o| o.id.clone()) else {
            return;
        };
        self.sound.volumes.insert(id, self.prefs.volume);
        if let Some(audio) = &self.sound.audio {
            audio.set_volume(f32::from(self.prefs.volume) / 100.0, self.prefs.muted);
        }
        self.save_sound();
    }

    pub(super) fn choose_output(&mut self, id: &str) {
        let available = self
            .sound
            .outputs()
            .iter()
            .any(|o| o.id == id && o.available);
        if available {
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

    fn save_sound(&mut self) {
        if !self.sound.save(&*self.store) {
            self.save_failed = true;
        }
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
