use std::time::{Duration, Instant};

pub const START_PX: f32 = 10.0;
pub const FINE_SPAN_SECS: f64 = 90.0;
pub const FINE_ENTER_PX: f32 = 60.0;
pub const FINE_LEAVE_PX: f32 = 40.0;
pub const CANCEL_PX: f32 = 80.0;
pub const HOLD_AFTER: Duration = Duration::from_millis(450);
pub const DOUBLE_TAP: Duration = Duration::from_millis(300);
pub const JUMP_SECS: f64 = 10.0;
pub const HIDE_COOLDOWN: Duration = Duration::from_millis(250);
pub const WAKE_MOVE_PX: f32 = 8.0;
pub const EXPLICIT_WAKE_PX: f32 = 24.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Left,
    Middle,
    Right,
}

pub fn zone(x: f32, width: f32) -> Zone {
    if width <= 0.0 {
        Zone::Middle
    } else if x < width / 3.0 {
        Zone::Left
    } else if x > width * 2.0 / 3.0 {
        Zone::Right
    } else {
        Zone::Middle
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Brightness,
    Volume,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Preview {
    pub target: f64,
    pub delta: f64,
    pub fine: bool,
    pub cancel: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Context {
    pub position: f64,
    pub duration: f64,
    pub volume: f32,
    pub brightness: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Update {
    Seek(Preview),
    Level(Level, f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Outcome {
    Nothing,
    Tap(Zone),
    Seek(f64),
    Cancelled,
    LevelDone,
    HoldEnded,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    Idle,
    Pressed,
    Seeking {
        anchor_x: f32,
        anchor_target: f64,
        fine: bool,
        last: Preview,
    },
    Level {
        kind: Level,
        start: f32,
    },
    Held,
}

#[derive(Debug, Clone, Copy)]
pub struct Gesture {
    phase: Phase,
    x0: f32,
    y0: f32,
}

impl Default for Gesture {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            x0: 0.0,
            y0: 0.0,
        }
    }
}

impl Gesture {
    pub fn down(&mut self, x: f32, y: f32) {
        *self = Self {
            phase: Phase::Pressed,
            x0: x,
            y0: y,
        };
    }

    pub fn pressed(&self) -> bool {
        self.phase != Phase::Idle
    }

    pub fn hold(&mut self) -> bool {
        if self.phase == Phase::Pressed {
            self.phase = Phase::Held;
            true
        } else {
            false
        }
    }

    pub fn moved(&mut self, x: f32, y: f32, w: f32, h: f32, ctx: Context) -> Option<Update> {
        let (dx, dy) = (x - self.x0, y - self.y0);
        if self.phase == Phase::Pressed {
            if dx.abs() >= START_PX && dx.abs() >= dy.abs() {
                let target = ctx.position;
                self.phase = Phase::Seeking {
                    anchor_x: self.x0,
                    anchor_target: target,
                    fine: false,
                    last: Preview {
                        target,
                        delta: 0.0,
                        fine: false,
                        cancel: false,
                    },
                };
            } else if dy.abs() >= START_PX && dy.abs() > dx.abs() {
                let kind = if self.x0 < w / 2.0 {
                    Level::Brightness
                } else {
                    Level::Volume
                };
                let start = match kind {
                    Level::Brightness => ctx.brightness,
                    Level::Volume => Some(ctx.volume),
                };
                if let Some(start) = start {
                    self.phase = Phase::Level { kind, start };
                } else {
                    self.phase = Phase::Held;
                    return None;
                }
            }
        }
        match &mut self.phase {
            Phase::Seeking {
                anchor_x,
                anchor_target,
                fine,
                last,
            } => {
                let up = self.y0 - y;
                let want_fine = if *fine {
                    up > FINE_LEAVE_PX
                } else {
                    up > FINE_ENTER_PX
                };
                if want_fine != *fine {
                    *anchor_x = x;
                    *anchor_target = last.target;
                    *fine = want_fine;
                }
                let span = if *fine {
                    FINE_SPAN_SECS
                } else {
                    ctx.duration.max(1.0)
                };
                let target = target(
                    *anchor_target,
                    (x - *anchor_x) as f64 / w.max(1.0) as f64 * span,
                    ctx.duration,
                );
                *last = Preview {
                    target,
                    delta: target - ctx.position,
                    fine: *fine,
                    cancel: dy > CANCEL_PX,
                };
                Some(Update::Seek(*last))
            }
            Phase::Level { kind, start } => {
                let value = (*start + (self.y0 - y) / (h * 0.7).max(1.0)).clamp(0.0, 1.0);
                Some(Update::Level(*kind, value))
            }
            _ => None,
        }
    }

    pub fn up(&mut self, x: f32, w: f32) -> Outcome {
        let phase = std::mem::replace(&mut self.phase, Phase::Idle);
        match phase {
            Phase::Idle => Outcome::Nothing,
            Phase::Pressed => Outcome::Tap(zone(x, w)),
            Phase::Seeking { last, .. } => {
                if last.cancel {
                    Outcome::Cancelled
                } else {
                    Outcome::Seek(last.target)
                }
            }
            Phase::Level { .. } => Outcome::LevelDone,
            Phase::Held => Outcome::HoldEnded,
        }
    }

    pub fn cancel(&mut self) {
        self.phase = Phase::Idle;
    }
}

pub fn target(position: f64, delta: f64, duration: f64) -> f64 {
    let end = if duration > 0.0 { duration } else { f64::MAX };
    (position + delta).clamp(0.0, end)
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Taps {
    last: Option<(Instant, Zone)>,
    count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapEffect {
    Toggle,
    Wait,
    Jump { steps: i32, total: u32 },
}

impl Taps {
    pub fn tap(&mut self, zone: Zone, now: Instant) -> TapEffect {
        let side = match zone {
            Zone::Left => -1,
            Zone::Right => 1,
            Zone::Middle => {
                *self = Self::default();
                return TapEffect::Toggle;
            }
        };
        let continues = self
            .last
            .is_some_and(|(at, z)| z == zone && now.duration_since(at) <= DOUBLE_TAP);
        self.last = Some((now, zone));
        if continues {
            self.count += 1;
            TapEffect::Jump {
                steps: side,
                total: self.count,
            }
        } else {
            self.count = 1;
            TapEffect::Wait
        }
    }
}

pub fn toggle_controls(controls_up: bool, shown_just_now: bool, sheet_open: bool) -> ToggleEffect {
    if sheet_open {
        ToggleEffect::CloseSheet
    } else if controls_up && !shown_just_now {
        ToggleEffect::Hide
    } else {
        ToggleEffect::Show
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleEffect {
    Show,
    Hide,
    CloseSheet,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct HideGuard {
    anchor: Option<(f32, f32)>,
    hidden_at: Option<Instant>,
}

impl HideGuard {
    pub fn hidden(&mut self, now: Instant, pos: Option<(f32, f32)>, explicit: bool) {
        self.anchor = pos;
        self.hidden_at = explicit.then_some(now);
    }

    pub fn clear(&mut self) {
        self.anchor = None;
        self.hidden_at = None;
    }

    pub fn should_wake(&mut self, now: Instant, pos: Option<(f32, f32)>) -> bool {
        let in_cooldown = self
            .hidden_at
            .is_some_and(|at| now.saturating_duration_since(at) < HIDE_COOLDOWN);
        let Some(pos) = pos else {
            return !in_cooldown;
        };
        let Some(anchor) = self.anchor else {
            if in_cooldown {
                self.anchor = Some(pos);
                return false;
            }
            return true;
        };
        let threshold = if in_cooldown {
            EXPLICIT_WAKE_PX
        } else {
            WAKE_MOVE_PX
        };
        let (dx, dy) = (pos.0 - anchor.0, pos.1 - anchor.1);
        dx * dx + dy * dy >= threshold * threshold
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 1000.0;
    const H: f32 = 600.0;

    fn ctx() -> Context {
        Context {
            position: 600.0,
            duration: 1440.0,
            volume: 0.5,
            brightness: Some(0.4),
        }
    }

    fn seek(u: Option<Update>) -> Preview {
        match u {
            Some(Update::Seek(p)) => p,
            other => panic!("expected a seek, got {other:?}"),
        }
    }

    #[test]
    fn a_tap_reports_its_third() {
        let mut g = Gesture::default();
        g.down(100.0, 300.0);
        assert_eq!(g.moved(104.0, 302.0, W, H, ctx()), None);
        assert_eq!(g.up(104.0, W), Outcome::Tap(Zone::Left));
        g.down(900.0, 300.0);
        assert_eq!(g.up(900.0, W), Outcome::Tap(Zone::Right));
        g.down(500.0, 300.0);
        assert_eq!(g.up(500.0, W), Outcome::Tap(Zone::Middle));
    }

    #[test]
    fn a_swipe_across_the_screen_covers_the_whole_episode() {
        let mut g = Gesture::default();
        g.down(0.0, 300.0);
        let p = seek(g.moved(1000.0, 300.0, W, H, ctx()));
        assert_eq!(p.target, 1440.0);
        let p = seek(g.moved(500.0, 300.0, W, H, ctx()));
        assert!((p.target - (600.0 + 720.0)).abs() < 1e-3);
        assert_eq!(g.up(500.0, W), Outcome::Seek(p.target));
    }

    #[test]
    fn the_target_stays_inside_the_file() {
        let mut g = Gesture::default();
        g.down(1000.0, 300.0);
        let p = seek(g.moved(0.0, 300.0, W, H, ctx()));
        assert_eq!(p.target, 0.0);
        assert!(p.delta < 0.0);
    }

    #[test]
    fn sliding_up_switches_to_fine_seeking_without_a_jump() {
        let mut g = Gesture::default();
        g.down(100.0, 400.0);
        let coarse = seek(g.moved(300.0, 400.0, W, H, ctx()));
        assert!(!coarse.fine);
        let fine = seek(g.moved(300.0, 300.0, W, H, ctx()));
        assert!(fine.fine);
        assert!((fine.target - coarse.target).abs() < 1e-6);
        let more = seek(g.moved(400.0, 300.0, W, H, ctx()));
        assert!((more.target - fine.target - 9.0).abs() < 1e-6);
    }

    #[test]
    fn fine_seeking_has_hysteresis() {
        let mut g = Gesture::default();
        g.down(100.0, 400.0);
        g.moved(300.0, 400.0, W, H, ctx());
        assert!(seek(g.moved(300.0, 330.0, W, H, ctx())).fine);
        assert!(seek(g.moved(300.0, 350.0, W, H, ctx())).fine);
        assert!(!seek(g.moved(300.0, 380.0, W, H, ctx())).fine);
    }

    #[test]
    fn sliding_down_cancels() {
        let mut g = Gesture::default();
        g.down(100.0, 300.0);
        let p = seek(g.moved(400.0, 420.0, W, H, ctx()));
        assert!(p.cancel);
        assert_eq!(g.up(400.0, W), Outcome::Cancelled);
    }

    #[test]
    fn vertical_drags_pick_brightness_left_and_volume_right() {
        let mut g = Gesture::default();
        g.down(200.0, 400.0);
        match g.moved(200.0, 300.0, W, H, ctx()) {
            Some(Update::Level(Level::Brightness, v)) => {
                assert!((v - (0.4 + 100.0 / 420.0)).abs() < 1e-4)
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(g.up(200.0, W), Outcome::LevelDone);
        g.down(800.0, 400.0);
        match g.moved(800.0, 500.0, W, H, ctx()) {
            Some(Update::Level(Level::Volume, v)) => assert!(v < 0.5),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn levels_are_clamped_and_brightness_needs_a_backlight() {
        let mut g = Gesture::default();
        g.down(800.0, 100.0);
        match g.moved(800.0, 590.0, W, H, ctx()) {
            Some(Update::Level(_, v)) => assert_eq!(v, 0.0),
            other => panic!("{other:?}"),
        }
        let mut c = ctx();
        c.brightness = None;
        g.down(200.0, 400.0);
        assert_eq!(g.moved(200.0, 300.0, W, H, c), None);
    }

    #[test]
    fn a_long_press_only_counts_before_any_drag() {
        let mut g = Gesture::default();
        g.down(500.0, 300.0);
        assert!(g.hold());
        assert_eq!(g.up(500.0, W), Outcome::HoldEnded);
        g.down(500.0, 300.0);
        g.moved(700.0, 300.0, W, H, ctx());
        assert!(!g.hold());
    }

    #[test]
    fn a_second_tap_on_a_side_jumps_and_more_taps_add_up() {
        let t0 = Instant::now();
        let mut taps = Taps::default();
        assert_eq!(taps.tap(Zone::Right, t0), TapEffect::Wait);
        assert_eq!(
            taps.tap(Zone::Right, t0 + Duration::from_millis(200)),
            TapEffect::Jump { steps: 1, total: 2 }
        );
        assert_eq!(
            taps.tap(Zone::Right, t0 + Duration::from_millis(400)),
            TapEffect::Jump { steps: 1, total: 3 }
        );
    }

    #[test]
    fn taps_on_the_middle_or_far_apart_do_not_jump() {
        let t0 = Instant::now();
        let mut taps = Taps::default();
        assert_eq!(taps.tap(Zone::Middle, t0), TapEffect::Toggle);
        assert_eq!(taps.tap(Zone::Left, t0), TapEffect::Wait);
        assert_eq!(
            taps.tap(Zone::Right, t0 + Duration::from_millis(100)),
            TapEffect::Wait
        );
        assert_eq!(
            taps.tap(Zone::Right, t0 + Duration::from_secs(2)),
            TapEffect::Wait
        );
    }

    #[test]
    fn controls_toggle_rules() {
        use ToggleEffect::*;
        assert_eq!(toggle_controls(false, false, false), Show);
        assert_eq!(toggle_controls(true, false, false), Hide);
        assert_eq!(toggle_controls(true, true, false), Show);
        assert_eq!(toggle_controls(true, false, true), CloseSheet);
    }

    #[test]
    fn zero_width_is_safe() {
        assert_eq!(zone(10.0, 0.0), Zone::Middle);
        let mut g = Gesture::default();
        g.down(0.0, 0.0);
        g.moved(50.0, 0.0, 0.0, 0.0, ctx());
    }

    #[test]
    fn hide_guard_ignores_small_jitter_and_wakes_on_deliberate_move() {
        let t0 = Instant::now();
        let mut guard = HideGuard::default();
        guard.hidden(t0, Some((100.0, 100.0)), true);
        // Tiny release jitter during explicit cooldown does not re-show.
        assert!(!guard.should_wake(t0 + Duration::from_millis(50), Some((103.0, 102.0))));
        assert!(!guard.should_wake(t0 + Duration::from_millis(100), Some((115.0, 100.0))));
        // Deliberate large move during cooldown still wakes.
        assert!(guard.should_wake(t0 + Duration::from_millis(100), Some((130.0, 100.0))));
        // After cooldown, normal travel threshold applies.
        assert!(!guard.should_wake(t0 + HIDE_COOLDOWN, Some((104.0, 100.0))));
        assert!(guard.should_wake(t0 + HIDE_COOLDOWN, Some((110.0, 100.0))));
    }

    #[test]
    fn hide_guard_for_auto_hide_wakes_immediately_past_deadzone() {
        let t0 = Instant::now();
        let mut guard = HideGuard::default();
        guard.hidden(t0, Some((200.0, 200.0)), false);
        assert!(!guard.should_wake(t0 + Duration::from_millis(10), Some((203.0, 203.0))));
        assert!(guard.should_wake(t0 + Duration::from_millis(10), Some((209.0, 200.0))));
    }
}
