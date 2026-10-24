use std::path::Path;

use crate::media::FileEntry;
use crate::parse::ParsedName;

#[derive(Debug, Clone, PartialEq)]
pub struct Episode {
    pub file: FileEntry,
    pub parsed: ParsedName,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub key: String,
    pub title: String,
    pub episodes: Vec<Episode>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Library {
    pub series: Vec<Series>,
}

pub fn is_video_file(path: &Path) -> bool {
    todo!("{path:?}")
}

pub fn series_key(title: &str) -> String {
    todo!("{title}")
}

pub fn build_library(files: impl IntoIterator<Item = FileEntry>) -> Library {
    let _ = files.into_iter();
    todo!()
}

impl Series {
    pub fn next_after(&self, current: &Path) -> Option<&Episode> {
        todo!("{current:?}")
    }
}
