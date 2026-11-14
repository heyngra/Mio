use mio_store::Store;

pub type Whitepoint = [f64; 3];

pub const NEUTRAL: Whitepoint = [1.0, 1.0, 1.0];
pub const WARMTH_MIN: u8 = 10;
pub const WARMTH_STEP: i32 = 10;
pub const FADE_STEPS: u32 = 8;
pub const FADE_STEP_MS: u64 = 150;

const NEUTRAL_KELVIN: f64 = 6500.0;
const WARMEST_KELVIN: f64 = 2000.0;
const DAY: u16 = 24 * 60;
const HOURS_STEP: u16 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schedule {
    Always,
    Hours,
}

impl Schedule {
    pub const ALL: [Schedule; 2] = [Schedule::Always, Schedule::Hours];

    fn id(self) -> &'static str {
        match self {
            Schedule::Always => "always",
            Schedule::Hours => "hours",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Schedule::Always => "Off",
            Schedule::Hours => "Custom hours",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NightLight {
    pub on: bool,
    pub warmth: u8,
    pub schedule: Schedule,
    pub start: u16,
    pub end: u16,
}

impl Default for NightLight {
    fn default() -> Self {
        Self {
            on: false,
            warmth: 50,
            schedule: Schedule::Always,
            start: 21 * 60,
            end: 7 * 60,
        }
    }
}

pub fn hours() -> impl Iterator<Item = u16> {
    (0..DAY).step_by(usize::from(HOURS_STEP))
}

pub fn hours_text(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

impl NightLight {
    pub fn load(store: &dyn Store) -> Self {
        let get = |name: &str| store.setting(name).ok().flatten();
        let minute = |name: &str, fallback: u16| {
            get(name)
                .and_then(|v| v.parse::<u16>().ok())
                .filter(|m| *m < DAY)
                .unwrap_or(fallback)
        };
        let defaults = Self::default();
        Self {
            on: store.flag("night_light", defaults.on),
            warmth: get("night_warmth")
                .and_then(|v| v.parse::<u8>().ok())
                .map_or(defaults.warmth, |v| v.clamp(WARMTH_MIN, 100)),
            schedule: get("night_schedule")
                .and_then(|v| Schedule::ALL.into_iter().find(|s| s.id() == v))
                .unwrap_or(defaults.schedule),
            start: minute("night_start", defaults.start),
            end: minute("night_end", defaults.end),
        }
    }

    pub fn save(&self, store: &dyn Store) -> bool {
        let mut ok = store.set_flag("night_light", self.on).is_ok();
        for (name, value) in [
            ("night_warmth", self.warmth.to_string()),
            ("night_schedule", self.schedule.id().to_owned()),
            ("night_start", self.start.to_string()),
            ("night_end", self.end.to_string()),
        ] {
            ok &= store.set_setting(name, &value).is_ok();
        }
        ok
    }

    pub fn warmth_fraction(&self) -> f32 {
        f32::from(self.warmth) / 100.0
    }

    pub fn set_warmth_fraction(&mut self, fraction: f32) {
        self.warmth = (fraction.clamp(0.0, 1.0) * 100.0).round() as u8;
        self.warmth = self.warmth.max(WARMTH_MIN);
    }

    pub fn step_warmth(&mut self, delta: i32) {
        self.warmth = (i32::from(self.warmth) + delta).clamp(i32::from(WARMTH_MIN), 100) as u8;
    }

    pub fn kelvin(&self) -> f64 {
        NEUTRAL_KELVIN - f64::from(self.warmth) / 100.0 * (NEUTRAL_KELVIN - WARMEST_KELVIN)
    }

    fn in_window(&self, minute: u16) -> bool {
        match self.start.cmp(&self.end) {
            std::cmp::Ordering::Equal => true,
            std::cmp::Ordering::Less => (self.start..self.end).contains(&minute),
            std::cmp::Ordering::Greater => minute >= self.start || minute < self.end,
        }
    }

    pub fn active_at(&self, minute: u16) -> bool {
        self.on && (self.schedule == Schedule::Always || self.in_window(minute))
    }

    pub fn minutes_to_change(&self, minute: u16) -> Option<u16> {
        if !self.on || self.schedule == Schedule::Always || self.start == self.end {
            return None;
        }
        let boundary = if self.in_window(minute) {
            self.end
        } else {
            self.start
        };
        Some((boundary + DAY - minute - 1) % DAY + 1)
    }

    pub fn target_at(&self, minute: u16) -> Whitepoint {
        if self.active_at(minute) {
            whitepoint(self.kelvin())
        } else {
            NEUTRAL
        }
    }

    pub fn tile_sub(&self, minute: u16) -> String {
        match (self.on, self.schedule, self.active_at(minute)) {
            (false, _, _) => "Off".into(),
            (true, Schedule::Always, _) => "On".into(),
            (true, Schedule::Hours, true) => format!("Until {}", hours_text(self.end)),
            (true, Schedule::Hours, false) => format!("From {}", hours_text(self.start)),
        }
    }
}

fn blackbody(kelvin: f64) -> Whitepoint {
    let t = kelvin / 100.0;
    let red = if t <= 66.0 {
        255.0
    } else {
        329.698_727_446 * (t - 60.0).powf(-0.133_204_759_2)
    };
    let green = if t <= 66.0 {
        99.470_802_586_1 * t.ln() - 161.119_568_166_1
    } else {
        288.122_169_528_3 * (t - 60.0).powf(-0.075_514_849_2)
    };
    let blue = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.517_731_223_1 * (t - 10.0).ln() - 305.044_792_730_7
    };
    [red, green, blue].map(|c| c.clamp(0.0, 255.0))
}

pub fn whitepoint(kelvin: f64) -> Whitepoint {
    let warm = blackbody(kelvin.clamp(WARMEST_KELVIN, NEUTRAL_KELVIN));
    let white = blackbody(NEUTRAL_KELVIN);
    [0, 1, 2].map(|i| (warm[i] / white[i]).min(1.0))
}

pub fn ramp(point: Whitepoint, size: usize) -> Vec<u16> {
    let last = size.saturating_sub(1).max(1) as f64;
    point
        .iter()
        .flat_map(|channel| {
            (0..size).map(move |i| (i as f64 / last * channel * 65535.0).round() as u16)
        })
        .collect()
}

pub fn fade_step(from: Whitepoint, to: Whitepoint, step: u32) -> Whitepoint {
    let t = f64::from(step.min(FADE_STEPS)) / f64::from(FADE_STEPS);
    [0, 1, 2].map(|i| from[i] + (to[i] - from[i]) * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_store::MemoryStore;

    fn hours_light(start: u16, end: u16) -> NightLight {
        NightLight {
            on: true,
            schedule: Schedule::Hours,
            start,
            end,
            ..NightLight::default()
        }
    }

    #[test]
    fn the_neutral_temperature_leaves_the_ramp_untouched() {
        assert_eq!(whitepoint(6500.0), NEUTRAL);
        let identity = ramp(NEUTRAL, 256);
        assert_eq!(identity.len(), 768);
        assert_eq!((identity[0], identity[255]), (0, 65535));
        assert_eq!(&identity[..256], &identity[256..512]);
        assert_eq!(&identity[..256], &identity[512..]);
    }

    #[test]
    fn warmer_light_cuts_blue_most_then_green_and_keeps_red() {
        let mut last = NEUTRAL;
        for kelvin in [5500.0, 4500.0, 3500.0, 2500.0, 2000.0] {
            let [r, g, b] = whitepoint(kelvin);
            assert_eq!(r, 1.0, "{kelvin}");
            assert!(b < g && g < 1.0, "{kelvin}: {g} {b}");
            assert!(g < last[1] && b < last[2], "{kelvin}");
            last = [r, g, b];
        }
        let [_, g, b] = whitepoint(2000.0);
        assert!((0.5..0.6).contains(&g) && b < 0.1, "{g} {b}");
    }

    #[test]
    fn each_channel_ramp_rises_to_its_whitepoint() {
        let point = whitepoint(3000.0);
        let table = ramp(point, 1024);
        for (channel, values) in table.chunks(1024).enumerate() {
            assert_eq!(values[0], 0);
            assert!(values.windows(2).all(|w| w[0] <= w[1]));
            let top = (point[channel] * 65535.0).round() as u16;
            assert_eq!(values[1023], top);
        }
    }

    #[test]
    fn warmth_maps_to_a_temperature_and_stays_in_range() {
        let mut light = NightLight::default();
        assert_eq!(light.kelvin(), 4250.0);
        light.step_warmth(100);
        assert_eq!((light.warmth, light.kelvin()), (100, 2000.0));
        light.step_warmth(-200);
        assert_eq!(light.warmth, WARMTH_MIN);
        light.set_warmth_fraction(0.0);
        assert_eq!(light.warmth, WARMTH_MIN);
        light.set_warmth_fraction(0.734);
        assert_eq!(light.warmth, 73);
    }

    #[test]
    fn a_switched_off_light_is_never_active() {
        let light = NightLight::default();
        assert!(!light.active_at(23 * 60));
        assert_eq!(light.minutes_to_change(0), None);
        assert_eq!(light.target_at(0), NEUTRAL);
        assert_eq!(light.tile_sub(0), "Off");
    }

    #[test]
    fn without_hours_the_light_is_on_all_day_and_needs_no_timer() {
        let light = NightLight {
            on: true,
            ..NightLight::default()
        };
        assert!((0..DAY).all(|m| light.active_at(m)));
        assert_eq!(light.minutes_to_change(720), None);
        assert_eq!(light.target_at(720), whitepoint(4250.0));
        assert_eq!(light.tile_sub(720), "On");
    }

    #[test]
    fn a_window_inside_one_day() {
        let light = hours_light(13 * 60, 15 * 60);
        assert!(!light.active_at(13 * 60 - 1));
        assert!(light.active_at(13 * 60));
        assert!(light.active_at(15 * 60 - 1));
        assert!(!light.active_at(15 * 60));
        assert_eq!(light.minutes_to_change(12 * 60), Some(60));
        assert_eq!(light.minutes_to_change(14 * 60), Some(60));
        assert_eq!(light.minutes_to_change(15 * 60), Some(22 * 60));
    }

    #[test]
    fn a_window_across_midnight() {
        let light = hours_light(21 * 60, 7 * 60);
        assert!(light.active_at(21 * 60));
        assert!(light.active_at(23 * 60 + 59));
        assert!(light.active_at(0));
        assert!(light.active_at(7 * 60 - 1));
        assert!(!light.active_at(7 * 60));
        assert!(!light.active_at(20 * 60 + 59));
        assert_eq!(light.minutes_to_change(23 * 60), Some(8 * 60));
        assert_eq!(light.minutes_to_change(3 * 60), Some(4 * 60));
        assert_eq!(light.minutes_to_change(7 * 60), Some(14 * 60));
        assert_eq!(light.minutes_to_change(20 * 60 + 59), Some(1));
        assert_eq!(light.tile_sub(23 * 60), "Until 07:00");
        assert_eq!(light.tile_sub(12 * 60), "From 21:00");
    }

    #[test]
    fn every_boundary_is_reached_by_the_timer_it_arms() {
        for light in [hours_light(21 * 60, 7 * 60), hours_light(90, 1410)] {
            for minute in 0..DAY {
                let wait = light.minutes_to_change(minute).unwrap();
                let at = (minute + wait) % DAY;
                assert_ne!(light.active_at(minute), light.active_at(at), "{minute}");
                let before = (at + DAY - 1) % DAY;
                assert_eq!(light.active_at(minute), light.active_at(before), "{minute}");
            }
        }
    }

    #[test]
    fn equal_hours_mean_all_day() {
        let light = hours_light(8 * 60, 8 * 60);
        assert!((0..DAY).all(|m| light.active_at(m)));
        assert_eq!(light.minutes_to_change(0), None);
    }

    #[test]
    fn the_fade_starts_at_the_old_point_and_lands_on_the_new_one() {
        let warm = whitepoint(3000.0);
        assert_eq!(fade_step(NEUTRAL, warm, 0), NEUTRAL);
        assert_eq!(fade_step(NEUTRAL, warm, FADE_STEPS), warm);
        assert_eq!(fade_step(NEUTRAL, warm, FADE_STEPS + 3), warm);
        let half = fade_step(NEUTRAL, warm, FADE_STEPS / 2);
        assert!((half[2] - (1.0 + warm[2]) / 2.0).abs() < 1e-9);
    }

    #[test]
    fn hour_picks_run_in_half_hours() {
        let all: Vec<u16> = hours().collect();
        assert_eq!(all.len(), 48);
        assert_eq!(hours_text(all[1]), "00:30");
        assert_eq!(hours_text(all[47]), "23:30");
    }

    #[test]
    fn the_light_survives_the_store_and_rejects_garbage() {
        let store = MemoryStore::new();
        assert_eq!(NightLight::load(&store), NightLight::default());
        let light = NightLight {
            on: true,
            warmth: 80,
            ..hours_light(22 * 60 + 30, 6 * 60)
        };
        assert!(light.save(&store));
        assert_eq!(NightLight::load(&store), light);
        store.set_setting("night_warmth", "3").unwrap();
        store.set_setting("night_schedule", "dusk").unwrap();
        store.set_setting("night_start", "1440").unwrap();
        let loaded = NightLight::load(&store);
        assert_eq!(loaded.warmth, WARMTH_MIN);
        assert_eq!(loaded.schedule, Schedule::Always);
        assert_eq!(loaded.start, 21 * 60);
    }
}
