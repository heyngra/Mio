use std::time::{Duration, Instant};

use super::{Family, PadButton, REPEAT_DELAY, REPEAT_EVERY};

const ALL: [PadButton; 14] = [
    PadButton::South,
    PadButton::East,
    PadButton::West,
    PadButton::North,
    PadButton::Lb,
    PadButton::Rb,
    PadButton::Lt,
    PadButton::Rt,
    PadButton::Start,
    PadButton::Select,
    PadButton::Up,
    PadButton::Down,
    PadButton::Left,
    PadButton::Right,
];

fn bit(button: PadButton) -> u16 {
    1 << button as u16
}

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const SYN_REPORT: u16 = 0;

#[cfg(target_os = "linux")]
pub(crate) const BTN_SOUTH: u16 = 0x130;
pub(crate) const ABS_X: u16 = 0x00;
pub(crate) const ABS_Y: u16 = 0x01;
pub(crate) const ABS_Z: u16 = 0x02;
#[cfg(target_os = "linux")]
pub(crate) const ABS_RX: u16 = 0x03;
pub(crate) const ABS_RZ: u16 = 0x05;
pub(crate) const ABS_GAS: u16 = 0x09;
pub(crate) const ABS_BRAKE: u16 = 0x0a;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;

const STICK_PRESS: f32 = 0.5;
const STICK_RELEASE: f32 = 0.35;
const TRIGGER_PRESS: f32 = 0.5;
const TRIGGER_RELEASE: f32 = 0.3;

fn button_of(code: u16, family: Family) -> Option<PadButton> {
    let xbox = family == Family::Xbox;
    Some(match code {
        0x130 => PadButton::South,
        0x131 => PadButton::East,
        0x133 if xbox => PadButton::West,
        0x134 if xbox => PadButton::North,
        0x133 => PadButton::North,
        0x134 => PadButton::West,
        0x136 => PadButton::Lb,
        0x137 => PadButton::Rb,
        0x138 => PadButton::Lt,
        0x139 => PadButton::Rt,
        0x13a => PadButton::Select,
        0x13b => PadButton::Start,
        0x220 | 0x2c2 => PadButton::Up,
        0x221 | 0x2c3 => PadButton::Down,
        0x222 | 0x2c0 => PadButton::Left,
        0x223 | 0x2c1 => PadButton::Right,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Range {
    min: i32,
    max: i32,
}

impl Range {
    pub(crate) fn new(min: i32, max: i32) -> Option<Range> {
        (max > min).then_some(Range { min, max })
    }

    fn centered(self, value: i32) -> f32 {
        let half = (self.max - self.min) as f32 / 2.0;
        ((value - self.min) as f32 - half) / half
    }

    fn share(self, value: i32) -> f32 {
        (value - self.min) as f32 / (self.max - self.min) as f32
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Ranges {
    pub(crate) x: Option<Range>,
    pub(crate) y: Option<Range>,
    pub(crate) lt: Option<Range>,
    pub(crate) rt: Option<Range>,
    pub(crate) brake_gas: bool,
}

fn stick_dir(x: f32, y: f32, held: Option<PadButton>) -> Option<PadButton> {
    let (ax, ay) = (x.abs(), y.abs());
    let along = |b: PadButton| match b {
        PadButton::Left => -x,
        PadButton::Right => x,
        PadButton::Up => -y,
        _ => y,
    };
    let lead = if ax >= ay {
        if x < 0.0 {
            PadButton::Left
        } else {
            PadButton::Right
        }
    } else if y < 0.0 {
        PadButton::Up
    } else {
        PadButton::Down
    };
    if along(lead) >= STICK_PRESS {
        return Some(lead);
    }
    held.filter(|&b| along(b) >= STICK_RELEASE)
}

#[derive(Debug, Default)]
pub(crate) struct Reader {
    family: Family,
    ranges: Ranges,
    keys: u16,
    hat: u16,
    stick: Option<PadButton>,
    triggers: u16,
    x: f32,
    y: f32,
    sent: u16,
}

impl Reader {
    pub(crate) fn new(family: Family, ranges: Ranges) -> Reader {
        Reader {
            family,
            ranges,
            ..Reader::default()
        }
    }

    fn held(&self) -> u16 {
        self.keys | self.hat | self.triggers | self.stick.map_or(0, bit)
    }

    pub(crate) fn feed(
        &mut self,
        kind: u16,
        code: u16,
        value: i32,
        mut out: impl FnMut(PadButton, bool),
    ) {
        match kind {
            EV_KEY => {
                if let Some(button) = button_of(code, self.family) {
                    set(&mut self.keys, button, value != 0);
                }
            }
            EV_ABS => self.axis(code, value),
            EV_SYN if code == SYN_REPORT => {
                let held = self.held();
                let changed = held ^ self.sent;
                self.sent = held;
                for button in ALL {
                    if changed & bit(button) != 0 {
                        out(button, held & bit(button) != 0);
                    }
                }
            }
            _ => {}
        }
    }

    fn trigger(&self, code: u16) -> Option<(Option<Range>, PadButton)> {
        let (lt, rt) = if self.ranges.brake_gas {
            (ABS_BRAKE, ABS_GAS)
        } else {
            (ABS_Z, ABS_RZ)
        };
        if code == lt {
            Some((self.ranges.lt, PadButton::Lt))
        } else if code == rt {
            Some((self.ranges.rt, PadButton::Rt))
        } else {
            None
        }
    }

    fn axis(&mut self, code: u16, value: i32) {
        if let Some((range, button)) = self.trigger(code) {
            let Some(range) = range else { return };
            let share = range.share(value);
            let on = self.triggers & bit(button) != 0;
            let limit = if on { TRIGGER_RELEASE } else { TRIGGER_PRESS };
            set(&mut self.triggers, button, share >= limit);
            return;
        }
        match code {
            ABS_HAT0X => {
                set(&mut self.hat, PadButton::Left, value < 0);
                set(&mut self.hat, PadButton::Right, value > 0);
            }
            ABS_HAT0Y => {
                set(&mut self.hat, PadButton::Up, value < 0);
                set(&mut self.hat, PadButton::Down, value > 0);
            }
            ABS_X | ABS_Y => {
                let range = if code == ABS_X {
                    self.ranges.x
                } else {
                    self.ranges.y
                };
                let Some(range) = range else { return };
                if code == ABS_X {
                    self.x = range.centered(value);
                } else {
                    self.y = range.centered(value);
                }
                self.stick = stick_dir(self.x, self.y, self.stick);
            }
            _ => {}
        }
    }
}

fn set(bits: &mut u16, button: PadButton, on: bool) {
    if on {
        *bits |= bit(button);
    } else {
        *bits &= !bit(button);
    }
}

#[derive(Debug, Default)]
pub(crate) struct Repeat {
    held: Option<(u32, Family, PadButton)>,
    next: Option<Instant>,
}

impl Repeat {
    pub(crate) fn press(
        &mut self,
        pad: u32,
        family: Family,
        button: PadButton,
        pressed: bool,
        now: Instant,
    ) {
        if !button.repeats() {
            return;
        }
        if pressed {
            self.held = Some((pad, family, button));
            self.next = Some(now + REPEAT_DELAY);
        } else if self.held.is_some_and(|(p, _, b)| p == pad && b == button) {
            self.stop();
        }
    }

    pub(crate) fn forget(&mut self, pad: u32) {
        if self.held.is_some_and(|(p, _, _)| p == pad) {
            self.stop();
        }
    }

    fn stop(&mut self) {
        self.held = None;
        self.next = None;
    }

    pub(crate) fn wait(&self, now: Instant) -> Option<Duration> {
        self.next.map(|next| next.saturating_duration_since(now))
    }

    pub(crate) fn due(&mut self, now: Instant) -> Option<(u32, Family, PadButton)> {
        let next = self.next?;
        if now < next {
            return None;
        }
        self.next = Some(now + REPEAT_EVERY);
        self.held
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges() -> Ranges {
        Ranges {
            x: Range::new(-32768, 32767),
            y: Range::new(-32768, 32767),
            lt: Range::new(0, 1023),
            rt: Range::new(0, 1023),
            brake_gas: false,
        }
    }

    fn run(reader: &mut Reader, events: &[(u16, u16, i32)]) -> Vec<(PadButton, bool)> {
        let mut out = Vec::new();
        for &(kind, code, value) in events {
            reader.feed(kind, code, value, |b, p| out.push((b, p)));
        }
        out
    }

    fn syn() -> (u16, u16, i32) {
        (EV_SYN, SYN_REPORT, 0)
    }

    #[test]
    fn face_buttons_report_down_and_up_on_sync() {
        let mut r = Reader::new(Family::Xbox, ranges());
        let out = run(
            &mut r,
            &[(EV_KEY, 0x130, 1), syn(), (EV_KEY, 0x130, 0), syn()],
        );
        assert_eq!(out, [(PadButton::South, true), (PadButton::South, false)]);
        assert!(run(&mut r, &[(EV_KEY, 0x130, 0), syn()]).is_empty());
    }

    #[test]
    fn xbox_drivers_report_x_as_0x133_and_others_follow_the_compass_names() {
        let first = |family| {
            let mut r = Reader::new(family, ranges());
            run(&mut r, &[(EV_KEY, 0x133, 1), syn()])
        };
        assert_eq!(first(Family::Xbox), [(PadButton::West, true)]);
        assert_eq!(first(Family::PlayStation), [(PadButton::North, true)]);
        assert_eq!(first(Family::Nintendo), [(PadButton::North, true)]);
    }

    #[test]
    fn hat_and_dpad_buttons_share_one_direction() {
        let mut r = Reader::new(Family::Xbox, ranges());
        let out = run(
            &mut r,
            &[
                (EV_ABS, ABS_HAT0Y, -1),
                syn(),
                (EV_KEY, 0x220, 1),
                syn(),
                (EV_ABS, ABS_HAT0Y, 0),
                syn(),
                (EV_KEY, 0x220, 0),
                syn(),
            ],
        );
        assert_eq!(out, [(PadButton::Up, true), (PadButton::Up, false)]);
    }

    #[test]
    fn stick_has_a_dead_zone_and_hysteresis() {
        let mut r = Reader::new(Family::Xbox, ranges());
        assert!(run(&mut r, &[(EV_ABS, ABS_X, 12000), syn()]).is_empty());
        let out = run(&mut r, &[(EV_ABS, ABS_X, 20000), syn()]);
        assert_eq!(out, [(PadButton::Right, true)]);
        assert!(run(&mut r, &[(EV_ABS, ABS_X, 13000), syn()]).is_empty());
        let out = run(&mut r, &[(EV_ABS, ABS_X, 9000), syn()]);
        assert_eq!(out, [(PadButton::Right, false)]);
    }

    #[test]
    fn diagonal_stick_picks_the_stronger_axis() {
        let mut r = Reader::new(Family::Xbox, ranges());
        let out = run(
            &mut r,
            &[(EV_ABS, ABS_X, -30000), (EV_ABS, ABS_Y, 20000), syn()],
        );
        assert_eq!(out, [(PadButton::Left, true)]);
    }

    #[test]
    fn generic_stick_on_zero_to_255() {
        let mut r = Reader::new(
            Family::Xbox,
            Ranges {
                x: Range::new(0, 255),
                y: Range::new(0, 255),
                ..Ranges::default()
            },
        );
        let out = run(&mut r, &[(EV_ABS, ABS_Y, 0), syn()]);
        assert_eq!(out, [(PadButton::Up, true)]);
        assert!(run(&mut r, &[(EV_ABS, ABS_Z, 255), syn()]).is_empty());
    }

    #[test]
    fn analog_triggers_press_past_half_and_release_below_a_third() {
        let mut r = Reader::new(Family::Xbox, ranges());
        assert!(run(&mut r, &[(EV_ABS, ABS_RZ, 400), syn()]).is_empty());
        let out = run(&mut r, &[(EV_ABS, ABS_RZ, 700), syn()]);
        assert_eq!(out, [(PadButton::Rt, true)]);
        assert!(run(&mut r, &[(EV_ABS, ABS_RZ, 400), syn()]).is_empty());
        let out = run(&mut r, &[(EV_ABS, ABS_RZ, 100), syn()]);
        assert_eq!(out, [(PadButton::Rt, false)]);
    }

    #[test]
    fn bluetooth_xbox_triggers_come_from_brake_and_gas() {
        let mut r = Reader::new(
            Family::Xbox,
            Ranges {
                brake_gas: true,
                ..ranges()
            },
        );
        assert!(run(&mut r, &[(EV_ABS, ABS_Z, 1023), syn()]).is_empty());
        let out = run(&mut r, &[(EV_ABS, ABS_BRAKE, 900), syn()]);
        assert_eq!(out, [(PadButton::Lt, true)]);
        let out = run(
            &mut r,
            &[(EV_ABS, ABS_GAS, 900), (EV_ABS, ABS_BRAKE, 0), syn()],
        );
        assert_eq!(out, [(PadButton::Lt, false), (PadButton::Rt, true)]);
    }

    #[test]
    fn families_come_from_vendor_or_name() {
        assert_eq!(
            Family::of(0x054c, "Sony Interactive Entertainment Wireless Controller"),
            Family::PlayStation
        );
        assert_eq!(Family::of(0x057e, "Pro Controller"), Family::Nintendo);
        assert_eq!(Family::of(0x045e, "Microsoft X-Box 360 pad"), Family::Xbox);
        assert_eq!(Family::of(0x2dc8, "8BitDo Pro 2"), Family::Xbox);
        assert_eq!(
            Family::of(0, "DualSense Wireless Controller"),
            Family::PlayStation
        );
    }

    #[test]
    fn held_direction_repeats_after_the_delay_until_released() {
        let t = Instant::now();
        let mut rep = Repeat::default();
        assert_eq!(rep.wait(t), None);
        rep.press(1, Family::Xbox, PadButton::South, true, t);
        assert_eq!(rep.wait(t), None);
        rep.press(1, Family::Xbox, PadButton::Down, true, t);
        assert_eq!(rep.wait(t), Some(REPEAT_DELAY));
        assert_eq!(rep.due(t + Duration::from_millis(100)), None);
        let first = t + REPEAT_DELAY;
        assert_eq!(rep.due(first), Some((1, Family::Xbox, PadButton::Down)));
        assert_eq!(rep.wait(first), Some(REPEAT_EVERY));
        rep.press(2, Family::Xbox, PadButton::Down, false, first);
        assert!(rep.wait(first).is_some());
        rep.press(1, Family::Xbox, PadButton::Down, false, first);
        assert_eq!(rep.wait(first), None);
    }

    #[test]
    fn unplugging_stops_the_repeat() {
        let t = Instant::now();
        let mut rep = Repeat::default();
        rep.press(3, Family::Nintendo, PadButton::Left, true, t);
        rep.forget(3);
        assert_eq!(rep.wait(t), None);
        assert_eq!(rep.due(t + REPEAT_DELAY), None);
    }
}
