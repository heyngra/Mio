use std::time::Duration;

use crate::profiles::Profiles;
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
    Connected {
        since: u64,
    },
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
        let was_connected = matches!(self.phase, Phase::Connected { .. });
        match event {
            Event::Up => {
                self.up = true;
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
                let fresh = latest.is_some_and(|t| now.saturating_sub(t) <= STALE_AFTER);
                self.phase = match (&self.phase, fresh) {
                    (Phase::Connected { since }, true) => Phase::Connected { since: *since },
                    (_, true) => Phase::Connected { since: now },
                    (Phase::Connecting { started }, false)
                        if now.saturating_sub(*started) < FIRST_HANDSHAKE_WAIT =>
                    {
                        Phase::Connecting { started: *started }
                    }
                    (_, false) => Phase::Stale,
                };
            }
        }
        was_connected && !matches!(self.phase, Phase::Connected { .. })
    }

    pub fn check_every(&self) -> Option<Duration> {
        match self.phase {
            Phase::Off => None,
            Phase::Connecting { .. } if self.up => Some(CHECK_CONNECTING),
            Phase::Connecting { .. } => None,
            Phase::Connected { .. } | Phase::Stale | Phase::Failed(_) => Some(CHECK_UP),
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
            Phase::Connected { .. } => Route::Tunnel,
            _ if profiles.kill_switch => Route::Blocked,
            _ => Route::Direct,
        }
    }

    pub fn status(&self, now: u64, host: &str) -> String {
        match &self.phase {
            Phase::Off => "Off".to_owned(),
            Phase::Connecting { .. } => "Connecting".to_owned(),
            Phase::Connected { since } => {
                let minutes = now.saturating_sub(*since) / 60;
                let age = match minutes {
                    0 => String::new(),
                    m if m < 60 => format!(" {m} min"),
                    m => format!(" {} h {} min", m / 60, m % 60),
                };
                format!("Connected{age} \u{b7} {host}")
            }
            Phase::Stale => "No handshake".to_owned(),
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
    fn a_fresh_handshake_connects_and_keeps_the_first_time() {
        let mut m = up_machine(1000);
        assert_eq!(m.generation, 1);
        assert_eq!(m.check_every(), Some(CHECK_CONNECTING));
        assert!(!m.on_event(Event::Handshake(None), 1002));
        assert_eq!(m.phase, Phase::Connecting { started: 1000 });
        m.on_event(Event::Handshake(Some(1003)), 1004);
        assert_eq!(m.phase, Phase::Connected { since: 1004 });
        m.on_event(Event::Handshake(Some(1100)), 1200);
        assert_eq!(m.phase, Phase::Connected { since: 1004 });
        assert_eq!(m.check_every(), Some(CHECK_UP));
        assert_eq!(
            m.status(1004 + 42 * 60, "185.65.134.82"),
            "Connected 42 min \u{b7} 185.65.134.82"
        );
        assert_eq!(
            m.status(1004 + 125 * 60, "h"),
            "Connected 2 h 5 min \u{b7} h"
        );
        assert_eq!(m.status(1010, "h"), "Connected \u{b7} h");
    }

    #[test]
    fn a_stale_handshake_drops_the_link_and_asks_for_a_refresh() {
        let mut m = up_machine(0);
        m.on_event(Event::Handshake(Some(10)), 10);
        assert!(m.on_event(Event::Handshake(Some(10)), 10 + STALE_AFTER + 1));
        assert_eq!(m.phase, Phase::Stale);
        assert!(m.needs_refresh());
        assert_eq!(m.status(0, "h"), "No handshake");
        assert!(!m.on_event(Event::Handshake(Some(500)), 510));
        assert_eq!(m.phase, Phase::Connected { since: 510 });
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
        assert_eq!(m.status(1, ""), "Can't find vpn.example.org");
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
}
