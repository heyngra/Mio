use std::time::{Duration, Instant};

pub fn delay(first: Duration, longest: Duration, failures: u32) -> Duration {
    first.saturating_mul(1 << failures.min(16)).min(longest)
}

#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    first: Duration,
    longest: Duration,
    until: Option<Instant>,
    failures: u32,
}

impl Backoff {
    pub const fn new(first: Duration, longest: Duration) -> Self {
        Self {
            first,
            longest,
            until: None,
            failures: 0,
        }
    }

    pub fn resting_until(&self, now: Instant) -> Option<Instant> {
        self.until.filter(|until| now < *until)
    }

    pub fn wait(&self, now: Instant) -> Option<Duration> {
        self.resting_until(now).map(|until| until - now)
    }

    pub fn fail(&mut self, now: Instant) -> Instant {
        let until = now + delay(self.first, self.longest, self.failures);
        self.fail_until(until);
        until
    }

    pub fn fail_until(&mut self, until: Instant) {
        self.until = Some(until);
        self.failures = self.failures.saturating_add(1);
    }

    pub fn calm(&mut self) {
        self.failures = 0;
    }

    pub fn forgive(&mut self) {
        self.until = None;
    }

    pub fn reset(&mut self) {
        self.until = None;
        self.failures = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: Duration = Duration::from_secs(3);
    const LONGEST: Duration = Duration::from_secs(45);

    #[test]
    fn delay_doubles_up_to_the_cap() {
        assert_eq!(delay(FIRST, LONGEST, 0), FIRST);
        assert_eq!(delay(FIRST, LONGEST, 2), Duration::from_secs(12));
        assert_eq!(delay(FIRST, LONGEST, 30), LONGEST);
    }

    #[test]
    fn each_failure_rests_longer_until_calm() {
        let mut backoff = Backoff::new(FIRST, LONGEST);
        let now = Instant::now();
        assert_eq!(backoff.wait(now), None);
        assert_eq!(backoff.fail(now), now + FIRST);
        assert_eq!(backoff.wait(now), Some(FIRST));
        assert_eq!(backoff.fail(now), now + FIRST * 2);
        backoff.calm();
        assert_eq!(backoff.fail(now), now + FIRST);
        assert_eq!(backoff.resting_until(now + FIRST), None);
    }

    #[test]
    fn reset_and_an_explicit_deadline() {
        let mut backoff = Backoff::new(FIRST, LONGEST);
        let now = Instant::now();
        backoff.fail_until(now + Duration::from_secs(90));
        assert_eq!(backoff.wait(now), Some(Duration::from_secs(90)));
        assert_eq!(backoff.fail(now), now + FIRST * 2);
        backoff.reset();
        assert_eq!(backoff.wait(now), None);
        assert_eq!(backoff.fail(now), now + FIRST);
    }
}
