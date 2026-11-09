use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use mio_core::resume::{Progress, ResumeState, classify};
use mio_store::WatchRecord;
use slint::{ComponentHandle, Image, ModelRc, VecModel};

use super::{App, with_app};
use crate::art;
use crate::home::Cell;
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::screen::{Action, Screen};
use crate::{Browse, CardMenu, MenuItem};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Item {
    Play,
    StartOver,
    Episodes,
    Watched,
    Remove,
}

pub(super) struct MenuState {
    path: PathBuf,
    title: String,
    meta: String,
    record: Option<WatchRecord>,
    series: Option<usize>,
    items: Vec<Item>,
    focus: usize,
}

fn unfinished(record: &WatchRecord) -> bool {
    !matches!(
        classify(Some(Progress {
            position: record.position,
            duration: record.duration,
        })),
        ResumeState::Watched
    )
}

impl App {
    fn open_card_menu(
        &mut self,
        path: PathBuf,
        title: String,
        meta: String,
        record: Option<WatchRecord>,
        series: Option<usize>,
    ) {
        let mut items = vec![Item::Play];
        let going = record.as_ref().is_some_and(unfinished);
        if going && record.as_ref().is_some_and(|r| r.position > 5.0) {
            items.push(Item::StartOver);
        }
        if series.is_some() {
            items.push(Item::Episodes);
        }
        if going && record.as_ref().is_some_and(|r| r.duration > 0.0) {
            items.push(Item::Watched);
        }
        if record.is_some() {
            items.push(Item::Remove);
        }
        if let Some(thumbs) = &self.thumbs {
            thumbs.open(Some(&path));
            thumbs.request(record.as_ref().map_or(0.0, |r| r.position.max(1.0)));
        }
        self.card_menu = Some(MenuState {
            path,
            title,
            meta,
            record,
            series,
            items,
            focus: 0,
        });
        if let Some(ui) = self.ui() {
            ui.global::<CardMenu>().set_frame(Image::default());
        }
        self.sync_card_menu();
    }

    pub(super) fn card_held(&mut self, row: usize, col: usize) {
        if self.ignore_input || self.screen != Screen::Home {
            return;
        }
        let Some(Cell::Continue { record, series }) = self.home.cell_at(row, col) else {
            return;
        };
        self.home.nav.select(row, col);
        let card = self
            .home
            .shelf_of(row)
            .and_then(|s| s.cards.get(col))
            .cloned()
            .unwrap_or_default();
        let meta = if card.on_art.is_empty() {
            card.meta
        } else {
            card.on_art
        };
        self.open_card_menu(
            PathBuf::from(&record.key.0),
            card.title,
            meta,
            Some(record),
            series,
        );
    }

    pub(super) fn hero_more(&mut self) {
        if self.ignore_input || self.screen != Screen::Home {
            return;
        }
        let Some(hero) = self.home.hero.clone().filter(|h| h.show.is_none()) else {
            return;
        };
        let meta = if hero.record.is_some() {
            hero.play
        } else {
            hero.facts.join(" \u{b7} ")
        };
        self.open_card_menu(hero.path, hero.title, meta, hero.record, hero.series);
    }

    fn sync_card_menu(&self) {
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<CardMenu>();
        let Some(menu) = &self.card_menu else {
            g.set_open(false);
            return;
        };
        let going = menu.record.as_ref().is_some_and(unfinished);
        let items: Vec<MenuItem> = menu
            .items
            .iter()
            .map(|item| {
                let (label, glyph) = match item {
                    Item::Play if going => ("Resume", "play"),
                    Item::Play => ("Play", "play"),
                    Item::StartOver => ("Start over", "rotate-ccw"),
                    Item::Episodes => ("Episodes", "list-video"),
                    Item::Watched => ("Mark as watched", "circle-check"),
                    Item::Remove => ("Remove from history", "trash-2"),
                };
                MenuItem {
                    label: label.into(),
                    icon: icon(glyph),
                    danger: *item == Item::Remove,
                }
            })
            .collect();
        let (c1, c2) = art::colors(&menu.title);
        g.set_title(menu.title.as_str().into());
        g.set_meta(menu.meta.as_str().into());
        g.set_progress(
            menu.record
                .as_ref()
                .filter(|r| r.duration > 0.0)
                .map_or(-1.0, |r| (r.position / r.duration).clamp(0.0, 1.0) as f32),
        );
        g.set_c1(art::color(c1));
        g.set_c2(art::color(c2));
        g.set_initials(art::initials(&menu.title).into());
        g.set_items(ModelRc::new(VecModel::from(items)));
        g.set_focused(menu.focus as i32);
        g.set_open(true);
    }

    pub(super) fn close_card_menu(&mut self) {
        if self.card_menu.take().is_none() {
            return;
        }
        if self.screen != Screen::Player
            && let Some(thumbs) = &self.thumbs
        {
            thumbs.open(None);
        }
        if let Some(ui) = self.ui() {
            let g = ui.global::<CardMenu>();
            g.set_open(false);
            g.set_frame(Image::default());
        }
    }

    pub(super) fn card_menu_frame(&mut self, image: &Image) -> bool {
        if self.card_menu.is_none() || self.screen == Screen::Player {
            return false;
        }
        if let Some(ui) = self.ui() {
            ui.global::<CardMenu>().set_frame(image.clone());
        }
        true
    }

    fn card_menu_pick(&mut self, index: usize) {
        let Some(menu) = &self.card_menu else { return };
        let Some(item) = menu.items.get(index).copied() else {
            return;
        };
        let (path, series, record) = (menu.path.clone(), menu.series, menu.record.clone());
        self.close_card_menu();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let action = match item {
            Item::Play => Some(Action::Play { path, series }),
            Item::StartOver => {
                if let Some(r) = record {
                    let fresh = WatchRecord {
                        position: 0.0,
                        updated_at: now,
                        ..r
                    };
                    if let Err(e) = self.store.save_watch(&fresh) {
                        eprintln!("mio: cannot save progress: {e:#}");
                    }
                }
                Some(Action::Play { path, series })
            }
            Item::Episodes => series.map(Action::OpenSeries),
            Item::Watched | Item::Remove => {
                if let Some(r) = record {
                    let result = if item == Item::Watched {
                        self.store.save_watch(&WatchRecord {
                            position: r.duration,
                            updated_at: now,
                            ..r.clone()
                        })
                    } else {
                        self.store.forget_watch(&r.key)
                    };
                    if let Err(e) = result {
                        eprintln!("mio: cannot change the history: {e:#}");
                    }
                    if item == Item::Watched
                        && let Some((show, episode)) = self.key_for_write(&r.key, series)
                    {
                        self.mark_watched_on_list(show, episode);
                    }
                }
                self.rebuild_home();
                self.rebuild_library();
                self.show_screen();
                None
            }
        };
        self.after_action(action);
    }

    pub(super) fn input_card_menu(&mut self, input: Input) -> bool {
        let Some(menu) = &mut self.card_menu else {
            return false;
        };
        let last = menu.items.len().saturating_sub(1);
        match input.key {
            Key::Up => menu.focus = menu.focus.saturating_sub(1),
            Key::Down => menu.focus = (menu.focus + 1).min(last),
            Key::Enter | Key::Space => {
                let focus = menu.focus;
                self.card_menu_pick(focus);
                return true;
            }
            Key::Escape | Key::Backspace => {
                self.close_card_menu();
                return true;
            }
            _ => {}
        }
        self.sync_card_menu();
        true
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<CardMenu>();
    g.on_picked(|i| {
        with_app(|a| a.card_menu_pick(i as usize));
    });
    g.on_close(|| {
        with_app(App::close_card_menu);
    });
    let b = ui.global::<Browse>();
    b.on_card_held(|r, c| {
        with_app(|a| a.card_held(r as usize, c as usize));
    });
    b.on_hero_more(|| {
        with_app(App::hero_more);
    });
    b.on_hero_slide(|i| {
        with_app(|a| a.hero_slide(i as usize));
    });
}
