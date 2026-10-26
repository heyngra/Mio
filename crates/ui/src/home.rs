use std::path::PathBuf;

use animeos_core::library::Library;
use animeos_core::resume::{Progress, ResumeState, classify};
use animeos_store::WatchRecord;

use crate::fmt;
use crate::nav::ListNav;
use crate::rows::{Row, model_index};
use crate::screen::{Action, BrowseMode};

const CONTINUE_LIMIT: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Search,
    AddFolder,
    Browse,
    Settings,
    Quit,
    Continue {
        record: WatchRecord,
        series: Option<usize>,
    },
    Series(usize),
}

#[derive(Debug, Clone, Default)]
pub struct HomeState {
    pub nav: ListNav,
    pub items: Vec<Item>,
}

impl HomeState {
    pub fn build(
        history: &[WatchRecord],
        library: &Library,
        previous: Option<&HomeState>,
        allow_quit: bool,
        query: &str,
    ) -> Self {
        let searching = !query.trim().is_empty();
        let mut items = vec![Item::Search];
        if !searching {
            items.extend([Item::AddFolder, Item::Browse, Item::Settings]);
            if allow_quit {
                items.push(Item::Quit);
            }
            let resumable = history.iter().filter(|r| {
                !matches!(
                    classify(Some(Progress {
                        position: r.position,
                        duration: r.duration
                    })),
                    ResumeState::Watched
                )
            });
            for record in resumable.take(CONTINUE_LIMIT) {
                let series = library
                    .series
                    .iter()
                    .position(|s| s.episodes.iter().any(|e| e.file.key() == record.key));
                items.push(Item::Continue {
                    record: record.clone(),
                    series,
                });
            }
        }
        let needle = query.trim().to_lowercase();
        items.extend(
            library
                .series
                .iter()
                .enumerate()
                .filter(|(_, s)| !searching || s.title.to_lowercase().contains(&needle))
                .map(|(i, _)| Item::Series(i)),
        );
        let mut nav = ListNav::new(items.len());
        if let Some(prev) = previous {
            nav.select(prev.nav.index());
        }
        Self { nav, items }
    }

    pub fn activate(&self, index: usize, library: &Library) -> Option<Action> {
        match self.items.get(index)? {
            Item::Search => Some(Action::Search),
            Item::AddFolder => Some(Action::OpenBrowser(BrowseMode::PickFolder)),
            Item::Browse => Some(Action::OpenBrowser(BrowseMode::Play)),
            Item::Settings => Some(Action::OpenSettings),
            Item::Quit => Some(Action::Quit),
            Item::Continue { record, series } => Some(Action::Play {
                path: PathBuf::from(&record.key.0),
                series: *series,
            }),
            Item::Series(i) => library.series.get(*i).map(|_| Action::OpenSeries(*i)),
        }
    }

    pub fn rows(&self, library: &Library) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut previous: Option<std::mem::Discriminant<Item>> = None;
        for (i, item) in self.items.iter().enumerate() {
            let kind = std::mem::discriminant(item);
            if previous != Some(kind) {
                match item {
                    Item::Continue { .. } => rows.push(Row::heading("Continue watching")),
                    Item::Series(_) => rows.push(Row::heading("Library")),
                    _ => {}
                }
                previous = Some(kind);
            }
            let row = match item {
                Item::Search => Row::new(i, "Search the library"),
                Item::AddFolder => Row::new(i, "Add folder to library"),
                Item::Browse => Row::new(i, "Browse files and drives"),
                Item::Settings => Row::new(i, "Settings"),
                Item::Quit => Row::new(i, "Exit to console"),
                Item::Continue { record, .. } => {
                    let fraction = if record.duration > 0.0 {
                        (record.position / record.duration) as f32
                    } else {
                        0.0
                    };
                    let left = fmt::time((record.duration - record.position).max(0.0));
                    Row::new(i, record_title(record))
                        .trailing(format!("{left} left"))
                        .progress(fraction)
                }
                Item::Series(idx) => match library.series.get(*idx) {
                    Some(series) => Row::new(i, series.title.clone())
                        .trailing(format!("{} files", series.episodes.len())),
                    None => continue,
                },
            };
            rows.push(row);
        }
        rows
    }

    pub fn selected_row(&self, rows: &[Row]) -> usize {
        model_index(rows, self.nav.index())
    }
}

fn record_title(record: &WatchRecord) -> String {
    if record.title.is_empty() {
        fmt::display_title(std::path::Path::new(&record.key.0))
    } else {
        record.title.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use animeos_core::library::build_library;
    use animeos_core::media::{FileEntry, MediaKey};

    fn library() -> Library {
        build_library(
            [
                "[G] Show A - 01.mkv",
                "[G] Show A - 02.mkv",
                "[G] Show B - 01.mkv",
            ]
            .into_iter()
            .map(|n| FileEntry {
                path: PathBuf::from(format!("D:/anime/{n}")),
                size: 1,
            }),
        )
    }

    fn record(path: &str, position: f64, duration: f64) -> WatchRecord {
        WatchRecord {
            key: MediaKey(path.into()),
            title: "x".into(),
            position,
            duration,
            updated_at: 1,
        }
    }

    fn build(hist: &[WatchRecord], lib: &Library, query: &str) -> HomeState {
        HomeState::build(hist, lib, None, false, query)
    }

    #[test]
    fn items_are_actions_then_continue_then_series() {
        let lib = library();
        let hist = vec![
            record("D:/anime/[G] Show A - 01.mkv", 300.0, 1400.0),
            record("D:/anime/done.mkv", 1390.0, 1400.0),
        ];
        let state = build(&hist, &lib, "");
        assert_eq!(state.items.len(), 4 + 1 + 2);
        assert!(matches!(
            state.items[4],
            Item::Continue {
                series: Some(0),
                ..
            }
        ));
        assert!(matches!(state.items[5], Item::Series(0)));
    }

    #[test]
    fn activation_maps_to_actions() {
        let lib = library();
        let state = build(&[], &lib, "");
        assert_eq!(state.activate(0, &lib), Some(Action::Search));
        assert_eq!(
            state.activate(1, &lib),
            Some(Action::OpenBrowser(BrowseMode::PickFolder))
        );
        assert_eq!(
            state.activate(2, &lib),
            Some(Action::OpenBrowser(BrowseMode::Play))
        );
        assert_eq!(state.activate(3, &lib), Some(Action::OpenSettings));
        assert_eq!(state.activate(4, &lib), Some(Action::OpenSeries(0)));
        assert_eq!(state.activate(99, &lib), None);
    }

    #[test]
    fn rebuild_keeps_the_selection() {
        let lib = library();
        let mut state = build(&[], &lib, "");
        state.nav.select(3);
        let rebuilt = HomeState::build(&[], &lib, Some(&state), false, "");
        assert_eq!(rebuilt.nav.index(), 3);
    }

    #[test]
    fn exit_row_exists_only_when_quitting_is_allowed() {
        let lib = Library::default();
        assert!(!build(&[], &lib, "").items.contains(&Item::Quit));
        let with = HomeState::build(&[], &lib, None, true, "");
        assert_eq!(with.items[4], Item::Quit);
        assert_eq!(with.activate(4, &lib), Some(Action::Quit));
    }

    #[test]
    fn searching_keeps_only_matching_series() {
        let lib = library();
        let state = build(&[], &lib, "show b");
        assert_eq!(state.items, vec![Item::Search, Item::Series(1)]);
        let rows = state.rows(&lib);
        assert!(rows[1].item.is_none());
        assert_eq!(state.selected_row(&rows), 0);
    }

    #[test]
    fn headings_sit_before_each_group() {
        let lib = library();
        let hist = vec![record("D:/anime/[G] Show A - 01.mkv", 300.0, 1400.0)];
        let state = build(&hist, &lib, "");
        let rows = state.rows(&lib);
        let headings: Vec<&str> = rows
            .iter()
            .filter(|r| r.item.is_none())
            .map(|r| r.title.as_str())
            .collect();
        assert_eq!(headings, ["Continue watching", "Library"]);
    }
}
