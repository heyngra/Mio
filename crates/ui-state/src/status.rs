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
        format!("{:02}:{:02}", self.time.0, self.time.1)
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
        });
        assert_eq!(s.battery_icon(), "battery-medium");
        s.battery = Some(Battery {
            percent: 12,
            charging: false,
        });
        assert_eq!(s.battery_icon(), "battery-low");
        assert!(s.battery_low());
        s.battery = Some(Battery {
            percent: 12,
            charging: true,
        });
        assert_eq!(s.battery_icon(), "battery-charging");
        assert!(!s.battery_low());
        s.battery = None;
        assert_eq!(s.battery_text(), "");
    }

    #[test]
    fn speeds() {
        assert_eq!(status().speed_text(), "");
    }
}
