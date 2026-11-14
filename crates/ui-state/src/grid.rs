use crate::input::{Input, Key};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GridNav {
    rows: Vec<usize>,
    row: usize,
    col: usize,
}

pub fn grid_step(index: usize, len: usize, cols: usize, key: Key) -> Option<usize> {
    let cols = cols.max(1);
    let last = len.saturating_sub(1);
    Some(match key {
        Key::Left => index.saturating_sub(1),
        Key::Right => (index + 1).min(last),
        Key::Up if index < cols => return None,
        Key::Up => index - cols,
        Key::Down if index + cols <= last => index + cols,
        Key::Down => index,
        _ => index,
    })
}

pub fn rows_step(index: usize, rows: &[usize], key: Key) -> Option<usize> {
    let starts: Vec<usize> = rows
        .iter()
        .scan(0, |at, len| {
            let start = *at;
            *at += len;
            Some(start)
        })
        .collect();
    let row = (0..rows.len())
        .rev()
        .find(|&r| rows[r] > 0 && index >= starts[r])?;
    let col = index - starts[row];
    let land = |r: usize| starts[r] + col.min(rows[r] - 1);
    Some(match key {
        Key::Left => index - usize::from(col > 0),
        Key::Right => index + usize::from(col + 1 < rows[row]),
        Key::Up => land((0..row).rev().find(|&r| rows[r] > 0)?),
        Key::Down => (row + 1..rows.len())
            .find(|&r| rows[r] > 0)
            .map_or(index, land),
        _ => index,
    })
}

impl GridNav {
    pub fn new(rows: Vec<usize>) -> Self {
        let mut nav = Self {
            rows,
            row: 0,
            col: 0,
        };
        nav.settle();
        nav
    }

    pub fn wrapped(len: usize, cols: usize) -> Self {
        let cols = cols.max(1);
        let mut rows = vec![cols; len / cols];
        if !len.is_multiple_of(cols) {
            rows.push(len % cols);
        }
        Self::new(rows)
    }

    pub fn row(&self) -> usize {
        self.row
    }

    pub fn col(&self) -> usize {
        self.col
    }

    pub fn row_len(&self, row: usize) -> usize {
        self.rows.get(row).copied().unwrap_or(0)
    }

    pub fn select(&mut self, row: usize, col: usize) {
        self.row = row;
        self.col = col;
        self.settle();
    }

    fn settle(&mut self) {
        self.row = self.row.min(self.rows.len().saturating_sub(1));
        if self.row_len(self.row) == 0
            && let Some(next) = (0..self.rows.len()).find(|&r| self.rows[r] > 0)
        {
            self.row = next;
        }
        self.col = self.col.min(self.row_len(self.row).saturating_sub(1));
    }

    fn vertical(&mut self, delta: isize) -> bool {
        let (here, step) = (self.row, delta.signum());
        let Some(last) = self.rows.len().checked_sub(1) else {
            return false;
        };
        let target = here.saturating_add_signed(delta).min(last);
        let full = |r: &usize| self.rows[*r] > 0;
        let found = if step > 0 {
            (target..=last)
                .find(full)
                .or_else(|| (here + 1..target).rev().find(full))
        } else {
            (0..=target)
                .rev()
                .find(full)
                .or_else(|| (target + 1..here).find(full))
        };
        let Some(row) = found.filter(|&r| r != here) else {
            return false;
        };
        self.row = row;
        self.col = self.col.min(self.row_len(row) - 1);
        true
    }

    fn horizontal(&mut self, delta: isize) -> bool {
        let col = self.col as isize + delta;
        if col < 0 || col as usize >= self.row_len(self.row) {
            return false;
        }
        self.col = col as usize;
        true
    }

    pub fn apply(&mut self, input: Input) -> bool {
        match input.key {
            Key::Up => self.vertical(-1),
            Key::Down => self.vertical(1),
            Key::Left => self.horizontal(-1),
            Key::Right => self.horizontal(1),
            Key::Home => {
                let moved = self.col != 0;
                self.col = 0;
                moved
            }
            Key::End => {
                let last = self.row_len(self.row).saturating_sub(1);
                let moved = self.col != last;
                self.col = last;
                moved
            }
            Key::PageUp => self.vertical(-3),
            Key::PageDown => self.vertical(3),
            _ => false,
        }
    }

    pub fn flat(&self) -> usize {
        self.rows[..self.row.min(self.rows.len())]
            .iter()
            .sum::<usize>()
            + self.col
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(k: Key) -> Input {
        Input::plain(k)
    }

    #[test]
    fn rows_step_moves_along_a_row_and_lands_in_the_next_one() {
        let rows = [4, 0, 7];
        assert_eq!(rows_step(0, &rows, Key::Left), Some(0));
        assert_eq!(rows_step(2, &rows, Key::Right), Some(3));
        assert_eq!(rows_step(3, &rows, Key::Right), Some(3));
        assert_eq!(rows_step(3, &rows, Key::Down), Some(7));
        assert_eq!(rows_step(10, &rows, Key::Up), Some(3));
        assert_eq!(rows_step(5, &rows, Key::Up), Some(1));
        assert_eq!(rows_step(1, &rows, Key::Up), None);
        assert_eq!(rows_step(9, &rows, Key::Down), Some(9));
        assert_eq!(rows_step(0, &[0, 3], Key::Up), None);
    }

    #[test]
    fn a_two_column_tile_grid_over_single_rows_and_a_button_row() {
        let rows = [2, 1, 1, 3];
        assert_eq!(rows_step(0, &rows, Key::Right), Some(1));
        assert_eq!(rows_step(1, &rows, Key::Down), Some(2));
        assert_eq!(rows_step(2, &rows, Key::Right), Some(2));
        assert_eq!(rows_step(3, &rows, Key::Down), Some(4));
        assert_eq!(rows_step(6, &rows, Key::Up), Some(3));
        assert_eq!(rows_step(2, &rows, Key::Up), Some(0));
    }

    #[test]
    fn moving_between_rows_keeps_the_column_as_far_as_it_reaches() {
        let mut nav = GridNav::new(vec![5, 2, 4]);
        nav.select(0, 4);
        assert!(nav.apply(key(Key::Down)));
        assert_eq!((nav.row(), nav.col()), (1, 1));
        assert!(nav.apply(key(Key::Down)));
        assert_eq!((nav.row(), nav.col()), (2, 1));
    }

    #[test]
    fn edges_do_not_wrap() {
        let mut nav = GridNav::new(vec![2, 2]);
        assert!(!nav.apply(key(Key::Left)));
        assert!(!nav.apply(key(Key::Up)));
        assert!(nav.apply(key(Key::Right)));
        assert!(!nav.apply(key(Key::Right)));
        assert!(nav.apply(key(Key::Down)));
        assert!(!nav.apply(key(Key::Down)));
    }

    #[test]
    fn a_page_jump_stops_at_the_last_filled_row() {
        let mut nav = GridNav::new(vec![3, 3, 3, 0]);
        assert!(nav.apply(key(Key::PageDown)));
        assert_eq!(nav.row(), 2);
        assert!(!nav.apply(key(Key::PageDown)));
        assert!(nav.apply(key(Key::PageUp)));
        assert_eq!(nav.row(), 0);
    }

    #[test]
    fn empty_rows_are_skipped() {
        let mut nav = GridNav::new(vec![3, 0, 3]);
        assert!(nav.apply(key(Key::Down)));
        assert_eq!(nav.row(), 2);
        assert!(nav.apply(key(Key::Up)));
        assert_eq!(nav.row(), 0);
        assert_eq!(GridNav::new(vec![0, 2]).row(), 1);
    }

    #[test]
    fn a_wrapped_grid_has_a_short_last_row() {
        let mut nav = GridNav::wrapped(7, 3);
        assert_eq!(nav.row_len(2), 1);
        nav.select(1, 2);
        assert_eq!(nav.flat(), 5);
        assert!(nav.apply(key(Key::Down)));
        assert_eq!((nav.row(), nav.col()), (2, 0));
        assert_eq!(nav.flat(), 6);
    }

    #[test]
    fn selecting_past_the_end_clamps() {
        let mut nav = GridNav::new(vec![2, 2]);
        nav.select(9, 9);
        assert_eq!((nav.row(), nav.col()), (1, 1));
    }

    #[test]
    fn grid_steps_move_by_rows_and_stop_at_the_edges() {
        assert_eq!(grid_step(0, 10, 4, Key::Right), Some(1));
        assert_eq!(grid_step(9, 10, 4, Key::Right), Some(9));
        assert_eq!(grid_step(1, 10, 4, Key::Down), Some(5));
        assert_eq!(grid_step(7, 10, 4, Key::Down), Some(7));
        assert_eq!(grid_step(5, 10, 4, Key::Up), Some(1));
        assert_eq!(grid_step(2, 10, 4, Key::Up), None);
    }
}
