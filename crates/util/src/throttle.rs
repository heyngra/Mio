use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

pub const EVERY: Duration = Duration::from_secs(60);
const REMEMBERED: usize = 64;

#[derive(Default)]
pub struct Throttle {
    said: HashMap<String, Instant>,
}

impl Throttle {
    pub fn allow(&mut self, line: &str, now: Instant) -> bool {
        if self
            .said
            .get(line)
            .is_some_and(|at| now.duration_since(*at) < EVERY)
        {
            return false;
        }
        if self.said.len() >= REMEMBERED {
            self.said.retain(|_, at| now.duration_since(*at) < EVERY);
            if self.said.len() >= REMEMBERED
                && let Some(oldest) = self
                    .said
                    .iter()
                    .min_by_key(|(_, at)| **at)
                    .map(|(k, _)| k.clone())
            {
                self.said.remove(&oldest);
            }
        }
        self.said.insert(line.to_owned(), now);
        true
    }
}

static SAID: Mutex<Option<Throttle>> = Mutex::new(None);

pub fn eprint(line: &str) {
    let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
    if said
        .get_or_insert_with(Throttle::default)
        .allow(line, Instant::now())
    {
        eprintln!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_lines_pass_once_a_minute_and_different_ones_pass_at_once() {
        let mut t = Throttle::default();
        let start = Instant::now();
        assert!(t.allow("lookup failed", start));
        assert!(!t.allow("lookup failed", start + Duration::from_secs(59)));
        assert!(t.allow("search failed", start + Duration::from_secs(1)));
        assert!(t.allow("lookup failed", start + EVERY));
    }
}
