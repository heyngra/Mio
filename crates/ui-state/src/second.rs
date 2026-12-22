use crate::input::Key;

pub const TRANSPORT: usize = 5;
pub const PLAY: usize = 2;
pub const TABS: usize = 3;

pub const TAB_EPISODES: usize = 0;
pub const TAB_SETTINGS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Tab,
    Seek,
    Transport(usize),
    Chip(usize),
    Item(usize),
}

impl Stop {
    pub fn zone(self) -> i32 {
        match self {
            Stop::Seek => 0,
            Stop::Transport(_) => 1,
            Stop::Chip(_) => 2,
            Stop::Item(_) => 3,
            Stop::Tab => -1,
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Stop::Transport(i) | Stop::Chip(i) | Stop::Item(i) => i as i32,
            Stop::Tab | Stop::Seek => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Stay,
    Seek(i32),
    Activate(Stop),
    Adjust(usize, i32),
    Tab(usize),
    Leave,
    Ignored,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RemoteSizes {
    pub chips: usize,
    pub episodes: usize,
    pub current: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteNav {
    pub stop: Stop,
}

impl Default for RemoteNav {
    fn default() -> Self {
        Self {
            stop: Stop::Transport(PLAY),
        }
    }
}

impl RemoteNav {
    pub fn clamp(&mut self, sizes: RemoteSizes) {
        self.stop = match self.stop {
            Stop::Chip(i) => Stop::Chip(i.min(sizes.chips.saturating_sub(1))),
            Stop::Item(i) if sizes.episodes > 0 => Stop::Item(i.min(sizes.episodes - 1)),
            Stop::Item(_) => Stop::Transport(PLAY),
            stop => stop,
        };
    }

    pub fn apply(&mut self, key: Key, sizes: RemoteSizes) -> Outcome {
        self.clamp(sizes);
        let list = |nav: &mut Self| {
            if sizes.episodes > 0 {
                nav.stop = Stop::Item(sizes.current.min(sizes.episodes - 1));
            }
            Outcome::Stay
        };
        match (self.stop, key) {
            (_, Key::Escape | Key::Backspace) => Outcome::Leave,
            (Stop::Seek, Key::Left) => Outcome::Seek(-1),
            (Stop::Seek, Key::Right) => Outcome::Seek(1),
            (Stop::Seek, Key::Down) => self.go(Stop::Transport(PLAY)),
            (Stop::Seek, Key::Enter) => Outcome::Activate(Stop::Transport(PLAY)),
            (Stop::Transport(_), Key::Up) => self.go(Stop::Seek),
            (Stop::Transport(i), Key::Down) => {
                self.go(Stop::Chip(i.min(sizes.chips.saturating_sub(1))))
            }
            (Stop::Transport(i), Key::Left) => self.go(Stop::Transport(i.saturating_sub(1))),
            (Stop::Transport(i), Key::Right) if i + 1 < TRANSPORT => {
                self.go(Stop::Transport(i + 1))
            }
            (Stop::Chip(i), Key::Up) => self.go(Stop::Transport(i.min(TRANSPORT - 1))),
            (Stop::Chip(i), Key::Left) => self.go(Stop::Chip(i.saturating_sub(1))),
            (Stop::Chip(i), Key::Right) if i + 1 < sizes.chips => self.go(Stop::Chip(i + 1)),
            (Stop::Transport(_) | Stop::Chip(_), Key::Right) => list(self),
            (Stop::Item(i), Key::Up) => self.go(Stop::Item(i.saturating_sub(1))),
            (Stop::Item(i), Key::Down) => {
                self.go(Stop::Item((i + 1).min(sizes.episodes.saturating_sub(1))))
            }
            (Stop::Item(_), Key::Left) => self.go(Stop::Transport(PLAY)),
            (stop, Key::Enter) => Outcome::Activate(stop),
            _ => Outcome::Ignored,
        }
    }

    fn go(&mut self, stop: Stop) -> Outcome {
        self.stop = stop;
        Outcome::Stay
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CompanionSizes {
    pub items: usize,
    pub columns: usize,
    pub current: usize,
    pub transport: bool,
    pub chips: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompanionNav {
    pub tab: usize,
    pub stop: Stop,
}

impl Default for CompanionNav {
    fn default() -> Self {
        Self {
            tab: TAB_EPISODES,
            stop: Stop::Tab,
        }
    }
}

impl CompanionNav {
    pub fn pick_tab(&mut self, tab: usize) {
        self.tab = tab.min(TABS - 1);
        self.stop = Stop::Tab;
    }

    pub fn clamp(&mut self, sizes: CompanionSizes) {
        self.stop = match self.stop {
            Stop::Item(_) if sizes.items == 0 => Stop::Tab,
            Stop::Item(i) => Stop::Item(i.min(sizes.items - 1)),
            Stop::Seek | Stop::Transport(_) | Stop::Chip(_) if !sizes.transport => Stop::Tab,
            Stop::Chip(i) if sizes.chips == 0 => Stop::Transport(i.min(TRANSPORT - 1)),
            Stop::Chip(i) => Stop::Chip(i.min(sizes.chips - 1)),
            stop => stop,
        };
    }

    pub fn apply(&mut self, key: Key, sizes: CompanionSizes) -> Outcome {
        self.clamp(sizes);
        let columns = sizes.columns.max(1);
        let back = matches!(key, Key::Escape | Key::Backspace);
        if back {
            if self.stop == Stop::Tab {
                return Outcome::Leave;
            }
            return self.go(Stop::Tab);
        }
        match (self.stop, key) {
            (Stop::Tab, Key::Left) => self.tab_step(self.tab.saturating_sub(1)),
            (Stop::Tab, Key::Right) => self.tab_step((self.tab + 1).min(TABS - 1)),
            (Stop::Tab, Key::Down | Key::Enter) if sizes.items > 0 => {
                let start = if self.tab == TAB_EPISODES {
                    sizes.current.min(sizes.items - 1)
                } else {
                    0
                };
                self.go(Stop::Item(start))
            }
            (Stop::Tab, Key::Down | Key::Enter) if sizes.transport => {
                self.go(Stop::Transport(PLAY))
            }
            (Stop::Item(i), Key::Up) if i < columns => self.go(Stop::Tab),
            (Stop::Item(i), Key::Up) => self.go(Stop::Item(i - columns)),
            (Stop::Item(i), Key::Down) if i + columns < sizes.items => {
                self.go(Stop::Item(i + columns))
            }
            (Stop::Item(_), Key::Down) if sizes.transport => self.go(Stop::Seek),
            (Stop::Item(i), Key::Left | Key::Right) if self.tab == TAB_SETTINGS => {
                Outcome::Adjust(i, if key == Key::Left { -1 } else { 1 })
            }
            (Stop::Item(i), Key::Left) => self.go(Stop::Item(i.saturating_sub(1))),
            (Stop::Item(i), Key::Right) => {
                self.go(Stop::Item((i + 1).min(sizes.items.saturating_sub(1))))
            }
            (Stop::Seek, Key::Left) => Outcome::Seek(-1),
            (Stop::Seek, Key::Right) => Outcome::Seek(1),
            (Stop::Seek, Key::Up) if sizes.items > 0 => {
                self.go(Stop::Item(sizes.current.min(sizes.items - 1)))
            }
            (Stop::Seek, Key::Up) => self.go(Stop::Tab),
            (Stop::Seek, Key::Down) => self.go(Stop::Transport(PLAY)),
            (Stop::Seek, Key::Enter) => Outcome::Activate(Stop::Transport(PLAY)),
            (Stop::Transport(_), Key::Up) => self.go(Stop::Seek),
            (Stop::Transport(i), Key::Left) => self.go(Stop::Transport(i.saturating_sub(1))),
            (Stop::Transport(i), Key::Right) => {
                self.go(Stop::Transport((i + 1).min(TRANSPORT - 1)))
            }
            (Stop::Transport(i), Key::Down) if sizes.chips > 0 => {
                self.go(Stop::Chip(i.min(sizes.chips - 1)))
            }
            (Stop::Chip(i), Key::Up) => self.go(Stop::Transport(i.min(TRANSPORT - 1))),
            (Stop::Chip(i), Key::Left) => self.go(Stop::Chip(i.saturating_sub(1))),
            (Stop::Chip(i), Key::Right) => {
                self.go(Stop::Chip((i + 1).min(sizes.chips.saturating_sub(1))))
            }
            (stop, Key::Enter) => Outcome::Activate(stop),
            _ => Outcome::Ignored,
        }
    }

    fn tab_step(&mut self, tab: usize) -> Outcome {
        if tab == self.tab {
            return Outcome::Stay;
        }
        self.tab = tab;
        Outcome::Tab(tab)
    }

    fn go(&mut self, stop: Stop) -> Outcome {
        self.stop = stop;
        Outcome::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REMOTE: RemoteSizes = RemoteSizes {
        chips: 4,
        episodes: 12,
        current: 4,
    };

    #[test]
    fn the_remote_starts_on_play_and_reaches_every_row() {
        let mut nav = RemoteNav::default();
        assert_eq!(
            nav.apply(Key::Enter, REMOTE),
            Outcome::Activate(Stop::Transport(PLAY))
        );
        nav.apply(Key::Up, REMOTE);
        assert_eq!(nav.apply(Key::Right, REMOTE), Outcome::Seek(1));
        nav.apply(Key::Down, REMOTE);
        nav.apply(Key::Down, REMOTE);
        assert_eq!(nav.stop, Stop::Chip(2));
        nav.apply(Key::Right, REMOTE);
        nav.apply(Key::Right, REMOTE);
        assert_eq!(nav.stop, Stop::Item(4));
        nav.apply(Key::Left, REMOTE);
        assert_eq!(nav.stop, Stop::Transport(PLAY));
        assert_eq!(nav.apply(Key::Escape, REMOTE), Outcome::Leave);
    }

    #[test]
    fn a_remote_without_episodes_stays_on_the_controls() {
        let mut nav = RemoteNav {
            stop: Stop::Item(3),
        };
        nav.clamp(RemoteSizes {
            episodes: 0,
            ..REMOTE
        });
        assert_eq!(nav.stop, Stop::Transport(PLAY));
    }

    #[test]
    fn the_companion_grid_moves_by_rows_and_falls_through_to_the_transport() {
        let sizes = CompanionSizes {
            items: 5,
            columns: 2,
            current: 1,
            transport: true,
            chips: 3,
        };
        let mut nav = CompanionNav::default();
        nav.apply(Key::Down, sizes);
        assert_eq!(nav.stop, Stop::Item(1));
        nav.apply(Key::Down, sizes);
        assert_eq!(nav.stop, Stop::Item(3));
        nav.apply(Key::Down, sizes);
        assert_eq!(nav.stop, Stop::Seek);
        nav.apply(Key::Down, sizes);
        assert_eq!(nav.stop, Stop::Transport(PLAY));
        nav.apply(Key::Down, sizes);
        assert_eq!(nav.stop, Stop::Chip(2));
        nav.apply(Key::Up, sizes);
        assert_eq!(nav.stop, Stop::Transport(PLAY));
        assert_eq!(nav.apply(Key::Escape, sizes), Outcome::Stay);
        assert_eq!(nav.stop, Stop::Tab);
        assert_eq!(nav.apply(Key::Escape, sizes), Outcome::Leave);
    }

    #[test]
    fn the_companion_tabs_and_settings_rows() {
        let sizes = CompanionSizes {
            items: 7,
            columns: 1,
            ..CompanionSizes::default()
        };
        let mut nav = CompanionNav::default();
        assert_eq!(nav.apply(Key::Right, sizes), Outcome::Tab(1));
        assert_eq!(nav.apply(Key::Right, sizes), Outcome::Tab(2));
        nav.apply(Key::Down, sizes);
        assert_eq!(nav.apply(Key::Right, sizes), Outcome::Adjust(0, 1));
        nav.apply(Key::Up, sizes);
        assert_eq!(nav.stop, Stop::Tab);
    }
}
