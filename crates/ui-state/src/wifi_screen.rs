use mio_system::LAYOUTS;
use mio_system::wifi::{Link, Network, valid_passphrase};

use crate::nav::ListNav;
use crate::rows::{Marker, Row};

#[derive(Debug, Clone, PartialEq)]
pub enum NetAction {
    Connect(Network),
    Disconnect,
    AskPassword(Network),
    Unsupported(Network),
}

pub const PASSWORD_RULE: &str = "A Wi-Fi password has 8 to 63 characters, with no accents.";
pub const NAME_RULE: &str = "A network name has 1 to 32 characters.";
pub const NOT_SUPPORTED: &str = "Not supported";

pub fn link_text(link: &Link) -> String {
    let band = link.frequency.and_then(|mhz| match mhz {
        2400..=2500 => Some("2.4 GHz"),
        4900..=5899 => Some("5 GHz"),
        5925..=7125 => Some("6 GHz"),
        _ => None,
    });
    let mut text = String::from("Connected");
    for part in band
        .map(str::to_string)
        .into_iter()
        .chain(link.ipv4.map(|ip| ip.to_string()))
    {
        text.push_str(" \u{b7} ");
        text.push_str(&part);
    }
    text
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HiddenStep {
    #[default]
    Name,
    Security,
    Password,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HiddenJoin {
    pub step: HiddenStep,
    pub name: String,
    pub secured: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HiddenNext {
    Ask,
    Invalid(&'static str),
    Connect {
        ssid: String,
        passphrase: Option<String>,
    },
}

impl HiddenJoin {
    pub fn new() -> Self {
        Self {
            secured: true,
            ..Self::default()
        }
    }

    pub fn submit(&mut self, typed: &str) -> HiddenNext {
        match self.step {
            HiddenStep::Name => {
                let name = typed.trim();
                if name.is_empty() || name.len() > 32 {
                    return HiddenNext::Invalid(NAME_RULE);
                }
                self.name = name.to_string();
                self.step = HiddenStep::Security;
                HiddenNext::Ask
            }
            HiddenStep::Security if self.secured => {
                self.step = HiddenStep::Password;
                HiddenNext::Ask
            }
            HiddenStep::Security => HiddenNext::Connect {
                ssid: self.name.clone(),
                passphrase: None,
            },
            HiddenStep::Password if !valid_passphrase(typed) => HiddenNext::Invalid(PASSWORD_RULE),
            HiddenStep::Password => HiddenNext::Connect {
                ssid: self.name.clone(),
                passphrase: Some(typed.to_string()),
            },
        }
    }

    pub fn back(&mut self) -> bool {
        self.step = match self.step {
            HiddenStep::Name => return false,
            HiddenStep::Security => HiddenStep::Name,
            HiddenStep::Password => HiddenStep::Security,
        };
        true
    }

    pub fn typing(&self) -> bool {
        self.step != HiddenStep::Security
    }

    pub fn title(&self) -> &str {
        if self.step == HiddenStep::Name {
            "hidden network"
        } else {
            &self.name
        }
    }

    pub fn detail(&self) -> &'static str {
        match self.step {
            HiddenStep::Name => "Network name",
            HiddenStep::Security => "Security",
            HiddenStep::Password => "Password",
        }
    }

    pub fn network(&self) -> Network {
        Network {
            ssid: self.name.clone(),
            secured: self.secured,
            enterprise: false,
            bars: 0,
            known: false,
            connected: false,
            path: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Adapter {
    #[default]
    Looking,
    Ready,
    Missing(String),
}

#[derive(Default)]
pub struct WifiState {
    pub nav: ListNav,
    pub networks: Vec<Network>,
    pub adapter: Adapter,
    pub busy: Option<String>,
    pub error: Option<String>,
}

impl WifiState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_networks(&mut self, networks: Vec<Network>) {
        let selected = self.selected().map(|n| n.ssid.clone());
        let mut next: Vec<Network> = self
            .networks
            .iter()
            .filter_map(|old| networks.iter().find(|n| n.ssid == old.ssid).cloned())
            .collect();
        next.extend(
            networks
                .into_iter()
                .filter(|n| !self.networks.iter().any(|old| old.ssid == n.ssid)),
        );
        if let Some(at) = next.iter().position(|n| n.connected) {
            let connected = next.remove(at);
            next.insert(0, connected);
        }
        self.networks = next;
        self.nav = ListNav::new(self.networks.len());
        if let Some(ssid) = selected
            && let Some(i) = self.networks.iter().position(|n| n.ssid == ssid)
        {
            self.nav.select(i);
        }
    }

    pub fn selected(&self) -> Option<&Network> {
        self.networks.get(self.nav.index())
    }

    pub fn rows(&self) -> Vec<Row> {
        self.networks
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let state = if n.connected {
                    "Connected"
                } else if n.enterprise {
                    NOT_SUPPORTED
                } else if n.known {
                    "Saved"
                } else if n.secured {
                    "Password needed"
                } else {
                    "Open"
                };
                let marker = if n.connected {
                    Marker::Done
                } else if n.known {
                    Marker::Accent
                } else {
                    Marker::Dim
                };
                Row::new(i, n.ssid.clone())
                    .marker(marker)
                    .subtitle(format!("Signal {} of 4", n.bars))
                    .trailing(state)
            })
            .collect()
    }

    pub fn activate(&self, index: usize) -> Option<NetAction> {
        let n = self.networks.get(index)?;
        Some(if n.connected {
            NetAction::Disconnect
        } else if n.enterprise {
            NetAction::Unsupported(n.clone())
        } else if n.known || !n.secured {
            NetAction::Connect(n.clone())
        } else {
            NetAction::AskPassword(n.clone())
        })
    }

    pub fn note(&self) -> String {
        if let Some(busy) = &self.busy {
            return busy.clone();
        }
        match &self.adapter {
            Adapter::Looking => "Looking for Wi-Fi...".into(),
            Adapter::Missing(why) => why.clone(),
            Adapter::Ready if self.networks.is_empty() => "Scanning\u{2026}".into(),
            Adapter::Ready => String::new(),
        }
    }
}

pub fn layout_rows(current: &str) -> Vec<Row> {
    LAYOUTS
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let row = Row::new(i, l.name).subtitle(l.code);
            if l.code == current {
                row.marker(Marker::Done).trailing("Current")
            } else {
                row
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(ssid: &str, secured: bool, known: bool, connected: bool) -> Network {
        Network {
            ssid: ssid.into(),
            secured,
            enterprise: false,
            bars: 3,
            known,
            connected,
            path: format!("/net/{ssid}"),
        }
    }

    fn state() -> WifiState {
        let mut s = WifiState::new();
        s.adapter = Adapter::Ready;
        s.set_networks(vec![
            net("Home", true, true, true),
            net("Cafe", false, false, false),
            net("Neighbour", true, false, false),
            net("Saved", true, true, false),
        ]);
        s
    }

    #[test]
    fn activation_depends_on_what_is_known() {
        let s = state();
        assert_eq!(s.activate(0), Some(NetAction::Disconnect));
        assert!(matches!(s.activate(1), Some(NetAction::Connect(n)) if n.ssid == "Cafe"));
        assert!(matches!(s.activate(2), Some(NetAction::AskPassword(n)) if n.ssid == "Neighbour"));
        assert!(matches!(s.activate(3), Some(NetAction::Connect(n)) if n.ssid == "Saved"));
        assert_eq!(s.activate(9), None);
    }

    #[test]
    fn enterprise_networks_are_not_supported() {
        let mut s = state();
        let mut office = net("Office", true, false, false);
        office.enterprise = true;
        s.set_networks(vec![office]);
        assert!(matches!(s.activate(0), Some(NetAction::Unsupported(n)) if n.ssid == "Office"));
        assert_eq!(s.rows()[0].trailing, NOT_SUPPORTED);
    }

    #[test]
    fn the_connected_detail_leaves_out_what_is_unknown() {
        let mut link = Link::default();
        assert_eq!(link_text(&link), "Connected");
        link.frequency = Some(5180);
        assert_eq!(link_text(&link), "Connected \u{b7} 5 GHz");
        link.ipv4 = Some([192, 168, 1, 42].into());
        assert_eq!(
            link_text(&link),
            "Connected \u{b7} 5 GHz \u{b7} 192.168.1.42"
        );
        link.frequency = Some(2437);
        assert!(link_text(&link).contains("2.4 GHz"));
        link.frequency = Some(6115);
        assert!(link_text(&link).contains("6 GHz"));
        link.frequency = Some(60_000);
        assert_eq!(link_text(&link), "Connected \u{b7} 192.168.1.42");
    }

    #[test]
    fn a_hidden_network_asks_name_security_then_password() {
        let mut join = HiddenJoin::new();
        assert_eq!(join.submit("   "), HiddenNext::Invalid(NAME_RULE));
        assert_eq!(join.submit(&"x".repeat(33)), HiddenNext::Invalid(NAME_RULE));
        assert_eq!(join.submit(" Attic "), HiddenNext::Ask);
        assert_eq!(join.step, HiddenStep::Security);
        assert!(!join.typing());
        assert_eq!(join.title(), "Attic");
        assert_eq!(join.submit(""), HiddenNext::Ask);
        assert_eq!(join.step, HiddenStep::Password);
        assert_eq!(join.submit("short"), HiddenNext::Invalid(PASSWORD_RULE));
        assert_eq!(
            join.submit("hunter2hunter2"),
            HiddenNext::Connect {
                ssid: "Attic".into(),
                passphrase: Some("hunter2hunter2".into())
            }
        );
        assert!(join.back());
        join.secured = false;
        assert_eq!(
            join.submit(""),
            HiddenNext::Connect {
                ssid: "Attic".into(),
                passphrase: None
            }
        );
        assert!(join.back());
        assert_eq!(join.step, HiddenStep::Name);
        assert!(!join.back());
    }

    #[test]
    fn refreshing_keeps_the_selected_network() {
        let mut s = state();
        s.nav.select(2);
        s.set_networks(vec![
            net("Neighbour", true, false, false),
            net("Home", true, true, true),
        ]);
        assert_eq!(s.selected().unwrap().ssid, "Neighbour");
        s.set_networks(vec![net("Other", false, false, false)]);
        assert_eq!(s.nav.index(), 0);
        s.set_networks(Vec::new());
        assert!(s.selected().is_none());
    }

    #[test]
    fn refreshing_keeps_the_order() {
        let mut s = state();
        let mut weaker = net("Cafe", false, false, false);
        weaker.bars = 1;
        s.set_networks(vec![
            net("Saved", true, true, false),
            net("New", false, false, false),
            net("Neighbour", true, false, false),
            weaker,
            net("Home", true, true, false),
        ]);
        let order: Vec<&str> = s.networks.iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(order, ["Home", "Cafe", "Neighbour", "Saved", "New"]);
        assert_eq!(s.networks[1].bars, 1);
        s.set_networks(vec![
            net("Cafe", false, false, false),
            net("Saved", true, true, true),
        ]);
        let order: Vec<&str> = s.networks.iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(order, ["Saved", "Cafe"]);
    }

    #[test]
    fn rows_say_what_each_network_is() {
        let rows = state().rows();
        let states: Vec<&str> = rows.iter().map(|r| r.trailing.as_str()).collect();
        assert_eq!(states, ["Connected", "Open", "Password needed", "Saved"]);
        assert_eq!(rows[0].subtitle, "Signal 3 of 4");
    }

    #[test]
    fn the_note_follows_the_state() {
        let mut s = WifiState::new();
        assert_eq!(s.note(), "Looking for Wi-Fi...");
        s.adapter = Adapter::Missing("No Wi-Fi adapter".into());
        assert_eq!(s.note(), "No Wi-Fi adapter");
        s.adapter = Adapter::Ready;
        assert!(s.note().starts_with("Scanning"));
        s.busy = Some("Connecting to Home...".into());
        assert_eq!(s.note(), "Connecting to Home...");
    }

    #[test]
    fn the_current_layout_is_marked() {
        let rows = layout_rows("de");
        let marked: Vec<&str> = rows
            .iter()
            .filter(|r| r.trailing == "Current")
            .map(|r| r.subtitle.as_str())
            .collect();
        assert_eq!(marked, ["de"]);
        assert!(layout_rows("zz").iter().all(|r| r.trailing.is_empty()));
    }
}
