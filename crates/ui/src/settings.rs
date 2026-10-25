use std::path::PathBuf;

use animeos_store::Store;
use animeos_system::Power;

use crate::nav::ListNav;
use crate::rows::Row;
use crate::screen::Action;

pub const SYNC_AUDIO: &str = "audio";
pub const SYNC_DISPLAY: &str = "display-resample";

#[derive(Debug, Clone, PartialEq)]
pub struct Prefs {
    pub video_sync: String,
    pub subtitles: bool,
    pub volume: u8,
    pub muted: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self { video_sync: SYNC_AUDIO.into(), subtitles: true, volume: 100, muted: false }
    }
}

impl Prefs {
    pub fn load(store: &dyn Store) -> Self {
        let get = |name: &str| store.setting(name).ok().flatten();
        let defaults = Self::default();
        Self {
            video_sync: get("video_sync")
                .filter(|v| v == SYNC_AUDIO || v == SYNC_DISPLAY)
                .unwrap_or(defaults.video_sync),
            subtitles: get("subtitles").map_or(defaults.subtitles, |v| v != "off"),
            volume: get("volume").and_then(|v| v.parse::<u8>().ok()).map_or(defaults.volume, |v| v.min(100)),
            muted: get("muted").is_some_and(|v| v == "on"),
        }
    }

    pub fn save(&self, store: &dyn Store) -> bool {
        let pairs = [
            ("video_sync", self.video_sync.clone()),
            ("subtitles", if self.subtitles { "on" } else { "off" }.to_owned()),
            ("volume", self.volume.to_string()),
            ("muted", if self.muted { "on" } else { "off" }.to_owned()),
        ];
        pairs.iter().all(|(name, value)| store.set_setting(name, value).is_ok())
    }

    pub fn toggle_sync(&mut self) {
        self.video_sync = if self.video_sync == SYNC_AUDIO { SYNC_DISPLAY } else { SYNC_AUDIO }.into();
    }

    pub fn step_volume(&mut self, delta: i32) {
        self.volume = (self.volume as i32 + delta).clamp(0, 100) as u8;
        if delta > 0 {
            self.muted = false;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    VideoSync,
    Subtitles,
    Volume,
    Folders,
    Suspend,
    Reboot,
    PowerOff,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    PrefsChanged,
    Action(Action),
}

pub struct SettingsState {
    pub nav: ListNav,
    pub items: Vec<Item>,
}

impl SettingsState {
    pub fn new() -> Self {
        let items = vec![
            Item::VideoSync,
            Item::Subtitles,
            Item::Volume,
            Item::Folders,
            Item::Suspend,
            Item::Reboot,
            Item::PowerOff,
        ];
        Self { nav: ListNav::new(items.len()), items }
    }

    pub fn rows(&self, prefs: &Prefs, folders: usize, persistent: bool) -> Vec<Row> {
        self.items
            .iter()
            .enumerate()
            .map(|(i, item)| match item {
                Item::VideoSync => {
                    let value = if prefs.video_sync == SYNC_AUDIO { "Follow the audio" } else { "Match the display" };
                    Row::new(i, "Video smoothness")
                        .subtitle("Match the display is smoother, but uses more power")
                        .trailing(value)
                }
                Item::Subtitles => {
                    Row::new(i, "Show subtitles by default").trailing(if prefs.subtitles { "On" } else { "Off" })
                }
                Item::Volume => {
                    let value = if prefs.muted { "Muted".to_string() } else { format!("{} %", prefs.volume) };
                    Row::new(i, "Volume").subtitle("Left and right change it, Enter mutes").trailing(value)
                }
                Item::Folders => {
                    let note = if persistent { "" } else { "Changes can't be saved" };
                    Row::new(i, "Library folders").subtitle(note).trailing(format!("{folders}"))
                }
                Item::Suspend => Row::new(i, "Sleep"),
                Item::Reboot => Row::new(i, "Restart"),
                Item::PowerOff => Row::new(i, "Power off"),
            })
            .collect()
    }

    pub fn activate(&self, index: usize, prefs: &mut Prefs) -> Option<Outcome> {
        match self.items.get(index)? {
            Item::VideoSync => {
                prefs.toggle_sync();
                Some(Outcome::PrefsChanged)
            }
            Item::Subtitles => {
                prefs.subtitles = !prefs.subtitles;
                Some(Outcome::PrefsChanged)
            }
            Item::Volume => {
                prefs.muted = !prefs.muted;
                Some(Outcome::PrefsChanged)
            }
            Item::Folders => Some(Outcome::Action(Action::OpenFolders)),
            Item::Suspend => Some(Outcome::Action(Action::Power(Power::Suspend))),
            Item::Reboot => Some(Outcome::Action(Action::Power(Power::Reboot))),
            Item::PowerOff => Some(Outcome::Action(Action::Power(Power::Off))),
        }
    }

    pub fn adjust(&self, index: usize, delta: i32, prefs: &mut Prefs) -> bool {
        match self.items.get(index) {
            Some(Item::Volume) => {
                prefs.step_volume(delta * 5);
                true
            }
            Some(Item::VideoSync) => {
                prefs.toggle_sync();
                true
            }
            Some(Item::Subtitles) => {
                prefs.subtitles = delta > 0;
                true
            }
            _ => false,
        }
    }
}

pub struct FoldersState {
    pub nav: ListNav,
    pub folders: Vec<PathBuf>,
}

impl FoldersState {
    pub fn new(folders: Vec<PathBuf>) -> Self {
        Self { nav: ListNav::new(folders.len()), folders }
    }

    pub fn rows(&self) -> Vec<Row> {
        self.folders.iter().enumerate().map(|(i, f)| Row::new(i, f.display().to_string()).trailing("Remove")).collect()
    }

    pub fn activate(&self, index: usize) -> Option<Action> {
        self.folders.get(index).cloned().map(Action::RemoveFolder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use animeos_store::MemoryStore;

    #[test]
    fn prefs_round_trip_through_the_store() {
        let store = MemoryStore::new();
        assert_eq!(Prefs::load(&store), Prefs::default());
        let prefs = Prefs { video_sync: SYNC_DISPLAY.into(), subtitles: false, volume: 35, muted: true };
        assert!(prefs.save(&store));
        assert_eq!(Prefs::load(&store), prefs);
    }

    #[test]
    fn garbage_settings_fall_back_to_defaults() {
        let store = MemoryStore::new();
        store.set_setting("video_sync", "fast").unwrap();
        store.set_setting("volume", "loud").unwrap();
        assert_eq!(Prefs::load(&store), Prefs::default());
        store.set_setting("volume", "250").unwrap();
        assert_eq!(Prefs::load(&store).volume, 100);
    }

    #[test]
    fn rows_activate_in_place_or_as_actions() {
        let state = SettingsState::new();
        let mut prefs = Prefs::default();
        assert_eq!(state.activate(0, &mut prefs), Some(Outcome::PrefsChanged));
        assert_eq!(prefs.video_sync, SYNC_DISPLAY);
        assert_eq!(state.activate(1, &mut prefs), Some(Outcome::PrefsChanged));
        assert!(!prefs.subtitles);
        assert_eq!(state.activate(3, &mut prefs), Some(Outcome::Action(Action::OpenFolders)));
        assert_eq!(state.activate(6, &mut prefs), Some(Outcome::Action(Action::Power(Power::Off))));
        assert_eq!(state.activate(99, &mut prefs), None);
    }

    #[test]
    fn volume_steps_and_unmutes() {
        let state = SettingsState::new();
        let mut prefs = Prefs { muted: true, volume: 98, ..Prefs::default() };
        assert!(state.adjust(2, 1, &mut prefs));
        assert_eq!((prefs.volume, prefs.muted), (100, false));
        assert!(state.adjust(2, -1, &mut prefs));
        assert_eq!(prefs.volume, 95);
        assert!(!state.adjust(3, 1, &mut prefs));
    }

    #[test]
    fn folder_rows_remove_on_activation() {
        let state = FoldersState::new(vec![PathBuf::from("/mnt/a")]);
        assert_eq!(state.rows()[0].trailing, "Remove");
        assert_eq!(state.activate(0), Some(Action::RemoveFolder(PathBuf::from("/mnt/a"))));
        assert_eq!(state.activate(1), None);
    }
}
