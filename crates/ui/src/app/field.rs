use slint::ComponentHandle;

use super::App;
use crate::OverlayKind;
use crate::input::{Input, Key, TextField, field_keys};
use crate::onboarding::{Step, Stop};
use crate::screen::Screen;

#[derive(Default)]
pub(super) struct Typing {
    all: Option<String>,
    clipboard: String,
}

pub(super) fn typed(text: &mut String, key: Key) -> bool {
    match key {
        Key::Char(c) => text.push(c),
        Key::Space => text.push(' '),
        Key::Backspace => {
            text.pop();
        }
        _ => return false,
    }
    true
}

pub(super) fn typed_at(text: &mut String, caret: &mut usize, key: Key) -> bool {
    let len = text.chars().count();
    let at = (*caret).min(len);
    let byte = |c: usize| text.char_indices().nth(c).map_or(text.len(), |(i, _)| i);
    match key {
        Key::Left => *caret = at.saturating_sub(1),
        Key::Right => *caret = (at + 1).min(len),
        Key::Home => *caret = 0,
        Key::End => *caret = len,
        Key::Char(_) | Key::Space => {
            let c = if let Key::Char(c) = key { c } else { ' ' };
            let i = byte(at);
            text.insert(i, c);
            *caret = at + 1;
            return true;
        }
        Key::Backspace if at > 0 => {
            let i = byte(at - 1);
            text.remove(i);
            *caret = at - 1;
            return true;
        }
        _ => {}
    }
    false
}

pub(super) fn split_at_caret(text: &str, caret: usize) -> (&str, &str) {
    let i = text
        .char_indices()
        .nth(caret)
        .map_or(text.len(), |(i, _)| i);
    text.split_at(i)
}

impl App {
    fn focused_field(&self) -> Option<TextField<'_>> {
        let notes = self
            .ui()
            .is_some_and(|ui| ui.global::<crate::Notes>().get_open());
        if self.overlays.has_modal()
            || self.modals.picker.is_some()
            || notes
            || self.modals.status_facet.is_some()
            || self.accounts.menu.is_some()
        {
            return None;
        }
        if self.accounts.edit.is_some() {
            return self.edit_field();
        }
        if self.modals.card_menu.is_some() || self.modals.library_menu.is_some() {
            return None;
        }
        if self.modals.fix.is_some() {
            return self.fix_field();
        }
        match self.sheet() {
            OverlayKind::None => {}
            OverlayKind::Repository => return self.sheet_field(),
            OverlayKind::AddTorrent => return self.add_field(),
            OverlayKind::NetworkShare => return self.share_field(),
            OverlayKind::WifiEnterprise => return self.eap_field(),
            OverlayKind::UnlockDrive => return self.unlock_field(),
            OverlayKind::BtPasskey => return self.bt_entry_field(),
            _ => return None,
        }
        let query = &self.search.query;
        let password = self.net.password_for.is_some();
        if self.search.typing && (self.screen == Screen::Home || password) {
            return Some(TextField {
                secret: password,
                caret: password,
                ..TextField::plain(query)
            });
        }
        if self.onboarding == Some(Step::Layout) && self.screen == Screen::Keyboard {
            return Some(TextField::plain(&self.choices.kb_test));
        }
        match self.screen {
            Screen::Search if self.search.typing => Some(TextField::plain(query)),
            Screen::Timezone if self.timezone_searching() => {
                Some(TextField::plain(&self.choices.tz_search.query))
            }
            Screen::Onboarding
                if self.onboarding == Some(Step::Sources)
                    && self.setup.focus == Some(Stop::Field) =>
            {
                Some(TextField {
                    caret: true,
                    ..TextField::plain(&self.ext.sheet.text)
                })
            }
            _ => None,
        }
    }

    pub(super) fn type_or_dispatch(&mut self, input: Input, ctrl: bool) {
        let field = self.focused_field();
        let text = field.map(|f| f.text.to_owned());
        let selected = text.is_some() && self.typing.all == text;
        let plan = field_keys(field, input, ctrl, selected, &self.typing.clipboard);
        let Some(plan) = plan else {
            self.typing.all = None;
            self.dispatch(input);
            return;
        };
        self.typing.all = text.filter(|_| plan.selected);
        if let Some(copy) = plan.copy {
            self.typing.clipboard = copy;
        }
        for key in plan.keys {
            self.dispatch(Input::plain(key));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_edits_at_the_caret() {
        let mut text = String::from("htps");
        let mut caret = 4;
        for key in [Key::Left, Key::Left, Key::Left, Key::Char('t')] {
            typed_at(&mut text, &mut caret, key);
        }
        assert_eq!((text.as_str(), caret), ("https", 2));
        typed_at(&mut text, &mut caret, Key::Backspace);
        assert_eq!((text.as_str(), caret), ("htps", 1));
        typed_at(&mut text, &mut caret, Key::End);
        typed_at(&mut text, &mut caret, Key::Right);
        assert_eq!(caret, 4);
        assert_eq!(split_at_caret("añb", 2), ("añ", "b"));
    }
}
