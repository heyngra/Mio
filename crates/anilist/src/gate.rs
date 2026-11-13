use super::*;
use std::sync::atomic::AtomicU32;

#[derive(Default)]
pub(crate) struct Gate(pub(crate) Mutex<GateState>);

#[derive(Default)]
pub(crate) struct GateState {
    pub(crate) until: Option<Instant>,
    pub(crate) generation: u64,
    pub(crate) streak: u32,
}

impl Gate {
    pub(crate) fn lock(&self) -> MutexGuard<'_, GateState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn generation(&self) -> u64 {
        self.lock().generation
    }

    pub(crate) fn offline(&self) -> bool {
        self.reopens().is_some()
    }

    pub(crate) fn reopens(&self) -> Option<Instant> {
        self.lock().until.filter(|u| Instant::now() < *u)
    }

    pub(crate) fn fail(&self, generation: u64) -> Option<bool> {
        let mut state = self.lock();
        if state.generation != generation {
            return None;
        }
        let now = Instant::now();
        if state.until.is_some_and(|u| now < u) {
            return Some(false);
        }
        let pause = OFFLINE_FIRST
            .saturating_mul(1 << state.streak.min(8))
            .min(OFFLINE_BACKOFF);
        state.until = Some(now + pause);
        state.streak = state.streak.saturating_add(1);
        Some(true)
    }

    pub(crate) fn ok(&self) {
        self.lock().streak = 0;
    }

    pub(crate) fn clear(&self) {
        let mut state = self.lock();
        state.until = None;
        state.streak = 0;
        state.generation += 1;
    }
}

pub(crate) fn wake_owed<T>(
    owed: &mut [(Instant, T)],
    gate: &Gate,
    generation: &mut u64,
    time: Instant,
) {
    let now_generation = gate.generation();
    if now_generation != *generation {
        *generation = now_generation;
        for (at, _) in owed.iter_mut() {
            *at = (*at).min(time);
        }
    }
}

const FIRST_REST: Duration = Duration::from_secs(30);
const LONGEST_REST: Duration = Duration::from_secs(10 * 60);
static ANILIST_RESTS_UNTIL: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
static ANILIST_REFUSALS: AtomicU32 = AtomicU32::new(0);

pub(crate) fn rest_after(refusals: u32) -> Duration {
    FIRST_REST
        .saturating_mul(1 << refusals.min(5))
        .min(LONGEST_REST)
}

pub(crate) fn anilist_resting() -> bool {
    if std::env::var("MIO_METADATA").is_ok_and(|v| v == "jikan") {
        return true;
    }
    anilist_rest_until().is_some()
}

pub(crate) fn anilist_rest_until() -> Option<Instant> {
    let until = *ANILIST_RESTS_UNTIL
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    until.filter(|until| *until > Instant::now())
}

pub(crate) fn anilist_refused(until: Option<Instant>) {
    let refusals = ANILIST_REFUSALS.fetch_add(1, Ordering::Relaxed);
    *ANILIST_RESTS_UNTIL
        .lock()
        .unwrap_or_else(|p| p.into_inner()) =
        Some(until.unwrap_or_else(|| Instant::now() + rest_after(refusals)));
}

pub(crate) fn anilist_back() {
    ANILIST_REFUSALS.store(0, Ordering::Relaxed);
    *ANILIST_RESTS_UNTIL
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anilist_rests_longer_each_time_it_refuses_in_a_row() {
        assert_eq!(rest_after(0), Duration::from_secs(30));
        assert_eq!(rest_after(1), Duration::from_secs(60));
        assert_eq!(rest_after(3), Duration::from_secs(240));
        assert_eq!(rest_after(9), Duration::from_secs(600));
    }
}
