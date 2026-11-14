use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mio_core::library::build_library;
use mio_core::media::FileEntry;
use mio_sources::drives::Place;
use mio_sources::local;

#[derive(Debug, Clone, PartialEq)]
pub struct Folder {
    pub name: String,
    pub path: PathBuf,
    pub videos: usize,
    pub shows: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Drive {
    pub name: String,
    pub path: PathBuf,
    pub detail: String,
    pub locked: bool,
    pub videos: usize,
    pub folders: Vec<Folder>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeRow {
    Drive(usize),
    Folder(usize, usize),
}

pub fn scan(place: Place, depth: usize) -> Drive {
    let files = if place.locked {
        Vec::new()
    } else {
        local::scan_videos(&place.path, depth)
    };
    let videos = files.len();
    Drive {
        folders: group_folders(&place.path, files),
        name: place.name,
        path: place.path,
        detail: place.detail,
        locked: place.locked,
        videos,
    }
}

pub fn group_folders(root: &Path, files: Vec<FileEntry>) -> Vec<Folder> {
    let mut groups: BTreeMap<String, Vec<FileEntry>> = BTreeMap::new();
    for file in files {
        let Ok(rest) = file.path.strip_prefix(root) else {
            continue;
        };
        let mut parts = rest.components();
        let (Some(top), Some(_)) = (parts.next(), parts.next()) else {
            continue;
        };
        let name = top.as_os_str().to_string_lossy().into_owned();
        groups.entry(name).or_default().push(file);
    }
    groups
        .into_iter()
        .map(|(name, files)| Folder {
            path: root.join(&name),
            videos: files.len(),
            shows: build_library(files).series.len(),
            name,
        })
        .collect()
}

pub fn tree(drives: &[Drive]) -> Vec<TreeRow> {
    drives
        .iter()
        .enumerate()
        .flat_map(|(d, drive)| {
            std::iter::once(TreeRow::Drive(d))
                .chain((0..drive.folders.len()).map(move |f| TreeRow::Folder(d, f)))
        })
        .collect()
}

fn roots(drives: &[Drive]) -> BTreeSet<PathBuf> {
    drives
        .iter()
        .filter(|d| !d.locked)
        .map(|d| d.path.clone())
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pick {
    pub everything: bool,
    pub chosen: BTreeSet<PathBuf>,
}

impl Pick {
    pub fn new(folders: Vec<PathBuf>, drives: &[Drive]) -> Self {
        let chosen: BTreeSet<PathBuf> = folders.into_iter().collect();
        Self {
            everything: chosen.is_empty() || chosen == roots(drives),
            chosen,
        }
    }

    pub fn checked(&self, path: &Path, drive: &Drive) -> bool {
        self.chosen.contains(path) || self.chosen.contains(&drive.path)
    }

    pub fn toggle(&mut self, drives: &[Drive], row: TreeRow) {
        match row {
            TreeRow::Drive(d) => {
                let Some(drive) = drives.get(d).filter(|d| !d.locked) else {
                    return;
                };
                for folder in &drive.folders {
                    self.chosen.remove(&folder.path);
                }
                if !self.chosen.remove(&drive.path) {
                    self.chosen.insert(drive.path.clone());
                }
            }
            TreeRow::Folder(d, f) => {
                let Some(drive) = drives.get(d) else { return };
                let Some(folder) = drive.folders.get(f) else {
                    return;
                };
                if self.chosen.remove(&drive.path) {
                    self.chosen.extend(
                        drive
                            .folders
                            .iter()
                            .filter(|o| o.path != folder.path)
                            .map(|o| o.path.clone()),
                    );
                } else if !self.chosen.remove(&folder.path) {
                    self.chosen.insert(folder.path.clone());
                }
            }
        }
    }

    pub fn folders(&self, drives: &[Drive]) -> Vec<PathBuf> {
        if self.everything {
            roots(drives).into_iter().collect()
        } else {
            self.chosen.iter().cloned().collect()
        }
    }

    pub fn videos(&self, drives: &[Drive]) -> usize {
        drives
            .iter()
            .map(|d| {
                if self.everything || self.chosen.contains(&d.path) {
                    d.videos
                } else {
                    d.folders
                        .iter()
                        .filter(|f| self.chosen.contains(&f.path))
                        .map(|f| f.videos)
                        .sum()
                }
            })
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> FileEntry {
        FileEntry {
            path: PathBuf::from(path),
            size: 1,
            modified: 0,
        }
    }

    fn drive(path: &str, folders: &[(&str, usize)], locked: bool) -> Drive {
        Drive {
            name: path.into(),
            path: PathBuf::from(path),
            detail: String::new(),
            locked,
            videos: folders.iter().map(|(_, n)| n).sum(),
            folders: folders
                .iter()
                .map(|(name, videos)| Folder {
                    name: (*name).into(),
                    path: Path::new(path).join(name),
                    videos: *videos,
                    shows: 1,
                })
                .collect(),
        }
    }

    #[test]
    fn videos_are_grouped_by_their_top_folder_with_show_counts() {
        let files = vec![
            file("/d/Anime/Frieren/Frieren - 01.mkv"),
            file("/d/Anime/Frieren/Frieren - 02.mkv"),
            file("/d/Anime/Bocchi - 01.mkv"),
            file("/d/Movies/Your Name.mkv"),
            file("/d/loose.mkv"),
        ];
        let folders = group_folders(Path::new("/d"), files);
        let summary: Vec<_> = folders
            .iter()
            .map(|f| (f.name.as_str(), f.videos, f.shows))
            .collect();
        assert_eq!(summary, [("Anime", 3, 2), ("Movies", 1, 1)]);
        assert_eq!(folders[0].path, PathBuf::from("/d/Anime"));
    }

    #[test]
    fn everything_is_picked_on_a_new_machine_or_when_every_drive_is_a_folder() {
        let drives = vec![drive("/a", &[("x", 2)], false), drive("/c", &[], true)];
        assert!(Pick::new(Vec::new(), &drives).everything);
        assert!(Pick::new(vec![PathBuf::from("/a")], &drives).everything);
        assert!(!Pick::new(vec![PathBuf::from("/a/x")], &drives).everything);
        assert_eq!(
            Pick::new(Vec::new(), &drives).folders(&drives),
            [PathBuf::from("/a")]
        );
    }

    #[test]
    fn a_drive_checkbox_takes_its_folders_and_a_folder_splits_it_again() {
        let drives = vec![drive("/a", &[("x", 2), ("y", 3)], false)];
        let mut pick = Pick::new(vec![PathBuf::from("/a/x")], &drives);
        pick.toggle(&drives, TreeRow::Drive(0));
        assert_eq!(pick.chosen, BTreeSet::from([PathBuf::from("/a")]));
        assert!(pick.checked(Path::new("/a/y"), &drives[0]));
        assert_eq!(pick.videos(&drives), 5);
        pick.toggle(&drives, TreeRow::Folder(0, 0));
        assert_eq!(pick.chosen, BTreeSet::from([PathBuf::from("/a/y")]));
        assert_eq!(pick.videos(&drives), 3);
        pick.toggle(&drives, TreeRow::Folder(0, 1));
        assert!(pick.chosen.is_empty());
    }

    #[test]
    fn a_locked_drive_cannot_be_picked() {
        let drives = vec![drive("/c", &[], true)];
        let mut pick = Pick::default();
        pick.toggle(&drives, TreeRow::Drive(0));
        assert!(pick.chosen.is_empty());
        assert_eq!(tree(&drives), [TreeRow::Drive(0)]);
    }
}
