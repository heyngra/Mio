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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field<'a> {
    pub text: &'a str,
    pub secret: bool,
    pub caret: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct FieldKeys {
    pub keys: Vec<Key>,
    pub copy: Option<String>,
    pub selected: bool,
}

impl<'a> Field<'a> {
    pub fn plain(text: &'a str) -> Self {
        Field {
            text,
            secret: false,
            caret: false,
        }
    }
}

const PASTE_MAX: usize = 2048;

pub fn field_keys(
    field: Option<Field>,
    input: Input,
    ctrl: bool,
    selected: bool,
    clipboard: &str,
) -> Option<FieldKeys> {
    let Some(f) = field else {
        return (ctrl && matches!(input.key, Key::Char(_) | Key::Space)).then(FieldKeys::default);
    };
    let mut out = FieldKeys::default();
    let erase = |keys: &mut Vec<Key>, n: usize| {
        if f.caret {
            keys.push(Key::End);
        }
        keys.extend(std::iter::repeat_n(Key::Backspace, n));
    };
    let len = f.text.chars().count();
    let copy = || (!f.secret).then(|| f.text.to_owned());
    if ctrl {
        match input.key {
            Key::Char('a' | 'A') => out.selected = len > 0,
            Key::Char('c' | 'C') => {
                out.copy = copy();
                out.selected = selected;
            }
            Key::Char('x' | 'X') => {
                out.copy = copy();
                erase(&mut out.keys, len);
            }
            Key::Char('v' | 'V') => {
                if selected {
                    erase(&mut out.keys, len);
                }
                out.keys.extend(
                    clipboard
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(PASTE_MAX)
                        .map(|c| if c == ' ' { Key::Space } else { Key::Char(c) }),
                );
            }
            Key::Backspace if selected => erase(&mut out.keys, len),
            Key::Backspace => {
                let spaces = f
                    .text
                    .chars()
                    .rev()
                    .take_while(|c| c.is_whitespace())
                    .count();
                let word = f
                    .text
                    .chars()
                    .rev()
                    .skip(spaces)
                    .take_while(|c| !c.is_whitespace())
                    .count();
                erase(&mut out.keys, spaces + word);
            }
            Key::Char(_) | Key::Space | Key::Left | Key::Right => out.selected = selected,
            _ => return None,
        }
        return Some(out);
    }
    match input.key {
        Key::Backspace if len == 0 => {}
        Key::Backspace if selected => erase(&mut out.keys, len),
        Key::Char(_) | Key::Space if selected => {
            erase(&mut out.keys, len);
            out.keys.push(input.key);
        }
        _ => return None,
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(text: &str) -> Option<Field<'_>> {
        Some(Field::plain(text))
    }

    fn keys(plan: Option<FieldKeys>) -> Vec<Key> {
        plan.expect("handled").keys
    }

    const BS: Key = Key::Backspace;

    #[test]
    fn backspace_in_an_empty_field_does_nothing_instead_of_going_back() {
        assert_eq!(
            field_keys(field(""), Input::plain(BS), false, false, ""),
            Some(FieldKeys::default())
        );
        assert_eq!(
            field_keys(field("ab"), Input::plain(BS), false, false, ""),
            None
        );
        assert_eq!(field_keys(None, Input::plain(BS), false, false, ""), None);
        assert_eq!(
            field_keys(field(""), Input::plain(Key::Escape), false, false, ""),
            None
        );
    }

    #[test]
    fn ctrl_a_selects_everything_so_the_next_key_replaces_it() {
        let all = field_keys(
            field("héllo"),
            Input::plain(Key::Char('a')),
            true,
            false,
            "",
        );
        assert_eq!(
            all,
            Some(FieldKeys {
                selected: true,
                ..FieldKeys::default()
            })
        );
        assert_eq!(
            keys(field_keys(
                field("héllo"),
                Input::plain(BS),
                false,
                true,
                ""
            )),
            vec![BS; 5]
        );
        let mut want = vec![BS; 5];
        want.push(Key::Char('x'));
        assert_eq!(
            keys(field_keys(
                field("héllo"),
                Input::plain(Key::Char('x')),
                false,
                true,
                ""
            )),
            want
        );
        assert_eq!(
            field_keys(field("héllo"), Input::plain(Key::Down), false, true, ""),
            None
        );
    }

    #[test]
    fn copy_cut_and_paste_use_the_clipboard() {
        let copy = field_keys(field("abc"), Input::plain(Key::Char('c')), true, true, "").unwrap();
        assert_eq!(
            (copy.copy.as_deref(), copy.keys.len(), copy.selected),
            (Some("abc"), 0, true)
        );
        let cut = field_keys(field("abc"), Input::plain(Key::Char('x')), true, false, "").unwrap();
        assert_eq!((cut.copy.as_deref(), cut.keys), (Some("abc"), vec![BS; 3]));
        assert_eq!(
            keys(field_keys(
                field("a"),
                Input::plain(Key::Char('v')),
                true,
                true,
                "x y\n"
            )),
            vec![BS, Key::Char('x'), Key::Space, Key::Char('y')]
        );
    }

    #[test]
    fn secrets_are_never_copied() {
        let secret = Some(Field {
            text: "hunter2",
            secret: true,
            caret: true,
        });
        let cut = field_keys(secret, Input::plain(Key::Char('x')), true, false, "").unwrap();
        assert_eq!(cut.copy, None);
        assert_eq!(cut.keys.first(), Some(&Key::End));
        assert_eq!(cut.keys.len(), 8);
    }

    #[test]
    fn ctrl_backspace_deletes_the_last_word() {
        assert_eq!(
            keys(field_keys(
                field("http://a b  "),
                Input::plain(BS),
                true,
                false,
                ""
            )),
            vec![BS; 3]
        );
        assert_eq!(
            keys(field_keys(field("one"), Input::plain(BS), true, false, "")),
            vec![BS; 3]
        );
    }

    #[test]
    fn other_ctrl_chords_type_nothing() {
        for key in [Key::Char('z'), Key::Space, Key::Left, Key::Right] {
            assert_eq!(
                keys(field_keys(field("ab"), Input::plain(key), true, false, "")),
                vec![]
            );
        }
        assert_eq!(
            field_keys(None, Input::plain(Key::Char('a')), true, false, ""),
            Some(FieldKeys::default())
        );
        assert_eq!(
            field_keys(None, Input::plain(Key::Left), true, false, ""),
            None
        );
        assert_eq!(
            field_keys(field("ab"), Input::plain(Key::Escape), true, false, ""),
            None
        );
    }
}
