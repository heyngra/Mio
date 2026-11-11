use std::path::PathBuf;

use mio_extensions::{RepositoryInfo, SourceInfo};
use mio_store::Store;
use mio_system::audio::Output;
use mio_system::wifi::Network;

use crate::ext_page;
use crate::nav::ListNav;
use crate::rows::Row;
use crate::screen::Action;
use crate::theme::{self, Theme};

#[derive(Debug, Clone, PartialEq)]
pub struct Prefs {
    pub subtitles: bool,
    pub volume: u8,
    pub muted: bool,
    pub boost: i32,
    pub evener: bool,
    pub brightness: Option<u8>,
    pub theme: Theme,
    pub scale: Option<f32>,
    pub reduce_motion: bool,
    pub mark_watched: u8,
    pub private_mode: bool,
    pub episode_alerts: bool,
    pub default_speed: usize,
    pub auto_skip: bool,
    pub autoplay_next: bool,
    pub romaji_titles: bool,
    pub dim_idle: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            subtitles: true,
            volume: 100,
            muted: false,
            boost: 100,
            evener: false,
            brightness: None,
            theme: Theme::default(),
            scale: None,
            reduce_motion: false,
            mark_watched: 80,
            private_mode: false,
            episode_alerts: true,
            default_speed: 0,
            auto_skip: false,
            autoplay_next: true,
            romaji_titles: false,
            dim_idle: true,
        }
    }
}

pub const MARK_WATCHED: [u8; 6] = [70, 75, 80, 85, 90, 95];

pub const SCALES: [Option<f32>; 5] = [None, Some(1.0), Some(1.25), Some(1.5), Some(2.0)];

fn scale_text(pick: Option<f32>, now: f32) -> String {
    match pick {
        None => format!("Auto · {}%", (now * 100.0).round() as i32),
        Some(v) => format!("{}%", (v * 100.0).round() as i32),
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
            boost: get("boost")
                .and_then(|v| v.parse::<i32>().ok())
                .map_or(defaults.boost, |v| v.clamp(100, crate::tune::BOOST_MAX)),
            evener: get("audio_evener").is_some_and(|v| v == "on"),
            brightness: get("brightness")
                .and_then(|v| v.parse::<u8>().ok())
                .map(|v| v.clamp(5, 100)),
            theme: Theme::load(store),
            scale: theme::load_scale_override(store),
            reduce_motion: get("reduce_motion").is_some_and(|v| v == "on"),
            mark_watched: get("mark_watched")
                .and_then(|v| v.parse::<u8>().ok())
                .filter(|v| MARK_WATCHED.contains(v))
                .unwrap_or(defaults.mark_watched),
            private_mode: get("private_mode").is_some_and(|v| v == "on"),
            episode_alerts: get("episode_alerts").map_or(defaults.episode_alerts, |v| v != "off"),
            default_speed: get("default_speed")
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|v| *v < crate::tune::SPEEDS.len())
                .unwrap_or(defaults.default_speed),
            auto_skip: get("auto_skip").is_some_and(|v| v == "on"),
            romaji_titles: get("romaji_titles").is_some_and(|v| v == "on"),
            dim_idle: get("dim_idle").map_or(defaults.dim_idle, |v| v != "off"),
            autoplay_next: get("autoplay_next").map_or(defaults.autoplay_next, |v| v != "off"),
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
        put("boost", self.boost.to_string());
        put(
            "audio_evener",
            if self.evener { "on" } else { "off" }.to_owned(),
        );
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
        put("mark_watched", self.mark_watched.to_string());
        put(
            "private_mode",
            if self.private_mode { "on" } else { "off" }.to_owned(),
        );
        put(
            "episode_alerts",
            if self.episode_alerts { "on" } else { "off" }.to_owned(),
        );
        put("default_speed", self.default_speed.to_string());
        put(
            "romaji_titles",
            if self.romaji_titles { "on" } else { "off" }.to_owned(),
        );
        put(
            "dim_idle",
            if self.dim_idle { "on" } else { "off" }.to_owned(),
        );
        put(
            "auto_skip",
            if self.auto_skip { "on" } else { "off" }.to_owned(),
        );
        put(
            "autoplay_next",
            if self.autoplay_next { "on" } else { "off" }.to_owned(),
        );
        ok
    }

    pub fn step_mark_watched(&mut self, delta: i32) {
        let at = MARK_WATCHED
            .iter()
            .position(|v| *v == self.mark_watched)
            .unwrap_or(2);
        self.mark_watched = cycle(&MARK_WATCHED, at, delta);
    }

    pub fn step_theme(&mut self, delta: i32) {
        let at = Theme::ALL
            .iter()
            .position(|t| *t == self.theme)
            .unwrap_or(0);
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
    Full,
    Removed,
    Ejected,
    Failed,
}

impl DataState {
    pub fn on_stick(self) -> bool {
        matches!(self, DataState::Stick | DataState::Full)
    }

    pub fn saving(self) -> bool {
        matches!(self, DataState::Desktop | DataState::Stick)
    }

    pub fn notice(self) -> &'static str {
        match self {
            DataState::Desktop | DataState::Stick => "",
            DataState::NoRoom => "No room on the stick. Nothing is saved.",
            DataState::Full => "The stick is full. Nothing new is saved.",
            DataState::Removed => "Stick removed. Nothing is saved.",
            DataState::Ejected => "Stick ejected. Nothing is saved.",
            DataState::Failed => "Could not open the saved data. Nothing is saved.",
        }
    }

    fn summary(self) -> &'static str {
        match self {
            DataState::Desktop => "Saved on this computer",
            DataState::Stick => "Saved on the stick",
            DataState::NoRoom => "Not saved (no room on the stick)",
            DataState::Full => "Not saved (the stick is full)",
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
    Subtitles,
    Sound,
    Network,
    Torrents,
    Extensions,
    Accounts,
    Storage,
    Input,
    Updates,
    About,
}

impl Category {
    pub const ALL: [Category; 12] = [
        Category::Appearance,
        Category::Player,
        Category::Subtitles,
        Category::Sound,
        Category::Network,
        Category::Torrents,
        Category::Extensions,
        Category::Accounts,
        Category::Storage,
        Category::Input,
        Category::Updates,
        Category::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Category::Appearance => "Appearance",
            Category::Player => "Player",
            Category::Subtitles => "Subtitles",
            Category::Sound => "Sound",
            Category::Network => "Network & VPN",
            Category::Torrents => "Torrents",
            Category::Extensions => "Extensions",
            Category::Accounts => "Accounts",
            Category::Storage => "Storage & stick",
            Category::Input => "Input & gamepad",
            Category::Updates => "Updates",
            Category::About => "About this PC",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Theme,
    Scale,
    Brightness,
    Timezone,
    ReduceMotion,
    TitleLanguage,
    DimIdle,
    Subtitles,
    Volume,
    Output(usize),
    PauseOnDisconnect,
    Developer,
    DevControl,
    DevPaired(usize),
    BtRadio,
    WifiRadio,
    BtPaired(usize),
    BtFound(usize),
    Network(usize),
    Wired,
    Keyboard,
    Folders,
    Data,
    Eject,
    Forget,
    Version,
    Screen,
    CheckUpdates,
    AddRepository,
    Extension(usize),
    Repository(usize),
    TorrentMemory,
    TorrentKeepBack,
    TorrentUpload,
    TorrentUploadLimit,
    TorrentHistory,
    TorrentClear,
    Account(usize),
    SyncPrimary,
    MarkWatched,
    PrivateMode,
    EpisodeAlerts,
    DefaultSpeed,
    AutoSkip,
    AutoplayNext,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    PrefsChanged,
    Action(Action),
    Network(usize),
    Output(usize),
    Bluetooth(BtPick),
    WifiRadio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtPick {
    Radio,
    Paired(usize),
    Found(usize),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct OutputExtra {
    pub icon: &'static str,
    pub value: String,
    pub forget: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct BtRow {
    pub icon: &'static str,
    pub name: String,
    pub sub: String,
    pub busy: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct BtView {
    pub present: bool,
    pub powered: bool,
    pub searching: bool,
    pub paired: Vec<BtRow>,
    pub found: Vec<BtRow>,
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
    pub brightness: Option<u8>,
    pub confirm_forget: bool,
    pub layout: &'a str,
    pub timezone: &'a str,
    pub screen: &'a str,
    pub panel: &'a str,
    pub scale: f32,
    pub networks: &'a [Network],
    pub wifi_note: &'a str,
    pub wired: bool,
    pub extensions: &'a [SourceInfo],
    pub repositories: &'a [RepositoryInfo],
    pub checking: bool,
    pub torrents: TorrentsView,
    pub outputs: &'a [Output],
    pub output_extra: &'a [OutputExtra],
    pub bluetooth: &'a BtView,
    pub wifi_radio: Option<bool>,
    pub pause_on_disconnect: bool,
    pub developer: bool,
    pub dev_paired: &'a [String],
    pub remote_control: bool,
    pub primary: &'a str,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TorrentsView {
    pub memory: String,
    pub keep_back: String,
    pub upload: bool,
    pub upload_limit: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PageRow {
    pub id: usize,
    pub icon: &'static str,
    pub accent: bool,
    pub title: String,
    pub sub: String,
    pub tag: String,
    pub tag_kind: &'static str,
    pub value: String,
    pub trailing_icon: &'static str,
    pub chevron: bool,
    pub switch: Option<bool>,
    pub slider: Option<f32>,
    pub divider: bool,
    pub action_icon: &'static str,
    pub locked: bool,
    pub danger: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PageGroup {
    pub title: String,
    pub detail: String,
    pub switch: Option<(usize, bool)>,
    pub rows: Vec<PageRow>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Page {
    pub cards: bool,
    pub groups: Vec<PageGroup>,
    pub note: String,
    pub checking: bool,
}

pub struct SettingsState {
    pub nav: ListNav,
    pub cat: ListNav,
    pub in_page: bool,
    pub items: Vec<Item>,
    pub confirm_forget: bool,
    has_backlight: bool,
    stick_attached: bool,
    networks: usize,
    wifi_adapter: bool,
    has_ethernet: bool,
    extensions: usize,
    repositories: usize,
    outputs: usize,
    bt: Option<(usize, usize)>,
    dev: Option<usize>,
}

fn groups_of(
    category: Category,
    has_backlight: bool,
    stick_attached: bool,
    (networks, wifi): (usize, bool),
    has_ethernet: bool,
    extensions: (usize, usize),
    (outputs, bt, dev): (usize, Option<(usize, usize)>, Option<usize>),
) -> Vec<(&'static str, Vec<Item>)> {
    match category {
        Category::Appearance => {
            let mut display = vec![Item::Scale];
            if has_backlight {
                display.push(Item::Brightness);
            }
            display.push(Item::ReduceMotion);
            display.push(Item::TitleLanguage);
            if has_backlight {
                display.push(Item::DimIdle);
            }
            vec![
                ("", vec![Item::Theme]),
                ("DISPLAY", display),
                ("DATE AND TIME", vec![Item::Timezone]),
            ]
        }
        Category::Subtitles => vec![("", vec![Item::Subtitles])],
        Category::Sound => vec![
            ("", vec![Item::Volume]),
            ("Output", (0..outputs).map(Item::Output).collect()),
            (
                "Bluetooth",
                bt.map_or_else(Vec::new, |_| vec![Item::BtRadio]),
            ),
            (
                "PAIRED",
                bt.map_or_else(Vec::new, |(p, _)| (0..p).map(Item::BtPaired).collect()),
            ),
            (
                "AVAILABLE",
                bt.map_or_else(Vec::new, |(_, f)| (0..f).map(Item::BtFound).collect()),
            ),
            ("PLAYBACK", vec![Item::PauseOnDisconnect]),
        ],
        Category::Network => vec![
            (
                "",
                wifi.then_some(Item::WifiRadio)
                    .into_iter()
                    .chain((0..networks).map(Item::Network))
                    .collect(),
            ),
            (
                "ETHERNET",
                if has_ethernet {
                    vec![Item::Wired]
                } else {
                    Vec::new()
                },
            ),
        ],
        Category::Storage => {
            let mut rows = vec![Item::Folders, Item::Data];
            if stick_attached {
                rows.push(Item::Eject);
            }
            rows.push(Item::Forget);
            vec![("", rows)]
        }
        Category::Input => vec![("", vec![Item::Keyboard])],
        Category::About => vec![
            ("", vec![Item::Version, Item::Screen]),
            (
                "",
                if dev.is_some() {
                    vec![Item::Developer, Item::DevControl]
                } else {
                    vec![Item::Developer]
                },
            ),
            (
                "PAIRED",
                (0..dev.unwrap_or(0)).map(Item::DevPaired).collect(),
            ),
        ],
        Category::Extensions => vec![
            ("", vec![Item::CheckUpdates, Item::AddRepository]),
            (
                "TORRENT SOURCES · SHIRU AND HAYASE FORMAT",
                (0..extensions.0).map(Item::Extension).collect(),
            ),
            (
                "REPOSITORIES",
                (0..extensions.1).map(Item::Repository).collect(),
            ),
        ],
        Category::Torrents => vec![
            ("MEMORY", vec![Item::TorrentMemory, Item::TorrentKeepBack]),
            (
                "UPLOAD",
                vec![Item::TorrentUpload, Item::TorrentUploadLimit],
            ),
            ("HISTORY", vec![Item::TorrentHistory, Item::TorrentClear]),
        ],
        Category::Accounts => vec![
            ("", vec![Item::Account(0), Item::Account(1)]),
            (
                "SYNC",
                vec![
                    Item::SyncPrimary,
                    Item::MarkWatched,
                    Item::PrivateMode,
                    Item::EpisodeAlerts,
                ],
            ),
        ],
        Category::Player => vec![(
            "",
            vec![Item::DefaultSpeed, Item::AutoSkip, Item::AutoplayNext],
        )],
        Category::Updates => vec![("THIS STICK", vec![Item::Version])],
    }
}

impl SettingsState {
    pub fn new(has_backlight: bool, stick_attached: bool) -> Self {
        let mut state = Self {
            nav: ListNav::default(),
            cat: ListNav::new(Category::ALL.len()),
            in_page: false,
            items: Vec::new(),
            confirm_forget: false,
            has_backlight,
            stick_attached,
            networks: 0,
            wifi_adapter: false,
            has_ethernet: mio_system::wired_present(),
            extensions: 0,
            repositories: 0,
            outputs: 0,
            bt: None,
            dev: None,
        };
        state.lay_out();
        state.nav = ListNav::new(state.items.len());
        state
    }

    pub fn category(&self) -> Category {
        Category::ALL[self.cat.index()]
    }

    pub fn select_category(&mut self, index: usize) {
        self.cat.select(index);
        self.confirm_forget = false;
        self.lay_out();
        self.nav = ListNav::new(self.items.len());
    }

    fn groups(&self) -> Vec<(&'static str, Vec<Item>)> {
        groups_of(
            self.category(),
            self.has_backlight,
            self.stick_attached,
            (self.networks, self.wifi_adapter),
            self.has_ethernet,
            (self.extensions, self.repositories),
            (self.outputs, self.bt, self.dev),
        )
        .into_iter()
        .filter(|(_, items)| !items.is_empty())
        .collect()
    }

    fn lay_out(&mut self) {
        self.items = self
            .groups()
            .into_iter()
            .flat_map(|(_, items)| items)
            .collect();
    }

    pub fn page(&mut self, view: &SettingsView) -> Page {
        self.networks = view.networks.len();
        self.wifi_adapter = view.wifi_radio.is_some();
        self.extensions = view.extensions.len();
        self.repositories = view.repositories.len();
        self.outputs = view.outputs.len();
        self.bt = view
            .bluetooth
            .present
            .then_some((view.bluetooth.paired.len(), view.bluetooth.found.len()));
        self.dev = view.developer.then_some(view.dev_paired.len());
        self.lay_out();
        self.nav.resize(self.items.len());
        let mut page = Page {
            note: view.wifi_note.to_owned(),
            checking: view.checking,
            ..Page::default()
        };
        let mut id = 0;
        for (title, items) in self.groups() {
            let mut rows = Vec::new();
            let mut header = None;
            for item in items {
                match item {
                    Item::Theme => page.cards = true,
                    Item::CheckUpdates | Item::AddRepository | Item::Account(_) => {}
                    Item::BtRadio | Item::WifiRadio => header = Some(self.row(id, item, view)),
                    _ => rows.push(self.row(id, item, view)),
                }
                id += 1;
            }
            let last = rows.len().saturating_sub(1);
            for (i, row) in rows.iter_mut().enumerate() {
                row.divider = i < last;
            }
            if !rows.is_empty() || header.is_some() {
                page.groups.push(PageGroup {
                    title: title.to_owned(),
                    detail: header.as_ref().map_or_else(String::new, |r| r.sub.clone()),
                    switch: header.and_then(|r| Some((r.id, r.switch?))),
                    rows,
                });
            }
        }
        page
    }

    pub fn item_at(&self, id: usize) -> Option<Item> {
        self.items.get(id).copied()
    }

    fn row(&self, id: usize, item: Item, view: &SettingsView) -> PageRow {
        let row = PageRow {
            id,
            ..PageRow::default()
        };
        match item {
            Item::Theme | Item::Account(_) => row,
            Item::Scale => PageRow {
                icon: "scaling",
                title: "Interface size".into(),
                sub: view.panel.into(),
                value: scale_text(view.prefs.scale, view.scale),
                chevron: true,
                ..row
            },
            Item::Brightness => PageRow {
                icon: "sun",
                title: "Screen brightness".into(),
                value: view.brightness.map_or(String::new(), |b| format!("{b} %")),
                slider: view.brightness.map(|b| f32::from(b) / 100.0),
                ..row
            },
            Item::Timezone => PageRow {
                icon: "globe",
                title: "Time zone".into(),
                value: view.timezone.into(),
                chevron: true,
                ..row
            },
            Item::TitleLanguage => PageRow {
                icon: "languages",
                title: "Show titles in".into(),
                value: if view.prefs.romaji_titles {
                    "Romaji"
                } else {
                    "English"
                }
                .into(),
                chevron: true,
                ..row
            },
            Item::DimIdle => PageRow {
                icon: "moon",
                title: "Dim when idle".into(),
                switch: Some(view.prefs.dim_idle),
                ..row
            },
            Item::ReduceMotion => PageRow {
                icon: "sparkles",
                title: "Reduce motion".into(),
                switch: Some(view.prefs.reduce_motion),
                ..row
            },
            Item::Subtitles => PageRow {
                icon: "captions",
                title: "Show subtitles by default".into(),
                switch: Some(view.prefs.subtitles),
                ..row
            },
            Item::Volume => {
                let value = if view.prefs.muted {
                    "Muted".to_string()
                } else {
                    format!("{} %", view.prefs.volume)
                };
                PageRow {
                    icon: "volume-2",
                    title: "Volume".into(),
                    value,
                    slider: Some(if view.prefs.muted {
                        0.0
                    } else {
                        f32::from(view.prefs.volume) / 100.0
                    }),
                    ..row
                }
            }
            Item::Output(i) => {
                let Some(o) = view.outputs.get(i) else {
                    return row;
                };
                PageRow {
                    icon: view.output_extra.get(i).map_or("speaker", |e| e.icon),
                    accent: o.selected,
                    title: o.title.clone(),
                    sub: o.sub.clone(),
                    value: view
                        .output_extra
                        .get(i)
                        .map_or_else(String::new, |e| e.value.clone()),
                    action_icon: if view.output_extra.get(i).is_some_and(|e| e.forget) {
                        "trash-2"
                    } else {
                        ""
                    },
                    trailing_icon: if o.selected { "circle-check" } else { "" },
                    ..row
                }
            }
            Item::BtRadio => PageRow {
                icon: "bluetooth",
                title: "Bluetooth".into(),
                switch: Some(view.bluetooth.powered),
                ..row
            },
            Item::WifiRadio => PageRow {
                icon: "wifi",
                title: "Wi-Fi".into(),
                switch: view.wifi_radio,
                ..row
            },
            Item::BtPaired(i) => {
                let Some(d) = view.bluetooth.paired.get(i) else {
                    return row;
                };
                PageRow {
                    icon: d.icon,
                    title: d.name.clone(),
                    sub: d.sub.clone(),
                    trailing_icon: if d.busy { "loader-circle" } else { "" },
                    action_icon: "trash-2",
                    ..row
                }
            }
            Item::BtFound(i) => {
                let Some(d) = view.bluetooth.found.get(i) else {
                    return row;
                };
                PageRow {
                    icon: d.icon,
                    accent: d.busy,
                    title: d.name.clone(),
                    sub: d.sub.clone(),
                    trailing_icon: if d.busy { "loader-circle" } else { "" },
                    chevron: !d.busy,
                    ..row
                }
            }
            Item::SyncPrimary => PageRow {
                icon: "list",
                title: "Lists and scores from".into(),
                value: view.primary.to_owned(),
                chevron: true,
                ..row
            },
            Item::MarkWatched => PageRow {
                icon: "list-checks",
                title: "Mark watched at".into(),
                value: format!("{}%", view.prefs.mark_watched),
                chevron: true,
                ..row
            },
            Item::PrivateMode => PageRow {
                icon: "eye-off",
                title: "Private mode".into(),
                switch: Some(view.prefs.private_mode),
                ..row
            },
            Item::EpisodeAlerts => PageRow {
                icon: "bell",
                title: "New episode notifications".into(),
                switch: Some(view.prefs.episode_alerts),
                ..row
            },
            Item::PauseOnDisconnect => PageRow {
                icon: "circle-pause",
                title: "Pause when output disconnects".into(),
                switch: Some(view.pause_on_disconnect),
                ..row
            },
            Item::Developer => PageRow {
                icon: "code",
                title: "Developer mode".into(),
                sub: if view.developer {
                    "mio.local:7878".into()
                } else {
                    String::new()
                },
                switch: Some(view.developer),
                ..row
            },
            Item::DevControl => PageRow {
                icon: "code",
                title: "Remote control".into(),
                switch: Some(view.remote_control),
                ..row
            },
            Item::DevPaired(i) => PageRow {
                icon: "link",
                title: view.dev_paired.get(i).cloned().unwrap_or_default(),
                action_icon: "trash-2",
                ..row
            },
            Item::Network(i) => {
                let Some(network) = view.networks.get(i) else {
                    return row;
                };
                let sub = if network.connected {
                    ""
                } else if network.known {
                    "Saved"
                } else if network.secured {
                    "Secured"
                } else {
                    "Open network"
                };
                PageRow {
                    icon: if network.bars < 2 { "wifi-low" } else { "wifi" },
                    accent: network.connected,
                    title: network.ssid.clone(),
                    sub: sub.into(),
                    tag: if network.connected { "Connected" } else { "" }.into(),
                    tag_kind: "ok",
                    trailing_icon: if network.secured { "lock" } else { "" },
                    ..row
                }
            }
            Item::Wired => PageRow {
                icon: "cable",
                title: "Wired".into(),
                sub: if view.wired {
                    "Connected"
                } else {
                    "Cable not connected"
                }
                .into(),
                ..row
            },
            Item::Keyboard => PageRow {
                icon: "keyboard",
                title: "Keyboard layout".into(),
                value: view.layout.into(),
                chevron: true,
                ..row
            },
            Item::Folders => PageRow {
                icon: "folder",
                title: "Library folders".into(),
                value: view.folders.to_string(),
                chevron: true,
                ..row
            },
            Item::Data => PageRow {
                icon: "hard-drive",
                title: "Saved data".into(),
                sub: view.data.summary().into(),
                ..row
            },
            Item::Eject => PageRow {
                icon: "usb",
                title: "Eject the stick".into(),
                chevron: true,
                ..row
            },
            Item::Forget => {
                if view.confirm_forget {
                    PageRow {
                        icon: "trash-2",
                        accent: true,
                        title: "Press again to forget this device".into(),
                        sub: "History, settings and Wi-Fi passwords".into(),
                        ..row
                    }
                } else {
                    PageRow {
                        icon: "trash-2",
                        title: "Forget this device".into(),
                        ..row
                    }
                }
            }
            Item::Version => PageRow {
                icon: "info",
                title: "Mio".into(),
                value: env!("CARGO_PKG_VERSION").into(),
                ..row
            },
            Item::DefaultSpeed => PageRow {
                icon: "gauge",
                title: "Default speed".into(),
                value: crate::tune::speed_text(crate::tune::SPEEDS[view.prefs.default_speed]),
                chevron: true,
                ..row
            },
            Item::AutoSkip => PageRow {
                icon: "skip-forward",
                title: "Skip openings and endings".into(),
                switch: Some(view.prefs.auto_skip),
                ..row
            },
            Item::AutoplayNext => PageRow {
                icon: "list-video",
                title: "Play next episode automatically".into(),
                switch: Some(view.prefs.autoplay_next),
                ..row
            },
            Item::Screen => PageRow {
                icon: "tv",
                title: "Screen".into(),
                value: view.screen.into(),
                ..row
            },
            Item::CheckUpdates | Item::AddRepository => row,
            Item::Extension(i) => match view.extensions.get(i) {
                Some(source) => {
                    let same = view.extensions[..i]
                        .iter()
                        .any(|s| s.repository == source.repository);
                    ext_page::source_row(id, source, same)
                }
                None => row,
            },
            Item::Repository(i) => match view.repositories.get(i) {
                Some(repo) => ext_page::repository_row(id, repo),
                None => row,
            },
            Item::TorrentMemory => PageRow {
                icon: "memory-stick",
                title: "Memory for torrents".into(),
                value: view.torrents.memory.clone(),
                chevron: true,
                ..row
            },
            Item::TorrentKeepBack => PageRow {
                icon: "rewind",
                title: "Keep for seeking back".into(),
                value: view.torrents.keep_back.clone(),
                chevron: true,
                ..row
            },
            Item::TorrentUpload => PageRow {
                icon: "upload",
                title: "Upload while watching".into(),
                switch: Some(view.torrents.upload),
                ..row
            },
            Item::TorrentUploadLimit => PageRow {
                icon: "gauge",
                title: "Upload limit".into(),
                value: view.torrents.upload_limit.clone(),
                chevron: true,
                ..row
            },
            Item::TorrentHistory => PageRow {
                icon: "history",
                title: "Torrent history".into(),
                value: format!("Last {} shows", mio_store::torrent_history::MAX_SHOWS),
                chevron: true,
                ..row
            },
            Item::TorrentClear => PageRow {
                icon: "trash-2",
                title: "Clear torrent history".into(),
                danger: true,
                ..row
            },
        }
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
            Item::Timezone => Some(Outcome::Action(Action::OpenTimezone)),
            Item::ReduceMotion => {
                prefs.reduce_motion = !prefs.reduce_motion;
                Some(Outcome::PrefsChanged)
            }
            Item::TitleLanguage => {
                prefs.romaji_titles = !prefs.romaji_titles;
                Some(Outcome::PrefsChanged)
            }
            Item::DimIdle => {
                prefs.dim_idle = !prefs.dim_idle;
                Some(Outcome::PrefsChanged)
            }
            Item::Version | Item::Screen | Item::Wired | Item::Brightness | Item::Data => None,
            Item::DefaultSpeed => {
                prefs.default_speed = (prefs.default_speed + 1) % crate::tune::SPEEDS.len();
                Some(Outcome::PrefsChanged)
            }
            Item::AutoSkip => {
                prefs.auto_skip = !prefs.auto_skip;
                Some(Outcome::PrefsChanged)
            }
            Item::AutoplayNext => {
                prefs.autoplay_next = !prefs.autoplay_next;
                Some(Outcome::PrefsChanged)
            }
            Item::CheckUpdates => Some(Outcome::Action(Action::CheckExtensionUpdates)),
            Item::AddRepository => Some(Outcome::Action(Action::AddRepository)),
            Item::Extension(i) => Some(Outcome::Action(Action::OpenExtension(i))),
            Item::Repository(i) => Some(Outcome::Action(Action::RemoveRepository(i))),
            Item::Network(i) => Some(Outcome::Network(i)),
            Item::WifiRadio => Some(Outcome::WifiRadio),
            Item::Output(i) => Some(Outcome::Output(i)),
            Item::PauseOnDisconnect => Some(Outcome::Action(Action::PauseOnDisconnect)),
            Item::Developer => Some(Outcome::Action(Action::DeveloperMode)),
            Item::DevControl => Some(Outcome::Action(Action::RemoteControl)),
            Item::DevPaired(i) => Some(Outcome::Action(Action::ForgetPairing(i))),
            Item::BtRadio => Some(Outcome::Bluetooth(BtPick::Radio)),
            Item::BtPaired(i) => Some(Outcome::Bluetooth(BtPick::Paired(i))),
            Item::BtFound(i) => Some(Outcome::Bluetooth(BtPick::Found(i))),
            Item::Keyboard => Some(Outcome::Action(Action::OpenKeyboard)),
            Item::Account(i) => Some(Outcome::Action(Action::AccountButton(i))),
            Item::SyncPrimary => Some(Outcome::Action(Action::SwitchPrimary)),
            Item::MarkWatched => {
                prefs.step_mark_watched(1);
                Some(Outcome::PrefsChanged)
            }
            Item::PrivateMode => {
                prefs.private_mode = !prefs.private_mode;
                Some(Outcome::PrefsChanged)
            }
            Item::EpisodeAlerts => {
                prefs.episode_alerts = !prefs.episode_alerts;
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
            Item::TorrentMemory => Some(Outcome::Action(Action::TorrentMemory)),
            Item::TorrentKeepBack => Some(Outcome::Action(Action::TorrentKeepBack)),
            Item::TorrentUpload => Some(Outcome::Action(Action::TorrentUpload)),
            Item::TorrentUploadLimit => Some(Outcome::Action(Action::TorrentUploadLimit)),
            Item::TorrentHistory => Some(Outcome::Action(Action::OpenTorrentHistory)),
            Item::TorrentClear => Some(Outcome::Action(Action::ClearTorrentHistory)),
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
            Some(Item::MarkWatched) => {
                prefs.step_mark_watched(delta);
                Adjusted::Prefs
            }
            Some(Item::PrivateMode) => {
                prefs.private_mode = delta > 0;
                Adjusted::Prefs
            }
            Some(Item::EpisodeAlerts) => {
                prefs.episode_alerts = delta > 0;
                Adjusted::Prefs
            }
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
    use mio_store::MemoryStore;

    fn network(ssid: &str) -> Network {
        Network {
            ssid: ssid.into(),
            secured: true,
            bars: 3,
            known: false,
            connected: false,
            path: String::new(),
        }
    }

    static NO_BT: BtView = BtView {
        present: false,
        powered: false,
        searching: false,
        paired: Vec::new(),
        found: Vec::new(),
    };

    fn view<'a>(prefs: &'a Prefs, networks: &'a [Network]) -> SettingsView<'a> {
        SettingsView {
            prefs,
            folders: 2,
            data: DataState::Stick,
            brightness: Some(70),
            confirm_forget: false,
            layout: "German",
            screen: "1920 × 1080 · 60 Hz",
            panel: "1920 × 1080",
            scale: 1.25,
            networks,
            wifi_note: "",
            wired: false,
            timezone: "UTC",
            extensions: &[],
            repositories: &[],
            checking: false,
            torrents: TorrentsView::default(),
            outputs: &[],
            output_extra: &[],
            bluetooth: &NO_BT,
            wifi_radio: None,
            pause_on_disconnect: true,
            developer: false,
            dev_paired: &[],
            remote_control: false,
            primary: "AniList",
        }
    }

    #[test]
    fn extensions_has_its_header_stops_then_the_sources_then_the_repositories() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.select_category(6);
        let link = "https://example.org/Hayase-Extensions/raw/branch/main/index.json";
        let sources = [
            ext_page::tests::source("a", link),
            ext_page::tests::source("b", link),
        ];
        let repos = [RepositoryInfo {
            link: link.into(),
            name: "Hayase-Extensions".into(),
            address: "example.org/Hayase-Extensions/raw/branch/main".into(),
            sources: 2,
        }];
        let page = state.page(&SettingsView {
            extensions: &sources,
            repositories: &repos,
            checking: true,
            ..view(&prefs, &[])
        });
        assert!(page.checking);
        assert_eq!(
            state.items,
            [
                Item::CheckUpdates,
                Item::AddRepository,
                Item::Extension(0),
                Item::Extension(1),
                Item::Repository(0)
            ]
        );
        let titles: Vec<&str> = page.groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(
            titles,
            ["TORRENT SOURCES · SHIRU AND HAYASE FORMAT", "REPOSITORIES"]
        );
        let rows: Vec<&PageRow> = page.groups.iter().flat_map(|g| &g.rows).collect();
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!(rows[1].sub, "v1.2.0");
        assert_eq!(
            state.activate(0, &mut Prefs::default()),
            Some(Outcome::Action(Action::CheckExtensionUpdates))
        );
        assert_eq!(
            state.activate(2, &mut Prefs::default()),
            Some(Outcome::Action(Action::OpenExtension(0)))
        );
        assert_eq!(
            state.activate(4, &mut Prefs::default()),
            Some(Outcome::Action(Action::RemoveRepository(0)))
        );
    }

    #[test]
    fn extensions_without_a_repository_has_only_the_header_buttons() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.select_category(6);
        let page = state.page(&view(&prefs, &[]));
        assert!(page.groups.is_empty());
        assert_eq!(state.items, [Item::CheckUpdates, Item::AddRepository]);
    }

    fn at(state: &mut SettingsState, item: Item, networks: &[Network]) -> usize {
        let prefs = Prefs::default();
        for c in 0..Category::ALL.len() {
            state.select_category(c);
            state.page(&view(&prefs, networks));
            if let Some(i) = state.items.iter().position(|i| *i == item) {
                return i;
            }
        }
        panic!("no page has {item:?}");
    }

    #[test]
    fn prefs_round_trip_through_the_store() {
        let store = MemoryStore::new();
        assert_eq!(Prefs::load(&store), Prefs::default());
        let prefs = Prefs {
            subtitles: false,
            volume: 35,
            muted: true,
            boost: 250,
            evener: true,
            brightness: Some(60),
            theme: Theme::Sakura,
            scale: Some(1.5),
            reduce_motion: true,
            mark_watched: 95,
            private_mode: true,
            episode_alerts: false,
            default_speed: 0,
            auto_skip: false,
            autoplay_next: true,
            romaji_titles: false,
            dim_idle: true,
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
        store.set_setting("boost", "900").unwrap();
        let prefs = Prefs::load(&store);
        assert_eq!((prefs.volume, prefs.brightness), (100, Some(5)));
        assert_eq!(prefs.boost, crate::tune::BOOST_MAX);
    }

    #[test]
    fn there_are_twelve_pages_in_the_order_of_the_list() {
        assert_eq!(Category::ALL.len(), 12);
        assert_eq!(Category::ALL[4].title(), "Network & VPN");
        assert_eq!(Category::ALL[11].title(), "About this PC");
    }

    #[test]
    fn the_torrents_page_has_the_rows_of_the_design_word_for_word() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.select_category(5);
        let page = state.page(&SettingsView {
            torrents: TorrentsView {
                memory: "Automatic · 3.4 GB".into(),
                keep_back: "10%".into(),
                upload: true,
                upload_limit: "No limit".into(),
            },
            ..view(&prefs, &[])
        });
        let titles: Vec<&str> = page.groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["MEMORY", "UPLOAD", "HISTORY"]);
        let rows: Vec<(&str, &str, Option<bool>, bool, bool)> = page
            .groups
            .iter()
            .flat_map(|g| &g.rows)
            .map(|r| {
                (
                    r.title.as_str(),
                    r.value.as_str(),
                    r.switch,
                    r.chevron,
                    r.danger,
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "Memory for torrents",
                    "Automatic · 3.4 GB",
                    None,
                    true,
                    false
                ),
                ("Keep for seeking back", "10%", None, true, false),
                ("Upload while watching", "", Some(true), false, false),
                ("Upload limit", "No limit", None, true, false),
                ("Torrent history", "Last 50 shows", None, true, false),
                ("Clear torrent history", "", None, false, true),
            ]
        );
        assert_eq!(state.items.len(), 6);
    }

    #[test]
    fn each_torrents_row_asks_for_its_own_action() {
        let mut state = SettingsState::new(false, false);
        state.select_category(5);
        state.page(&view(&Prefs::default(), &[]));
        let mut prefs = Prefs::default();
        let actions: Vec<Option<Outcome>> = (0..6).map(|i| state.activate(i, &mut prefs)).collect();
        assert_eq!(
            actions,
            [
                Some(Outcome::Action(Action::TorrentMemory)),
                Some(Outcome::Action(Action::TorrentKeepBack)),
                Some(Outcome::Action(Action::TorrentUpload)),
                Some(Outcome::Action(Action::TorrentUploadLimit)),
                Some(Outcome::Action(Action::OpenTorrentHistory)),
                Some(Outcome::Action(Action::ClearTorrentHistory)),
            ]
        );
    }

    #[test]
    fn a_page_without_rows_shows_no_groups() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let category = Category::Extensions;
        let at = Category::ALL.iter().position(|c| *c == category).unwrap();
        state.select_category(at);
        let page = state.page(&view(&prefs, &[]));
        assert!(page.groups.is_empty(), "{category:?} shows rows");
        assert!(!page.cards);
        assert_eq!(state.nav.index(), 0);
    }

    #[test]
    fn accounts_has_the_sync_rows_and_they_change_prefs() {
        let mut prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let at = Category::ALL
            .iter()
            .position(|c| *c == Category::Accounts)
            .unwrap();
        state.select_category(at);
        let page = state.page(&view(&prefs, &[]));
        assert_eq!(page.groups.len(), 1);
        assert_eq!(page.groups[0].title, "SYNC");
        let titles: Vec<&str> = page.groups[0]
            .rows
            .iter()
            .map(|r| r.title.as_str())
            .collect();
        assert_eq!(
            titles,
            [
                "Lists and scores from",
                "Mark watched at",
                "Private mode",
                "New episode notifications"
            ]
        );
        assert_eq!(page.groups[0].rows[0].value, "AniList");
        assert_eq!(page.groups[0].rows[1].value, "80%");
        let ids: Vec<usize> = page.groups[0].rows.iter().map(|r| r.id).collect();
        assert_eq!(ids, [2, 3, 4, 5]);
        assert_eq!(
            state.activate(0, &mut prefs),
            Some(Outcome::Action(Action::AccountButton(0)))
        );
        assert_eq!(
            state.activate(1, &mut prefs),
            Some(Outcome::Action(Action::AccountButton(1)))
        );
        assert_eq!(
            state.activate(2, &mut prefs),
            Some(Outcome::Action(Action::SwitchPrimary))
        );
        assert_eq!(state.activate(3, &mut prefs), Some(Outcome::PrefsChanged));
        assert_eq!(prefs.mark_watched, 85);
        state.adjust(3, -1, &mut prefs);
        state.adjust(3, -1, &mut prefs);
        assert_eq!(prefs.mark_watched, 75);
        state.activate(4, &mut prefs);
        assert!(prefs.private_mode);
        state.activate(5, &mut prefs);
        assert!(!prefs.episode_alerts);
    }

    #[test]
    fn sync_prefs_survive_the_store() {
        let store = MemoryStore::new();
        let prefs = Prefs {
            mark_watched: 90,
            private_mode: true,
            episode_alerts: false,
            ..Prefs::default()
        };
        assert!(prefs.save(&store));
        let back = Prefs::load(&store);
        assert_eq!(
            (back.mark_watched, back.private_mode, back.episode_alerts),
            (90, true, false)
        );
        store.set_setting("mark_watched", "42").unwrap();
        assert_eq!(Prefs::load(&store).mark_watched, 80);
    }

    #[test]
    fn appearance_has_the_cards_then_the_display_group() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let page = state.page(&view(&prefs, &[]));
        assert!(page.cards);
        assert_eq!(page.groups.len(), 2);
        assert_eq!(page.groups[0].title, "DISPLAY");
        let ids: Vec<usize> = page.groups[0].rows.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![1, 2, 3]);
        assert_eq!(
            page.groups[0]
                .rows
                .iter()
                .map(|r| r.divider)
                .collect::<Vec<_>>(),
            vec![true, true, false]
        );
        assert_eq!(page.groups[1].title, "DATE AND TIME");
        assert_eq!(page.groups[1].rows[0].id, 4);
        assert_eq!(state.nav.index(), 0);
    }

    #[test]
    fn brightness_is_a_stop_only_with_a_backlight() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(true, false);
        state.page(&view(&prefs, &[]));
        assert!(state.items.contains(&Item::Brightness));
        let mut state = SettingsState::new(false, false);
        state.page(&view(&prefs, &[]));
        assert!(!state.items.contains(&Item::Brightness));
    }

    #[test]
    fn the_network_page_lists_the_scan_and_the_cable() {
        let prefs = Prefs::default();
        let mut networks = vec![network("HomeNet"), network("UPC Wi-Free")];
        networks[0].connected = true;
        networks[1].secured = false;
        let mut state = SettingsState::new(false, false);
        state.has_ethernet = true;
        state.select_category(4);
        let page = state.page(&view(&prefs, &networks));
        assert_eq!(page.groups.len(), 2);
        let first = &page.groups[0].rows;
        assert_eq!(first[0].title, "HomeNet");
        assert!(first[0].accent && first[0].tag == "Connected" && first[0].trailing_icon == "lock");
        assert_eq!(first[1].sub, "Open network");
        assert!(first[1].trailing_icon.is_empty());
        assert_eq!(page.groups[1].title, "ETHERNET");
        assert_eq!(page.groups[1].rows[0].sub, "Cable not connected");
        assert_eq!(state.items.len(), 3);
        assert_eq!(
            state.activate(1, &mut Prefs::default()),
            Some(Outcome::Network(1))
        );
        assert_eq!(state.activate(2, &mut Prefs::default()), None);
    }

    #[test]
    fn a_machine_without_a_port_has_no_ethernet_group() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.has_ethernet = false;
        state.select_category(4);
        let page = state.page(&view(&prefs, &[network("HomeNet")]));
        assert_eq!(page.groups.len(), 1);
        assert_eq!(page.groups[0].rows[0].title, "HomeNet");
    }

    #[test]
    fn an_empty_scan_leaves_only_the_cable() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.has_ethernet = true;
        state.select_category(4);
        let page = state.page(&view(&prefs, &[]));
        assert_eq!(page.groups.len(), 1);
        assert_eq!(page.groups[0].title, "ETHERNET");
    }

    #[test]
    fn the_stops_follow_the_rows_when_the_scan_changes() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.has_ethernet = true;
        state.select_category(4);
        let many = vec![network("a"), network("b"), network("c")];
        state.page(&view(&prefs, &many));
        state.nav.end();
        assert_eq!(state.nav.index(), 3);
        state.page(&view(&prefs, &many[..1]));
        assert_eq!(state.nav.index(), 1);
        assert_eq!(state.items.len(), 2);
    }

    #[test]
    fn look_rows_cycle_and_wrap() {
        let mut state = SettingsState::new(false, false);
        let mut prefs = Prefs::default();
        let theme = at(&mut state, Item::Theme, &[]);
        state.activate(theme, &mut prefs);
        assert_eq!(prefs.theme, Theme::Midnight);
        state.adjust(theme, -1, &mut prefs);
        state.adjust(theme, -1, &mut prefs);
        assert_eq!(prefs.theme, Theme::Pastel);
        let scale = at(&mut state, Item::Scale, &[]);
        assert_eq!(prefs.scale, None);
        state.adjust(scale, -1, &mut prefs);
        assert_eq!(prefs.scale, Some(2.0));
        state.activate(scale, &mut prefs);
        assert_eq!(prefs.scale, None);
        let motion = at(&mut state, Item::ReduceMotion, &[]);
        state.activate(motion, &mut prefs);
        assert!(prefs.reduce_motion);
    }

    #[test]
    fn rows_open_screens_or_change_in_place() {
        let mut state = SettingsState::new(true, true);
        let mut prefs = Prefs::default();
        let i = at(&mut state, Item::Keyboard, &[]);
        assert_eq!(
            state.activate(i, &mut prefs),
            Some(Outcome::Action(Action::OpenKeyboard))
        );
        let i = at(&mut state, Item::Subtitles, &[]);
        assert_eq!(state.activate(i, &mut prefs), Some(Outcome::PrefsChanged));
        assert!(!prefs.subtitles);
        let i = at(&mut state, Item::Eject, &[]);
        assert_eq!(
            state.activate(i, &mut prefs),
            Some(Outcome::Action(Action::EjectStick))
        );
        let i = at(&mut state, Item::Data, &[]);
        assert_eq!(state.activate(i, &mut prefs), None);
        assert_eq!(state.activate(99, &mut prefs), None);
    }

    #[test]
    fn forgetting_needs_two_presses_and_any_other_row_cancels_it() {
        let mut state = SettingsState::new(false, true);
        let mut prefs = Prefs::default();
        let forget = at(&mut state, Item::Forget, &[]);
        assert_eq!(state.activate(forget, &mut prefs), None);
        assert!(state.confirm_forget);
        let asking = SettingsView {
            confirm_forget: true,
            ..view(&prefs, &[])
        };
        let page = state.page(&asking);
        let row = page
            .groups
            .iter()
            .flat_map(|g| &g.rows)
            .find(|r| r.id == forget)
            .unwrap();
        assert!(row.title.starts_with("Press again"));
        state.activate(0, &mut prefs);
        assert!(!state.confirm_forget);
        let forget = at(&mut state, Item::Forget, &[]);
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
        let i = at(&mut state, Item::Volume, &[]);
        assert_eq!(state.adjust(i, 1, &mut prefs), Adjusted::Prefs);
        assert_eq!((prefs.volume, prefs.muted), (100, false));
        let i = at(&mut state, Item::Brightness, &[]);
        assert_eq!(state.adjust(i, -1, &mut prefs), Adjusted::Brightness(-10));
        let i = at(&mut state, Item::Folders, &[]);
        assert_eq!(state.adjust(i, 1, &mut prefs), Adjusted::Nothing);
    }

    #[test]
    fn data_notices_say_what_happened() {
        assert_eq!(DataState::Stick.notice(), "");
        assert_eq!(DataState::Desktop.notice(), "");
        assert!(DataState::Removed.notice().contains("removed"));
        assert!(DataState::Ejected.notice().contains("ejected"));
        assert!(DataState::NoRoom.notice().contains("No room"));
        assert!(DataState::Failed.notice().contains("Could not open"));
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

    #[test]
    fn about_lists_the_paired_pcs_only_while_developer_mode_is_on() {
        let mut prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let about = Category::ALL
            .iter()
            .position(|c| *c == Category::About)
            .unwrap();
        state.select_category(about);
        let names = ["desk".to_owned(), "laptop".to_owned()];
        let mut v = view(&prefs, &[]);
        v.dev_paired = &names;
        state.page(&v);
        assert!(!state.items.contains(&Item::DevPaired(0)));
        v.developer = true;
        let page = state.page(&v);
        let group = page.groups.iter().find(|g| g.title == "PAIRED").unwrap();
        let titles: Vec<&str> = group.rows.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["desk", "laptop"]);
        assert_eq!(group.rows[1].action_icon, "trash-2");
        let second = state
            .items
            .iter()
            .position(|i| *i == Item::DevPaired(1))
            .unwrap();
        assert_eq!(
            state.activate(second, &mut prefs),
            Some(Outcome::Action(Action::ForgetPairing(1)))
        );
    }
}
