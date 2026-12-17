use mio_system::pppoe::{self, Config};

use crate::input::{Input, Key};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PppoeView {
    pub connected: bool,
    pub busy: bool,
    pub ipv4: Option<String>,
    pub username: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Username,
    Password,
    Service,
    Vlan,
    Remember,
    Forget,
    Cancel,
    Connect,
}

impl Field {
    pub const ORDER: [Field; 8] = [
        Field::Username,
        Field::Password,
        Field::Service,
        Field::Vlan,
        Field::Remember,
        Field::Forget,
        Field::Cancel,
        Field::Connect,
    ];

    pub fn index(self) -> usize {
        Self::ORDER.iter().position(|f| *f == self).unwrap_or(0)
    }

    pub fn is_text(self) -> bool {
        matches!(
            self,
            Field::Username | Field::Password | Field::Service | Field::Vlan
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PppoeForm {
    pub username: String,
    pub password: String,
    pub service: String,
    pub vlan: String,
    pub remember: bool,
    pub has_saved: bool,
    pub connected: bool,
    pub ipv4: Option<String>,
    pub focus: Field,
    pub busy: bool,
    pub error: Option<String>,
    pub osk: bool,
    saved_snapshot: Option<Config>,
}

impl PppoeForm {
    pub fn new(saved: Option<Config>, connected: bool, ipv4: Option<String>) -> Self {
        let has_saved = saved.is_some();
        let (username, password, service, vlan) = match &saved {
            Some(c) => (
                c.username.clone(),
                c.password.clone(),
                c.service.clone(),
                c.vlan.map(|v| v.to_string()).unwrap_or_default(),
            ),
            None => (String::new(), String::new(), String::new(), String::new()),
        };
        let focus = if connected {
            Field::Connect
        } else {
            Field::Username
        };
        Self {
            username,
            password,
            service,
            vlan,
            remember: true,
            has_saved,
            connected,
            ipv4,
            focus,
            busy: false,
            error: None,
            osk: false,
            saved_snapshot: saved,
        }
    }

    pub fn text(&self, field: Field) -> &str {
        match field {
            Field::Username => &self.username,
            Field::Password => &self.password,
            Field::Service => &self.service,
            Field::Vlan => &self.vlan,
            _ => "",
        }
    }

    fn text_mut(&mut self, field: Field) -> Option<&mut String> {
        Some(match field {
            Field::Username => &mut self.username,
            Field::Password => &mut self.password,
            Field::Service => &mut self.service,
            Field::Vlan => &mut self.vlan,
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
            Key::Char(c) if field == Field::Vlan => {
                if c.is_ascii_digit() && text.len() < 4 {
                    text.push(c);
                } else {
                    return false;
                }
            }
            Key::Char(c) if !c.is_control() => text.push(c),
            Key::Space if field != Field::Vlan => text.push(' '),
            _ => return false,
        }
        self.error = None;
        true
    }

    pub fn config(&self) -> Result<Config, &'static str> {
        let vlan = pppoe::parse_vlan(&self.vlan)?;
        let cfg = Config {
            username: self.username.trim().to_string(),
            password: self.password.clone(),
            service: self.service.trim().to_string(),
            vlan,
        };
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn dirty(&self) -> bool {
        let Ok(current) = self.config() else {
            return true;
        };
        self.saved_snapshot.as_ref() != Some(&current)
    }

    pub fn will_disconnect(&self) -> bool {
        self.connected && !self.dirty()
    }

    pub fn ready(&self) -> bool {
        if self.busy {
            return false;
        }
        if self.will_disconnect() {
            return true;
        }
        self.config().is_ok()
    }

    pub fn action_label(&self) -> &'static str {
        if self.busy {
            if self.connected && !self.dirty() {
                "Disconnecting..."
            } else {
                "Connecting..."
            }
        } else if self.will_disconnect() {
            "Disconnect"
        } else if self.connected {
            "Reconnect"
        } else {
            "Connect"
        }
    }

    pub fn subtitle(&self) -> String {
        if self.connected {
            match &self.ipv4 {
                Some(ip) => format!("Connected · {ip}"),
                None => "Connected".to_string(),
            }
        } else {
            "Direct Ethernet authentication with your ISP".to_string()
        }
    }

    fn grid(&self) -> Vec<Vec<Field>> {
        let mut rows = vec![
            vec![Field::Username, Field::Password],
            vec![Field::Service, Field::Vlan],
        ];
        if self.has_saved {
            rows.push(vec![Field::Remember, Field::Forget]);
        } else {
            rows.push(vec![Field::Remember]);
        }
        rows.push(vec![Field::Cancel, Field::Connect]);
        rows
    }

    pub fn move_focus(&mut self, input: Input) -> bool {
        if self.busy {
            return false;
        }
        let rows = self.grid();
        let flat: Vec<Field> = rows.iter().flatten().copied().collect();
        let next = match input.key {
            Key::Tab if input.shift => {
                let i = flat.iter().position(|f| *f == self.focus).unwrap_or(0);
                flat[(i + flat.len() - 1) % flat.len()]
            }
            Key::Tab => {
                let i = flat.iter().position(|f| *f == self.focus).unwrap_or(0);
                flat[(i + 1) % flat.len()]
            }
            Key::Left | Key::Right => {
                let Some((r, c)) = pos(&rows, self.focus) else {
                    return false;
                };
                let row = &rows[r];
                if input.key == Key::Right && c + 1 < row.len() {
                    row[c + 1]
                } else if input.key == Key::Left && c > 0 {
                    row[c - 1]
                } else {
                    return false;
                }
            }
            Key::Up | Key::Down => {
                let Some((r, c)) = pos(&rows, self.focus) else {
                    return false;
                };
                let nr = if input.key == Key::Down {
                    r.checked_add(1).filter(|&i| i < rows.len())
                } else {
                    r.checked_sub(1)
                };
                let Some(nr) = nr else {
                    return false;
                };
                let row = &rows[nr];
                row[c.min(row.len() - 1)]
            }
            _ => return false,
        };
        self.focus = next;
        true
    }
}

fn pos(rows: &[Vec<Field>], target: Field) -> Option<(usize, usize)> {
    rows.iter()
        .enumerate()
        .find_map(|(r, row)| row.iter().position(|f| *f == target).map(|c| (r, c)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vlan_field_accepts_only_digits() {
        let mut form = PppoeForm::new(None, false, None);
        form.focus = Field::Vlan;
        assert!(form.type_key(Key::Char('3')));
        assert!(form.type_key(Key::Char('5')));
        assert!(!form.type_key(Key::Char('a')));
        assert!(!form.type_key(Key::Space));
        assert_eq!(form.vlan, "35");
    }

    #[test]
    fn connected_unchanged_form_offers_disconnect_and_edits_switch_to_reconnect() {
        let saved = Config {
            username: "user@isp".into(),
            password: "secret".into(),
            service: String::new(),
            vlan: Some(7),
        };
        let mut form = PppoeForm::new(Some(saved), true, Some("203.0.113.4".into()));
        assert_eq!(form.action_label(), "Disconnect");
        assert!(form.ready());

        form.focus = Field::Service;
        form.type_key(Key::Char('x'));
        assert_eq!(form.action_label(), "Reconnect");
        assert!(form.ready());
    }

    #[test]
    fn grid_navigation_skips_forget_when_unsaved() {
        let mut form = PppoeForm::new(None, false, None);
        assert_eq!(form.focus, Field::Username);
        assert!(form.move_focus(Input::plain(Key::Right)));
        assert_eq!(form.focus, Field::Password);
        assert!(form.move_focus(Input::plain(Key::Down)));
        assert_eq!(form.focus, Field::Vlan);
        assert!(form.move_focus(Input::plain(Key::Down)));
        assert_eq!(form.focus, Field::Remember);
        assert!(!form.move_focus(Input::plain(Key::Right)));
        assert!(form.move_focus(Input::plain(Key::Down)));
        assert_eq!(form.focus, Field::Cancel);
    }
}
