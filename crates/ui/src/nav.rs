use crate::input::{Input, Key};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListNav {
    len: usize,
    index: usize,
}

impl ListNav {
    pub fn new(len: usize) -> Self {
        Self { len, index: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn index(&self) -> usize {
        self.index
    }

    pub fn select(&mut self, index: usize) {
        self.index = index.min(self.len.saturating_sub(1));
    }

    pub fn resize(&mut self, len: usize) {
        self.len = len;
        self.select(self.index);
    }

    pub fn up(&mut self) -> bool {
        self.step(-1)
    }

    pub fn down(&mut self) -> bool {
        self.step(1)
    }

    pub fn page(&mut self, rows: isize) -> bool {
        self.step(rows)
    }

    pub fn home(&mut self) -> bool {
        self.jump(0)
    }

    pub fn end(&mut self) -> bool {
        self.jump(self.len.saturating_sub(1))
    }

    fn step(&mut self, delta: isize) -> bool {
        let target =
            (self.index as isize + delta).clamp(0, self.len.saturating_sub(1) as isize) as usize;
        self.jump(target)
    }

    fn jump(&mut self, target: usize) -> bool {
        let changed = target != self.index && !self.is_empty();
        if changed {
            self.index = target;
        }
        changed
    }
}

const PAGE_ROWS: isize = 8;

impl ListNav {
    pub fn apply(&mut self, input: Input) -> bool {
        match input.key {
            Key::Up => self.up(),
            Key::Down => self.down(),
            Key::PageUp => self.page(-PAGE_ROWS),
            Key::PageDown => self.page(PAGE_ROWS),
            Key::Home => self.home(),
            Key::End => self.end(),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_at_both_ends() {
        let mut nav = ListNav::new(3);
        assert!(!nav.up());
        assert!(nav.down());
        assert!(nav.down());
        assert!(!nav.down());
        assert_eq!(nav.index(), 2);
    }

    #[test]
    fn empty_list_never_moves() {
        let mut nav = ListNav::new(0);
        assert!(!nav.down());
        assert!(!nav.end());
        assert_eq!(nav.index(), 0);
    }

    #[test]
    fn paging_and_jumps() {
        let mut nav = ListNav::new(20);
        assert!(nav.page(8));
        assert_eq!(nav.index(), 8);
        assert!(nav.end());
        assert_eq!(nav.index(), 19);
        assert!(!nav.page(8));
        assert!(nav.home());
        assert_eq!(nav.index(), 0);
    }

    #[test]
    fn keys_drive_the_nav() {
        let mut nav = ListNav::new(5);
        assert!(nav.apply(Input::plain(Key::Down)));
        assert_eq!(nav.index(), 1);
        assert!(nav.apply(Input::plain(Key::End)));
        assert_eq!(nav.index(), 4);
        assert!(!nav.apply(Input::plain(Key::Left)));
    }
}
