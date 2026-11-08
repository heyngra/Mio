use std::collections::BTreeSet;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Account,
    Page,
    #[default]
    Visible,
    Background,
}

const LOOK_AGAIN: Duration = Duration::from_millis(250);

pub struct Pacer {
    spacing: Duration,
    burst: u32,
    state: Mutex<State>,
    turn: Condvar,
}

struct State {
    next: Option<Instant>,
    blocked: Option<Instant>,
    waiting: BTreeSet<(Priority, u64)>,
    arrivals: u64,
}

impl Pacer {
    pub const fn new(spacing: Duration, burst: u32) -> Self {
        Self {
            spacing,
            burst,
            state: Mutex::new(State {
                next: None,
                blocked: None,
                waiting: BTreeSet::new(),
                arrivals: 0,
            }),
            turn: Condvar::new(),
        }
    }

    pub fn take(&self, priority: Priority) {
        let mut state = self.lock();
        state.arrivals += 1;
        let ticket = (priority, state.arrivals);
        state.waiting.insert(ticket);
        loop {
            let now = Instant::now();
            let wait = self.wait_from(&state, now, priority);
            if wait.is_zero() && state.waiting.first() == Some(&ticket) {
                state.waiting.remove(&ticket);
                state.next = Some(state.next.map_or(now, |next| next.max(now)) + self.spacing);
                self.turn.notify_all();
                return;
            }
            let look_again = wait.clamp(Duration::from_millis(1), LOOK_AGAIN);
            state = self
                .turn
                .wait_timeout(state, look_again)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub fn block_until(&self, until: Instant) {
        let mut state = self.lock();
        state.blocked = Some(state.blocked.map_or(until, |blocked| blocked.max(until)));
        self.turn.notify_all();
    }

    pub fn blocked_until(&self) -> Option<Instant> {
        self.lock().blocked.filter(|until| *until > Instant::now())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_from(&self, state: &State, now: Instant, priority: Priority) -> Duration {
        let blocked = state
            .blocked
            .map_or(Duration::ZERO, |until| until.saturating_duration_since(now));
        if priority == Priority::Page {
            return blocked;
        }
        let ahead = state
            .next
            .map_or(Duration::ZERO, |next| next.saturating_duration_since(now));
        blocked.max(ahead.saturating_sub(self.spacing * self.burst.saturating_sub(1)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use super::*;

    #[test]
    fn the_most_urgent_request_goes_first() {
        let pacer = Arc::new(Pacer::new(Duration::from_millis(150), 1));
        pacer.take(Priority::Visible);
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut waiting = Vec::new();
        for priority in [Priority::Background, Priority::Page] {
            let (pacer, order) = (pacer.clone(), order.clone());
            waiting.push(thread::spawn(move || {
                pacer.take(priority);
                order.lock().unwrap().push(priority);
            }));
            thread::sleep(Duration::from_millis(10));
        }
        for thread in waiting {
            thread.join().unwrap();
        }
        assert_eq!(
            *order.lock().unwrap(),
            vec![Priority::Page, Priority::Background]
        );
    }

    #[test]
    fn a_refusal_holds_everyone_until_the_time_it_names() {
        let pacer = Pacer::new(Duration::from_millis(1), 4);
        let started = Instant::now();
        pacer.block_until(started + Duration::from_millis(120));
        assert!(pacer.blocked_until().is_some());
        pacer.take(Priority::Page);
        assert!(started.elapsed() >= Duration::from_millis(120));
        assert!(pacer.blocked_until().is_none());
    }

    #[test]
    fn an_opened_page_skips_the_spacing_but_not_a_refusal() {
        let pacer = Pacer::new(Duration::from_millis(300), 1);
        pacer.take(Priority::Visible);
        let started = Instant::now();
        pacer.take(Priority::Page);
        assert!(started.elapsed() < Duration::from_millis(100));
        pacer.take(Priority::Visible);
        assert!(started.elapsed() >= Duration::from_millis(300));
        pacer.block_until(Instant::now() + Duration::from_millis(120));
        let held = Instant::now();
        pacer.take(Priority::Page);
        assert!(held.elapsed() >= Duration::from_millis(100));
    }

    #[test]
    fn a_burst_goes_at_once_and_then_one_per_spacing() {
        let pacer = Pacer::new(Duration::from_millis(100), 3);
        let started = Instant::now();
        for _ in 0..3 {
            pacer.take(Priority::Visible);
        }
        assert!(started.elapsed() < Duration::from_millis(50));
        pacer.take(Priority::Visible);
        assert!(started.elapsed() >= Duration::from_millis(100));
    }
}
