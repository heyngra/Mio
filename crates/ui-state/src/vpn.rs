use std::path::PathBuf;

use mio_vpn::{Machine, Profiles, Route};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VpnAction {
    Profile(usize),
    Scope,
    KillSwitch,
    Import,
    File(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct VpnView {
    pub names: Vec<String>,
    pub active: usize,
    pub on: bool,
    pub status: String,
    pub scope: &'static str,
    pub kill_switch: bool,
}

impl VpnView {
    pub fn of(profiles: &Profiles, machine: &Machine) -> VpnView {
        let host = profiles
            .active()
            .map_or("", |p| p.conf.first_endpoint().host.as_str());
        VpnView {
            names: profiles.list.iter().map(|p| p.name.clone()).collect(),
            active: profiles.active,
            on: profiles.wants_tunnel(),
            status: if profiles.wants_tunnel() {
                machine.status(host)
            } else {
                String::new()
            },
            scope: profiles.scope.label(),
            kill_switch: profiles.kill_switch,
        }
    }
}

pub fn tile_sub(profiles: &Profiles, machine: &Machine) -> Option<(bool, String)> {
    let active = profiles.active()?;
    Some(match (profiles.on, machine.is_connected()) {
        (false, _) => (false, "Off".to_owned()),
        (true, true) => (true, active.name.clone()),
        (true, false) => (true, machine.status("")),
    })
}

pub fn torrent_chip(profiles: &Profiles, route: Route) -> (String, bool) {
    let Some(active) = profiles.active() else {
        return (String::new(), false);
    };
    match route {
        Route::Direct => (String::new(), false),
        Route::Tunnel => (format!("VPN \u{b7} {}", active.name), true),
        Route::Blocked => ("VPN \u{b7} Torrents paused".to_owned(), false),
    }
}

pub fn buffer_chip(route: Route) -> &'static str {
    match route {
        Route::Tunnel => "VPN",
        Route::Direct | Route::Blocked => "",
    }
}

pub fn profile_menu(view: &VpnView, index: usize) -> Vec<String> {
    let first = if index != view.active {
        "Use"
    } else if view.on {
        "Turn off"
    } else {
        "Turn on"
    };
    vec![first.to_owned(), "Delete".to_owned()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_vpn::{Event, Scope};

    fn profiles() -> Profiles {
        let mut p = Profiles::default();
        for name in ["Mullvad NL.conf", "home.conf"] {
            p.import(
                name,
                "[Interface]\nPrivateKey = yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=\nAddress = 10.0.0.2\n\
                 [Peer]\nPublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\nEndpoint = 185.65.134.82:51820\nAllowedIPs = 0.0.0.0/0\n",
            )
            .unwrap();
        }
        p
    }

    #[test]
    fn the_view_shows_live_state_only_while_on() {
        let mut p = profiles();
        let mut m = Machine::default();
        let off = VpnView::of(&p, &m);
        assert_eq!(off.names, ["Mullvad NL", "home"]);
        assert!(!off.on && off.status.is_empty());
        assert_eq!(off.scope, "Torrents only");
        p.on = true;
        p.scope = Scope::All;
        m.start(0);
        m.on_event(Event::Up, 0);
        m.on_event(Event::Handshake(Some(1_700_000_000)), 0);
        let on = VpnView::of(&p, &m);
        assert_eq!(on.status, "Connected \u{b7} 185.65.134.82");
        m.on_event(Event::Handshake(Some(1_700_000_000)), 42 * 60);
        assert_eq!(VpnView::of(&p, &m).status, "Reconnecting");
        assert_eq!(on.scope, "All traffic");
    }

    #[test]
    fn chips_name_the_profile_only_when_torrents_use_the_tunnel() {
        let p = profiles();
        assert_eq!(torrent_chip(&p, Route::Direct), (String::new(), false));
        assert_eq!(
            torrent_chip(&p, Route::Tunnel),
            ("VPN \u{b7} Mullvad NL".to_owned(), true)
        );
        assert_eq!(
            torrent_chip(&p, Route::Blocked).0,
            "VPN \u{b7} Torrents paused"
        );
        assert_eq!(buffer_chip(Route::Tunnel), "VPN");
        assert_eq!(buffer_chip(Route::Blocked), "");
        assert_eq!(torrent_chip(&Profiles::default(), Route::Tunnel).0, "");
    }

    #[test]
    fn the_tile_shows_the_profile_name_only_while_connected() {
        let mut p = profiles();
        let mut m = Machine::default();
        assert_eq!(tile_sub(&p, &m), Some((false, "Off".to_owned())));
        p.on = true;
        m.start(0);
        assert_eq!(tile_sub(&p, &m), Some((true, "Connecting".to_owned())));
        m.on_event(Event::Up, 0);
        m.on_event(Event::Handshake(Some(1_700_000_000)), 1);
        assert_eq!(tile_sub(&p, &m), Some((true, "Mullvad NL".to_owned())));
        m.on_event(Event::Handshake(Some(1_700_000_000)), 600);
        assert_eq!(tile_sub(&p, &m), Some((true, "Reconnecting".to_owned())));
        assert_eq!(tile_sub(&Profiles::default(), &m), None);
    }

    #[test]
    fn the_profile_menu_uses_or_toggles() {
        let mut view = VpnView::of(&profiles(), &Machine::default());
        assert_eq!(profile_menu(&view, 1), ["Use", "Delete"]);
        assert_eq!(profile_menu(&view, 0), ["Turn on", "Delete"]);
        view.on = true;
        assert_eq!(profile_menu(&view, 0), ["Turn off", "Delete"]);
    }
}
