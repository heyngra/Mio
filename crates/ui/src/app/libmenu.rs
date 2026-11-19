use mio_store::torrent_history;
use slint::ComponentHandle;

use super::listui::ListTarget;
use super::menu::{MenuKey, menu_items, menu_key};
use super::{App, bitlockerui, sharesui, with_app};
use crate::LibraryMenu;
use crate::input::Input;
use crate::overlays::{Kind, Toast};
use crate::screen::{Action, Screen};

const OPEN: &str = "Open";
const ADD: &str = "Add to list";
const DELETE: &str = "Delete";
const WATCHED: &str = "Mark all watched";
const FIX: &str = "Fix match";
const HIDE: &str = "Hide";

enum Target {
    Card(usize),
    Series(usize),
    Preview(i64),
    Share(String),
    Drive(std::path::PathBuf),
}

pub(super) struct MenuState {
    target: Target,
    items: Vec<&'static str>,
    focus: usize,
}

impl App {
    fn sync_library_menu(&self) {
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<LibraryMenu>();
        let Some(menu) = &self.modals.library_menu else {
            g.set_open(false);
            return;
        };
        let items = menu_items(menu.items.iter().map(|label| {
            let glyph = match *label {
                OPEN => "play",
                ADD => "list-plus",
                WATCHED => "circle-check",
                FIX => "search",
                HIDE => "eye-off",
                sharesui::DISCONNECT => "unplug",
                sharesui::RETRY => "refresh-cw",
                sharesui::EDIT => "pencil",
                bitlockerui::LOCK => "lock",
                _ => "trash-2",
            };
            (
                *label,
                glyph,
                *label == DELETE || *label == sharesui::FORGET || *label == bitlockerui::FORGET_KEY,
            )
        }));
        g.set_items(items);
        g.set_focused(menu.focus as i32);
        g.set_open(true);
    }

    fn close_library_menu(&mut self) {
        self.modals.library_menu = None;
        self.sync_library_menu();
    }

    fn library_menu_pick(&mut self, index: usize) {
        let Some(menu) = self.modals.library_menu.take() else {
            return;
        };
        self.sync_library_menu();
        let Some(choice) = menu.items.get(index).copied() else {
            return;
        };
        match menu.target {
            Target::Card(card) => self.library_card_picked(card, choice),
            Target::Series(series) => self.series_menu_picked(series, choice),
            Target::Preview(show) => self.preview_menu_picked(show, choice),
            Target::Share(id) => self.share_menu_picked(&id, choice),
            Target::Drive(path) => self.drive_menu_picked(path, choice),
        }
    }

    pub(super) fn input_library_menu(&mut self, input: Input) -> bool {
        let Some(menu) = &mut self.modals.library_menu else {
            return false;
        };
        match menu_key(&mut menu.focus, menu.items.len(), false, input) {
            MenuKey::Pick(index) => self.library_menu_pick(index),
            MenuKey::Close => self.close_library_menu(),
            MenuKey::Moved => self.sync_library_menu(),
        }
        true
    }

    pub(super) fn library_held(&mut self, index: usize) {
        if self.ignore_input
            || self.screen != Screen::Library
            || self.modals.picker.is_some()
            || self.modals.library_menu.is_some()
        {
            return;
        }
        if index >= self.library_view.visible.len() {
            return;
        }
        let show = self.library_view.show_at(index).or_else(|| {
            let series = self
                .library_view
                .entry(self.library_view.visible[index])
                .series;
            self.library
                .series
                .get(series)
                .and_then(|s| self.meta.data.series(s))
                .map(|s| s.id)
        });
        let accounts = !self.list_accounts().is_empty();
        let view = &mut self.library_view;
        view.focus = crate::library::Focus::Grid;
        view.nav.select(index / view.cols, index % view.cols);
        let mut items = vec![OPEN];
        if show.is_some() && accounts && view.status_at(index).is_none() {
            items.push(ADD);
        }
        if view.removable(index).is_some() {
            items.push(DELETE);
        }
        if view.local_series(index).is_some() {
            items.push(HIDE);
        }
        self.sync_library();
        self.modals.library_menu = Some(MenuState {
            target: Target::Card(index),
            items,
            focus: 0,
        });
        self.sync_library_menu();
    }

    pub(super) fn open_share_menu(&mut self, path: &std::path::Path) {
        if self.modals.library_menu.is_some() {
            return;
        }
        let Some((id, items)) = self.share_menu(path) else {
            return;
        };
        self.modals.library_menu = Some(MenuState {
            target: Target::Share(id),
            items,
            focus: 0,
        });
        self.sync_library_menu();
    }

    pub(super) fn open_drive_menu(&mut self, path: std::path::PathBuf, items: Vec<&'static str>) {
        if self.modals.library_menu.is_some() {
            return;
        }
        self.modals.library_menu = Some(MenuState {
            target: Target::Drive(path),
            items,
            focus: 0,
        });
        self.sync_library_menu();
    }

    pub(super) fn open_series_menu(&mut self) {
        let target = match self.screen {
            Screen::Series => match &self.series {
                Some(state) => Target::Series(state.index),
                None => return,
            },
            Screen::Preview => match &self.preview {
                Some(preview) => Target::Preview(preview.id),
                None => return,
            },
            _ => return,
        };
        let items = match target {
            Target::Series(_) => vec![WATCHED, FIX],
            _ => vec![WATCHED],
        };
        self.modals.library_menu = Some(MenuState {
            target,
            items,
            focus: 0,
        });
        self.sync_library_menu();
    }

    fn series_menu_picked(&mut self, index: usize, choice: &str) {
        if choice == FIX {
            self.open_fix_match(index);
            return;
        }
        if let Some(title) = self.library.series.get(index).map(|s| s.title.clone()) {
            self.open_mark_watched(&title, Action::MarkSeriesWatched(index));
        }
    }

    fn preview_menu_picked(&mut self, show: i64, choice: &str) {
        if choice != WATCHED {
            return;
        }
        let title = self
            .meta
            .data
            .by_id(show)
            .map_or_else(String::new, |s| s.title().to_owned());
        self.open_mark_watched(&title, Action::MarkShowWatched(show));
    }

    fn library_card_picked(&mut self, index: usize, choice: &str) {
        match choice {
            OPEN => {
                let action = self.library_view.activate(index);
                self.after_action(action);
            }
            ADD => {
                let Some(&item) = self.library_view.visible.get(index) else {
                    return;
                };
                let series = self.library_view.entry(item).series;
                let show = self.library_view.show_at(index).or_else(|| {
                    self.library
                        .series
                        .get(series)
                        .and_then(|s| self.meta.data.series(s))
                        .map(|s| s.id)
                });
                let Some(show) = show else { return };
                self.open_list_menu(ListTarget::find(self.meta.data.by_id(show), show));
            }
            DELETE => {
                if let Some(show) = self.library_view.removable(index) {
                    self.delete_streamed(show);
                }
            }
            HIDE => self.hide_series_at(index),
            _ => {}
        }
    }

    fn hide_series_at(&mut self, index: usize) {
        let Some(series) = self
            .library_view
            .local_series(index)
            .and_then(|i| self.library.series.get(i))
        else {
            return;
        };
        let title = self
            .meta
            .data
            .series(series)
            .map_or_else(|| series.title.clone(), |s| s.title().to_owned());
        let key = series.key.clone();
        if !self.prefs.hidden.iter().any(|(k, _)| *k == key) {
            self.prefs.hidden.push((key, title.clone()));
        }
        self.save_prefs();
        self.rebuild_library();
        self.sync_library();
        self.push_toast(
            Toast::new(Kind::Info, "eye-off", format!("Hid {title}"))
                .action("Undo", Action::UndoHideShow)
                .key("hide-show"),
        );
    }

    pub(super) fn undo_hide_series(&mut self) {
        if self.prefs.hidden.pop().is_none() {
            return;
        }
        self.save_prefs();
        self.rebuild_library();
        self.sync_library();
    }

    fn delete_streamed(&mut self, show: i64) {
        let title = self
            .library_view
            .remote
            .iter()
            .find(|e| e.show == Some(show))
            .map(|e| e.title.clone())
            .unwrap_or_default();
        match torrent_history::remove_show(&*self.store, show) {
            Ok(Some(removed)) => {
                self.deleted = Some(removed);
                self.reload_streamed();
                self.push_toast(
                    Toast::new(Kind::Info, "trash-2", format!("Deleted {title}"))
                        .action("Undo", Action::UndoDeleteShow),
                );
            }
            Ok(None) => self.reload_streamed(),
            Err(e) => {
                eprintln!("mio: cannot delete the streamed show: {e:#}");
                self.push_toast(Toast::new(
                    Kind::Warn,
                    "trash-2",
                    format!("Could not delete {title}"),
                ));
            }
        }
    }

    pub(super) fn undo_delete_streamed(&mut self) {
        let Some(removed) = self.deleted.take() else {
            return;
        };
        if let Err(e) = torrent_history::restore_show(&*self.store, removed) {
            eprintln!("mio: cannot restore the streamed show: {e:#}");
            return;
        }
        self.reload_streamed();
    }

    fn reload_streamed(&mut self) {
        self.torrents.history = torrent_history::load(&*self.store);
        self.torrents.history_loaded = true;
        self.refresh_streamed();
        if self.screen == Screen::Library {
            self.sync_library();
        }
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<LibraryMenu>();
    g.on_picked(|i| {
        with_app(move |a| a.library_menu_pick(i as usize));
    });
    g.on_close(|| {
        with_app(App::close_library_menu);
    });
}
