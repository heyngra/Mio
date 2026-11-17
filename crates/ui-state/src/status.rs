use mio_system::Battery;
use mio_util::fmt::human_rate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Wired,
    Wifi,
    Offline,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub volume: u8,
    pub muted: bool,
    pub link: Link,
    pub battery: Option<Battery>,
    pub not_saving: bool,
    pub torrent_speed: Option<u64>,
    pub time: (u8, u8),
}

pub const BATTERY_WARN: u8 = 15;

pub fn volume_icon(muted: bool, volume: u8) -> &'static str {
    match (muted, volume) {
        (true, _) | (_, 0) => "volume-x",
        (_, 1..=33) => "volume-1",
        _ => "volume-2",
    }
}

impl Status {
    pub fn volume_icon(&self) -> &'static str {
        volume_icon(self.muted, self.volume)
    }

    pub fn link_icon(&self) -> &'static str {
        match self.link {
            Link::Wired => "cable",
            Link::Wifi => "wifi",
            Link::Offline => "wifi-off",
        }
    }

    pub fn battery_icon(&self) -> &'static str {
        match self.battery {
            None => "battery",
            Some(b) if b.charging => "battery-charging",
            Some(b) if b.percent <= BATTERY_WARN => "battery-low",
            Some(b) if b.percent <= 60 => "battery-medium",
            Some(_) => "battery-full",
        }
    }

    pub fn battery_text(&self) -> String {
        self.battery
            .map_or_else(String::new, |b| format!("{}%", b.percent))
    }

    pub fn battery_low(&self) -> bool {
        self.battery
            .is_some_and(|b| !b.charging && b.percent <= BATTERY_WARN)
    }

    pub fn time_text(&self) -> String {
        crate::fmt::clock(u32::from(self.time.0), u32::from(self.time.1))
    }

    pub fn speed_text(&self) -> String {
        torrent_speed_text(self.torrent_speed)
    }
}

pub fn torrent_speed_text(speed: Option<u64>) -> String {
    match speed {
        Some(bps) if bps > 0 => human_rate(bps),
        _ => String::new(),
    }
}

const SMOOTHING: f64 = 0.3;
const LONGEST_MINUTES: f64 = 48.0 * 60.0;

#[derive(Debug, Default, Clone, Copy)]
pub struct BatteryEta {
    rate: Option<f64>,
    charging: bool,
}

impl BatteryEta {
    pub fn update(&mut self, battery: Option<Battery>) {
        let Some((charging, flow)) = battery.and_then(|b| Some((b.charging, b.flow?))) else {
            *self = Self::default();
            return;
        };
        if flow.rate == 0 || charging != self.charging {
            *self = Self {
                rate: None,
                charging,
            };
        }
        if flow.rate == 0 {
            return;
        }
        let sample = flow.rate as f64;
        self.rate = Some(match self.rate {
            Some(rate) => rate + SMOOTHING * (sample - rate),
            None => sample,
        });
    }

    pub fn text(&self, battery: Option<Battery>) -> String {
        let Some(minutes) = self.minutes(battery) else {
            return String::new();
        };
        let span = match (minutes / 60, minutes % 60) {
            (0, m) => format!("{m} min"),
            (h, 0) => format!("{h} h"),
            (h, m) => format!("{h} h {m} min"),
        };
        if self.charging {
            format!("{span} until full")
        } else {
            format!("{span} left")
        }
    }

    fn minutes(&self, battery: Option<Battery>) -> Option<u32> {
        let rate = self.rate?;
        let flow = battery?.flow?;
        let amount = if self.charging {
            flow.full.checked_sub(flow.now).filter(|&n| n > 0)?
        } else {
            flow.now
        };
        let minutes = (amount as f64 / rate * 60.0).round();
        (1.0..=LONGEST_MINUTES)
            .contains(&minutes)
            .then_some(minutes as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> Status {
        Status {
            volume: 80,
            muted: false,
            link: Link::Wifi,
            battery: Some(Battery {
                percent: 78,
                charging: false,
                flow: None,
            }),
            not_saving: false,
            torrent_speed: None,
            time: (9, 5),
        }
    }

    #[test]
    fn the_clock_has_two_digits() {
        assert_eq!(status().time_text(), "09:05");
    }

    #[test]
    fn volume_icons_follow_the_level() {
        let mut s = status();
        assert_eq!(s.volume_icon(), "volume-2");
        s.volume = 20;
        assert_eq!(s.volume_icon(), "volume-1");
        s.volume = 0;
        assert_eq!(s.volume_icon(), "volume-x");
        s.volume = 90;
        s.muted = true;
        assert_eq!(s.volume_icon(), "volume-x");
    }

    #[test]
    fn battery_icons_and_warning() {
        let mut s = status();
        assert_eq!(s.battery_icon(), "battery-full");
        s.battery = Some(Battery {
            percent: 40,
            charging: false,
            flow: None,
        });
        assert_eq!(s.battery_icon(), "battery-medium");
        s.battery = Some(Battery {
            percent: 12,
            charging: false,
            flow: None,
        });
        assert_eq!(s.battery_icon(), "battery-low");
        assert!(s.battery_low());
        s.battery = Some(Battery {
            percent: 12,
            charging: true,
            flow: None,
        });
        assert_eq!(s.battery_icon(), "battery-charging");
        assert!(!s.battery_low());
        s.battery = None;
        assert_eq!(s.battery_text(), "");
    }

    fn draining(now: u64, rate: u64, charging: bool) -> Option<Battery> {
        Some(Battery {
            percent: 50,
            charging,
            flow: Some(mio_system::Flow {
                now,
                full: 50_000_000,
                rate,
            }),
        })
    }

    #[test]
    fn battery_time_reads_as_hours_and_minutes() {
        let mut eta = BatteryEta::default();
        let b = draining(19_000_000, 6_000_000, false);
        eta.update(b);
        assert_eq!(eta.text(b), "3 h 10 min left");
        let b = draining(6_000_000, 6_000_000, false);
        assert_eq!(eta.text(b), "1 h left");
        let b = draining(45_500_000, 6_000_000, true);
        eta.update(b);
        assert_eq!(eta.text(b), "45 min until full");
    }

    #[test]
    fn battery_time_is_hidden_when_unknown() {
        let mut eta = BatteryEta::default();
        assert_eq!(eta.text(None), "");
        let b = draining(19_000_000, 0, false);
        eta.update(b);
        assert_eq!(eta.text(b), "");
        let full = draining(50_000_000, 1_000_000, true);
        eta.update(full);
        assert_eq!(eta.text(full), "");
        let mut no_flow = draining(1, 1, false);
        no_flow.as_mut().unwrap().flow = None;
        eta.update(no_flow);
        assert_eq!(eta.text(draining(19_000_000, 6_000_000, false)), "");
        let idle = draining(49_000_000, 10_000, false);
        eta.update(idle);
        assert_eq!(eta.text(idle), "");
    }

    #[test]
    fn battery_time_smooths_spikes_and_resets_on_plug() {
        let mut eta = BatteryEta::default();
        eta.update(draining(20_000_000, 10_000_000, false));
        let spike = draining(20_000_000, 40_000_000, false);
        eta.update(spike);
        assert_eq!(eta.text(spike), "1 h 3 min left");
        let plugged = draining(20_000_000, 30_000_000, true);
        eta.update(plugged);
        assert_eq!(eta.text(plugged), "1 h until full");
    }

    #[test]
    fn speeds() {
        assert_eq!(status().speed_text(), "");
    }
}
