pub const SEEK_SPAN_SECS: f64 = 120.0;
pub const START_PX: f32 = 10.0;

#[derive(Debug, Default, Clone)]
pub struct DragSeek {
    total_px: f32,
    active: bool,
}

impl DragSeek {
    pub fn drag(&mut self, dx_px: f32, width_px: f32) -> Option<f64> {
        self.total_px += dx_px;
        if !self.active && self.total_px.abs() >= START_PX {
            self.active = true;
        }
        self.active.then(|| delta_seconds(self.total_px, width_px))
    }


    pub fn finish(&mut self, width_px: f32) -> Option<f64> {
        let out = self.active.then(|| delta_seconds(self.total_px, width_px));
        *self = Self::default();
        out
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
        assert_eq!(d.drag(4.0, 1000.0), None);
        assert_eq!(d.finish(1000.0), None);
    }

    #[test]
    fn full_width_is_the_span() {
        let mut d = DragSeek::default();
        let delta = d.drag(1000.0, 1000.0).unwrap();
        assert!((delta - SEEK_SPAN_SECS).abs() < 1e-9);
        assert!((d.finish(1000.0).unwrap() - SEEK_SPAN_SECS).abs() < 1e-9);
    }

    #[test]
    fn leftward_drag_is_negative_and_accumulates() {
        let mut d = DragSeek::default();
        d.drag(-6.0, 600.0);
        let delta = d.drag(-54.0, 600.0).unwrap();
        assert!((delta + 12.0).abs() < 1e-9);
    }

    #[test]
    fn finish_resets_the_gesture() {
        let mut d = DragSeek::default();
        d.drag(50.0, 500.0);
        assert!(d.finish(500.0).is_some());
        assert_eq!(d.finish(500.0), None);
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
