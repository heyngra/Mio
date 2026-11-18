use mio_accounts::{Change, Entry, ListStatus, Provider};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::listwrite::today;
use super::menu::{MenuKey, menu_key};
use super::{App, with_app};
use crate::input::Input;
use crate::{FacetChip, ListMenu};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ListTarget {
    pub show: i64,
    pub mal: Option<i64>,
    pub episodes: Option<u32>,
}

impl ListTarget {
    pub(super) fn of(show: &mio_anilist::Show) -> Self {
        Self {
            show: show.id,
            mal: show.id_mal,
            episodes: show.episodes,
        }
    }

    pub(super) fn find(show: Option<&mio_anilist::Show>, id: i64) -> Self {
        show.map_or(
            Self {
                show: id,
                mal: None,
                episodes: None,
            },
            Self::of,
        )
    }
}

pub(super) struct MenuState {
    target: ListTarget,
    focus: usize,
    edit: bool,
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<ListMenu>();
    g.on_picked(|i| {
        with_app(move |app| app.list_menu_picked(i as usize));
    });
    g.on_close(|| {
        with_app(App::close_list_menu);
    });
}

pub(super) fn status_change(
    status: ListStatus,
    cached: Option<&Entry>,
    episodes: Option<u32>,
    day: &str,
) -> Change {
    let mut change = Change {
        status: Some(status),
        ..Change::default()
    };
    match status {
        ListStatus::Completed => {
            change.progress = episodes
                .or(cached.and_then(|e| e.episodes))
                .filter(|n| *n > 0);
            if cached.is_none_or(|e| e.finished.is_none()) {
                change.finished = Some(day.to_string());
            }
            if cached.is_none_or(|e| e.started.is_none()) {
                change.started = Some(day.to_string());
            }
        }
        ListStatus::Watching | ListStatus::Rewatching => {
            if status == ListStatus::Rewatching && cached.is_some_and(|e| e.progress > 0) {
                change.progress = Some(0);
            }
            if cached.is_none_or(|e| e.started.is_none()) {
                change.started = Some(day.to_string());
            }
        }
        _ => {}
    }
    change
}

impl App {
    pub(super) fn list_accounts(&self) -> Vec<Provider> {
        Provider::ALL
            .into_iter()
            .filter(|p| {
                self.accounts.list.get(*p).is_some() && !self.accounts.list.is_signed_out(*p)
            })
            .collect()
    }

    pub(super) fn accounts_for(&self, show: i64) -> Vec<Provider> {
        self.list_accounts()
            .into_iter()
            .filter(|p| *p != Provider::Anilist || show > 0)
            .collect()
    }

    pub(super) fn open_list_menu(&mut self, target: ListTarget) {
        if self.list_accounts().is_empty() {
            return;
        }
        let current = self.list_entry(target.show).map(|e| e.status);
        let focus = current
            .and_then(|s| ListStatus::ALL.iter().position(|x| *x == s))
            .unwrap_or(0);
        self.accounts.menu = Some(MenuState {
            target,
            focus,
            edit: false,
        });
        self.sync_list_menu();
    }

    pub(super) fn open_status_picker(&mut self, target: ListTarget) {
        let current = self.edit_status();
        let focus = current
            .and_then(|s| ListStatus::ALL.iter().position(|x| *x == s))
            .unwrap_or(0);
        self.accounts.menu = Some(MenuState {
            target,
            focus,
            edit: true,
        });
        self.sync_list_menu();
    }

    pub(super) fn close_list_menu(&mut self) {
        self.accounts.menu = None;
        if let Some(ui) = self.ui() {
            let g = ui.global::<ListMenu>();
            g.set_anchor_x(-1.0);
            g.set_anchor_y(-1.0);
        }
        self.sync_list_menu();
    }

    fn menu_len(&self, menu: &MenuState) -> usize {
        ListStatus::ALL.len()
            + usize::from(!menu.edit && self.list_entry(menu.target.show).is_some())
    }

    pub(super) fn sync_list_menu(&self) {
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<ListMenu>();
        let Some(menu) = &self.accounts.menu else {
            g.set_open(false);
            return;
        };
        let current = if menu.edit {
            self.edit_status()
        } else {
            self.list_entry(menu.target.show).map(|e| e.status)
        };
        let items: Vec<FacetChip> = ListStatus::ALL
            .into_iter()
            .map(|s| FacetChip {
                label: s.label().into(),
                dot: super::accountsui::badge_status(s),
                on: current == Some(s),
            })
            .collect();
        g.set_items(ModelRc::new(VecModel::from(items)));
        g.set_removable(!menu.edit && current.is_some());
        g.set_focused(menu.focus as i32);
        g.set_open(true);
    }

    fn list_menu_picked(&mut self, index: usize) {
        let Some(menu) = self.accounts.menu.take() else {
            return;
        };
        self.sync_list_menu();
        let target = menu.target;
        if menu.edit {
            if let Some(status) = ListStatus::ALL.get(index) {
                self.edit_status_picked(*status);
            }
            return;
        }
        let day = today();
        match ListStatus::ALL.get(index) {
            Some(status) => {
                for provider in self.accounts_for(target.show) {
                    let cached = self
                        .accounts
                        .lists
                        .get(&provider)
                        .and_then(|l| l.get(target.show))
                        .cloned();
                    if cached.as_ref().is_some_and(|e| e.status == *status) {
                        continue;
                    }
                    let change = status_change(*status, cached.as_ref(), target.episodes, &day);
                    self.list_edit(provider, target.show, target.mal, change);
                }
            }
            None => {
                for provider in self.accounts_for(target.show) {
                    self.list_remove(provider, target.show, target.mal);
                }
            }
        }
    }

    pub(super) fn input_list_menu(&mut self, input: Input) -> bool {
        let Some(menu) = &self.accounts.menu else {
            return false;
        };
        let len = self.menu_len(menu);
        let mut focus = menu.focus;
        match menu_key(&mut focus, len, true, input) {
            MenuKey::Pick(index) => self.list_menu_picked(index),
            MenuKey::Close => self.close_list_menu(),
            MenuKey::Moved => self.set_menu_focus(focus),
        }
        true
    }

    fn set_menu_focus(&mut self, focus: usize) {
        if let Some(menu) = self.accounts.menu.as_mut() {
            menu.focus = focus;
        }
        self.sync_list_menu();
    }

    pub(super) fn favourite_state(&self, show: i64) -> i32 {
        if !self.list_accounts().contains(&Provider::Anilist) || show < 0 {
            return 0;
        }
        match self.accounts.favourites.get(&show) {
            Some(true) => 2,
            _ => 1,
        }
    }

    pub(super) fn toggle_favourite(&mut self, show: i64) {
        if self.favourite_state(show) == 0 {
            return;
        }
        let on = self.favourite_state(show) != 2;
        self.list_favourite(show, on);
        self.show_screen();
    }

    pub(super) fn ask_favourite(&mut self, show: i64) {
        if self.favourite_state(show) == 0 || self.accounts.favourites.contains_key(&show) {
            return;
        }
        let Some(account) = self.accounts.list.get(Provider::Anilist).cloned() else {
            return;
        };
        self.accounts.favourites.insert(show, false);
        std::thread::Builder::new()
            .name("favourite".into())
            .spawn(move || {
                let gate = super::accountsui::Paced(mio_anilist::pace::Priority::Account);
                if let Ok(on) = mio_accounts::Writer::new(&account, &gate).favourite(show) {
                    super::post(move |app| {
                        if app.accounts.favourite_tapped.contains(&show) {
                            return;
                        }
                        app.accounts.favourites.insert(show, on);
                        app.show_screen();
                    });
                }
            })
            .ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completing_fills_progress_and_dates_once() {
        let change = status_change(ListStatus::Completed, None, Some(12), "2026-11-08");
        assert_eq!(change.progress, Some(12));
        assert_eq!(change.finished.as_deref(), Some("2026-11-08"));
        assert_eq!(change.started.as_deref(), Some("2026-11-08"));
        let change = status_change(ListStatus::Dropped, None, Some(12), "2026-11-08");
        assert_eq!(
            change,
            Change {
                status: Some(ListStatus::Dropped),
                ..Change::default()
            }
        );
        let done = Entry {
            media: 1,
            mal: None,
            status: ListStatus::Completed,
            progress: 12,
            episodes: Some(12),
            score_raw: 0.0,
            repeat: 0,
            started: Some("2026-01-01".into()),
            finished: Some("2026-02-01".into()),
            notes: String::new(),
            private: false,
            hidden: false,
            adult: false,
            updated_at: 0,
            created_at: None,
            title: String::new(),
            title_english: String::new(),
            title_native: String::new(),
            cover: String::new(),
            format: None,
        };
        let change = status_change(ListStatus::Rewatching, Some(&done), Some(12), "2026-11-08");
        assert_eq!(
            change,
            Change {
                status: Some(ListStatus::Rewatching),
                progress: Some(0),
                ..Change::default()
            }
        );
    }
}
