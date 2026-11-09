use std::path::PathBuf;

use mio_system::Power;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Search,
    Library,
    Schedule,
    Torrents,
    Series,
    Preview,
    Shows,
    Browser,
    Settings,
    Folders,
    Wifi,
    Keyboard,
    Theme,
    SignInStep,
    Timezone,
    ExtensionSource,
    ExtensionChoice,
    Player,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowseMode {
    Play,
    PickFolder,
    PickTorrent,
    PickSubtitle,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Play {
        path: PathBuf,
        series: Option<usize>,
    },
    OpenSeries(usize),
    Find {
        show: i64,
        episode: u32,
        auto: bool,
    },
    OpenShow(i64),
    MarkSeriesWatched(usize),
    OpenBrowser(BrowseMode),
    LoadSubtitle(std::path::PathBuf),
    OpenSettings,
    OpenFolders,
    OpenKeyboard,
    OpenTimezone,
    CheckExtensionUpdates,
    AddRepository,
    OpenExtension(usize),
    RemoveRepository(usize),
    TorrentMemory,
    TorrentKeepBack,
    TorrentUpload,
    TorrentUploadLimit,
    OpenTorrentHistory,
    ClearTorrentHistory,
    ConfirmClearTorrentHistory,
    UndoDeleteShow,
    SelectLayout(&'static str),
    EjectStick,
    SelectOutput(String),
    PauseOnDisconnect,
    DeveloperMode,
    InstallUpdate,
    DeclineUpdate,
    HideUpdateProgress,
    #[cfg_attr(not(unix), allow(dead_code))]
    AcceptPair,
    #[cfg_attr(not(unix), allow(dead_code))]
    DeclinePair,
    ForgetPairing(usize),
    RemoteControl,
    SwitchPrimary,
    SignIn(usize),
    AccountButton(usize),
    ListMove,
    ConfirmRemoteControl,
    ForgetDevice,
    RescanWifi,
    ForgetNetwork,
    OnboardingNext,
    AddFolder(PathBuf),
    PickTorrent(PathBuf),
    RemoveFolder(PathBuf),
    RefreshDrives,
    Search,
    Power(Power),
    Back,
    Quit,
}
