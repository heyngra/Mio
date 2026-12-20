use std::collections::BTreeMap;
use std::path::PathBuf;

use mio_sources::drives::UnlockError;
use mio_store::{Store, load_json, save_json};

use crate::input::{Input, Key};

const BLOB: &str = "bitlocker_keys";
pub const RECOVERY_DIGITS: usize = 48;
const GROUP: usize = 6;

#[derive(Clone, Default)]
pub struct SavedKeys(BTreeMap<String, String>);

impl SavedKeys {
    pub fn load(store: &dyn Store) -> Self {
        Self(load_json(store, BLOB).unwrap_or_default())
    }

    pub fn save(&self, store: &dyn Store) {
        save_json(store, BLOB, &self.0);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, volume: &str) -> Option<&str> {
        self.0.get(volume).map(String::as_str)
    }

    pub fn put(&mut self, volume: String, key: String) {
        self.0.insert(volume, key);
    }

    pub fn forget(&mut self, volume: &str) -> bool {
        self.0.remove(volume).is_some()
    }
}

pub fn format_recovery(digits: &str) -> String {
    digits
        .as_bytes()
        .chunks(GROUP)
        .map(|g| std::str::from_utf8(g).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("-")
}

pub fn recovery_valid(digits: &str) -> bool {
    digits.len() == RECOVERY_DIGITS
        && digits.as_bytes().chunks(GROUP).all(|g| {
            std::str::from_utf8(g)
                .ok()
                .and_then(|g| g.parse::<u32>().ok())
                .is_some_and(|n| n % 11 == 0 && n / 11 <= u32::from(u16::MAX))
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Password,
    RecoveryKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Mode,
    Text,
    Remember,
    Cancel,
    Unlock,
}

impl Field {
    pub const ORDER: [Field; 5] = [
        Field::Mode,
        Field::Text,
        Field::Remember,
        Field::Cancel,
        Field::Unlock,
    ];

    pub fn index(self) -> usize {
        Self::ORDER.iter().position(|f| *f == self).unwrap_or(0)
    }
}

#[derive(Clone, Debug)]
pub struct UnlockForm {
    pub device: PathBuf,
    pub name: String,
    pub detail: String,
    pub volume: Option<String>,
    pub mode: Mode,
    pub passphrase_only: bool,
    pub password: String,
    pub digits: String,
    pub remember: bool,
    pub focus: Field,
    pub busy: bool,
    pub osk: bool,
    pub error: Option<UnlockError>,
}

impl UnlockForm {
    pub fn new(device: PathBuf, name: String, detail: String, volume: Option<String>) -> Self {
        Self {
            device,
            name,
            detail,
            volume,
            mode: Mode::Password,
            passphrase_only: false,
            password: String::new(),
            digits: String::new(),
            remember: false,
            focus: Field::Text,
            busy: false,
            osk: false,
            error: None,
        }
    }

    pub fn key(&self) -> String {
        match self.mode {
            Mode::Password => self.password.clone(),
            Mode::RecoveryKey => format_recovery(&self.digits),
        }
    }

    pub fn ready(&self) -> bool {
        !self.busy
            && match self.mode {
                Mode::Password => !self.password.is_empty(),
                Mode::RecoveryKey => recovery_valid(&self.digits),
            }
    }

    pub fn shown(&self) -> String {
        match self.mode {
            Mode::Password => "\u{2022}".repeat(self.password.chars().count()),
            Mode::RecoveryKey => format_recovery(&self.digits),
        }
    }

    pub fn counter(&self) -> String {
        match self.mode {
            Mode::Password => String::new(),
            Mode::RecoveryKey => format!("{} of {RECOVERY_DIGITS}", self.digits.len()),
        }
    }

    pub fn error_text(&self) -> &'static str {
        match (self.error, self.mode) {
            (None, _) => "",
            (Some(UnlockError::WrongKey), Mode::Password) if self.passphrase_only => {
                "Wrong passphrase"
            }
            (Some(UnlockError::WrongKey), Mode::Password) => "Wrong password",
            (Some(UnlockError::WrongKey), Mode::RecoveryKey) => "Wrong recovery key",
            (Some(UnlockError::Unsupported), _) => "Not supported",
            (Some(UnlockError::Unmountable), _) => "Cannot mount this drive",
            (Some(UnlockError::Unreadable), _) => "Cannot read this drive",
        }
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if !self.passphrase_only && self.mode != mode {
            self.mode = mode;
            self.error = None;
        }
    }

    pub fn type_key(&mut self, key: Key) {
        if self.busy {
            return;
        }
        match (self.mode, key) {
            (Mode::Password, Key::Char(c)) => self.password.push(c),
            (Mode::Password, Key::Space) => self.password.push(' '),
            (Mode::Password, Key::Backspace) => {
                self.password.pop();
            }
            (Mode::RecoveryKey, Key::Char(c))
                if c.is_ascii_digit() && self.digits.len() < RECOVERY_DIGITS =>
            {
                self.digits.push(c);
            }
            (Mode::RecoveryKey, Key::Backspace) => {
                self.digits.pop();
            }
            _ => return,
        }
        self.focus = Field::Text;
        self.error = None;
    }

    pub fn can_remember(&self) -> bool {
        !self.passphrase_only || self.volume.is_some()
    }

    pub fn move_focus(&mut self, input: Input) -> bool {
        let fields = if !self.can_remember() {
            &[Field::Text, Field::Cancel, Field::Unlock][..]
        } else if self.passphrase_only {
            &Field::ORDER[1..]
        } else {
            &Field::ORDER
        };
        let at = fields.iter().position(|f| *f == self.focus).unwrap_or(0);
        let cancel = fields.len() - 2;
        let next = match input.key {
            Key::Left | Key::Right if self.focus == Field::Mode => {
                self.set_mode(if input.key == Key::Left {
                    Mode::Password
                } else {
                    Mode::RecoveryKey
                });
                return true;
            }
            Key::Left if self.focus == Field::Unlock => Field::Cancel,
            Key::Right if self.focus == Field::Cancel => Field::Unlock,
            Key::Tab if input.shift => fields[(at + fields.len() - 1) % fields.len()],
            Key::Tab => fields[(at + 1) % fields.len()],
            Key::Up if at > 0 => fields[at.min(cancel) - 1],
            Key::Down if at < cancel => fields[at + 1],
            _ => return false,
        };
        self.focus = next;
        true
    }

    pub fn failed(&mut self, error: UnlockError) {
        self.busy = false;
        self.error = Some(error);
        self.focus = Field::Text;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "042647302313590458071500554323116567412181516978";

    fn form() -> UnlockForm {
        UnlockForm::new(
            "/dev/sda3".into(),
            "Windows (C:)".into(),
            String::new(),
            None,
        )
    }

    #[test]
    fn recovery_keys_are_grouped_and_checked_group_by_group() {
        assert_eq!(
            format_recovery("23104461825509087155"),
            "231044-618255-090871-55"
        );
        assert_eq!(format_recovery(""), "");
        assert!(recovery_valid(KEY));
        assert!(!recovery_valid(&KEY[..42]));
        let mut broken = KEY.to_owned();
        broken.replace_range(47..48, "9");
        assert!(!recovery_valid(&broken));
        assert!(!recovery_valid(&"999999".repeat(8)));
    }

    #[test]
    fn the_recovery_field_takes_only_48_digits() {
        let mut form = form();
        form.set_mode(Mode::RecoveryKey);
        for c in "231044-618255x".chars() {
            form.type_key(Key::Char(c));
        }
        assert_eq!(form.shown(), "231044-618255");
        assert_eq!(form.counter(), "12 of 48");
        assert!(!form.ready());
        form.digits.clear();
        for c in KEY.chars().chain("12".chars()) {
            form.type_key(Key::Char(c));
        }
        assert_eq!(form.digits, KEY);
        assert!(form.ready());
        assert_eq!(form.key(), format_recovery(KEY));
        form.type_key(Key::Backspace);
        assert!(!form.ready());
    }

    #[test]
    fn errors_name_what_was_tried() {
        let mut form = form();
        form.password.push_str("hunter2");
        assert!(form.ready());
        assert_eq!(form.shown(), "\u{2022}".repeat(7));
        form.failed(UnlockError::WrongKey);
        assert_eq!(form.error_text(), "Wrong password");
        form.set_mode(Mode::RecoveryKey);
        assert_eq!(form.error_text(), "");
        form.failed(UnlockError::WrongKey);
        assert_eq!(form.error_text(), "Wrong recovery key");
        form.failed(UnlockError::Unreadable);
        assert_eq!(form.error_text(), "Cannot read this drive");
        form.failed(UnlockError::Unsupported);
        assert_eq!(form.error_text(), "Not supported");
        form.failed(UnlockError::Unmountable);
        assert_eq!(form.error_text(), "Cannot mount this drive");
        form.type_key(Key::Char('1'));
        assert_eq!(form.error, None);
    }

    #[test]
    fn arrows_switch_the_mode_and_walk_the_fields() {
        let mut form = form();
        assert!(!form.remember);
        form.move_focus(Input::plain(Key::Up));
        assert_eq!(form.focus, Field::Mode);
        form.move_focus(Input::plain(Key::Right));
        assert_eq!(form.mode, Mode::RecoveryKey);
        form.move_focus(Input::plain(Key::Down));
        form.move_focus(Input::plain(Key::Down));
        form.move_focus(Input::plain(Key::Down));
        assert_eq!(form.focus, Field::Cancel);
        form.move_focus(Input::plain(Key::Right));
        assert_eq!(form.focus, Field::Unlock);
        form.move_focus(Input::plain(Key::Up));
        assert_eq!(form.focus, Field::Remember);
    }

    #[test]
    fn luks_form_skips_bitlocker_controls() {
        let mut form = form();
        form.passphrase_only = true;
        form.set_mode(Mode::RecoveryKey);
        assert_eq!(form.mode, Mode::Password);
        form.move_focus(Input::plain(Key::Tab));
        assert_eq!(form.focus, Field::Cancel);
        form.move_focus(Input::plain(Key::Tab));
        assert_eq!(form.focus, Field::Unlock);
        form.move_focus(Input::plain(Key::Tab));
        assert_eq!(form.focus, Field::Text);
        form.failed(UnlockError::WrongKey);
        assert_eq!(form.error_text(), "Wrong passphrase");

        form.volume = Some("luks:volume-uuid".into());
        assert!(!form.remember);
        form.move_focus(Input::plain(Key::Tab));
        assert_eq!(form.focus, Field::Remember);
    }

    #[test]
    fn remembered_keys_are_kept_per_volume() {
        let mut keys = SavedKeys::default();
        keys.put("abcd-01".into(), "hunter2".into());
        assert_eq!(keys.get("abcd-01"), Some("hunter2"));
        assert!(keys.forget("abcd-01"));
        assert!(!keys.forget("abcd-01"));
        assert_eq!(keys.get("abcd-01"), None);
    }
}
