use std::collections::VecDeque;

use mio_system::Battery;

pub const LOW_BATTERY: u8 = 30;
pub const NEAR_SECONDS: f64 = 15.0;

pub fn previews_paused(battery: Option<Battery>, on_low_battery: bool) -> bool {
    !on_low_battery && battery.is_some_and(|b| !b.charging && b.percent < LOW_BATTERY)
}

pub struct NearCache<T> {
    items: VecDeque<(f64, T)>,
    cap: usize,
}

impl<T> NearCache<T> {
    pub fn new(cap: usize) -> Self {
        Self {
            items: VecDeque::with_capacity(cap),
            cap,
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn insert(&mut self, time: f64, item: T) {
        if self.items.len() == self.cap {
            self.items.pop_front();
        }
        self.items.push_back((time, item));
    }

    pub fn nearest(&self, time: f64) -> Option<&T> {
        self.items
            .iter()
            .map(|(t, item)| ((t - time).abs(), item))
            .filter(|(gap, _)| *gap <= NEAR_SECONDS)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, item)| item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bat(percent: u8, charging: bool) -> Option<Battery> {
        Some(Battery {
            percent,
            charging,
            flow: None,
        })
    }

    #[test]
    fn previews_pause_on_battery_below_thirty_unless_allowed() {
        assert!(previews_paused(bat(29, false), false));
        assert!(!previews_paused(bat(30, false), false));
        assert!(!previews_paused(bat(10, true), false));
        assert!(!previews_paused(bat(10, false), true));
        assert!(!previews_paused(None, false));
    }

    #[test]
    fn the_cache_returns_the_closest_frame_nearby_and_forgets_the_oldest() {
        let mut cache = NearCache::new(2);
        assert_eq!(cache.nearest(10.0), None);
        cache.insert(100.0, "a");
        cache.insert(130.0, "b");
        assert_eq!(cache.nearest(110.0), Some(&"a"));
        assert_eq!(cache.nearest(125.0), Some(&"b"));
        assert_eq!(cache.nearest(200.0), None);
        cache.insert(300.0, "c");
        assert_eq!(cache.nearest(100.0), None);
        assert_eq!(cache.nearest(290.0), Some(&"c"));
        cache.clear();
        assert_eq!(cache.nearest(300.0), None);
    }
}
