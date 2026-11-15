use std::time::Duration;

#[cfg(any(target_os = "linux", test))]
pub(crate) mod reader;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PadButton {
    South,
    East,
    West,
    North,
    Lb,
    Rb,
    Lt,
    Rt,
    Start,
    Select,
    Up,
    Down,
    Left,
    Right,
}

impl PadButton {
    pub fn repeats(self) -> bool {
        matches!(
            self,
            PadButton::Up
                | PadButton::Down
                | PadButton::Left
                | PadButton::Right
                | PadButton::Lt
                | PadButton::Rt
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Family {
    #[default]
    Xbox,
    PlayStation,
    Nintendo,
}

impl Family {
    pub fn of(vendor: u16, name: &str) -> Family {
        let name = name.to_ascii_lowercase();
        let named = |words: &[&str]| words.iter().any(|w| name.contains(w));
        match vendor {
            0x054c => Family::PlayStation,
            0x057e => Family::Nintendo,
            _ if named(&["playstation", "dualsense", "dualshock"]) => Family::PlayStation,
            _ if named(&["nintendo", "pro controller", "joy-con"]) => Family::Nintendo,
            _ => Family::Xbox,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PadInfo {
    pub id: u32,
    pub name: String,
    pub family: Family,
    pub address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PadEvent {
    Connected(PadInfo),
    Disconnected(u32),
    Button {
        pad: u32,
        family: Family,
        button: PadButton,
        pressed: bool,
        repeat: bool,
    },
}

pub const REPEAT_DELAY: Duration = Duration::from_millis(600);
pub const REPEAT_EVERY: Duration = Duration::from_millis(40);
