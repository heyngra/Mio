use slint::{ModelRc, VecModel};

use crate::MenuItem;
use crate::icons::icon;
use crate::input::{Input, Key};

pub(super) fn menu_items<'a>(
    rows: impl Iterator<Item = (&'a str, &'a str, bool)>,
) -> ModelRc<MenuItem> {
    ModelRc::new(VecModel::from(
        rows.map(|(label, glyph, danger)| MenuItem {
            label: label.into(),
            icon: icon(glyph),
            danger,
        })
        .collect::<Vec<_>>(),
    ))
}

pub(super) enum MenuKey {
    Moved,
    Pick(usize),
    Close,
}

pub(super) fn menu_key(focus: &mut usize, len: usize, wrap: bool, input: Input) -> MenuKey {
    match input.key {
        Key::Up if wrap && len > 0 => *focus = (*focus + len - 1) % len,
        Key::Down if wrap && len > 0 => *focus = (*focus + 1) % len,
        Key::Up => *focus = focus.saturating_sub(1),
        Key::Down => *focus = (*focus + 1).min(len.saturating_sub(1)),
        Key::Enter | Key::Space => return MenuKey::Pick(*focus),
        Key::Escape | Key::Backspace => return MenuKey::Close,
        _ => {}
    }
    MenuKey::Moved
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: Key) -> Input {
        Input::plain(key)
    }

    #[test]
    fn clamps_or_wraps_at_the_ends() {
        let mut focus = 0;
        menu_key(&mut focus, 3, false, press(Key::Up));
        assert_eq!(focus, 0);
        menu_key(&mut focus, 3, true, press(Key::Up));
        assert_eq!(focus, 2);
        menu_key(&mut focus, 3, false, press(Key::Down));
        assert_eq!(focus, 2);
        menu_key(&mut focus, 3, true, press(Key::Down));
        assert_eq!(focus, 0);
    }

    #[test]
    fn enter_picks_and_escape_closes() {
        let mut focus = 1;
        assert!(matches!(
            menu_key(&mut focus, 3, false, press(Key::Enter)),
            MenuKey::Pick(1)
        ));
        assert!(matches!(
            menu_key(&mut focus, 3, false, press(Key::Escape)),
            MenuKey::Close
        ));
    }
}
