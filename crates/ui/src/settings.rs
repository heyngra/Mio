use std::path::PathBuf;

use animeos_store::Store;
use animeos_system::Power;

use crate::nav::ListNav;
use crate::rows::{Marker, Row};
use crate::screen::Action;

#[derive(Debug, Clone, PartialEq)]
pub struct Prefs {
    pub subtitles: bool,
    pub volume: u8,
    pub muted: bool,
    pub brightness: Option<u8>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            subtitles: true,
            volume: 100,
            muted: false,
            brightness: None,
        }
    }
}

impl Prefs {
    pub fn load(store: &dyn Store) -> Self {
        let get = |name: &str| store.setting(name).ok().flatten();
        let defaults = Self::default();
        Self {
            subtitles: get("subtitles").map_or(defaults.subtitles, |v| v != "off"),
            volume: get("volume")
                .and_then(|v| v.parse::<u8>().ok())
                .map_or(defaults.volume, |v| v.min(100)),
            muted: get("muted").is_some_and(|v| v == "on"),
            brightness: get("brightness")
                .and_then(|v| v.parse::<u8>().ok())
                .map(|v| v.clamp(5, 100)),
        }
    }

    pub fn save(&self, store: &dyn Store) -> bool {
        let mut ok = true;
        let mut put = |name: &str, value: String| ok &= store.set_setting(name, &value).is_ok();
        put(
            "subtitles",
            if self.subtitles { "on" } else { "off" }.to_owned(),
        );
        put("volume", self.volume.to_string());
        put("muted", if self.muted { "on" } else { "off" }.to_owned());
        if let Some(b) = self.brightness {
            put("brightness", b.to_string());
        }
        ok
    }

    pub fn step_volume(&mut self, delta: i32) {
        self.volume = (self.volume as i32 + delta).clamp(0, 100) as u8;
        if delta > 0 {
            self.muted = false;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataState {
    Desktop,
    Stick,
    NoRoom,
    Removed,
    Ejected,
    Failed,
}

impl DataState {
    pub fn saving(self) -> bool {
        matches!(self, DataState::Desktop | DataState::Stick)
    }

    pub fn notice(self) -> &'static str {
        match self {
            DataState::Desktop | DataState::Stick => "",
            DataState::NoRoom => {
                "This stick has no room for saved data, so history and settings are lost at shutdown."
            }
            DataState::Removed => {
                "The stick was removed. You can keep going, but nothing is saved."
            }
            DataState::Ejected => {
                "The stick is ejected and can be removed. Anime OS keeps running, but nothing is saved."
            }
            DataState::Failed => {
                "Anime OS could not open its saved data on the stick, so nothing is saved."
            }
        }
    }

    fn summary(self) -> &'static str {
        match self {
            DataState::Desktop => "Saved on this computer",
            DataState::Stick => "Saved on the stick, encrypted",
            DataState::NoRoom => "Not saved (no room on the stick)",
            DataState::Removed => "Not saved (stick removed)",
            DataState::Ejected => "Not saved (stick ejected)",
            DataState::Failed => "Not saved (could not open the data)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Wifi,
    Keyboard,
    Subtitles,
    Volume,
    Brightness,
    Folders,
    Data,
    Eject,
    Forget,
    Suspend,
    Reboot,
    PowerOff,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    PrefsChanged,
    Action(Action),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adjusted {
    Nothing,
    Prefs,
    Brightness(i32),
}

pub struct SettingsView<'a> {
    pub prefs: &'a Prefs,
    pub folders: usize,
    pub data: DataState,
    pub network: &'a str,
    pub layout: &'a str,
    pub brightness: Option<u8>,
    pub confirm_forget: bool,
}

pub struct SettingsState {
    pub nav: ListNav,
    pub items: Vec<Item>,
    pub confirm_forget: bool,
}

impl SettingsState {
    pub fn new(has_backlight: bool, stick_attached: bool) -> Self {
        let mut items = vec![Item::Wifi, Item::Keyboard, Item::Subtitles, Item::Volume];
        if has_backlight {
            items.push(Item::Brightness);
        }
        items.extend([Item::Folders, Item::Data]);
        if stick_attached {
            items.push(Item::Eject);
        }
        items.extend([Item::Forget, Item::Suspend, Item::Reboot, Item::PowerOff]);
        Self {
            nav: ListNav::new(items.len()),
            items,
            confirm_forget: false,
        }
    }

    pub fn rows(&self, view: &SettingsView) -> Vec<Row> {
        self.items
            .iter()
            .enumerate()
            .map(|(i, item)| match item {
                Item::Wifi => Row::new(i, "Wi-Fi").trailing(view.network),
                Item::Keyboard => Row::new(i, "Keyboard layout").trailing(view.layout),
                Item::Subtitles => {
                    Row::new(i, "Show subtitles by default").trailing(if view.prefs.subtitles { "On" } else { "Off" })
                }
                Item::Volume => {
                    let value = if view.prefs.muted { "Muted".to_string() } else { format!("{} %", view.prefs.volume) };
                    Row::new(i, "Volume").subtitle("Left and right change it, Enter mutes").trailing(value)
                }
                Item::Brightness => Row::new(i, "Screen brightness")
                    .subtitle("Left and right change it")
                    .trailing(view.brightness.map_or(String::new(), |b| format!("{b} %"))),
                Item::Folders => Row::new(i, "Library folders").trailing(format!("{}", view.folders)),
                Item::Data => {
                    let marker = if view.data.saving() { Marker::Done } else { Marker::Accent };
                    Row::new(i, "Saved data").marker(marker).trailing(view.data.summary())
                }
                Item::Eject => Row::new(i, "Eject the stick safely")
                    .subtitle("Saves everything and lets you pull the stick. Anime OS keeps running."),
                Item::Forget => {
                    if view.confirm_forget {
                        Row::new(i, "Press again to forget this device")
                            .subtitle("Deletes this computer's history, settings and Wi-Fi passwords from the stick")
                            .marker(Marker::Accent)
                    } else {
                        Row::new(i, "Forget this device").subtitle("Deletes what this computer saved on the stick")
                    }
                }
                Item::Suspend => Row::new(i, "Sleep"),
                Item::Reboot => Row::new(i, "Restart"),
                Item::PowerOff => Row::new(i, "Power off"),
            })
            .collect()
    }

    pub fn activate(&mut self, index: usize, prefs: &mut Prefs) -> Option<Outcome> {
        let item = *self.items.get(index)?;
        if item != Item::Forget {
            self.confirm_forget = false;
        }
        match item {
            Item::Wifi => Some(Outcome::Action(Action::OpenWifi)),
            Item::Keyboard => Some(Outcome::Action(Action::OpenKeyboard)),
            Item::Subtitles => {
                prefs.subtitles = !prefs.subtitles;
                Some(Outcome::PrefsChanged)
            }
            Item::Volume => {
                prefs.muted = !prefs.muted;
                Some(Outcome::PrefsChanged)
            }
            Item::Brightness | Item::Data => None,
            Item::Folders => Some(Outcome::Action(Action::OpenFolders)),
            Item::Eject => Some(Outcome::Action(Action::EjectStick)),
            Item::Forget => {
                if self.confirm_forget {
                    self.confirm_forget = false;
                    Some(Outcome::Action(Action::ForgetDevice))
                } else {
                    self.confirm_forget = true;
                    None
                }
            }
            Item::Suspend => Some(Outcome::Action(Action::Power(Power::Suspend))),
            Item::Reboot => Some(Outcome::Action(Action::Power(Power::Reboot))),
            Item::PowerOff => Some(Outcome::Action(Action::Power(Power::Off))),
        }
    }

    pub fn adjust(&mut self, index: usize, delta: i32, prefs: &mut Prefs) -> Adjusted {
        match self.items.get(index) {
            Some(Item::Volume) => {
                prefs.step_volume(delta * 5);
                Adjusted::Prefs
            }
            Some(Item::Subtitles) => {
                prefs.subtitles = delta > 0;
                Adjusted::Prefs
            }
            Some(Item::Brightness) => Adjusted::Brightness(delta * 10),
            _ => Adjusted::Nothing,
        }
    }
}

pub struct FoldersState {
    pub nav: ListNav,
    pub folders: Vec<PathBuf>,
}

impl FoldersState {
    pub fn new(folders: Vec<PathBuf>) -> Self {
        Self {
            nav: ListNav::new(folders.len()),
            folders,
        }
    }

    pub fn rows(&self) -> Vec<Row> {
        self.folders
            .iter()
            .enumerate()
            .map(|(i, f)| Row::new(i, f.display().to_string()).trailing("Remove"))
            .collect()
    }

    pub fn activate(&self, index: usize) -> Option<Action> {
        self.folders.get(index).cloned().map(Action::RemoveFolder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use animeos_store::MemoryStore;

    fn view<'a>(prefs: &'a Prefs, data: DataState, confirm_forget: bool) -> SettingsView<'a> {
        SettingsView {
            prefs,
            folders: 2,
            data,
            network: "Home",
            layout: "German",
            brightness: Some(70),
            confirm_forget,
        }
    }

    #[test]
    fn prefs_round_trip_through_the_store() {
        let store = MemoryStore::new();
        assert_eq!(Prefs::load(&store), Prefs::default());
        let prefs = Prefs {
            subtitles: false,
            volume: 35,
            muted: true,
            brightness: Some(60),
        };
        assert!(prefs.save(&store));
        assert_eq!(Prefs::load(&store), prefs);
    }

    #[test]
    fn garbage_settings_fall_back_to_defaults() {
        let store = MemoryStore::new();
        store.set_setting("volume", "loud").unwrap();
        store.set_setting("brightness", "bright").unwrap();
        assert_eq!(Prefs::load(&store), Prefs::default());
        store.set_setting("volume", "250").unwrap();
        store.set_setting("brightness", "0").unwrap();
        let prefs = Prefs::load(&store);
        assert_eq!((prefs.volume, prefs.brightness), (100, Some(5)));
    }

    #[test]
    fn rows_depend_on_the_hardware() {
        let plain = SettingsState::new(false, false);
        assert!(!plain.items.contains(&Item::Brightness) && !plain.items.contains(&Item::Eject));
        let full = SettingsState::new(true, true);
        assert!(full.items.contains(&Item::Brightness) && full.items.contains(&Item::Eject));
        let prefs = Prefs::default();
        let rows = full.rows(&view(&prefs, DataState::Stick, false));
        assert_eq!(rows.len(), full.items.len());
        assert_eq!(rows[0].trailing, "Home");
    }

    #[test]
    fn rows_open_screens_or_change_in_place() {
        let mut state = SettingsState::new(true, true);
        let mut prefs = Prefs::default();
        let at = |s: &SettingsState, item| s.items.iter().position(|i| *i == item).unwrap();
        assert_eq!(
            state.activate(at(&state, Item::Wifi), &mut prefs),
            Some(Outcome::Action(Action::OpenWifi))
        );
        assert_eq!(
            state.activate(at(&state, Item::Keyboard), &mut prefs),
            Some(Outcome::Action(Action::OpenKeyboard))
        );
        assert_eq!(
            state.activate(at(&state, Item::Subtitles), &mut prefs),
            Some(Outcome::PrefsChanged)
        );
        assert!(!prefs.subtitles);
        assert_eq!(
            state.activate(at(&state, Item::Eject), &mut prefs),
            Some(Outcome::Action(Action::EjectStick))
        );
        assert_eq!(
            state.activate(at(&state, Item::PowerOff), &mut prefs),
            Some(Outcome::Action(Action::Power(Power::Off)))
        );
        assert_eq!(state.activate(at(&state, Item::Data), &mut prefs), None);
        assert_eq!(state.activate(99, &mut prefs), None);
    }

    #[test]
    fn forgetting_needs_two_presses_and_any_other_row_cancels_it() {
        let mut state = SettingsState::new(false, true);
        let mut prefs = Prefs::default();
        let forget = state.items.iter().position(|i| *i == Item::Forget).unwrap();
        assert_eq!(state.activate(forget, &mut prefs), None);
        assert!(state.confirm_forget);
        let rows = state.rows(&view(&prefs, DataState::Stick, true));
        assert!(rows[forget].title.starts_with("Press again"));
        state.activate(0, &mut prefs);
        assert!(!state.confirm_forget);
        assert_eq!(state.activate(forget, &mut prefs), None);
        assert_eq!(
            state.activate(forget, &mut prefs),
            Some(Outcome::Action(Action::ForgetDevice))
        );
        assert!(!state.confirm_forget);
    }

    #[test]
    fn left_and_right_adjust_values() {
        let mut state = SettingsState::new(true, false);
        let mut prefs = Prefs {
            muted: true,
            volume: 98,
            ..Prefs::default()
        };
        let at = |s: &SettingsState, item| s.items.iter().position(|i| *i == item).unwrap();
        assert_eq!(
            state.adjust(at(&state, Item::Volume), 1, &mut prefs),
            Adjusted::Prefs
        );
        assert_eq!((prefs.volume, prefs.muted), (100, false));
        assert_eq!(
            state.adjust(at(&state, Item::Brightness), -1, &mut prefs),
            Adjusted::Brightness(-10)
        );
        assert_eq!(
            state.adjust(at(&state, Item::Folders), 1, &mut prefs),
            Adjusted::Nothing
        );
    }

    #[test]
    fn data_notices_say_what_happened() {
        assert_eq!(DataState::Stick.notice(), "");
        assert_eq!(DataState::Desktop.notice(), "");
        assert!(DataState::Removed.notice().contains("removed"));
        assert!(DataState::Ejected.notice().contains("can be removed"));
        assert!(DataState::NoRoom.notice().contains("no room"));
        assert!(DataState::Failed.notice().contains("could not open"));
        assert!(DataState::Stick.saving() && !DataState::Removed.saving());
    }

    #[test]
    fn folder_rows_remove_on_activation() {
        let state = FoldersState::new(vec![PathBuf::from("/mnt/a")]);
        assert_eq!(state.rows()[0].trailing, "Remove");
        assert_eq!(
            state.activate(0),
            Some(Action::RemoveFolder(PathBuf::from("/mnt/a")))
        );
        assert_eq!(state.activate(1), None);
    }
}
