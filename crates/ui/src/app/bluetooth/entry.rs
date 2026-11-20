use slint::ComponentHandle;

use super::super::{App, with_app};
use crate::input::{self, Input, Key, TextField};
use crate::{Overlay, OverlayKind};

const DIGITS: usize = 6;

#[derive(Default)]
pub(in crate::app) struct Entry {
    address: Option<String>,
    name: String,
    digits: String,
    osk: bool,
    focus: usize,
}

impl Entry {
    fn ready(&self) -> bool {
        self.digits.len() == DIGITS
    }

    fn type_key(&mut self, key: Key) {
        match key {
            Key::Backspace => {
                self.digits.pop();
            }
            Key::Char(c) if c.is_ascii_digit() && self.digits.len() < DIGITS => self.digits.push(c),
            _ => {}
        }
    }

    fn move_focus(&mut self, input: Input) {
        self.focus = match (input.key, self.focus) {
            (Key::Tab, at) if input.shift => (at + 2) % 3,
            (Key::Tab, at) => (at + 1) % 3,
            (Key::Down, 0) => 2,
            (Key::Up, _) => 0,
            (Key::Left, 2) => 1,
            (Key::Right, 1) => 2,
            (_, at) => at,
        };
    }
}

impl App {
    pub(in crate::app) fn passkey_asked(&mut self, address: String) {
        let name = self
            .btstate
            .snap
            .devices
            .iter()
            .find(|d| d.address.eq_ignore_ascii_case(&address))
            .map_or_else(|| address.clone(), |d| d.name.clone());
        self.close_passkey();
        if !matches!(self.sheet(), OverlayKind::None | OverlayKind::BtPasskey) {
            self.close_sheet();
        }
        self.btstate.entry = Entry {
            address: Some(address),
            name,
            ..Entry::default()
        };
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::BtPasskey);
        }
        self.sync_bt_entry();
    }

    fn sync_bt_entry(&self) {
        let Some(ui) = self.ui() else { return };
        let entry = &self.btstate.entry;
        let g = ui.global::<Overlay>();
        g.set_btkey_title(entry.name.as_str().into());
        g.set_btkey_detail(format!("Code shown on {}", entry.name).into());
        g.set_btkey_digits(entry.digits.as_str().into());
        g.set_btkey_ready(entry.ready());
        g.set_btkey_osk(entry.osk);
        g.set_focused(entry.focus as i32);
    }

    pub(in crate::app) fn bt_entry_focus(&self) -> i32 {
        self.btstate.entry.focus as i32
    }

    pub(in crate::app) fn bt_entry_field(&self) -> Option<TextField<'_>> {
        let entry = &self.btstate.entry;
        (entry.address.is_some() && entry.focus == 0).then(|| TextField::plain(&entry.digits))
    }

    pub(in crate::app) fn input_bt_entry(&mut self, input: Input) -> bool {
        let entry = &mut self.btstate.entry;
        if entry.address.is_none() {
            return false;
        }
        match input.key {
            Key::Escape if entry.osk => entry.osk = false,
            Key::Escape => {
                self.refuse_bt_entry();
                return true;
            }
            Key::Enter | Key::Space => {
                self.bt_entry_enter();
                return true;
            }
            key @ (Key::Char(_) | Key::Backspace) => entry.type_key(key),
            _ => entry.move_focus(input),
        }
        self.sync_bt_entry();
        true
    }

    fn bt_entry_enter(&mut self) {
        match self.btstate.entry.focus {
            1 => self.refuse_bt_entry(),
            _ => self.submit_bt_entry(),
        }
    }

    pub(in crate::app) fn bt_entry_osk_typed(&mut self, text: &str) {
        if self.ignore_input || self.btstate.entry.address.is_none() {
            return;
        }
        let Some(input) = input::parse(text, false) else {
            return;
        };
        match input.key {
            Key::Enter => self.submit_bt_entry(),
            Key::Escape => {}
            key => {
                self.btstate.entry.type_key(key);
                self.sync_bt_entry();
            }
        }
    }

    pub(in crate::app) fn bt_entry_osk_close(&mut self) {
        self.btstate.entry.osk = false;
        self.sync_bt_entry();
    }

    pub(in crate::app) fn bt_entry_pad_osk(&mut self) -> bool {
        let entry = &mut self.btstate.entry;
        if entry.address.is_none() || entry.osk || entry.focus != 0 {
            return false;
        }
        entry.osk = true;
        self.sync_bt_entry();
        true
    }

    fn bt_entry_tapped(&mut self) {
        if self.btstate.entry.address.is_none() {
            return;
        }
        self.btstate.entry.focus = 0;
        self.btstate.entry.osk = true;
        self.sync_bt_entry();
    }

    fn submit_bt_entry(&mut self) {
        let entry = &self.btstate.entry;
        if !entry.ready() {
            return;
        }
        let passkey = entry.digits.parse::<u32>().ok();
        if let Some(bt) = &self.btstate.bt {
            bt.answer_passkey(passkey);
        }
        self.close_bt_entry();
    }

    fn refuse_bt_entry(&mut self) {
        let address = self.btstate.entry.address.clone();
        if let Some(bt) = &self.btstate.bt {
            bt.answer_passkey(None);
            if let Some(address) = &address {
                bt.cancel_pairing(address);
            }
        }
        self.close_bt_entry();
    }

    pub(in crate::app) fn close_bt_entry(&mut self) {
        let open = self.btstate.entry.address.take().is_some();
        if open && let Some(bt) = &self.btstate.bt {
            bt.answer_passkey(None);
        }
        self.btstate.entry = Entry::default();
        if open && self.sheet() == OverlayKind::BtPasskey {
            self.close_sheet();
        }
    }

    pub(in crate::app) fn bt_entry_closed(&mut self) {
        if self.btstate.entry.address.is_some() {
            if let Some(bt) = &self.btstate.bt {
                bt.answer_passkey(None);
            }
            self.btstate.entry = Entry::default();
        }
    }
}

pub(in crate::app) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Overlay>();
    g.on_btkey_tapped(|| {
        with_app(App::bt_entry_tapped);
    });
    g.on_btkey_cancel(|| {
        with_app(App::refuse_bt_entry);
    });
    g.on_btkey_submit(|| {
        with_app(App::submit_bt_entry);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_six_digits_are_taken() {
        let mut entry = Entry::default();
        for c in "12a34 5678".chars() {
            entry.type_key(Key::Char(c));
        }
        assert_eq!(entry.digits, "123456");
        assert!(entry.ready());
        entry.type_key(Key::Backspace);
        assert!(!entry.ready());
        entry.move_focus(Input::plain(Key::Down));
        assert_eq!(entry.focus, 2);
        entry.move_focus(Input::plain(Key::Left));
        assert_eq!(entry.focus, 1);
    }
}
