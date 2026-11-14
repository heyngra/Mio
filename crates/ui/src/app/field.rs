use crate::input::Key;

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
    let i = text.char_indices().nth(caret).map_or(text.len(), |(i, _)| i);
    text.split_at(i)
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
