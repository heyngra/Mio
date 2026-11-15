use slint::platform::Key as SlintKey;

pub use mio_ui_state::input::{Field as TextField, Input, Key, field_keys};

pub fn parse(text: &str, shift: bool) -> Option<Input> {
    let mut chars = text.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let special = [
        (SlintKey::UpArrow, Key::Up),
        (SlintKey::DownArrow, Key::Down),
        (SlintKey::LeftArrow, Key::Left),
        (SlintKey::RightArrow, Key::Right),
        (SlintKey::PageUp, Key::PageUp),
        (SlintKey::PageDown, Key::PageDown),
        (SlintKey::Home, Key::Home),
        (SlintKey::End, Key::End),
        (SlintKey::Return, Key::Enter),
        (SlintKey::Escape, Key::Escape),
        (SlintKey::Backspace, Key::Backspace),
        (SlintKey::F11, Key::F11),
        (SlintKey::Menu, Key::Menu),
    ];
    if let Some((_, key)) = special.iter().find(|(k, _)| char::from(*k) == c) {
        return Some(Input { key: *key, shift });
    }
    let key = match c {
        '\n' | '\r' => Key::Enter,
        '\u{8}' => Key::Backspace,
        '\u{1b}' => Key::Escape,
        '\t' => Key::Tab,
        '\u{19}' => {
            return Some(Input {
                key: Key::Tab,
                shift: true,
            });
        }
        ' ' => Key::Space,
        c if c.is_control() || is_private_use(c) => return None,
        c => Key::Char(c),
    };
    Some(Input { key, shift })
}

pub fn parse_chord(text: &str, shift: bool, ctrl: bool) -> Option<Input> {
    let mut chars = text.chars();
    if let (true, Some(c), None) = (ctrl, chars.next(), chars.next())
        && ('\u{1}'..='\u{1a}').contains(&c)
        && !matches!(c, '\u{8}' | '\t' | '\n' | '\r' | '\u{19}')
    {
        let letter = char::from(b'a' + c as u8 - 1);
        return Some(Input {
            key: Key::Char(letter),
            shift,
        });
    }
    parse(text, shift)
}

fn is_private_use(c: char) -> bool {
    ('\u{E000}'..='\u{F8FF}').contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_and_specials() {
        let up = char::from(SlintKey::UpArrow).to_string();
        assert_eq!(parse(&up, false), Some(Input::plain(Key::Up)));
        let esc = char::from(SlintKey::Escape).to_string();
        assert_eq!(parse(&esc, false).map(|i| i.is_back()), Some(true));
        assert_eq!(
            parse("\n", true),
            Some(Input {
                key: Key::Enter,
                shift: true
            })
        );
        assert_eq!(parse(" ", false), Some(Input::plain(Key::Space)));
        assert_eq!(parse("\u{8}", false), Some(Input::plain(Key::Backspace)));
    }

    #[test]
    fn letters_pass_through_and_noise_is_ignored() {
        assert_eq!(parse("a", false), Some(Input::plain(Key::Char('a'))));
        assert_eq!(parse("Ж", false), Some(Input::plain(Key::Char('Ж'))));
        assert_eq!(parse("", false), None);
        assert_eq!(parse("ab", false), None);
        let shift = char::from(SlintKey::Shift).to_string();
        assert_eq!(parse(&shift, false), None);
    }

    #[test]
    fn control_characters_with_ctrl_read_as_their_letter() {
        assert_eq!(
            parse_chord("\u{1}", false, true),
            Some(Input::plain(Key::Char('a')))
        );
        assert_eq!(
            parse_chord("v", false, true),
            Some(Input::plain(Key::Char('v')))
        );
        assert_eq!(
            parse_chord("\u{8}", false, true),
            Some(Input::plain(Key::Backspace))
        );
        assert_eq!(parse_chord("\u{1}", false, false), None);
    }
}
