pub const SEEK_SPAN_SECS: f64 = 120.0;
pub const START_PX: f32 = 10.0;

#[derive(Debug, Default, Clone)]
pub struct DragSeek {
    active: bool,
}

impl DragSeek {
    pub fn drag(&mut self, total_px: f32, width_px: f32) -> Option<f64> {
        if !self.active && total_px.abs() >= START_PX {
            self.active = true;
        }
        self.active.then(|| delta_seconds(total_px, width_px))
    }

    pub fn finish(&mut self, total_px: f32, width_px: f32) -> Option<f64> {
        let out = self.active.then(|| delta_seconds(total_px, width_px));
        *self = Self::default();
        out
    }

    pub fn cancel(&mut self) {
        *self = Self::default();
    }
}

pub fn delta_seconds(total_px: f32, width_px: f32) -> f64 {
    if width_px <= 0.0 {
        return 0.0;
    }
    total_px as f64 / width_px as f64 * SEEK_SPAN_SECS
}

pub fn target(position: f64, delta: f64, duration: f64) -> f64 {
    let end = if duration > 0.0 { duration } else { f64::MAX };
    (position + delta).clamp(0.0, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_small_movements() {
        let mut d = DragSeek::default();
        assert_eq!(d.drag(4.0, 1000.0), None);
        assert_eq!(d.drag(8.0, 1000.0), None);
        assert_eq!(d.finish(8.0, 1000.0), None);
    }

    #[test]
    fn full_width_is_the_span() {
        let mut d = DragSeek::default();
        let delta = d.drag(1000.0, 1000.0).unwrap();
        assert!((delta - SEEK_SPAN_SECS).abs() < 1e-9);
        assert!((d.finish(1000.0, 1000.0).unwrap() - SEEK_SPAN_SECS).abs() < 1e-9);
    }

    #[test]
    fn leftward_drag_is_negative() {
        let mut d = DragSeek::default();
        d.drag(-60.0, 600.0);
        let delta = d.drag(-60.0, 600.0).unwrap();
        assert!((delta + 12.0).abs() < 1e-9);
    }

    #[test]
    fn once_started_a_drag_stays_active_even_when_it_returns_near_the_start() {
        let mut d = DragSeek::default();
        d.drag(200.0, 1000.0);
        assert!(d.drag(2.0, 1000.0).is_some());
        assert!(d.finish(2.0, 1000.0).is_some());
    }

    #[test]
    fn finish_resets_the_gesture() {
        let mut d = DragSeek::default();
        d.drag(50.0, 500.0);
        assert!(d.finish(50.0, 500.0).is_some());
        assert_eq!(d.finish(50.0, 500.0), None);
    }

    #[test]
    fn target_is_clamped_to_the_file() {
        assert_eq!(target(10.0, -30.0, 100.0), 0.0);
        assert_eq!(target(90.0, 30.0, 100.0), 100.0);
        assert_eq!(target(10.0, 5.0, 0.0), 15.0);
    }

    #[test]
    fn zero_width_is_safe() {
        assert_eq!(delta_seconds(50.0, 0.0), 0.0);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapEffect {
    Ignore,
    ShowControls,
    HideControls,
}

pub fn tap_effect(
    controls_up: bool,
    paused: bool,
    shown_just_now: bool,
    menu_open: bool,
) -> TapEffect {
    if menu_open {
        TapEffect::Ignore
    } else if controls_up && !paused && !shown_just_now {
        TapEffect::HideControls
    } else {
        TapEffect::ShowControls
    }
}

#[cfg(test)]
mod tap_tests {
    use super::*;

    #[test]
    fn a_tap_shows_hidden_controls() {
        assert_eq!(
            tap_effect(false, false, false, false),
            TapEffect::ShowControls
        );
    }

    #[test]
    fn a_tap_hides_the_controls_of_a_playing_video() {
        assert_eq!(
            tap_effect(true, false, false, false),
            TapEffect::HideControls
        );
    }

    #[test]
    fn controls_raised_by_the_touch_itself_stay() {
        assert_eq!(
            tap_effect(true, false, true, false),
            TapEffect::ShowControls
        );
    }

    #[test]
    fn paused_video_keeps_its_controls_and_menus_swallow_taps() {
        assert_eq!(
            tap_effect(true, true, false, false),
            TapEffect::ShowControls
        );
        assert_eq!(tap_effect(true, false, false, true), TapEffect::Ignore);
    }
}
