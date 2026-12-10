use mio_system::{LAYOUTS, Layout};

use crate::nav::ListNav;
use crate::zone_search::fold_into;

#[derive(Default)]
pub struct LayoutSearch {
    keys: Vec<String>,
    folded: String,
    pub query: String,
    pub hits: Vec<usize>,
    pub nav: ListNav,
}

impl LayoutSearch {
    pub fn new(layouts: &[Layout]) -> Self {
        let keys = layouts
            .iter()
            .map(|l| {
                let mut key = String::new();
                fold_into(&format!("{} {}", l.name, l.code), &mut key);
                key
            })
            .collect();
        let mut search = Self {
            keys,
            ..Self::default()
        };
        search.set_query(String::new());
        search
    }

    pub fn all() -> Self {
        Self::new(LAYOUTS)
    }

    pub fn set_query(&mut self, query: String) {
        self.query = query;
        self.folded.clear();
        fold_into(&self.query, &mut self.folded);
        self.hits.clear();
        let words = self.folded.split_whitespace();
        self.hits.extend(
            self.keys
                .iter()
                .enumerate()
                .filter(|(_, key)| words.clone().all(|w| key.contains(w)))
                .map(|(i, _)| i),
        );
        self.nav = ListNav::new(self.hits.len());
    }

    pub fn select_layout(&mut self, layout_index: usize) {
        if let Some(pos) = self.hits.iter().position(|&i| i == layout_index) {
            self.nav.select(pos);
        }
    }

    pub fn layout_at(&self, row: usize) -> Option<usize> {
        self.hits.get(row).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_lists_every_layout() {
        let search = LayoutSearch::all();
        assert_eq!(search.hits.len(), LAYOUTS.len());
        assert_eq!(search.layout_at(0), Some(0));
    }

    #[test]
    fn queries_match_name_and_code_case_insensitively() {
        let mut search = LayoutSearch::all();
        search.set_query("swed".into());
        let codes: Vec<&str> = search.hits.iter().map(|&i| LAYOUTS[i].code).collect();
        assert_eq!(codes, ["se"]);

        search.set_query("english uk".into());
        let codes: Vec<&str> = search.hits.iter().map(|&i| LAYOUTS[i].code).collect();
        assert_eq!(codes, ["gb"]);

        search.set_query("latam".into());
        let codes: Vec<&str> = search.hits.iter().map(|&i| LAYOUTS[i].code).collect();
        assert_eq!(codes, ["latam"]);

        search.set_query("zzzzz".into());
        assert!(search.hits.is_empty());
        assert_eq!(search.layout_at(0), None);
    }
}
