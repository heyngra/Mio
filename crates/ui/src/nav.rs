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

    pub fn index(&self) -> usize {
        self.index
    }


    pub fn select(&mut self, index: usize) {
        self.index = index.min(self.len.saturating_sub(1));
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
        let target = (self.index as isize + delta).clamp(0, self.len.saturating_sub(1) as isize) as usize;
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

#[derive(Debug, Clone, Copy, Default)]
pub struct Keys {
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub page_up: bool,
    pub page_down: bool,
    pub home: bool,
    pub end: bool,
    pub enter: bool,
    pub back: bool,
    pub shift: bool,
}

impl Keys {
    pub fn read(input: &egui::InputState) -> Self {
        let pressed = |k| input.key_pressed(k);
        Self {
            up: pressed(egui::Key::ArrowUp),
            down: pressed(egui::Key::ArrowDown),
            left: pressed(egui::Key::ArrowLeft),
            right: pressed(egui::Key::ArrowRight),
            page_up: pressed(egui::Key::PageUp),
            page_down: pressed(egui::Key::PageDown),
            home: pressed(egui::Key::Home),
            end: pressed(egui::Key::End),
            enter: pressed(egui::Key::Enter),
            back: pressed(egui::Key::Escape) || pressed(egui::Key::Backspace),
            shift: input.modifiers.shift,
        }
    }

    pub fn apply(&self, nav: &mut ListNav) -> bool {
        let mut moved = false;
        if self.up {
            moved |= nav.up();
        }
        if self.down {
            moved |= nav.down();
        }
        if self.page_up {
            moved |= nav.page(-PAGE_ROWS);
        }
        if self.page_down {
            moved |= nav.page(PAGE_ROWS);
        }
        if self.home {
            moved |= nav.home();
        }
        if self.end {
            moved |= nav.end();
        }
        moved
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
        let keys = Keys { down: true, ..Keys::default() };
        assert!(keys.apply(&mut nav));
        assert_eq!(nav.index(), 1);
        let keys = Keys { end: true, ..Keys::default() };
        assert!(keys.apply(&mut nav));
        assert_eq!(nav.index(), 4);
        assert!(!Keys::default().apply(&mut nav));
    }
}
