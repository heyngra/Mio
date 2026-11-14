use crate::input::Key;

pub const MIN: f64 = 0.25;
pub const MAX: f64 = 3.0;
pub const PRESETS: [f64; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];
const STEPS_PER_UNIT: f64 = 20.0;

pub fn snap(speed: f64) -> f64 {
    ((speed * STEPS_PER_UNIT).round() / STEPS_PER_UNIT).clamp(MIN, MAX)
}

pub fn step(speed: f64, direction: i32) -> f64 {
    snap(speed + f64::from(direction) / STEPS_PER_UNIT)
}

pub fn fraction(speed: f64) -> f32 {
    ((speed - MIN) / (MAX - MIN)) as f32
}

pub fn from_fraction(fraction: f32) -> f64 {
    snap(MIN + f64::from(fraction.clamp(0.0, 1.0)) * (MAX - MIN))
}

pub fn preset_at(speed: f64) -> Option<usize> {
    PRESETS.iter().position(|p| (p - speed).abs() < 1e-6)
}

pub fn is_normal(speed: f64) -> bool {
    (speed - 1.0).abs() < 1e-6
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Slider,
    Presets,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Outcome {
    Speed(f64),
    Moved,
    Close,
    Ignored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeedMenu {
    pub row: Row,
    pub preset: usize,
}

impl SpeedMenu {
    pub fn open(speed: f64) -> Self {
        Self {
            row: Row::Slider,
            preset: preset_at(speed).unwrap_or(0),
        }
    }

    pub fn input(&mut self, key: Key, speed: f64) -> Outcome {
        match (key, self.row) {
            (Key::Escape | Key::Backspace, _) => Outcome::Close,
            (Key::Left | Key::Right, Row::Slider) => {
                Outcome::Speed(step(speed, if key == Key::Right { 1 } else { -1 }))
            }
            (Key::Left, Row::Presets) if self.preset > 0 => {
                self.preset -= 1;
                Outcome::Moved
            }
            (Key::Right, Row::Presets) if self.preset + 1 < PRESETS.len() => {
                self.preset += 1;
                Outcome::Moved
            }
            (Key::Down, Row::Slider) => {
                self.row = Row::Presets;
                Outcome::Moved
            }
            (Key::Up, Row::Presets) => {
                self.row = Row::Slider;
                Outcome::Moved
            }
            (Key::Enter | Key::Space, Row::Presets) => Outcome::Speed(PRESETS[self.preset]),
            (Key::Enter | Key::Space, Row::Slider) => Outcome::Close,
            _ => Outcome::Ignored,
        }
    }

    pub fn picked(&mut self, speed: f64) {
        if let Some(at) = preset_at(speed) {
            self.preset = at;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_a_twentieth_and_stay_in_range() {
        assert_eq!(step(1.0, 1), 1.05);
        assert_eq!(step(1.25, -1), 1.2);
        assert_eq!(step(MAX, 1), MAX);
        assert_eq!(step(MIN, -1), MIN);
        let mut speed = 1.0;
        for _ in 0..5 {
            speed = step(speed, 1);
        }
        assert_eq!(speed, 1.25);
        assert_eq!(preset_at(speed), Some(1));
    }

    #[test]
    fn the_slider_maps_both_ways_and_snaps() {
        assert_eq!(from_fraction(0.0), MIN);
        assert_eq!(from_fraction(1.0), MAX);
        assert_eq!(from_fraction(2.0), MAX);
        assert_eq!(from_fraction(fraction(1.5)), 1.5);
        assert_eq!(from_fraction(fraction(1.0) + 0.004), 1.0);
        assert!((fraction(1.0) - 0.272_727).abs() < 1e-4);
    }

    #[test]
    fn arrows_change_speed_on_the_slider_and_walk_the_presets_below_it() {
        let mut menu = SpeedMenu::open(1.5);
        assert_eq!(menu.preset, 2);
        assert_eq!(menu.input(Key::Right, 1.5), Outcome::Speed(1.55));
        assert_eq!(menu.input(Key::Left, 1.5), Outcome::Speed(1.45));
        assert_eq!(menu.input(Key::Up, 1.5), Outcome::Ignored);
        assert_eq!(menu.input(Key::Down, 1.5), Outcome::Moved);
        assert_eq!(menu.input(Key::Right, 1.5), Outcome::Moved);
        assert_eq!(menu.input(Key::Enter, 1.5), Outcome::Speed(1.75));
        menu.preset = PRESETS.len() - 1;
        assert_eq!(menu.input(Key::Right, 2.0), Outcome::Ignored);
        assert_eq!(menu.input(Key::Up, 2.0), Outcome::Moved);
        assert_eq!(menu.row, Row::Slider);
        assert_eq!(menu.input(Key::Escape, 2.0), Outcome::Close);
    }

    #[test]
    fn an_odd_speed_starts_the_presets_at_normal() {
        assert_eq!(SpeedMenu::open(1.35).preset, 0);
        let mut menu = SpeedMenu::open(1.35);
        menu.picked(1.75);
        assert_eq!(menu.preset, 3);
    }
}
