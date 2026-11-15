use std::collections::HashSet;
use std::sync::Arc;

use mio_anilist::{Filter, SHELF_LEN, Show};

pub fn shelf_rows<'a>(
    shelves: impl IntoIterator<Item = (&'a Filter, &'a Vec<Arc<Show>>)>,
) -> Vec<Vec<&'a Show>> {
    let mut shown = HashSet::new();
    shelves
        .into_iter()
        .map(|(filter, shows)| {
            shows
                .iter()
                .filter(|s| filter.genre.is_none() || shown.insert(s.id))
                .take(SHELF_LEN as usize)
                .map(|s| &**s)
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shows(ids: impl IntoIterator<Item = i64>) -> Vec<Arc<Show>> {
        ids.into_iter()
            .map(|id| {
                Arc::new(Show {
                    id,
                    ..Show::default()
                })
            })
            .collect()
    }

    fn genre(name: &str) -> Filter {
        Filter {
            genre: Some(name.into()),
            ..Filter::default()
        }
    }

    fn ids(row: &[&Show]) -> Vec<i64> {
        row.iter().map(|s| s.id).collect()
    }

    #[test]
    fn a_show_appears_in_the_first_genre_row_only_and_later_rows_fill_up_from_extra_results() {
        let len = SHELF_LEN as i64;
        let filters = [Filter::default(), genre("Action"), genre("Comedy")];
        let lists = [shows(1..=3), shows(1..=len), shows(len - 1..=2 * len + 5)];
        let rows = shelf_rows(filters.iter().zip(&lists));
        assert_eq!(ids(&rows[0]), [1, 2, 3]);
        assert_eq!(ids(&rows[1]), (1..=len).collect::<Vec<_>>());
        assert_eq!(ids(&rows[2]), (len + 1..=2 * len).collect::<Vec<_>>());
    }

    #[test]
    fn only_the_shown_cards_of_a_genre_row_block_later_rows() {
        let len = SHELF_LEN as i64;
        let filters = [genre("Romance"), genre("Fantasy")];
        let lists = [shows(1..=len + 5), shows([len + 3, 1])];
        let rows = shelf_rows(filters.iter().zip(&lists));
        assert_eq!(rows[0].len(), SHELF_LEN as usize);
        assert_eq!(ids(&rows[1]), [len + 3]);
    }

    #[test]
    fn rows_without_a_genre_keep_their_duplicates() {
        let filters = [Filter::default(), Filter::default()];
        let lists = [shows([7, 8]), shows([8, 7])];
        let rows = shelf_rows(filters.iter().zip(&lists));
        assert_eq!(ids(&rows[1]), [8, 7]);
    }
}
