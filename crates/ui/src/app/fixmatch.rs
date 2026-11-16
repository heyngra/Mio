use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mio_anilist::{ArtKind, Ask, Filter, Show};
use mio_core::parse::Kind as NameKind;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{App, with_app};
use crate::input::{Input, Key, TextField};
use crate::rematch::{self, Choice};
use crate::screen::Screen;
use crate::{FixMatch, MatchRow, art, calendar};

const SEARCH_DELAY: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Field,
    List,
    Plain,
    Cancel,
}

pub(super) struct FixState {
    series: usize,
    folder: PathBuf,
    title: String,
    place: String,
    query: String,
    current: Option<i64>,
    found: Vec<Arc<Show>>,
    token: u64,
    loading: bool,
    failed: bool,
    part: Part,
    selected: usize,
    osk: bool,
}

impl App {
    pub(super) fn open_fix_match(&mut self, index: usize) {
        let Some(series) = self.library.series.get(index) else {
            return;
        };
        let folder = rematch::series_folder(series);
        let roots = self.library_roots();
        let files = crate::fmt::count(series.episodes.len(), "file");
        self.modals.fix = Some(FixState {
            series: index,
            place: format!("{} · {files}", rematch::place(&folder, &roots)),
            folder,
            title: series.title.clone(),
            query: series.title.clone(),
            current: self.meta.data.series(series).map(|s| s.id),
            found: Vec::new(),
            token: 0,
            loading: false,
            failed: false,
            part: Part::Field,
            selected: 0,
            osk: false,
        });
        self.fix_search_later();
    }

    pub(super) fn fix_token(&self) -> u64 {
        self.modals.fix.as_ref().map_or(0, |f| f.token)
    }

    fn fix_rows(&self) -> Vec<Arc<Show>> {
        let Some(fix) = &self.modals.fix else {
            return Vec::new();
        };
        let asked = rematch::anilist_id(&fix.query);
        let current = fix
            .current
            .filter(|_| asked.is_none())
            .and_then(|id| self.meta.data.by_id(id));
        let found = match asked {
            Some(id) => self
                .meta
                .data
                .by_id(id)
                .into_iter()
                .cloned()
                .map(Arc::new)
                .collect(),
            None => fix.found.clone(),
        };
        current
            .cloned()
            .map(Arc::new)
            .into_iter()
            .chain(
                found
                    .into_iter()
                    .filter(|s| Some(s.id) != fix.current || asked.is_some()),
            )
            .collect()
    }

    fn fix_search_later(&mut self) {
        let Some(fix) = self.modals.fix.as_mut() else {
            return;
        };
        fix.token = 0;
        fix.failed = false;
        fix.found.clear();
        fix.selected = 0;
        let query = fix.query.trim().to_owned();
        fix.loading = !query.is_empty();
        if let Some(id) = rematch::anilist_id(&query) {
            fix.loading = self.meta.data.open(id).is_none();
        } else if !query.is_empty() {
            self.modals
                .fix_timer
                .start(slint::TimerMode::SingleShot, SEARCH_DELAY, || {
                    with_app(App::fix_search);
                });
        }
        self.sync_fix();
    }

    fn fix_search(&mut self) {
        let token = self.meta.data.token();
        let Some(fix) = self.modals.fix.as_mut() else {
            return;
        };
        fix.token = token;
        let filter = Filter {
            search: fix.query.trim().to_owned(),
            ..Filter::default()
        };
        self.meta.data.ask(Ask::Browse {
            token,
            filter,
            page: 1,
        });
    }

    pub(super) fn fix_browsed(&mut self, shows: Vec<Arc<Show>>) {
        for show in &shows {
            self.meta.data.keep(show.clone());
        }
        if let Some(fix) = self.modals.fix.as_mut() {
            fix.token = 0;
            fix.loading = false;
            fix.found = shows;
        }
        self.sync_fix();
    }

    pub(super) fn fix_failed(&mut self) {
        if let Some(fix) = self.modals.fix.as_mut() {
            fix.token = 0;
            fix.loading = false;
            fix.failed = true;
        }
        self.sync_fix();
    }

    pub(super) fn sync_fix(&self) {
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<FixMatch>();
        let Some(fix) = &self.modals.fix else {
            g.set_open(false);
            return;
        };
        let series = self.library.series.get(fix.series);
        let numbers: Vec<u32> = series
            .into_iter()
            .flat_map(|s| &s.episodes)
            .filter(|e| e.parsed.kind == NameKind::Episode)
            .filter_map(|e| e.parsed.episode.as_ref().map(|n| n.number))
            .collect();
        let rows = self.fix_rows();
        let asked = rematch::anilist_id(&fix.query);
        let note = if !fix.found.is_empty() || (asked.is_some() && !rows.is_empty()) {
            ""
        } else if fix.failed || (self.meta.offline && fix.loading) {
            "No connection to AniList."
        } else if fix.loading {
            "Searching AniList..."
        } else if !fix.query.trim().is_empty() || asked.is_some() {
            "Nothing on AniList matches that."
        } else {
            ""
        };
        let data: Vec<MatchRow> = rows
            .iter()
            .map(|s| {
                let title = s.title().to_owned();
                let (c1, c2) = art::colors(&title);
                let current = Some(s.id) == fix.current;
                let tags = [s.format_label().to_owned()]
                    .into_iter()
                    .chain(
                        s.year
                            .map(|y| calendar::season_label(&s.season, i64::from(y))),
                    )
                    .chain(s.episodes.map(|n| crate::fmt::count(n as usize, "episode")))
                    .filter(|t| !t.is_empty())
                    .map(SharedString::from)
                    .collect::<Vec<_>>();
                MatchRow {
                    romaji: s.romaji.as_str().into(),
                    cover: self.meta.data.image(&s.cover, ArtKind::Cover),
                    c1: art::color(c1),
                    c2: art::color(c2),
                    initials: art::initials(&title).into(),
                    tags: ModelRc::new(VecModel::from(tags)),
                    fits: current
                        .then(|| rematch::fits(&numbers, s.episodes))
                        .flatten()
                        .unwrap_or_default()
                        .into(),
                    current,
                    title: title.into(),
                }
            })
            .collect();
        g.set_title(fix.title.as_str().into());
        g.set_place(fix.place.as_str().into());
        g.set_query(fix.query.as_str().into());
        g.set_note(note.into());
        g.set_osk(fix.osk);
        g.set_rows(ModelRc::new(VecModel::from(data)));
        g.set_part(match fix.part {
            Part::Field => 0,
            Part::List => 1,
            Part::Plain => 2,
            Part::Cancel => 3,
        });
        g.set_selected(fix.selected.min(rows.len().saturating_sub(1)) as i32);
        g.set_open(true);
    }

    fn close_fix(&mut self) {
        self.modals.fix = None;
        self.modals.fix_timer.stop();
        self.sync_fix();
    }

    fn fix_type(&mut self, key: Key) {
        let Some(fix) = self.modals.fix.as_mut() else {
            return;
        };
        fix.part = Part::Field;
        if super::field::typed(&mut fix.query, key) {
            self.fix_search_later();
        }
    }

    fn fix_osk(&mut self, on: bool) {
        if let Some(fix) = self.modals.fix.as_mut() {
            fix.osk = on;
            fix.part = Part::Field;
        }
        self.sync_fix();
    }

    fn fix_osk_typed(&mut self, text: &str) {
        if self.ignore_input || self.modals.fix.is_none() {
            return;
        }
        let Some(input) = crate::input::parse(text, false) else {
            return;
        };
        match input.key {
            Key::Enter => self.fix_osk(false),
            Key::Escape => {}
            key => self.fix_type(key),
        }
    }

    fn fix_row_picked(&mut self, index: usize) {
        let Some(fix) = self.modals.fix.as_mut() else {
            return;
        };
        if fix.part == Part::List && fix.selected == index {
            self.fix_use(index);
            return;
        }
        fix.part = Part::List;
        fix.selected = index;
        fix.osk = false;
        self.sync_fix();
    }

    fn fix_use(&mut self, index: usize) {
        let Some(show) = self.fix_rows().get(index).map(|s| s.id) else {
            return;
        };
        self.apply_match(Choice::Show(show));
    }

    fn apply_match(&mut self, choice: Choice) {
        let Some(fix) = self.modals.fix.take() else {
            return;
        };
        self.modals.fix_timer.stop();
        self.sync_fix();
        if choice.show() == fix.current && choice != Choice::Plain {
            return;
        }
        let Some(picked) = self.library.series.get(fix.series) else {
            return;
        };
        let base = crate::meta::piece_of(&picked.key).0;
        let Some(series) = self.scanned.series.iter().find(|s| s.key == base).cloned() else {
            return;
        };
        let old: Vec<_> = series
            .episodes
            .iter()
            .map(|e| self.meta.data.episode_key(&series, e))
            .collect();
        let (name, value) = choice.setting(&fix.folder);
        self.persisted("the match", self.store.set_setting(&name, &value));
        self.meta.data.set_override(&series, choice);
        self.resplit();
        let moves = rematch::rekey(
            series
                .episodes
                .iter()
                .zip(old)
                .map(|(e, old)| (e.file.key(), old, self.meta.data.episode_key(&series, e))),
        );
        if let Err(e) = mio_store::keys::migrate(&**self.aliases.inner(), &moves) {
            eprintln!("mio: cannot move the progress to the new match: {e:#}");
        }
        self.refresh_keys();
        self.annotate_library();
        self.rebuild_library();
        self.rebuild_home();
        if self.screen == Screen::Series {
            self.series_rows_changed();
        }
        self.show_screen();
    }

    pub(super) fn fix_field(&self) -> Option<TextField<'_>> {
        let fix = self.modals.fix.as_ref()?;
        (fix.part == Part::Field).then(|| TextField::plain(&fix.query))
    }

    pub(super) fn input_fix(&mut self, input: Input) -> bool {
        if self.modals.fix.is_none() {
            return false;
        }
        let len = self.fix_rows().len();
        let Some(fix) = self.modals.fix.as_mut() else {
            return false;
        };
        match (fix.part, input.key) {
            (_, Key::Escape) if fix.osk => fix.osk = false,
            (Part::Field, Key::Enter) if fix.osk => fix.osk = false,
            (Part::Field, Key::Enter) => fix.osk = true,
            (_, Key::Escape) => {
                self.close_fix();
                return true;
            }
            (Part::Field, Key::Backspace) | (_, Key::Char(_)) => {
                self.fix_type(input.key);
                return true;
            }
            (Part::Field, Key::Space) => {
                self.fix_type(input.key);
                return true;
            }
            (Part::List | Part::Plain | Part::Cancel, Key::Backspace) => {
                self.close_fix();
                return true;
            }
            (Part::Field, Key::Down) => {
                fix.osk = false;
                fix.part = if len > 0 { Part::List } else { Part::Plain };
                fix.selected = 0;
            }
            (Part::List, Key::Up) if fix.selected == 0 => fix.part = Part::Field,
            (Part::List, Key::Up) => fix.selected -= 1,
            (Part::List, Key::Down) if fix.selected + 1 >= len => fix.part = Part::Plain,
            (Part::List, Key::Down) => fix.selected += 1,
            (Part::List, Key::Enter | Key::Space) => {
                let index = fix.selected;
                self.fix_use(index);
                return true;
            }
            (Part::Plain | Part::Cancel, Key::Up) => {
                if len > 0 {
                    fix.part = Part::List;
                    fix.selected = len - 1;
                } else {
                    fix.part = Part::Field;
                }
            }
            (Part::Plain, Key::Right) => fix.part = Part::Cancel,
            (Part::Cancel, Key::Left) => fix.part = Part::Plain,
            (Part::Plain, Key::Enter | Key::Space) => {
                self.apply_match(Choice::Plain);
                return true;
            }
            (Part::Cancel, Key::Enter | Key::Space) => {
                self.close_fix();
                return true;
            }
            _ => {}
        }
        self.sync_fix();
        true
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<FixMatch>();
    g.on_field_tapped(|| {
        with_app(|a| a.fix_osk(true));
    });
    g.on_row_picked(|i| {
        with_app(move |a| a.fix_row_picked(i as usize));
    });
    g.on_use_picked(|i| {
        with_app(move |a| a.fix_use(i as usize));
    });
    g.on_plain(|| {
        with_app(|a| a.apply_match(Choice::Plain));
    });
    g.on_cancel(|| {
        with_app(App::close_fix);
    });
    g.on_osk_typed(|text| {
        with_app(move |a| a.fix_osk_typed(text.as_str()));
    });
    g.on_osk_close(|| {
        with_app(|a| a.fix_osk(false));
    });
}
