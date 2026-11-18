use super::super::App;
use super::super::picker::Pick;
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::library::{Filter as LibFilter, Focus, Sort, Streamed};
use crate::overlays::Kind;
use crate::screen::{Action, Screen};
use crate::{Browse, FilterItem};
use slint::{ComponentHandle, SharedString};

impl App {
    pub(crate) fn sync_library(&self) {
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        let view = &self.library_view;
        let cells = view.cells();
        let grid = slint::Model::iter(&self.cards_model(&view.cards, &cells, false)).collect();
        crate::models::sync(b.get_grid(), grid, |m| b.set_grid(m));
        b.set_grid_selected(view.selected() as i32);
        let tally = view.tally();
        let chips: Vec<FilterItem> = view
            .filters()
            .into_iter()
            .map(|f| {
                let on = view.is_on(f);
                let (glyph, count) = match f {
                    LibFilter::OnPc => ("hard-drive", Some(tally.of(f))),
                    LibFilter::Streamed => ("magnet", Some(tally.of(f))),
                    LibFilter::List(_) => ("", Some(tally.of(f))),
                    LibFilter::Airing => ("calendar", Some(tally.of(f))),
                    LibFilter::Movies => ("", None),
                    LibFilter::Genre => ("sliders-horizontal", None),
                };
                let glyph = if on && !matches!(f, LibFilter::Genre | LibFilter::List(_)) {
                    "check"
                } else {
                    glyph
                };
                FilterItem {
                    label: if f == LibFilter::Genre {
                        view.genre_label()
                    } else {
                        f.label()
                    }
                    .into(),
                    icon: if glyph.is_empty() {
                        Default::default()
                    } else {
                        icon(glyph)
                    },
                    count: count.map_or_else(SharedString::new, |n| n.to_string().into()),
                    on,
                    disabled: false,
                    dot: if let LibFilter::List(status) = f {
                        super::super::accountsui::badge_status(status)
                    } else {
                        0
                    },
                }
            })
            .collect();
        let split = chips.len().saturating_sub(2);
        crate::models::sync(b.get_lib_chips(), chips[..split].to_vec(), |m| {
            b.set_lib_chips(m)
        });
        crate::models::sync(b.get_lib_chips2(), chips[split..].to_vec(), |m| {
            b.set_lib_chips2(m)
        });
        b.set_lib_sort(FilterItem {
            label: view.sort_label().into(),
            icon: icon("arrow-up-down"),
            count: SharedString::new(),
            on: view.sort != Sort::default(),
            disabled: false,
            dot: 0,
        });
        b.set_lib_focus(match view.focus {
            Focus::Grid => 0,
            Focus::Chips => 1,
        });
        b.set_lib_focus_index(view.chip as i32);
    }

    pub(crate) fn rebuild_library(&mut self) {
        self.library_view.rebuild(&self.library, &*self.store);
        if !self.prefs.hidden.is_empty() {
            let library = &self.library;
            let hidden = &self.prefs.hidden;
            self.library_view.hide_series(|i| {
                library
                    .series
                    .get(i)
                    .is_some_and(|s| hidden.iter().any(|(key, _)| *key == s.key))
            });
        }
        self.annotate_library();
    }

    pub(crate) fn refresh_streamed(&mut self) {
        self.torrent_history_load();
        let shows: Vec<Streamed> = self
            .torrents
            .history
            .iter()
            .filter(|e| e.show != 0)
            .map(|e| {
                let show = self.meta.data.full(e.show);
                let local = self.meta.data.local_series(&self.library, e.show);
                let episodes = if local.is_none() {
                    show.and_then(|s| s.aired()).unwrap_or(0)
                } else {
                    0
                };
                let watched = (1..=episodes)
                    .take_while(|&n| self.episode_watched(e.show, n))
                    .count();
                Streamed {
                    show: e.show,
                    title: show.map_or_else(|| e.title.clone(), |s| s.title().to_string()),
                    meta: show.map(|s| self.show_line(s)).unwrap_or_default(),
                    local,
                    genres: show.map(|s| s.genres.clone()).unwrap_or_default(),
                    movie: show.map(|s| s.is_movie()),
                    airing: show.is_some_and(|s| s.status == "RELEASING"),
                    episodes: episodes as usize,
                    watched,
                }
            })
            .collect();
        self.library_view.set_streamed(shows);
    }

    pub(crate) fn episode_watched(&self, show: i64, episode: u32) -> bool {
        if self.list_watched(show, episode) {
            return true;
        }
        let record = self
            .store
            .watch(&mio_core::media::MediaKey::al(show, episode))
            .ok()
            .flatten();
        let progress = record.map(|r| mio_core::resume::Progress {
            position: r.position,
            duration: r.duration,
        });
        mio_core::resume::classify(progress) == mio_core::resume::ResumeState::Watched
    }

    pub(crate) fn annotate_library(&mut self) {
        let (library, meta) = (&self.library, &self.meta.data);
        self.library_view.annotate(|i| {
            library
                .series
                .get(i)
                .and_then(|s| meta.series(s))
                .map_or((Vec::new(), None), |s| {
                    (s.genres.clone(), Some(s.is_movie()))
                })
        });
        self.refresh_library_list();
        self.refresh_streamed();
    }

    pub(super) fn library_genre_chip(&mut self) {
        if self.library_view.genre.is_some() {
            self.library_view.set_genre(None);
            self.sync_library();
            return;
        }
        let genres = self.library_view.genres();
        if genres.is_empty() {
            self.push_toast(crate::overlays::Toast::new(
                Kind::Info,
                "tag",
                "No genres yet",
            ));
            return;
        }
        self.open_picker(Pick::LibraryGenre, "Genre", genres, 0);
    }

    pub(crate) fn library_genre_picked(&mut self, genre: &str) {
        self.library_view.set_genre(Some(genre.to_string()));
        self.library_view.focus = Focus::Chips;
        self.sync_library();
    }

    pub(crate) fn library_show_torrents(&mut self) {
        self.refresh_streamed();
        self.library_view.show_streamed();
        self.library_view.focus = Focus::Grid;
    }

    pub(crate) fn input_library(&mut self, input: Input) -> Option<Action> {
        if self.library_view.focus != Focus::Grid {
            self.input_library_header(input);
            self.sync_library();
            return None;
        }
        if input.key == Key::Up && self.library_view.nav.row() == 0 {
            self.library_view.focus = Focus::Chips;
            self.sync_library();
            return None;
        }
        if self.library_view.nav.apply(input) {
            self.sync_library();
            return None;
        }
        match input.key {
            Key::Enter | Key::Space => self.library_view.activate(self.library_view.selected()),
            Key::Menu | Key::Char('m' | 'M') => {
                self.library_held(self.library_view.selected());
                None
            }
            Key::Escape | Key::Backspace => Some(Action::Back),
            _ => None,
        }
    }

    pub(super) fn input_library_header(&mut self, input: Input) {
        let view = &mut self.library_view;
        let count = view.filters().len() + 2;
        match input.key {
            Key::Enter | Key::Space if view.chip == count - 1 => self.library_toggle_view(),
            Key::Left => view.chip = (view.chip + count - 1) % count,
            Key::Right => view.chip = (view.chip + 1) % count,
            Key::Up => view.chip_up(),
            Key::Down => view.chip_down(),
            Key::Enter | Key::Space if view.is_genre(view.chip) => self.library_genre_chip(),
            Key::Enter | Key::Space => {
                let chip = view.chip;
                view.pick_chip(chip);
            }
            Key::Escape | Key::Backspace => view.focus = Focus::Grid,
            _ => {}
        }
    }

    fn library_toggle_view(&self) {
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        b.set_lib_view(1 - b.get_lib_view());
    }

    pub(crate) fn grid_clicked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Library {
            return;
        }
        let cols = self.library_view.cols;
        self.library_view.focus = Focus::Grid;
        self.library_view.nav.select(index / cols, index % cols);
        let action = self.library_view.activate(index);
        self.after_action(action);
    }

    pub(crate) fn library_chip_picked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Library {
            return;
        }
        self.library_view.focus = Focus::Chips;
        self.library_view.chip = index.min(self.library_view.sort_index());
        if self.library_view.is_genre(index) {
            self.library_genre_chip();
            return;
        }
        self.library_view.pick_chip(index);
        self.sync_library();
    }
}
