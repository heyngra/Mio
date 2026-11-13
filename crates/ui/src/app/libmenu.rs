use mio_store::torrent_history;
use slint::ComponentHandle;

use super::listui::ListTarget;
use super::menu::{MenuKey, menu_items, menu_key};
use super::{App, with_app};
use crate::LibraryMenu;
use crate::input::Input;
use crate::overlays::{Kind, Toast};
use crate::screen::{Action, Screen};

const OPEN: &str = "Open";
const ADD: &str = "Add to list";
const DELETE: &str = "Delete";

pub(super) struct MenuState {
    card: usize,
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
                _ => "trash-2",
            };
            (*label, glyph, *label == DELETE)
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
        if let Some(choice) = menu.items.get(index) {
            self.library_card_picked(menu.card, choice);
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
        self.sync_library();
        self.modals.library_menu = Some(MenuState {
            card: index,
            items,
            focus: 0,
        });
        self.sync_library_menu();
    }

    fn library_card_picked(&mut self, index: usize, choice: &str) {
        match choice {
            OPEN => {
                let action = self.library_view.activate(index);
                self.after_action(action);
            }
            ADD => {
                let series = self
                    .library_view
                    .entry(self.library_view.visible[index])
                    .series;
                let show = self.library_view.show_at(index).or_else(|| {
                    self.library
                        .series
                        .get(series)
                        .and_then(|s| self.meta.data.series(s))
                        .map(|s| s.id)
                });
                let Some(show) = show else { return };
                let episodes = self.meta.data.by_id(show).and_then(|s| s.episodes);
                self.open_list_menu(ListTarget {
                    show,
                    mal: self.meta.data.by_id(show).and_then(|s| s.id_mal),
                    episodes,
                });
            }
            DELETE => {
                if let Some(show) = self.library_view.removable(index) {
                    self.delete_streamed(show);
                }
            }
            _ => {}
        }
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
