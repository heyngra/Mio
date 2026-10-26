use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::App;
use crate::art;
use crate::home::Card;
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::library::LibraryState;
use crate::screen::{Action, Screen};
use crate::{Browse, CardData, HeroData, ShelfData};

fn card_data(card: &Card) -> CardData {
    let (c1, c2) = art::colors(&card.art);
    CardData {
        title: card.title.clone().into(),
        meta: card.meta.clone().into(),
        sub: card.sub.clone().into(),
        on_art: card.on_art.clone().into(),
        count: card.count as i32,
        fresh: card.fresh,
        progress: card.progress.unwrap_or(-1.0),
        source: icon(card.source),
        c1: art::color(c1),
        c2: art::color(c2),
        initials: art::initials(&card.art).into(),
    }
}

fn cards_model(cards: &[Card]) -> ModelRc<CardData> {
    ModelRc::new(VecModel::from(
        cards.iter().map(card_data).collect::<Vec<_>>(),
    ))
}

impl App {
    pub(super) fn sync_home(&self) {
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        match &self.home.hero {
            Some(h) => {
                let (c1, c2) = art::colors(&h.title);
                b.set_has_hero(true);
                b.set_hero(HeroData {
                    kicker: h.kicker.into(),
                    title: h.title.clone().into(),
                    score: h.score.clone().into(),
                    facts: ModelRc::new(VecModel::from(
                        h.facts.iter().map(|f| f.as_str().into()).collect::<Vec<SharedString>>(),
                    )),
                    genres: ModelRc::new(VecModel::from(
                        h.genres.iter().map(|g| g.to_string().into()).collect::<Vec<SharedString>>(),
                    )),
                    desc: h.desc.clone().into(),
                    play: h.play.clone().into(),
                    c1: art::color(c1),
                    c2: art::color(c2),
                    initials: art::initials(&h.title).into(),
                    series: h.series.is_some(),
                });
            }
            None => b.set_has_hero(false),
        }
        let shelves: Vec<ShelfData> = self
            .home
            .shelves
            .iter()
            .map(|s| ShelfData {
                title: s.title.clone().into(),
                tag: s.tag.into(),
                more: s.more.into(),
                wide: s.wide,
                cards: cards_model(&s.cards),
            })
            .collect();
        b.set_shelves(ModelRc::new(VecModel::from(shelves)));
        b.set_row(self.home.nav.row() as i32);
        b.set_col(self.home.nav.col() as i32);
        let note = if self.library.series.is_empty() && self.home.is_empty() {
            if self.scanning {
                "Scanning your folders..."
            } else {
                "No library yet. Open Files and add a folder with your anime."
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

    pub(super) fn sync_library(&self) {
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        b.set_grid(cards_model(&self.library_view.cards));
        b.set_grid_selected(self.library_view.selected() as i32);
    }

    pub(super) fn sync_series_head(&self, ui: &crate::AppWindow) {
        let Some(state) = &self.series else { return };
        let Some(series) = self.library.series.get(state.index) else {
            return;
        };
        let (c1, c2) = art::colors(&series.title);
        let watched = state
            .states
            .iter()
            .filter(|s| matches!(s, animeos_core::resume::ResumeState::Watched))
            .count();
        ui.set_head_title(series.title.clone().into());
        ui.set_head_initials(art::initials(&series.title).into());
        ui.set_head_c1(art::color(c1));
        ui.set_head_c2(art::color(c2));
        ui.set_head_meta(
            format!(
                "{} {} · {watched} watched",
                series.episodes.len(),
                if series.episodes.len() == 1 {
                    "episode"
                } else {
                    "episodes"
                }
            )
            .into(),
        );
    }

    pub(super) fn rebuild_library(&mut self) {
        let selected = self.library_view.selected();
        let cols = self.library_view.cols;
        self.library_view = LibraryState::new(&self.library, cols, selected);
    }

    pub(super) fn grid_cols(&mut self, cols: usize) {
        self.library_view.set_cols(cols);
        if self.screen == Screen::Library {
            self.sync_library();
        }
    }

    pub(super) fn input_home(&mut self, input: Input) -> Option<Action> {
        if self.home.nav.apply(input) {
            self.sync_home();
            return None;
        }
        match input.key {
            Key::Enter | Key::Space => self.home.activate(self.home.nav.row(), self.home.nav.col()),
            Key::Escape | Key::Backspace => {
                if !self.search.query.is_empty() {
                    self.set_query(String::new());
                    None
                } else if self.esc_quits {
                    Some(Action::Quit)
                } else {
                    None
                }
            }
            Key::Char(c) if !c.is_whitespace() => {
                self.search.typing = true;
                self.search.osk = false;
                let mut query = self.search.query.clone();
                query.push(c);
                self.set_query(query);
                None
            }
            _ => None,
        }
    }

    pub(super) fn input_library(&mut self, input: Input) -> Option<Action> {
        if self.library_view.nav.apply(input) {
            self.sync_library();
            return None;
        }
        match input.key {
            Key::Enter | Key::Space => self.library_view.activate(self.library_view.selected()),
            Key::Escape | Key::Backspace => Some(Action::Back),
            _ => None,
        }
    }

    pub(super) fn card_clicked(&mut self, row: usize, col: usize) {
        if self.ignore_input || self.screen != Screen::Home {
            return;
        }
        self.home.nav.select(row, col);
        let action = self.home.activate(row, col);
        self.after_action(action);
    }

    pub(super) fn grid_clicked(&mut self, index: usize) {
        if self.ignore_input || self.screen != Screen::Library {
            return;
        }
        let cols = self.library_view.cols;
        self.library_view.nav.select(index / cols, index % cols);
        let action = self.library_view.activate(index);
        self.after_action(action);
    }

    pub(super) fn hero_action(&mut self, col: usize) {
        self.card_clicked(0, col);
    }

}
