use crate::buttons::DeviceButtons;
use crate::data_state::DataState;
use crate::prefs::Prefs;
use crate::screen::Action;
use mio_extensions::{RepositoryInfo, SourceInfo};
use mio_system::audio::Output;
use mio_system::wifi::Network;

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
            Category::Network => "Network",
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
    ScreenMap,
    ScreenIdentify,
    ScreenRole,
    ScreenSize,
    ScreenRate,
    ScreenMain,
    Theme,
    Scale,
    Brightness,
    NightLight,
    NightWarmth,
    NightSchedule,
    NightFrom,
    NightTo,
    Timezone,
    Clock24h,
    ReduceMotion,
    TitleLanguage,
    DimIdle,
    DimFiller,
    SkipFiller,
    HiddenShows,
    Subtitles,
    Volume,
    Output(usize),
    PauseOnDisconnect,
    VolumeStep,
    VolumeBoost,
    AudioEvener,
    Developer,
    DevControl,
    DevPaired(usize),
    BtRadio,
    BtRefresh,
    BtMissing,
    DevButtons,
    DevButton(usize),
    DevDelay,
    DevVolume,
    DevConnect,
    DevForget,
    WifiRadio,
    BtPaired(usize),
    BtFound(usize),
    PadPaired(usize),
    PadScan,
    PadFound(usize),
    Network(usize),
    JoinHidden,
    VpnProfile(usize),
    VpnScope,
    VpnKillSwitch,
    VpnImport,
    Wired,
    Pppoe,
    Keyboard,
    TouchGestures,
    ScrollOrientation,
    Gamepad(usize),
    NoGamepad,
    PadButton(usize),
    PadReset,
    Folders,
    Data,
    Eject,
    Forget,
    Version,
    Screen,
    Model,
    Processor,
    Memory,
    Graphics,
    Licences,
    Licence(usize),
    StickSpace,
    StickPartitions,
    Partition(crate::partitions::PartAction),
    ClearCache,
    ShareCache,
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
    MalAdult,
    EpisodeAlerts,
    DefaultSpeed,
    AutoSkip,
    AutoplayNext,
    OpenEpisode,
    FrameSync,
    Countdown,
    AudioLanguage,
    SubtitleLanguage,
    LowBatteryThumbs,
    SubSize,
    SubPosition,
    SubColor,
    SubBackground,
    KeepStyling,
    AniSkip,
    GuessChapters,
    Update(crate::updates::Button),
    UpdateVersion,
    UpdateCheck,
    UpdateDownload,
    UpdateChannel,
    UpdatePrevious,
    UpdateFeed,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    PrefsChanged,
    Choose(Item),
    Device(DevicePick),
    Action(Action),
    Network(usize),
    Output(usize),
    Bluetooth(BtPick),
    Pad(PadPick),
    WifiRadio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadPick {
    Open(usize),
    Button(usize),
    Reset,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PadPage {
    pub name: String,
    pub family: mio_system::pad::Family,
    pub map: crate::padmap::PadMap,
    pub listening: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtPick {
    Radio,
    Refresh,
    Paired(usize),
    Found(usize),
    Scan,
    Pad(usize),
    PadFound(usize),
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
    pub value: String,
    pub busy: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct BtView {
    pub present: bool,
    pub powered: bool,
    pub searching: bool,
    pub busy: bool,
    pub paired: Vec<BtRow>,
    pub found: Vec<BtRow>,
    pub firmware_missing: String,
    pub device: Option<BtDevice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adjusted {
    Nothing,
    Toggle,
    Kept,
    Prefs,
    Brightness(i32),
    Device(DevicePick, i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevicePick {
    Buttons,
    Button(usize),
    Delay,
    Volume,
    Connect,
    Forget,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct BtDevice {
    pub name: String,
    pub connected: bool,
    pub busy: bool,
    pub battery: Option<u8>,
    pub buttons: DeviceButtons,
    pub delay_ms: i32,
    pub latency_ms: Option<u32>,
    pub volume: u8,
}

pub struct SettingsView<'a> {
    pub prefs: &'a Prefs,
    pub folders: usize,
    pub data: DataState,
    pub brightness: Option<u8>,
    pub layout: &'a str,
    pub timezone: &'a str,
    pub screen: &'a str,
    pub scale: f32,
    pub scale_cap: f32,
    pub networks: &'a [Network],
    pub link: mio_system::wifi::Link,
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
    pub developer_pending: bool,
    pub dev_paired: &'a [String],
    pub remote_control: bool,
    pub primary: &'a str,
    pub system: &'a SystemInfo,
    pub updates: &'a crate::updates::UpdatesView,
    pub vpn: &'a crate::vpn::VpnView,
    pub pppoe: &'a crate::pppoe_form::PppoeView,
    pub gamepads: &'a [crate::bluetooth::GamepadRow],
    pub pads: &'a crate::bluetooth::PadsView,
    pub pad_page: Option<&'a PadPage>,
    pub mal: bool,
    pub screens: Option<&'a ScreensView>,
    pub partitions_allowed: bool,
    pub partitions: Option<&'a crate::partitions::PartitionsView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreensView {
    pub name: String,
    pub mode: String,
    pub role: &'static str,
    pub main: bool,
    pub size: Option<String>,
    pub rate: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScreenRows {
    pub map: usize,
    pub identify: usize,
    pub rows: Vec<PageRow>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SystemInfo {
    pub model: String,
    pub processor: String,
    pub memory: String,
    pub graphics: String,
    pub stick: Option<(String, f32)>,
    pub stick_other: String,
    pub saved: String,
    pub cache: String,
}

pub const LICENCES: [(&str, &str); 11] = [
    ("Mio", "GPL-3.0"),
    ("Slint", "GPL-3.0"),
    ("mpv and libmpv", "GPL-2.0 or later"),
    ("FFmpeg", "GPL-2.0 or later"),
    ("librqbit", "Apache-2.0"),
    ("wlroots", "MIT"),
    ("cage", "MIT"),
    ("dislocker", "GPL-2.0 or later"),
    ("Debian", "Free software licences (DFSG)"),
    ("M PLUS 2", "SIL Open Font License 1.1"),
    ("Lucide icons", "ISC"),
];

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
    pub picture: String,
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
    pub swatches: bool,
    pub swatch: usize,
    pub bar: Option<f32>,
    pub divider: bool,
    pub action_icon: &'static str,
    pub locked: bool,
    pub danger: bool,
    pub button: &'static str,
    pub button_icon: &'static str,
}

impl PageRow {
    pub(super) fn label(self, icon: &'static str, title: &str) -> Self {
        Self {
            icon,
            title: title.into(),
            ..self
        }
    }

    pub(super) fn value(self, icon: &'static str, title: &str, value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            ..self.label(icon, title)
        }
    }

    pub(super) fn link(self, icon: &'static str, title: &str, value: impl Into<String>) -> Self {
        Self {
            chevron: true,
            ..self.value(icon, title, value)
        }
    }

    pub(super) fn toggle(self, icon: &'static str, title: &str, on: bool) -> Self {
        Self {
            switch: Some(on),
            ..self.label(icon, title)
        }
    }

    pub(super) fn slider(self, icon: &'static str, title: &str, slider: f32) -> Self {
        Self {
            slider: Some(slider),
            ..self.label(icon, title)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PageGroup {
    pub title: String,
    pub detail: String,
    pub switch: Option<(usize, bool)>,
    pub rows: Vec<PageRow>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PadCallout {
    pub id: usize,
    pub glyph: crate::pad::Glyph,
    pub label: &'static str,
    pub sub: &'static str,
    pub moved: bool,
    pub listening: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PadDiagram {
    pub family: mio_system::pad::Family,
    pub callouts: Vec<PadCallout>,
    pub listening: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Page {
    pub pad: Option<PadDiagram>,
    pub device: Option<BtDevice>,
    pub cards: bool,
    pub theme: usize,
    pub part_ids: Vec<Vec<usize>>,
    pub screens: Option<ScreenRows>,
    pub groups: Vec<PageGroup>,
    pub checking: bool,
    pub update: Option<crate::updates::Header>,
}
