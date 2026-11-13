use crate::nav::ListNav;
use crate::rows::Row;
use crate::screen::Action;
use std::path::PathBuf;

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
