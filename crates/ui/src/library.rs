use animeos_core::library::Library;

use crate::grid::GridNav;
use crate::home::{Card, series_card};
use crate::screen::Action;

#[derive(Debug, Clone)]
pub struct LibraryState {
    pub cards: Vec<Card>,
    pub nav: GridNav,
    pub cols: usize,
}

impl Default for LibraryState {
    fn default() -> Self {
        Self::new(&Library::default(), 6, 0)
    }
}

impl LibraryState {
    pub fn new(library: &Library, cols: usize, selected: usize) -> Self {
        let cards: Vec<Card> = library.series.iter().map(|s| series_card(s, "")).collect();
        let cols = cols.max(1);
        let mut nav = GridNav::wrapped(cards.len(), cols);
        nav.select(selected / cols, selected % cols);
        Self { cards, nav, cols }
    }

    pub fn set_cols(&mut self, cols: usize) {
        let cols = cols.max(1);
        if cols != self.cols {
            let flat = self.nav.flat();
            self.cols = cols;
            self.nav = GridNav::wrapped(self.cards.len(), cols);
            self.nav.select(flat / cols, flat % cols);
        }
    }

    pub fn selected(&self) -> usize {
        self.nav.flat()
    }

    pub fn activate(&self, index: usize) -> Option<Action> {
        (index < self.cards.len()).then_some(Action::OpenSeries(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use animeos_core::library::build_library;
    use animeos_core::media::FileEntry;
    use std::path::PathBuf;

    fn library(n: usize) -> Library {
        build_library((0..n).map(|i| FileEntry {
            path: PathBuf::from(format!("D:/[G] Show {i} - 01.mkv")),
            size: 1,
        }))
    }

    #[test]
    fn resizing_keeps_the_same_card_focused() {
        let mut state = LibraryState::new(&library(10), 5, 7);
        assert_eq!((state.nav.row(), state.nav.col()), (1, 2));
        state.set_cols(3);
        assert_eq!(state.selected(), 7);
        assert_eq!((state.nav.row(), state.nav.col()), (2, 1));
    }

    #[test]
    fn activation_opens_the_series() {
        let state = LibraryState::new(&library(3), 4, 0);
        assert_eq!(state.activate(2), Some(Action::OpenSeries(2)));
        assert_eq!(state.activate(3), None);
    }
}
