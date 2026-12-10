use mio_system::timezone::Zone;

use crate::nav::ListNav;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZonePick {
    Automatic,
    Zone(usize),
}

#[derive(Default)]
pub struct ZoneSearch {
    keys: Vec<String>,
    folded: String,
    pub query: String,
    pub hits: Vec<usize>,
    pub nav: ListNav,
}

impl ZoneSearch {
    pub fn new(zones: &[Zone]) -> Self {
        let keys = zones
            .iter()
            .map(|z| {
                let mut key = String::new();
                fold_into(&format!("{} {} {}", z.city(), z.place, z.name), &mut key);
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
        self.nav = ListNav::new(self.hits.len() + 1);
    }

    pub fn pick(&self, row: usize) -> Option<ZonePick> {
        match row {
            0 => Some(ZonePick::Automatic),
            _ => self.hits.get(row - 1).map(|&i| ZonePick::Zone(i)),
        }
    }
}

pub(crate) fn fold_into(text: &str, out: &mut String) {
    for c in text.chars() {
        let plain = match c {
            'à'..='å' | 'À'..='Å' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'Ç' | 'ć' | 'č' => 'c',
            'è'..='ë' | 'È'..='Ë' | 'ē' | 'ę' | 'ě' => 'e',
            'ì'..='ï' | 'Ì'..='Ï' | 'ī' | 'ı' => 'i',
            'ñ' | 'Ñ' | 'ń' | 'ň' => 'n',
            'ò'..='ö' | 'ø' | 'Ò'..='Ö' | 'Ø' | 'ō' | 'ő' => 'o',
            'ù'..='ü' | 'Ù'..='Ü' | 'ū' | 'ů' | 'ű' => 'u',
            'ý' | 'ÿ' | 'Ý' => 'y',
            'ł' | 'Ł' => 'l',
            'ś' | 'š' | 'ş' | 'Ś' | 'Š' => 's',
            'ź' | 'ż' | 'ž' | 'Ź' | 'Ż' | 'Ž' => 'z',
            'ř' => 'r',
            'ť' | 'ţ' => 't',
            'ď' => 'd',
            'ğ' => 'g',
            '_' | '/' | ',' | '(' | ')' => ' ',
            c => c,
        };
        out.extend(plain.to_lowercase());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(name: &str, place: &str) -> Zone {
        Zone {
            name: name.into(),
            place: place.into(),
            at: None,
        }
    }

    fn zones() -> Vec<Zone> {
        vec![
            zone("America/Sao_Paulo", "Brazil (southeast)"),
            zone("Indian/Reunion", "Réunion"),
            zone("Europe/Warsaw", "Poland"),
            zone("America/Curacao", "Curaçao"),
        ]
    }

    #[test]
    fn an_empty_query_lists_automatic_then_every_zone() {
        let search = ZoneSearch::new(&zones());
        assert_eq!(search.hits, [0, 1, 2, 3]);
        assert_eq!(search.pick(0), Some(ZonePick::Automatic));
        assert_eq!(search.pick(3), Some(ZonePick::Zone(2)));
        assert_eq!(search.pick(9), None);
    }

    #[test]
    fn queries_match_city_and_region_without_accents_or_case() {
        let mut search = ZoneSearch::new(&zones());
        search.set_query("são".into());
        assert_eq!(search.hits, [0]);
        search.set_query("reunion".into());
        assert_eq!(search.hits, [1]);
        search.set_query("CURAÇAO".into());
        assert_eq!(search.hits, [3]);
        search.set_query("poland".into());
        assert_eq!(search.hits, [2]);
        search.set_query("brazil paulo".into());
        assert_eq!(search.hits, [0]);
        search.set_query("tokyo".into());
        assert!(search.hits.is_empty());
        assert_eq!(search.pick(0), Some(ZonePick::Automatic));
        assert_eq!(search.pick(1), None);
    }
}
