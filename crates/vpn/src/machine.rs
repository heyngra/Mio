use std::time::Duration;

use crate::profiles::{Profiles, Scope};
use crate::tunnel::Event;

pub const STALE_AFTER: u64 = 180;
pub const FIRST_HANDSHAKE_WAIT: u64 = 30;
pub const CHECK_CONNECTING: Duration = Duration::from_secs(2);
pub const CHECK_UP: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Off,
    Connecting {
        started: u64,
    },
    Connected,
    Stale,
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Direct,
    Tunnel,
    Blocked,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Machine {
    pub phase: Phase,
    pub generation: u64,
    up: bool,
    handshake: Option<(u64, u64)>,
}

impl Machine {
    pub fn start(&mut self, now: u64) {
        self.phase = Phase::Connecting { started: now };
        self.up = false;
    }

    pub fn stop(&mut self) {
        self.phase = Phase::Off;
        self.up = false;
    }

    pub fn is_on(&self) -> bool {
        self.phase != Phase::Off
    }

    pub fn is_up(&self) -> bool {
        self.up
    }

    pub fn on_event(&mut self, event: Event, now: u64) -> bool {
        if self.phase == Phase::Off {
            return false;
        }
        let was_connected = self.phase == Phase::Connected;
        match event {
            Event::Up => {
                self.up = true;
                self.handshake = None;
                self.generation += 1;
                self.phase = Phase::Connecting { started: now };
            }
            Event::Failed(error) => {
                self.up = false;
                self.phase = Phase::Failed(error);
            }
            Event::Down => self.stop(),
            Event::Handshake(latest) => {
                if !self.up {
                    return false;
                }
                if let Some(stamp) = latest
                    && self.handshake.is_none_or(|(seen, _)| seen != stamp)
                {
                    self.handshake = Some((stamp, now));
                }
                let fresh = self
                    .handshake
                    .is_some_and(|(_, at)| now.saturating_sub(at) <= STALE_AFTER);
                self.phase = match (&self.phase, fresh) {
                    (_, true) => Phase::Connected,
                    (Phase::Connecting { started }, false)
                        if now.saturating_sub(*started) < FIRST_HANDSHAKE_WAIT =>
                    {
                        Phase::Connecting { started: *started }
                    }
                    (_, false) => Phase::Stale,
                };
            }
        }
        was_connected && self.phase != Phase::Connected
    }

    pub fn check_every(&self) -> Option<Duration> {
        match self.phase {
            Phase::Off => None,
            Phase::Connecting { .. } if self.up => Some(CHECK_CONNECTING),
            Phase::Connecting { .. } => None,
            Phase::Connected | Phase::Stale | Phase::Failed(_) => Some(CHECK_UP),
        }
    }

    pub fn needs_reconnect(&self) -> bool {
        matches!(self.phase, Phase::Failed(_))
    }

    pub fn needs_refresh(&self) -> bool {
        self.phase == Phase::Stale
    }

    pub fn route(&self, profiles: &Profiles) -> Route {
        if !profiles.wants_tunnel() {
            return Route::Direct;
        }
        match self.phase {
            Phase::Connected => Route::Tunnel,
            _ if profiles.kill_switch => Route::Blocked,
            _ => Route::Direct,
        }
    }

    pub fn split_route(&self, profiles: &Profiles) -> Route {
        if profiles.scope == Scope::All && self.route(profiles) != Route::Blocked {
            return Route::Direct;
        }
        self.route(profiles)
    }

    pub fn is_connected(&self) -> bool {
        self.phase == Phase::Connected
    }

    pub fn status(&self) -> String {
        match &self.phase {
            Phase::Off => "Off".to_owned(),
            Phase::Connecting { .. } => "Connecting".to_owned(),
            Phase::Connected => "Connected".to_owned(),
            Phase::Stale => "Reconnecting".to_owned(),
            Phase::Failed(error) => error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up_machine(now: u64) -> Machine {
        let mut m = Machine::default();
        m.start(now);
        m.on_event(Event::Up, now);
        m
    }

    #[test]
    fn a_new_handshake_connects() {
        let mut m = up_machine(1000);
        assert_eq!(m.generation, 1);
        assert_eq!(m.check_every(), Some(CHECK_CONNECTING));
        assert!(!m.on_event(Event::Handshake(None), 1002));
        assert_eq!(m.phase, Phase::Connecting { started: 1000 });
        m.on_event(Event::Handshake(Some(1_700_000_000)), 1004);
        assert!(m.is_connected());
        assert_eq!(m.check_every(), Some(CHECK_UP));
        assert_eq!(m.status(), "Connected");
    }

    #[test]
    fn three_minutes_without_a_new_handshake_is_reconnecting() {
        let mut m = up_machine(0);
        m.on_event(Event::Handshake(Some(1_700_000_000)), 10);
        assert!(!m.on_event(Event::Handshake(Some(1_700_000_000)), 10 + STALE_AFTER));
        assert!(m.is_connected());
        m.on_event(Event::Handshake(Some(1_700_000_120)), 130);
        assert!(!m.on_event(Event::Handshake(Some(1_700_000_120)), 130 + STALE_AFTER));
        assert!(m.on_event(Event::Handshake(Some(1_700_000_120)), 131 + STALE_AFTER));
        assert_eq!(m.phase, Phase::Stale);
        assert!(m.needs_refresh());
        assert_eq!(m.status(), "Reconnecting");
        assert!(!m.on_event(Event::Handshake(Some(1_700_000_500)), 400));
        assert!(m.is_connected());
    }

    #[test]
    fn handshake_stamps_from_another_clock_count_by_their_change() {
        let mut m = up_machine(0);
        m.on_event(Event::Handshake(Some(4_000_000_000)), 5);
        assert!(m.is_connected());
        m.on_event(Event::Handshake(Some(4_000_000_000)), 6 + STALE_AFTER);
        assert_eq!(m.phase, Phase::Stale);
    }

    #[test]
    fn no_first_handshake_within_the_wait_is_stale() {
        let mut m = up_machine(0);
        m.on_event(Event::Handshake(None), FIRST_HANDSHAKE_WAIT);
        assert_eq!(m.phase, Phase::Stale);
    }

    #[test]
    fn failures_are_retried_and_shown_as_they_came() {
        let mut m = Machine::default();
        m.start(0);
        assert_eq!(m.check_every(), None);
        m.on_event(Event::Failed("Can't find vpn.example.org".into()), 1);
        assert!(m.needs_reconnect());
        assert_eq!(m.check_every(), Some(CHECK_UP));
        assert_eq!(m.status(), "Can't find vpn.example.org");
        m.on_event(Event::Handshake(Some(1)), 2);
        assert!(m.needs_reconnect());
    }

    #[test]
    fn off_never_checks_and_ignores_late_results() {
        let mut m = up_machine(0);
        m.stop();
        assert_eq!(m.check_every(), None);
        assert!(!m.on_event(Event::Handshake(Some(0)), 1));
        assert!(!m.on_event(Event::Up, 1));
        assert_eq!(m.phase, Phase::Off);
    }

    #[test]
    fn torrents_follow_the_tunnel_and_the_kill_switch() {
        let mut profiles = Profiles::default();
        profiles
            .import(
                "p.conf",
                "[Interface]\nPrivateKey = yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=\nAddress = 10.0.0.2\n\
                 [Peer]\nPublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\nEndpoint = 1.2.3.4:5\nAllowedIPs = 0.0.0.0/0\n",
            )
            .unwrap();
        let mut m = Machine::default();
        assert_eq!(m.route(&profiles), Route::Direct);
        profiles.on = true;
        m.start(0);
        assert_eq!(m.route(&profiles), Route::Blocked);
        m.on_event(Event::Up, 0);
        m.on_event(Event::Handshake(Some(0)), 1);
        assert_eq!(m.route(&profiles), Route::Tunnel);
        m.on_event(Event::Handshake(Some(0)), STALE_AFTER + 10);
        assert_eq!(m.route(&profiles), Route::Blocked);
        profiles.kill_switch = false;
        assert_eq!(m.route(&profiles), Route::Direct);
    }

    #[test]
    fn only_torrents_only_mode_routes_torrent_lookups_itself() {
        let mut profiles = Profiles::default();
        profiles
            .import(
                "p.conf",
                "[Interface]
PrivateKey = yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=
Address = 10.0.0.2
                 [Peer]
PublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=
Endpoint = 1.2.3.4:5
AllowedIPs = 0.0.0.0/0
",
            )
            .unwrap();
        let mut m = Machine::default();
        assert_eq!(m.split_route(&profiles), Route::Direct);
        profiles.on = true;
        m.start(0);
        assert_eq!(m.split_route(&profiles), Route::Blocked);
        m.on_event(Event::Up, 0);
        m.on_event(Event::Handshake(Some(0)), 1);
        assert_eq!(m.split_route(&profiles), Route::Tunnel);
        profiles.scope = Scope::All;
        assert_eq!(m.route(&profiles), Route::Tunnel);
        assert_eq!(m.split_route(&profiles), Route::Direct);
        m.on_event(Event::Failed("Reconnecting".into()), 2);
        assert_eq!(m.split_route(&profiles), Route::Blocked);
        profiles.scope = Scope::Torrents;
        assert_eq!(m.split_route(&profiles), Route::Blocked);
    }
}
