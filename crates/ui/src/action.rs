use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowseMode {
    Play,
    PickFolder,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Play { path: PathBuf, series: Option<usize> },
    OpenSeries(usize),
    OpenBrowser(BrowseMode),
    AddFolder(PathBuf),
    RefreshDrives,
    Back,
    Quit,
}
