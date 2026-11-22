use mio_system::eap::{self, Blob, Enterprise, Inner, Method, Slot};

use crate::input::{Input, Key};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Method,
    Inner,
    Identity,
    Password,
    Anonymous,
    Domain,
    Ca,
    Cert,
    Key,
    Remember,
    Cancel,
    Connect,
    SkipCheck,
}

impl Field {
    pub const ORDER: [Field; 13] = [
        Field::Method,
        Field::Inner,
        Field::Identity,
        Field::Password,
        Field::Anonymous,
        Field::Domain,
        Field::Ca,
        Field::Cert,
        Field::Key,
        Field::Remember,
        Field::Cancel,
        Field::Connect,
        Field::SkipCheck,
    ];

    pub fn index(self) -> usize {
        Self::ORDER.iter().position(|f| *f == self).unwrap_or(0)
    }

    pub fn is_text(self) -> bool {
        matches!(
            self,
            Field::Identity | Field::Password | Field::Anonymous | Field::Domain
        )
    }
}

fn grid(e: &Enterprise) -> Vec<Vec<Field>> {
    let method = e.method;
    let mut rows = vec![vec![Field::Method]];
    if method == Method::Ttls {
        rows.push(vec![Field::Inner]);
    }
    rows.push(vec![Field::Identity, Field::Password]);
    rows.push(if method == Method::Tls {
        vec![Field::Domain]
    } else {
        vec![Field::Anonymous, Field::Domain]
    });
    if method == Method::Tls {
        rows.push(vec![Field::Ca, Field::Cert, Field::Key]);
        rows.push(vec![Field::Remember]);
    } else {
        rows.push(vec![Field::Ca, Field::Remember]);
        if e.ca.is_none() {
            rows.push(vec![Field::SkipCheck]);
        }
    }
    rows.push(vec![Field::Cancel, Field::Connect]);
    rows
}

#[derive(Debug, Clone, PartialEq)]
pub struct EapForm {
    pub ssid: String,
    pub enterprise: Enterprise,
    pub remember: bool,
    pub focus: Field,
    pub busy: bool,
    pub error: Option<String>,
    pub osk: bool,
}

impl EapForm {
    pub fn new(ssid: &str, saved: Option<Enterprise>) -> Self {
        Self {
            ssid: ssid.to_string(),
            enterprise: saved.unwrap_or_default(),
            remember: true,
            focus: Field::Identity,
            busy: false,
            error: None,
            osk: false,
        }
    }

    pub fn text(&self, field: Field) -> &str {
        let e = &self.enterprise;
        match field {
            Field::Identity => &e.identity,
            Field::Password => &e.password,
            Field::Anonymous => &e.anonymous,
            Field::Domain => &e.domain,
            _ => "",
        }
    }

    fn text_mut(&mut self, field: Field) -> Option<&mut String> {
        let e = &mut self.enterprise;
        Some(match field {
            Field::Identity => &mut e.identity,
            Field::Password => &mut e.password,
            Field::Anonymous => &mut e.anonymous,
            Field::Domain => &mut e.domain,
            _ => return None,
        })
    }

    pub fn type_key(&mut self, key: Key) -> bool {
        if self.busy {
            return false;
        }
        let field = self.focus;
        let Some(text) = self.text_mut(field) else {
            return false;
        };
        match key {
            Key::Backspace => {
                text.pop();
            }
            Key::Char(c) if !c.is_control() => text.push(c),
            Key::Space => text.push(' '),
            _ => return false,
        }
        self.error = None;
        true
    }

    fn fits(&mut self) {
        if !grid(&self.enterprise)
            .iter()
            .flatten()
            .any(|f| *f == self.focus)
        {
            self.focus = Field::Identity;
        }
    }

    pub fn set_method(&mut self, method: Method) -> bool {
        if self.busy || method == self.enterprise.method {
            return false;
        }
        if (method == Method::Tls) != (self.enterprise.method == Method::Tls) {
            self.enterprise.password.clear();
        }
        self.enterprise.method = method;
        if method != Method::Tls {
            self.enterprise.cert = None;
            self.enterprise.key = None;
        }
        self.fits();
        self.error = None;
        true
    }

    pub fn set_inner(&mut self, inner: Inner) -> bool {
        if self.busy || inner == self.enterprise.inner {
            return false;
        }
        self.enterprise.inner = inner;
        true
    }

    pub fn password_label(&self) -> &'static str {
        if self.enterprise.method == Method::Tls {
            "Key password"
        } else {
            "Password"
        }
    }

    pub fn blob(&self, slot: Slot) -> Option<&Blob> {
        let e = &self.enterprise;
        match slot {
            Slot::Ca => e.ca.as_ref(),
            Slot::Cert => e.cert.as_ref(),
            Slot::Key => e.key.as_ref(),
        }
    }

    pub fn clear(&mut self, slot: Slot) -> bool {
        let e = &mut self.enterprise;
        let taken = match slot {
            Slot::Ca => e.ca.take(),
            Slot::Cert => {
                e.key = None;
                e.cert.take()
            }
            Slot::Key => e.key.take(),
        };
        taken.is_some()
    }

    pub fn picked(&mut self, slot: Slot, read: Option<(Blob, Option<Blob>)>) {
        let Some((blob, extra)) = read else {
            self.error = Some("Not a certificate file".into());
            return;
        };
        let e = &mut self.enterprise;
        match slot {
            Slot::Ca => e.ca = Some(blob),
            Slot::Key => e.key = Some(blob),
            Slot::Cert => {
                if !blob.pkcs12.is_empty() {
                    e.key = None;
                } else if extra.is_some() {
                    e.key = extra;
                }
                e.cert = Some(blob);
            }
        }
        self.error = None;
    }

    pub fn shift_method(&mut self, forward: bool) -> bool {
        let at = Method::ALL
            .iter()
            .position(|m| *m == self.enterprise.method)
            .unwrap_or(0);
        let next = if forward { at + 1 } else { at.wrapping_sub(1) };
        Method::ALL
            .get(next)
            .is_some_and(|method| self.set_method(*method))
    }

    fn shift_inner(&mut self, forward: bool) -> bool {
        let at = Inner::ALL
            .iter()
            .position(|m| *m == self.enterprise.inner)
            .unwrap_or(0);
        let next = if forward { at + 1 } else { at.wrapping_sub(1) };
        Inner::ALL
            .get(next)
            .is_some_and(|inner| self.set_inner(*inner))
    }

    pub fn move_focus(&mut self, input: Input) -> bool {
        match (self.focus, input.key) {
            (Field::Method, Key::Left | Key::Right) => {
                return self.shift_method(input.key == Key::Right);
            }
            (Field::Inner, Key::Left | Key::Right) => {
                return self.shift_inner(input.key == Key::Right);
            }
            _ => {}
        }
        let grid = grid(&self.enterprise);
        let order: Vec<Field> = grid.iter().flatten().copied().collect();
        let (row, col) = grid
            .iter()
            .enumerate()
            .find_map(|(row, fields)| {
                fields
                    .iter()
                    .position(|f| *f == self.focus)
                    .map(|c| (row, c))
            })
            .unwrap_or((1, 0));
        let pick = |row: usize| {
            let fields = &grid[row];
            fields[col.min(fields.len() - 1)]
        };
        let next = match input.key {
            Key::Tab => {
                let at = order.iter().position(|f| *f == self.focus).unwrap_or(0);
                let len = order.len();
                order[if input.shift {
                    (at + len - 1) % len
                } else {
                    (at + 1) % len
                }]
            }
            Key::Up if row > 0 => pick(row - 1),
            Key::Down if row + 1 < grid.len() => pick(row + 1),
            Key::Left if col > 0 => grid[row][col - 1],
            Key::Right if col + 1 < grid[row].len() => grid[row][col + 1],
            _ => return false,
        };
        self.focus = next;
        true
    }

    pub fn toggle_skip_check(&mut self) -> bool {
        if self.busy {
            return false;
        }
        self.enterprise.skip_server_check = !self.enterprise.skip_server_check;
        self.error = None;
        true
    }

    pub fn ready(&self) -> bool {
        !self.busy && eap::ready(&self.enterprise)
    }

    pub fn failed(&mut self, why: String) {
        self.busy = false;
        let mut chars = why.chars();
        self.error = Some(match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect(),
            None => why,
        });
        self.focus = if self.enterprise.method == Method::Tls {
            Field::Cert
        } else {
            Field::Password
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: Key) -> Input {
        Input::plain(key)
    }

    #[test]
    fn typing_fills_the_focused_field_and_rejects_control_characters() {
        let mut form = EapForm::new("Office", None);
        for c in "bob".chars() {
            form.type_key(Key::Char(c));
        }
        assert!(!form.type_key(Key::Char('\n')));
        form.move_focus(press(Key::Tab));
        assert_eq!(form.focus, Field::Password);
        form.type_key(Key::Char('p'));
        form.type_key(Key::Space);
        assert_eq!(form.enterprise.identity, "bob");
        assert_eq!(form.enterprise.password, "p ");
        assert!(!form.ready());
        form.focus = Field::Ca;
        form.move_focus(press(Key::Down));
        assert_eq!(form.focus, Field::SkipCheck);
        assert!(form.toggle_skip_check());
        assert!(form.ready());
    }

    #[test]
    fn the_layout_follows_the_method() {
        let mut form = EapForm::new("Office", None);
        form.focus = Field::Method;
        assert!(form.move_focus(press(Key::Right)));
        assert_eq!(form.enterprise.method, Method::Ttls);
        form.move_focus(press(Key::Down));
        assert_eq!(form.focus, Field::Inner);
        form.move_focus(press(Key::Right));
        assert_eq!(form.enterprise.inner, Inner::Pap);
        form.focus = Field::Anonymous;
        form.enterprise.password = "bobpass".into();
        form.set_method(Method::Tls);
        assert!(form.enterprise.password.is_empty());
        assert_eq!(form.focus, Field::Identity);
        assert_eq!(form.password_label(), "Key password");
        form.focus = Field::Domain;
        form.move_focus(press(Key::Down));
        assert_eq!(form.focus, Field::Ca);
        form.move_focus(press(Key::Right));
        assert_eq!(form.focus, Field::Cert);
    }

    #[test]
    fn a_combined_pem_fills_the_key_and_a_container_clears_it() {
        let mut form = EapForm::new("Office", None);
        form.set_method(Method::Tls);
        form.enterprise.identity = "alice".into();
        let pem = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n-----BEGIN PRIVATE KEY-----\nMIIE\n-----END PRIVATE KEY-----\n";
        form.picked(
            Slot::Cert,
            eap::blob_from("me.pem", pem.as_bytes(), Slot::Cert),
        );
        assert!(form.enterprise.key.is_some());
        assert!(form.ready());
        form.picked(
            Slot::Cert,
            eap::blob_from("me.p12", b"\x30\x01", Slot::Cert),
        );
        assert!(form.enterprise.key.is_none());
        assert!(form.ready());
        form.picked(Slot::Ca, eap::blob_from("notes.txt", b"hi", Slot::Ca));
        assert_eq!(form.error.as_deref(), Some("Not a certificate file"));
        assert!(form.clear(Slot::Cert));
        assert!(!form.ready());
        form.set_method(Method::Peap);
        assert!(form.enterprise.cert.is_none());
    }
}
