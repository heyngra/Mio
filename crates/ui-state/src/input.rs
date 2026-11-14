#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Escape,
    Backspace,
    Space,
    Tab,
    F11,
    Menu,
    Char(char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Input {
    pub key: Key,
    pub shift: bool,
}

impl Input {
    pub fn plain(key: Key) -> Self {
        Self { key, shift: false }
    }

    pub fn is_back(&self) -> bool {
        matches!(self.key, Key::Escape | Key::Backspace)
    }
}
