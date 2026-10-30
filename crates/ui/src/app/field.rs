use crate::input::Key;

const PASTE_MAX: usize = 8192;

pub(super) fn clipboard() -> Option<String> {
    let text = arboard::Clipboard::new().and_then(|mut c| c.get_text()).ok()?;
    let text = text.trim();
    (!text.is_empty() && text.len() <= PASTE_MAX).then(|| text.to_owned())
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
