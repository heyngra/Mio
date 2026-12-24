use crate::input::Key;

pub(super) const ADD: i32 = 0;
pub(super) const WATCH: i32 = 1;
pub(super) const PAUSE: i32 = 2;
pub(super) const STOP: i32 = 3;
pub(super) const SEARCH: i32 = 4;
const RECENT: i32 = 10;
const EPISODE: i32 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Spot {
    Button(i32),
    Recent(usize),
    Episode(usize),
}

pub(super) fn spot(stop: i32) -> Spot {
    if stop >= EPISODE {
        Spot::Episode((stop - EPISODE) as usize)
    } else if stop >= RECENT {
        Spot::Recent((stop - RECENT) as usize)
    } else {
        Spot::Button(stop)
    }
}

pub(super) fn recent(index: usize) -> i32 {
    RECENT + index as i32
}

pub(super) fn episode(index: usize) -> i32 {
    EPISODE + index as i32
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Layout {
    pub active: bool,
    pub episodes: usize,
    pub recent: usize,
    pub cols: usize,
    pub wide: bool,
    pub at_episode: usize,
    pub at_recent: usize,
}

impl Layout {
    pub(super) fn settle(&self, stop: i32) -> i32 {
        match spot(stop) {
            Spot::Button(SEARCH) if self.active || self.recent > 0 => ADD,
            Spot::Button(WATCH | PAUSE | STOP) if !self.active => ADD,
            Spot::Episode(_) if self.episodes == 0 => ADD,
            Spot::Recent(_) if self.recent == 0 => ADD,
            Spot::Episode(i) => episode(i.min(self.episodes - 1)),
            Spot::Recent(i) => recent(i.min(self.recent - 1)),
            Spot::Button(_) => stop,
        }
    }

    pub(super) fn step(&self, stop: i32, key: Key) -> i32 {
        let next = if self.active {
            self.step_active(stop, key)
        } else {
            self.step_idle(stop, key)
        };
        self.settle(next)
    }

    fn step_idle(&self, stop: i32, key: Key) -> i32 {
        let cols = self.cols.max(1);
        match (spot(stop), key) {
            (Spot::Button(ADD), Key::Right) if self.recent == 0 => SEARCH,
            (Spot::Button(SEARCH), Key::Left) => ADD,
            (Spot::Button(ADD), Key::Down) if self.recent > 0 => recent(0),
            (Spot::Recent(i), Key::Left) if i % cols > 0 => recent(i - 1),
            (Spot::Recent(i), Key::Right) if i % cols + 1 < cols => {
                recent((i + 1).min(self.recent - 1))
            }
            (Spot::Recent(i), Key::Up) if i < cols => ADD,
            (Spot::Recent(i), Key::Up) => recent(i - cols),
            (Spot::Recent(i), Key::Down) if i / cols < (self.recent - 1) / cols => {
                recent((i + cols).min(self.recent - 1))
            }
            _ => stop,
        }
    }

    fn step_active(&self, stop: i32, key: Key) -> i32 {
        let side = self.wide && self.episodes > 0 && self.recent > 0;
        match (spot(stop), key) {
            (Spot::Button(ADD), Key::Down) => WATCH,
            (Spot::Button(WATCH), Key::Up) => ADD,
            (Spot::Button(WATCH), Key::Down) => PAUSE,
            (Spot::Button(PAUSE), Key::Up) => WATCH,
            (Spot::Button(PAUSE), Key::Down) => STOP,
            (Spot::Button(STOP), Key::Up) => PAUSE,
            (Spot::Button(STOP), Key::Down) if self.episodes > 0 && !side => {
                episode(self.at_episode)
            }
            (Spot::Button(STOP), Key::Down) if self.recent > 0 => recent(self.at_recent),
            (Spot::Button(WATCH | PAUSE | STOP), Key::Left) if side => episode(self.at_episode),
            (Spot::Episode(0), Key::Up) => STOP,
            (Spot::Episode(i), Key::Up) => episode(i - 1),
            (Spot::Episode(i), Key::Down) if i + 1 < self.episodes => episode(i + 1),
            (Spot::Episode(_), Key::Down) if !side && self.recent > 0 => recent(0),
            (Spot::Episode(_), Key::Right) if side => recent(self.at_recent),
            (Spot::Recent(0), Key::Up) if !side && self.episodes > 0 => episode(self.episodes - 1),
            (Spot::Recent(0), Key::Up) => STOP,
            (Spot::Recent(i), Key::Up) => recent(i - 1),
            (Spot::Recent(i), Key::Down) if i + 1 < self.recent => recent(i + 1),
            (Spot::Recent(_), Key::Left) if side => episode(self.at_episode),
            _ => stop,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN: Layout = Layout {
        active: true,
        episodes: 12,
        recent: 5,
        cols: 4,
        wide: true,
        at_episode: 6,
        at_recent: 0,
    };

    fn walk(layout: Layout, from: i32, keys: &[Key]) -> i32 {
        keys.iter().fold(from, |at, key| layout.step(at, *key))
    }

    #[test]
    fn arrows_follow_the_open_layout() {
        assert_eq!(walk(OPEN, ADD, &[Key::Down]), WATCH);
        assert_eq!(walk(OPEN, WATCH, &[Key::Right]), WATCH);
        assert_eq!(walk(OPEN, WATCH, &[Key::Down, Key::Down]), STOP);
        assert_eq!(walk(OPEN, STOP, &[Key::Down]), recent(0));
        assert_eq!(walk(OPEN, STOP, &[Key::Down, Key::Left]), episode(6));
        assert_eq!(walk(OPEN, episode(6), &[Key::Down]), episode(7));
        assert_eq!(walk(OPEN, episode(6), &[Key::Right]), recent(0));
        assert_eq!(walk(OPEN, episode(0), &[Key::Up]), STOP);
        assert_eq!(walk(OPEN, episode(11), &[Key::Down]), episode(11));
        assert_eq!(walk(OPEN, recent(4), &[Key::Down]), recent(4));
    }

    #[test]
    fn a_narrow_page_stacks_the_lists() {
        let narrow = Layout {
            wide: false,
            ..OPEN
        };
        assert_eq!(walk(narrow, STOP, &[Key::Down]), episode(6));
        assert_eq!(walk(narrow, episode(11), &[Key::Down]), recent(0));
        assert_eq!(walk(narrow, recent(0), &[Key::Up]), episode(11));
        assert_eq!(walk(narrow, episode(3), &[Key::Right]), episode(3));
    }

    #[test]
    fn a_single_file_goes_straight_to_recent() {
        let single = Layout {
            episodes: 0,
            ..OPEN
        };
        assert_eq!(walk(single, STOP, &[Key::Down]), recent(0));
        assert_eq!(walk(single, recent(0), &[Key::Up]), STOP);
        assert_eq!(walk(single, recent(0), &[Key::Left]), recent(0));
    }

    #[test]
    fn arrows_walk_the_grid_when_nothing_is_open() {
        let idle = Layout {
            active: false,
            episodes: 0,
            recent: 6,
            ..OPEN
        };
        assert_eq!(walk(idle, ADD, &[Key::Down]), recent(0));
        assert_eq!(walk(idle, recent(0), &[Key::Left]), recent(0));
        assert_eq!(walk(idle, recent(1), &[Key::Right]), recent(2));
        assert_eq!(walk(idle, recent(3), &[Key::Right]), recent(3));
        assert_eq!(walk(idle, recent(3), &[Key::Down]), recent(5));
        assert_eq!(walk(idle, recent(5), &[Key::Down]), recent(5));
        assert_eq!(walk(idle, recent(5), &[Key::Up]), recent(1));
        assert_eq!(walk(idle, recent(2), &[Key::Up]), ADD);
    }

    #[test]
    fn focus_settles_when_the_page_changes() {
        let empty = Layout {
            active: false,
            episodes: 0,
            recent: 0,
            ..OPEN
        };
        assert_eq!(empty.settle(WATCH), ADD);
        assert_eq!(empty.settle(recent(3)), ADD);
        assert_eq!(walk(empty, ADD, &[Key::Right]), SEARCH);
        assert_eq!(walk(empty, SEARCH, &[Key::Left]), ADD);
        assert_eq!(OPEN.settle(recent(40)), recent(4));
        assert_eq!(OPEN.settle(SEARCH), ADD);
    }
}
