use std::path::PathBuf;

use animeos_store::Store;
use animeos_system::Power;

use crate::nav::ListNav;
use crate::rows::{Marker, Row};
use crate::screen::Action;
use crate::theme::{self, Theme};

#[derive(Debug, Clone, PartialEq)]
pub struct Prefs {
    pub subtitles: bool,
    pub volume: u8,
    pub muted: bool,
    pub brightness: Option<u8>,
    pub theme: Theme,
    pub scale: Option<f32>,
    pub reduce_motion: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            subtitles: true,
            volume: 100,
            muted: false,
            brightness: None,
            theme: Theme::default(),
            scale: None,
            reduce_motion: false,
        }
    }
}

pub const SCALES: [Option<f32>; 5] = [None, Some(1.0), Some(1.25), Some(1.5), Some(2.0)];

fn scale_text(pick: Option<f32>, now: f32) -> String {
    match pick {
        None => format!("Auto · {} %", (now * 100.0).round() as i32),
        Some(v) => format!("{} %", (v * 100.0).round() as i32),
    }
}

fn cycle<T: Copy>(list: &[T], at: usize, delta: i32) -> T {
    let n = list.len() as i32;
    list[((at as i32 + delta).rem_euclid(n)) as usize]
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
            theme: Theme::load(store),
            scale: theme::load_scale_override(store),
            reduce_motion: get("reduce_motion").is_some_and(|v| v == "on"),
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
        put("theme", self.theme.id().to_owned());
        put(
            "interface_scale",
            self.scale.map_or("auto".to_owned(), |v| v.to_string()),
        );
        put(
            "reduce_motion",
            if self.reduce_motion { "on" } else { "off" }.to_owned(),
        );
        ok
    }

    pub fn step_theme(&mut self, delta: i32) {
        let at = Theme::ALL.iter().position(|t| *t == self.theme).unwrap_or(0);
        self.theme = cycle(&Theme::ALL, at, delta);
    }

    pub fn step_scale(&mut self, delta: i32) {
        let at = SCALES
            .iter()
            .position(|s| match (s, self.scale) {
                (None, None) => true,
                (Some(a), Some(b)) => (a - b).abs() < 0.01,
                _ => false,
            })
            .unwrap_or(0);
        self.scale = cycle(&SCALES, at, delta);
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
pub enum Category {
    Appearance,
    Player,
    Sound,
    Network,
    Input,
    Storage,
    Power,
    About,
}

impl Category {
    pub const ALL: [Category; 8] = [
        Category::Appearance,
        Category::Player,
        Category::Sound,
        Category::Network,
        Category::Input,
        Category::Storage,
        Category::Power,
        Category::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Category::Appearance => "Appearance",
            Category::Player => "Player",
            Category::Sound => "Sound",
            Category::Network => "Network",
            Category::Input => "Input",
            Category::Storage => "Storage and stick",
            Category::Power => "Power",
            Category::About => "About this PC",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Category::Appearance => "palette",
            Category::Player => "play",
            Category::Sound => "volume-2",
            Category::Network => "wifi",
            Category::Input => "keyboard",
            Category::Storage => "hard-drive",
            Category::Power => "power",
            Category::About => "info",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Theme,
    Scale,
    ReduceMotion,
    Version,
    Screen,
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
    pub screen: &'a str,
    pub panel: &'a str,
    pub scale: f32,
}

pub struct SettingsState {
    pub nav: ListNav,
    pub cat: ListNav,
    pub in_page: bool,
    pub items: Vec<Item>,
    pub confirm_forget: bool,
    has_backlight: bool,
    stick_attached: bool,
}

fn items_of(category: Category, has_backlight: bool, stick_attached: bool) -> Vec<Item> {
    match category {
        Category::Appearance => {
            let mut items = vec![Item::Theme, Item::Scale, Item::ReduceMotion];
            if has_backlight {
                items.push(Item::Brightness);
            }
            items
        }
        Category::Player => vec![Item::Subtitles],
        Category::Sound => vec![Item::Volume],
        Category::Network => vec![Item::Wifi],
        Category::Input => vec![Item::Keyboard],
        Category::Storage => {
            let mut items = vec![Item::Folders, Item::Data];
            if stick_attached {
                items.push(Item::Eject);
            }
            items.push(Item::Forget);
            items
        }
        Category::Power => vec![Item::Suspend, Item::Reboot, Item::PowerOff],
        Category::About => vec![Item::Version, Item::Screen],
    }
}

impl SettingsState {
    pub fn new(has_backlight: bool, stick_attached: bool) -> Self {
        let items = items_of(Category::Appearance, has_backlight, stick_attached);
        Self {
            nav: ListNav::new(items.len()),
            cat: ListNav::new(Category::ALL.len()),
            in_page: false,
            items,
            confirm_forget: false,
            has_backlight,
            stick_attached,
        }
    }

    pub fn category(&self) -> Category {
        Category::ALL[self.cat.index()]
    }

    pub fn select_category(&mut self, index: usize) {
        self.cat.select(index);
        self.items = items_of(self.category(), self.has_backlight, self.stick_attached);
        self.nav = ListNav::new(self.items.len());
        self.confirm_forget = false;
    }

    pub fn category_rows(&self) -> Vec<Row> {
        Category::ALL
            .iter()
            .enumerate()
            .map(|(i, c)| Row::new(i, c.title()).icon(c.icon()))
            .collect()
    }

    pub fn rows(&self, view: &SettingsView) -> Vec<Row> {
        let mut rows: Vec<Row> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| match item {
                Item::Theme => Row::new(i, "Theme").kind(2),
                Item::Scale => Row::new(i, "Interface size")
                    .subtitle(view.panel)
                    .trailing(scale_text(view.prefs.scale, view.scale)),
                Item::ReduceMotion => Row::new(i, "Reduce motion")
                    .trailing(if view.prefs.reduce_motion { "On" } else { "Off" }),
                Item::Version => Row::new(i, "Anime OS").trailing(env!("CARGO_PKG_VERSION")),
                Item::Screen => Row::new(i, "Screen").trailing(view.screen),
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
            .collect();
        if self.category() == Category::Appearance
            && let Some(at) = self.items.iter().position(|i| *i == Item::Scale)
        {
            rows.insert(at, Row::heading("DISPLAY"));
        }
        rows
    }

    pub fn activate(&mut self, index: usize, prefs: &mut Prefs) -> Option<Outcome> {
        let item = *self.items.get(index)?;
        if item != Item::Forget {
            self.confirm_forget = false;
        }
        match item {
            Item::Theme => {
                prefs.step_theme(1);
                Some(Outcome::PrefsChanged)
            }
            Item::Scale => {
                prefs.step_scale(1);
                Some(Outcome::PrefsChanged)
            }
            Item::ReduceMotion => {
                prefs.reduce_motion = !prefs.reduce_motion;
                Some(Outcome::PrefsChanged)
            }
            Item::Version | Item::Screen => None,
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
            Some(Item::Theme) => {
                prefs.step_theme(delta);
                Adjusted::Prefs
            }
            Some(Item::Scale) => {
                prefs.step_scale(delta);
                Adjusted::Prefs
            }
            Some(Item::ReduceMotion) => {
                prefs.reduce_motion = delta > 0;
                Adjusted::Prefs
            }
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
            screen: "1920 × 1080 · 60 Hz",
            panel: "1920 × 1080",
            scale: 1.25,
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
            theme: Theme::Sakura,
            scale: Some(1.5),
            reduce_motion: true,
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

    fn at(state: &mut SettingsState, item: Item) -> usize {
        for c in 0..Category::ALL.len() {
            state.select_category(c);
            if let Some(i) = state.items.iter().position(|i| *i == item) {
                return i;
            }
        }
        panic!("no page has {item:?}");
    }

    fn all_items(has_backlight: bool, stick: bool) -> Vec<Item> {
        (0..Category::ALL.len())
            .flat_map(|c| {
                let mut s = SettingsState::new(has_backlight, stick);
                s.select_category(c);
                s.items
            })
            .collect()
    }

    #[test]
    fn rows_depend_on_the_hardware() {
        let plain = all_items(false, false);
        assert!(!plain.contains(&Item::Brightness) && !plain.contains(&Item::Eject));
        let full = all_items(true, true);
        assert!(full.contains(&Item::Brightness) && full.contains(&Item::Eject));
        let mut state = SettingsState::new(true, true);
        let prefs = Prefs::default();
        at(&mut state, Item::Wifi);
        let rows = state.rows(&view(&prefs, DataState::Stick, false));
        assert_eq!(rows.len(), state.items.len());
        assert_eq!(rows[0].trailing, "Home");
    }

    #[test]
    fn every_page_has_rows_and_the_list_names_them() {
        let state = SettingsState::new(true, true);
        assert_eq!(state.category_rows().len(), Category::ALL.len());
        for c in 0..Category::ALL.len() {
            let mut s = SettingsState::new(false, false);
            s.select_category(c);
            assert!(!s.items.is_empty(), "{:?} is empty", s.category());
        }
    }

    #[test]
    fn look_rows_cycle_and_wrap() {
        let mut state = SettingsState::new(false, false);
        let mut prefs = Prefs::default();
        let theme = at(&mut state, Item::Theme);
        state.activate(theme, &mut prefs);
        assert_eq!(prefs.theme, Theme::Midnight);
        state.adjust(theme, -1, &mut prefs);
        state.adjust(theme, -1, &mut prefs);
        assert_eq!(prefs.theme, Theme::Pastel);
        let scale = at(&mut state, Item::Scale);
        assert_eq!(prefs.scale, None);
        state.adjust(scale, -1, &mut prefs);
        assert_eq!(prefs.scale, Some(2.0));
        state.activate(scale, &mut prefs);
        assert_eq!(prefs.scale, None);
        let motion = at(&mut state, Item::ReduceMotion);
        state.activate(motion, &mut prefs);
        assert!(prefs.reduce_motion);
    }

    #[test]
    fn rows_open_screens_or_change_in_place() {
        let mut state = SettingsState::new(true, true);
        let mut prefs = Prefs::default();
        let i = at(&mut state, Item::Wifi);
        assert_eq!(
            state.activate(i, &mut prefs),
            Some(Outcome::Action(Action::OpenWifi))
        );
        let i = at(&mut state, Item::Keyboard);
        assert_eq!(
            state.activate(i, &mut prefs),
            Some(Outcome::Action(Action::OpenKeyboard))
        );
        let i = at(&mut state, Item::Subtitles);
        assert_eq!(state.activate(i, &mut prefs), Some(Outcome::PrefsChanged));
        assert!(!prefs.subtitles);
        let i = at(&mut state, Item::Eject);
        assert_eq!(
            state.activate(i, &mut prefs),
            Some(Outcome::Action(Action::EjectStick))
        );
        let i = at(&mut state, Item::PowerOff);
        assert_eq!(
            state.activate(i, &mut prefs),
            Some(Outcome::Action(Action::Power(Power::Off)))
        );
        let i = at(&mut state, Item::Data);
        assert_eq!(state.activate(i, &mut prefs), None);
        assert_eq!(state.activate(99, &mut prefs), None);
    }

    #[test]
    fn forgetting_needs_two_presses_and_any_other_row_cancels_it() {
        let mut state = SettingsState::new(false, true);
        let mut prefs = Prefs::default();
        let forget = at(&mut state, Item::Forget);
        assert_eq!(state.activate(forget, &mut prefs), None);
        assert!(state.confirm_forget);
        let rows = state.rows(&view(&prefs, DataState::Stick, true));
        assert!(rows[forget].title.starts_with("Press again"));
        state.activate(0, &mut prefs);
        assert!(!state.confirm_forget);
        let forget = at(&mut state, Item::Forget);
        state.confirm_forget = false;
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
        let i = at(&mut state, Item::Volume);
        assert_eq!(state.adjust(i, 1, &mut prefs), Adjusted::Prefs);
        assert_eq!((prefs.volume, prefs.muted), (100, false));
        let i = at(&mut state, Item::Brightness);
        assert_eq!(state.adjust(i, -1, &mut prefs), Adjusted::Brightness(-10));
        let i = at(&mut state, Item::Folders);
        assert_eq!(state.adjust(i, 1, &mut prefs), Adjusted::Nothing);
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
