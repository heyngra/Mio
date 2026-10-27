use std::path::PathBuf;

use animeos_system::Power;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Search,
    Library,
    Schedule,
    Torrents,
    Series,
    Browser,
    Settings,
    Folders,
    Wifi,
    Keyboard,
    Theme,
    Timezone,
    Player,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowseMode {
    Play,
    PickFolder,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Play {
        path: PathBuf,
        series: Option<usize>,
    },
    OpenSeries(usize),
    MarkSeriesWatched(usize),
    OpenBrowser(BrowseMode),
    OpenSettings,
    OpenFolders,
    OpenKeyboard,
    OpenTimezone,
    SelectTimezone(usize),
    SelectLayout(&'static str),
    EjectStick,
    ForgetDevice,
    RescanWifi,
    ForgetNetwork,
    OnboardingNext,
    AddFolder(PathBuf),
    RemoveFolder(PathBuf),
    RefreshDrives,
    Search,
    Power(Power),
    Back,
    Quit,
}
