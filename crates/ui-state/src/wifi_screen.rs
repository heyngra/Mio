use mio_system::LAYOUTS;
use mio_system::wifi::Network;

use crate::nav::ListNav;
use crate::rows::{Marker, Row};

#[derive(Debug, Clone, PartialEq)]
pub enum NetAction {
    Connect(Network),
    Disconnect,
    AskPassword(Network),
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
