use std::path::PathBuf;

use animeos_core::library::Library;
use animeos_core::resume::{Progress, ResumeState, classify};
use animeos_store::WatchRecord;
use egui::Ui;

use crate::action::{Action, BrowseMode};
use crate::fmt;
use crate::nav::{Keys, ListNav};
use crate::theme;
use crate::widgets::{self, Row};

const CONTINUE_LIMIT: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    AddFolder,
    Quit,
    Browse,
    Continue { record: WatchRecord, series: Option<usize> },
    Series(usize),
}

#[derive(Debug, Clone, Default)]
pub struct HomeState {
    pub nav: ListNav,
    pub items: Vec<Item>,
    pub allow_quit: bool,
}

impl HomeState {
    pub fn build(history: &[WatchRecord], library: &Library, previous: Option<&HomeState>, allow_quit: bool) -> Self {
        let mut items = vec![Item::AddFolder, Item::Browse];
        if allow_quit {
            items.push(Item::Quit);
        }
        let resumable = history.iter().filter(|r| {
            !matches!(classify(Some(Progress { position: r.position, duration: r.duration })), ResumeState::Watched)
        });
        for record in resumable.take(CONTINUE_LIMIT) {
            let series = library.series.iter().position(|s| s.episodes.iter().any(|e| e.file.key() == record.key));
            items.push(Item::Continue { record: record.clone(), series });
        }
        items.extend((0..library.series.len()).map(Item::Series));
        let mut nav = ListNav::new(items.len());
        if let Some(prev) = previous {
            nav.select(prev.nav.index());
        }
        Self { nav, items, allow_quit }
    }

    pub fn activate(&self, index: usize, library: &Library) -> Option<Action> {
        match self.items.get(index)? {
            Item::AddFolder => Some(Action::OpenBrowser(BrowseMode::PickFolder)),
            Item::Browse => Some(Action::OpenBrowser(BrowseMode::Play)),
            Item::Quit => Some(Action::Quit),
            Item::Continue { record, series } => {
                Some(Action::Play { path: PathBuf::from(&record.key.0), series: *series })
            }
            Item::Series(i) => library.series.get(*i).map(|_| Action::OpenSeries(*i)),
        }
    }
}

pub fn show(ui: &mut Ui, state: &mut HomeState, keys: &Keys, library: &Library, scanning: bool) -> Option<Action> {
    let moved = keys.apply(&mut state.nav);
    let mut action = if keys.enter { state.activate(state.nav.index(), library) } else { None };
    if keys.back && state.allow_quit {
        action = Some(Action::Quit);
    }
    let selected = state.nav.index();
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        widgets::heading(ui, "Anime OS");
        let mut previous: Option<std::mem::Discriminant<Item>> = None;
        for (i, item) in state.items.iter().enumerate() {
            let kind = std::mem::discriminant(item);
            if previous != Some(kind) {
                match item {
                    Item::Continue { .. } => widgets::heading(ui, "Continue watching"),
                    Item::Series(_) => widgets::heading(ui, "Library"),
                    _ => {}
                }
                previous = Some(kind);
            }
            let response = match item {
                Item::AddFolder => widgets::row(ui, i == selected, moved, Row::new("Add folder to library")),
                Item::Browse => widgets::row(ui, i == selected, moved, Row::new("Browse files and drives")),
                Item::Quit => widgets::row(ui, i == selected, moved, Row::new("Exit to console")),
                Item::Continue { record, .. } => {
                    let fraction = if record.duration > 0.0 { (record.position / record.duration) as f32 } else { 0.0 };
                    let left = fmt::time((record.duration - record.position).max(0.0));
                    let trailing = format!("{left} left");
                    let name = record_title(record);
                    widgets::row(ui, i == selected, moved, Row::new(&name).trailing(&trailing).progress(fraction))
                }
                Item::Series(idx) => match library.series.get(*idx) {
                    Some(series) => {
                        let count = format!("{} files", series.episodes.len());
                        widgets::row(ui, i == selected, moved, Row::new(&series.title).trailing(&count))
                    }
                    None => continue,
                },
            };
            if response.clicked() {
                state.nav.select(i);
                action = state.activate(i, library);
            }
        }
        if library.series.is_empty() {
            if scanning {
                widgets::note(ui, "Scanning your folders...");
            } else {
                widgets::note(
                    ui,
                    "No library yet. Choose \"Add folder to library\" and pick a folder with your anime.",
                );
            }
        } else if scanning {
            ui.label(egui::RichText::new("Scanning for changes...").color(theme::DIM));
        }
    });
    action
}

fn record_title(record: &WatchRecord) -> String {
    if record.title.is_empty() { fmt::display_title(std::path::Path::new(&record.key.0)) } else { record.title.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use animeos_core::library::build_library;
    use animeos_core::media::{FileEntry, MediaKey};

    fn library() -> Library {
        build_library(
            ["[G] Show A - 01.mkv", "[G] Show A - 02.mkv", "[G] Show B - 01.mkv"]
                .into_iter()
                .map(|n| FileEntry { path: PathBuf::from(format!("D:/anime/{n}")), size: 1 }),
        )
    }

    fn record(path: &str, position: f64, duration: f64) -> WatchRecord {
        WatchRecord { key: MediaKey(path.into()), title: "x".into(), position, duration, updated_at: 1 }
    }

    #[test]
    fn items_are_actions_then_continue_then_series() {
        let lib = library();
        let hist =
            vec![record("D:/anime/[G] Show A - 01.mkv", 300.0, 1400.0), record("D:/anime/done.mkv", 1390.0, 1400.0)];
        let state = HomeState::build(&hist, &lib, None, false);
        assert_eq!(state.items.len(), 2 + 1 + 2);
        assert!(matches!(state.items[2], Item::Continue { series: Some(0), .. }));
        assert!(matches!(state.items[3], Item::Series(0)));
    }

    #[test]
    fn activation_maps_to_actions() {
        let lib = library();
        let state = HomeState::build(&[], &lib, None, false);
        assert_eq!(state.activate(0, &lib), Some(Action::OpenBrowser(BrowseMode::PickFolder)));
        assert_eq!(state.activate(1, &lib), Some(Action::OpenBrowser(BrowseMode::Play)));
        assert_eq!(state.activate(2, &lib), Some(Action::OpenSeries(0)));
        assert_eq!(state.activate(99, &lib), None);
    }

    #[test]
    fn rebuild_keeps_the_selection() {
        let lib = library();
        let mut state = HomeState::build(&[], &lib, None, false);
        state.nav.select(3);
        let rebuilt = HomeState::build(&[], &lib, Some(&state), false);
        assert_eq!(rebuilt.nav.index(), 3);
    }
}

#[cfg(test)]
mod quit_tests {
    use super::*;

    #[test]
    fn exit_row_exists_only_when_quitting_is_allowed() {
        let lib = Library::default();
        let without = HomeState::build(&[], &lib, None, false);
        assert!(!without.items.contains(&Item::Quit));
        let with = HomeState::build(&[], &lib, None, true);
        assert_eq!(with.items[2], Item::Quit);
        assert_eq!(with.activate(2, &lib), Some(Action::Quit));
    }
}
