use std::path::{Path, PathBuf};

use animeos_sources::drives::Place;
use animeos_sources::local::{self, DirEntry, EntryKind};
use egui::Ui;

use crate::action::{Action, BrowseMode};
use crate::nav::{Keys, ListNav};
use crate::theme;
use crate::widgets::{self, Row};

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

    pub fn rows(&self) -> usize {
        match &self.location {
            Location::Places => self.places.len(),
            Location::Dir(_) => self.entries.len() + 1,
        }
    }

    fn refresh_nav(&mut self) {
        self.nav = ListNav::new(self.rows());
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
        self.refresh_nav();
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

    fn activate(&mut self, index: usize) -> Option<Action> {
        match &self.location {
            Location::Places => {
                let path = self.places.get(index)?.path.clone();
                self.enter_dir(path);
                None
            }
            Location::Dir(_) => {
                if index == 0 {
                    self.go_up();
                    return None;
                }
                let entry = self.entries.get(index - 1)?.clone();
                match entry.kind {
                    EntryKind::Dir => {
                        self.enter_dir(entry.path);
                        None
                    }
                    EntryKind::Video => Some(Action::Play { path: entry.path, series: None }),
                    EntryKind::Other => None,
                }
            }
        }
    }
}

fn parent_of(dir: &Path, places: &[Place]) -> Option<PathBuf> {
    if places.iter().any(|p| p.path == dir) {
        return None;
    }
    dir.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf)
}

pub fn show(ui: &mut Ui, state: &mut BrowserState, keys: &Keys, add_key: bool) -> Option<Action> {
    let moved = keys.apply(&mut state.nav);
    let mut action = None;
    if keys.back && !state.go_up() {
        action = Some(Action::Back);
    }
    if keys.enter {
        let index = state.nav.index();
        action = state.activate(index).or(action);
    }
    if add_key && let Some(dir) = state.current_dir() {
        action = Some(Action::AddFolder(dir.to_path_buf()));
    }
    let selected = state.nav.index();
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Back").clicked() {
                action = Some(Action::Back);
            }
            if ui.button("Refresh drives").clicked() {
                action = Some(Action::RefreshDrives);
            }
            if let Some(dir) = state.current_dir()
                && ui.button("Add this folder to library (A)").clicked()
            {
                action = Some(Action::AddFolder(dir.to_path_buf()));
            }
        });
        let title = match (&state.location, state.mode) {
            (Location::Places, BrowseMode::PickFolder) => "Pick a folder".to_string(),
            (Location::Places, BrowseMode::Play) => "Files and drives".to_string(),
            (Location::Dir(d), _) => d.display().to_string(),
        };
        ui.label(egui::RichText::new(title).heading().color(theme::TEXT));
        if state.mounting {
            widgets::note(ui, "Looking for drives...");
        }
        if let Some(error) = &state.error {
            ui.colored_label(theme::WARN, error);
        }
        let mut clicked = None;
        match &state.location {
            Location::Places => {
                for (i, place) in state.places.iter().enumerate() {
                    let path = place.path.display().to_string();
                    let response = widgets::row(ui, i == selected, moved, Row::new(&place.name).subtitle(&path));
                    if response.clicked() {
                        clicked = Some(i);
                    }
                }
                if state.places.is_empty() {
                    widgets::note(ui, "No drives found. Plug one in and choose Refresh drives.");
                }
            }
            Location::Dir(_) => {
                if widgets::row(ui, selected == 0, moved, Row::new("..")).clicked() {
                    clicked = Some(0);
                }
                for (i, entry) in state.entries.iter().enumerate() {
                    let row_index = i + 1;
                    let (marker, trailing) = match entry.kind {
                        EntryKind::Dir => (theme::ACCENT, String::new()),
                        EntryKind::Video => (theme::DONE, human_size(entry.size)),
                        EntryKind::Other => (theme::DIM, human_size(entry.size)),
                    };
                    let mut row = Row::new(&entry.name).marker(marker);
                    if !trailing.is_empty() {
                        row = row.trailing(&trailing);
                    }
                    if widgets::row(ui, row_index == selected, moved, row).clicked() {
                        clicked = Some(row_index);
                    }
                }
            }
        }
        if let Some(i) = clicked {
            state.nav.select(i);
            action = state.activate(i).or(action.take());
        }
    });
    action
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} B") } else { format!("{value:.1} {}", UNITS[unit]) }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn place(name: &str, path: &str) -> Place {
        Place { name: name.into(), path: PathBuf::from(path) }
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
        assert_eq!(parent_of(Path::new("/mnt/disk/a"), &places), Some(PathBuf::from("/mnt/disk")));
    }

    #[test]
    fn browsing_a_real_directory() {
        let dir = std::env::temp_dir().join(format!("animeos-ui-browser-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("[G] Show - 01.mkv"), b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();

        let mut state = BrowserState::new(BrowseMode::Play, vec![place("tmp", dir.to_str().unwrap())]);
        assert_eq!(state.rows(), 1);
        assert!(state.activate(0).is_none());
        assert_eq!(state.rows(), 4);
        assert!(state.activate(1).is_none());
        assert_eq!(state.current_dir().unwrap(), dir.join("sub"));
        assert!(state.go_up());
        let play = state.activate(2);
        assert_eq!(play, Some(Action::Play { path: dir.join("[G] Show - 01.mkv"), series: None }));
        assert!(state.go_up());
        assert!(!state.go_up());
        std::fs::remove_dir_all(&dir).ok();
    }
}
