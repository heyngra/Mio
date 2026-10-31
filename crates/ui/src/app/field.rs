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
