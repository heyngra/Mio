use super::super::App;
use super::cards::show_facts;
use super::cards::strings;
use crate::art;
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::screen::{Action, Screen};
use crate::{Browse, HeroData, ShelfData};
use mio_anilist::{ArtKind, Show};
use slint::{ComponentHandle, Image};

pub(super) const HERO_TURN: std::time::Duration = std::time::Duration::from_secs(8);

impl App {
    pub(super) fn hero_data(&self, h: &crate::home::Hero) -> HeroData {
        let (c1, c2) = art::colors(&h.title);
        let series = h.series.and_then(|i| self.library.series.get(i));
        let show = match h.show {
            Some(id) => self.meta.data.full(id),
            None => series.and_then(|s| self.meta.data.series(s)),
        };
        let episodes = series.map_or(0, |s| s.episodes.len());
        HeroData {
            title: show.map_or(h.title.as_str(), Show::title).into(),
            score: show
                .map_or_else(|| h.score.clone(), Show::score_label)
                .into(),
            facts: strings(show.map_or_else(|| h.facts.clone(), |s| show_facts(s, episodes))),
            genres: strings(match show {
                Some(s) => s.genres.iter().take(4).cloned().collect::<Vec<_>>(),
                None => h.genres.iter().map(|g| g.to_string()).collect(),
            }),
            desc: show
                .map_or(h.desc.as_str(), |s| s.description.as_str())
                .into(),
            play: h.play.clone().into(),
            banner: show.map_or_else(Image::default, |s| {
                self.meta.data.image(&s.banner, ArtKind::Banner)
            }),
            c1: art::color(c1),
            c2: art::color(c2),
            initials: art::initials(&h.title).into(),
            series: h.series.is_some(),
            details: h.show.is_some(),
            more: h.show.is_none(),
            dots: if self.home.slides.len() > 1 {
                self.home.slides.len() as i32
            } else {
                0
            },
            dot: self.home.slide as i32,
        }
    }

    pub(crate) fn sync_home(&self) {
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        match &self.home.hero {
            Some(h) => {
                b.set_has_hero(true);
                b.set_hero(self.hero_data(h));
                let slides: Vec<HeroData> =
                    self.home.slides.iter().map(|h| self.hero_data(h)).collect();
                crate::models::sync(b.get_hero_slides(), slides, |m| b.set_hero_slides(m));
            }
            None => {
                b.set_has_hero(false);
                b.set_hero(HeroData::default());
                crate::models::sync(b.get_hero_slides(), Vec::<HeroData>::new(), |m| {
                    b.set_hero_slides(m)
                });
            }
        }
        self.arm_hero_timer(false);
        let shelves = self.home.shelves.iter().map(|shelf| {
            let cards = self.cards_data(&shelf.cards, &shelf.cells, shelf.wide);
            (
                ShelfData {
                    title: shelf.title.as_str().into(),
                    tag: shelf.tag.into(),
                    tag_icon: icon(shelf.tag_icon),
                    tag_accent: shelf.tag_accent,
                    more: shelf.more.label().into(),
                    wide: shelf.wide,
                    ..ShelfData::default()
                },
                cards,
            )
        });
        crate::models::sync_shelves(b.get_shelves(), shelves, |m| b.set_shelves(m));
        self.sync_home_focus(&b);
        let note = if self.library.series.is_empty() && self.home.is_empty() {
            if self.scanning {
                "Scanning your folders..."
            } else {
                "No library yet. Add a folder in Files."
            }
        } else if self.home.is_empty() && !self.search.query.is_empty() {
            "Nothing matches that."
        } else if self.scanning && self.home.hero.is_none() {
            "Scanning for changes..."
        } else {
            ""
        };
        b.set_note(note.into());
    }

    fn sync_home_focus(&self, browse: &Browse) {
        browse.set_row(self.home.nav.row() as i32);
        browse.set_col(self.home.nav.col() as i32);
    }

    pub(crate) fn input_home(&mut self, input: Input) -> Option<Action> {
        if let Some(step) = self.home.slide_dir(input.key) {
            self.request_turn(step);
            return None;
        }
        if self.home.nav.apply(input) {
            if let Some(ui) = self.ui() {
                self.sync_home_focus(&ui.global::<Browse>());
            }
            return None;
        }
        match input.key {
            Key::Enter | Key::Space => {
                let (row, col) = (self.home.nav.row(), self.home.nav.col());
                match self.home.cell_at(row, col) {
                    Some(crate::home::Cell::HeroMore) => self.hero_more(),
                    Some(crate::home::Cell::ShelfMore(shelf)) => self.shelf_more(shelf),
                    _ => return self.home.activate(row, col),
                }
                None
            }
            Key::Menu => {
                let (row, col) = (self.home.nav.row(), self.home.nav.col());
                if !self.home.has_options(row, col) {
                    return None;
                }
                if self.home.shelf_of(row).is_none() {
                    self.hero_more();
                } else {
                    self.card_held(row, col);
                }
                None
            }
            Key::Escape | Key::Backspace => {
                if self.home.history {
                    self.toggle_history(false);
                    None
                } else if !self.search.query.is_empty() {
                    self.set_query(String::new());
                    None
                } else if self.esc_quits {
                    Some(Action::Quit)
                } else {
                    None
                }
            }
            Key::Char(c) if !c.is_whitespace() => {
                if self.screen != Screen::Search {
                    self.screen = Screen::Search;
                    self.rebuild_library();
                    self.refresh_search();
                }
                self.search.typing = true;
                self.search.osk = false;
                let mut query = self.search.query.clone();
                query.push(c);
                self.apply_query(query);
                self.show_screen();
                None
            }
            _ => None,
        }
    }

    pub(crate) fn shelf_more(&mut self, shelf: usize) {
        let Some(shelf) = self.home.shelves.get(shelf) else {
            return;
        };
        let (title, more) = (shelf.title.clone(), shelf.more);
        match more {
            crate::home::More::Schedule => self.navigate(crate::RailItem::Schedule),
            crate::home::More::Library => self.open_library_planning(),
            crate::home::More::Sequels => self.open_missed_sequels(),
            crate::home::More::List if self.open_home_list(&title) => {}
            _ => self.toggle_history(!self.home_history),
        }
    }

    pub(crate) fn toggle_history(&mut self, on: bool) {
        if self.ignore_input || self.screen != Screen::Home || self.home_history == on {
            return;
        }
        self.home_history = on;
        self.home = Default::default();
        self.rebuild_home();
        self.show_screen();
    }

    pub(crate) fn card_clicked(&mut self, row: usize, col: usize) {
        if self.ignore_input || self.screen != Screen::Home {
            return;
        }
        self.home.nav.select(row, col);
        if let Some(ui) = self.ui() {
            self.sync_home_focus(&ui.global::<Browse>());
        }
        if let Some(action) = self.home.activate(row, col) {
            self.handle(action);
        }
    }

    pub(crate) fn arm_hero_timer(&self, restart: bool) {
        let turning = self.screen == Screen::Home
            && !self.home.history
            && self.hero_turns.keep_turning(self.home.slides.len());
        if !turning {
            self.hero_timer.stop();
        } else if restart || !self.hero_timer.running() {
            self.hero_timer
                .start(slint::TimerMode::Repeated, HERO_TURN, || {
                    super::super::with_app(App::turn_hero);
                });
        }
    }

    pub(super) fn turn_hero(&mut self) {
        if self.screen != Screen::Home {
            self.hero_timer.stop();
            return;
        }
        if self.ignore_input || self.modals.card_menu.is_some() {
            return;
        }
        self.hero_turns.turned();
        self.request_turn(1);
    }

    pub(super) fn request_turn(&self, step: i32) {
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        b.set_hero_go_dir(step);
        b.set_hero_go(b.get_hero_go().wrapping_add(1));
    }

    pub(crate) fn hero_slide(&mut self, i: usize) {
        if self.screen != Screen::Home {
            return;
        }
        self.home.goto_slide(i);
        if let Some(ui) = self.ui()
            && let Some(hero) = &self.home.hero
        {
            let browse = ui.global::<Browse>();
            browse.set_hero(self.hero_data(hero));
            self.sync_home_focus(&browse);
        }
        self.arm_hero_timer(true);
    }

    pub(crate) fn hero_action(&mut self, col: usize) {
        self.card_clicked(0, col);
    }

    pub(crate) fn hero_details(&mut self) {
        let col = self.home.hero.as_ref().and_then(|h| {
            h.cells()
                .iter()
                .position(|c| *c == crate::home::Cell::HeroDetails)
        });
        if let Some(col) = col {
            self.card_clicked(0, col);
        }
    }
}
