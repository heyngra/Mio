use std::path::{Path, PathBuf};

use mio_core::media::MediaKey;
use mio_core::resume::{Progress, ResumeState, classify};
use mio_sources::drives::Place;
use mio_sources::local::{self, DirEntry, EntryKind};
use mio_store::Store;

use crate::nav::ListNav;
use crate::screen::{Action, BrowseMode};

#[derive(Debug, Clone, PartialEq)]
pub enum Location {
    Places,
    Dir(PathBuf),
}

pub struct BrowserState {
    pub mode: BrowseMode,
    pub location: Location,
    pub places: Vec<Place>,
    pub entries: Vec<DirEntry>,
    pub nav: ListNav,
    pub error: Option<String>,
    pub mounting: bool,
}

impl BrowserState {
    pub fn new(mode: BrowseMode, places: Vec<Place>) -> Self {
        let mut state = Self {
            mode,
            location: Location::Places,
            places,
            entries: Vec::new(),
            nav: ListNav::default(),
            error: None,
            mounting: false,
        };
        state.refresh_nav();
        state
    }

    pub fn set_places(&mut self, places: Vec<Place>) {
        self.places = places;
        if self.location == Location::Places {
            self.refresh_nav();
        }
    }

    pub fn row_count(&self) -> usize {
        match &self.location {
            Location::Places => self.places.len(),
            Location::Dir(_) => self.entries.len(),
        }
    }

    fn refresh_nav(&mut self) {
        let keep = self.nav.index();
        self.nav = ListNav::new(self.row_count());
        self.nav.select(keep);
    }

    pub fn enter_dir(&mut self, dir: PathBuf) {
        match local::list_dir(&dir) {
            Ok(entries) => {
                self.entries = entries;
                self.error = None;
            }
            Err(e) => {
                self.entries.clear();
                self.error = Some(e.to_string());
            }
        }
        self.location = Location::Dir(dir);
        self.nav = ListNav::new(self.row_count());
    }

    pub fn go_up(&mut self) -> bool {
        let parent = match &self.location {
            Location::Places => return false,
            Location::Dir(dir) => parent_of(dir, &self.places),
        };
        match parent {
            Some(p) => self.enter_dir(p),
            None => {
                self.location = Location::Places;
                self.error = None;
                self.refresh_nav();
            }
        }
        true
    }

    pub fn current_dir(&self) -> Option<&Path> {
        match &self.location {
            Location::Dir(d) => Some(d),
            Location::Places => None,
        }
    }

    pub fn crumbs(&self) -> Vec<(String, PathBuf)> {
        let Some(dir) = self.current_dir() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let root = self
            .places
            .iter()
            .filter(|p| dir.starts_with(&p.path))
            .max_by_key(|p| p.path.components().count());
        if let Some(place) = root {
            out.push((place.name.clone(), place.path.clone()));
            if let Ok(tail) = dir.strip_prefix(&place.path) {
                let mut at = place.path.clone();
                for part in tail.components() {
                    at.push(part.as_os_str());
                    out.push((part.as_os_str().to_string_lossy().into_owned(), at.clone()));
                }
            }
            return out;
        }
        out.push((dir.to_string_lossy().into_owned(), dir.to_path_buf()));
        out
    }

    pub fn watch_state(&self, index: usize, store: &dyn Store) -> (String, String) {
        let Some(entry) = self.entries.get(index) else {
            return (String::new(), String::new());
        };
        if entry.kind != EntryKind::Video {
            return (String::new(), String::new());
        }
        let key = MediaKey::from_path(&entry.path);
        let record = store.watch(&key).ok().flatten();
        let progress = record.map(|r| Progress {
            position: r.position,
            duration: r.duration,
        });
        match classify(progress) {
            ResumeState::Watched => (String::new(), "ok".to_string()),
            ResumeState::InProgress { .. } => {
                let left = progress.map_or(0.0, |p| (p.duration - p.position).max(0.0));
                (crate::fmt::left(left), "accent".to_string())
            }
            ResumeState::Unwatched => (String::new(), String::new()),
        }
    }

    pub fn activate(&mut self, index: usize) -> Option<Action> {
        match &self.location {
            Location::Places => {
                let place = self.places.get(index).filter(|p| !p.locked)?;
                let path = place.path.clone();
                self.enter_dir(path);
                None
            }
            Location::Dir(_) => {
                let entry = self.entries.get(index)?.clone();
                match entry.kind {
                    EntryKind::Dir => {
                        self.enter_dir(entry.path);
                        None
                    }
                    EntryKind::Video if self.mode == BrowseMode::Play => Some(Action::Play {
                        path: entry.path,
                        series: None,
                    }),
                    EntryKind::Other
                        if self.mode == BrowseMode::PickTorrent && is_torrent_file(&entry.path) =>
                    {
                        Some(Action::PickTorrent(entry.path))
                    }
                    _ => None,
                }
            }
        }
    }
}

fn is_torrent_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("torrent"))
}

fn parent_of(dir: &Path, places: &[Place]) -> Option<PathBuf> {
    if places.iter().any(|p| p.path == dir) {
        return None;
    }
    dir.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_store::MemoryStore;

    fn place(name: &str, path: &str) -> Place {
        Place {
            name: name.into(),
            path: PathBuf::from(path),
            locked: false,
            detail: String::new(),
            used: None,
        }
    }

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(human_size(12), "12 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(5 * 1024 * 1024 * 1024), "5.0 GB");
    }

    #[test]
    fn up_from_a_place_root_goes_back_to_places() {
        let places = vec![place("Disk", "/mnt/disk")];
        assert_eq!(parent_of(Path::new("/mnt/disk"), &places), None);
        assert_eq!(
            parent_of(Path::new("/mnt/disk/a"), &places),
            Some(PathBuf::from("/mnt/disk"))
        );
    }

    #[test]
    fn the_breadcrumb_starts_at_the_matching_place() {
        let places = vec![
            place("Disk", "/mnt/disk"),
            place("Anime", "/mnt/disk/anime"),
        ];
        let mut state = BrowserState::new(BrowseMode::Play, places);
        state.enter_dir(PathBuf::from("/mnt/disk/anime/Shows"));
        let crumbs: Vec<String> = state.crumbs().into_iter().map(|(name, _)| name).collect();
        assert_eq!(crumbs, ["Anime", "Shows"]);
        let crumbs = state.crumbs();
        assert_eq!(crumbs[0].1, PathBuf::from("/mnt/disk/anime"));
    }

    #[test]
    fn browsing_a_real_directory() {
        let dir = std::env::temp_dir().join(format!("mio-ui-browser-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("[G] Show - 01.mkv"), b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();

        let mut state =
            BrowserState::new(BrowseMode::Play, vec![place("tmp", dir.to_str().unwrap())]);
        assert_eq!(state.row_count(), 1);
        assert!(state.activate(0).is_none());
        assert_eq!(state.row_count(), 3);
        assert!(state.activate(0).is_none());
        assert_eq!(state.current_dir().unwrap(), dir.join("sub"));
        assert!(state.go_up());
        let play = state
            .entries
            .iter()
            .position(|e| e.name.ends_with(".mkv"))
            .and_then(|i| state.activate(i));
        assert_eq!(
            play,
            Some(Action::Play {
                path: dir.join("[G] Show - 01.mkv"),
                series: None
            })
        );
        assert!(state.go_up());
        assert!(!state.go_up());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn picking_a_folder_does_not_start_a_video() {
        let dir = std::env::temp_dir().join(format!("mio-ui-pick-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("episode.mkv"), b"x").unwrap();
        let mut state = BrowserState::new(
            BrowseMode::PickFolder,
            vec![place("tmp", dir.to_str().unwrap())],
        );
        assert!(state.activate(0).is_none());
        assert_eq!(state.activate(0), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_started_file_says_how_much_is_left() {
        let dir = std::env::temp_dir().join(format!("mio-ui-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("episode.mkv");
        std::fs::write(&path, b"x").unwrap();
        let store = MemoryStore::new();
        store
            .save_watch(&mio_store::WatchRecord {
                key: MediaKey::from_path(&path),
                title: "episode".into(),
                position: 300.0,
                duration: 1400.0,
                updated_at: 1,
            })
            .unwrap();
        let mut state =
            BrowserState::new(BrowseMode::Play, vec![place("tmp", dir.to_str().unwrap())]);
        state.activate(0);
        let entry = state
            .entries
            .iter()
            .position(|e| e.name == "episode.mkv")
            .unwrap();
        assert_eq!(
            state.watch_state(entry, &store),
            ("18 min left".into(), "accent".into())
        );
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        state.enter_dir(dir.clone());
        let other = state
            .entries
            .iter()
            .position(|e| e.name == "notes.txt")
            .unwrap();
        assert_eq!(state.watch_state(other, &store), ("".into(), "".into()));
        std::fs::remove_dir_all(&dir).ok();
    }
}
