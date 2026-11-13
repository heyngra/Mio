use super::*;
use mio_util::backoff::Backoff;
use std::sync::LazyLock;

const FIRST_REST: Duration = Duration::from_secs(30);
const LONGEST_REST: Duration = Duration::from_secs(10 * 60);
const JIKAN_REST: Duration = Duration::from_secs(5 * 60);

static JIKAN_ONLY: LazyLock<bool> =
    LazyLock::new(|| std::env::var("MIO_METADATA").is_ok_and(|v| v == "jikan"));

#[derive(Default)]
pub(crate) struct Gate(pub(crate) Mutex<GateState>);

pub(crate) struct GateState {
    pub(crate) offline: Backoff,
    pub(crate) anilist: Backoff,
    pub(crate) jikan: Backoff,
    pub(crate) generation: u64,
}

impl Default for GateState {
    fn default() -> Self {
        Self {
            offline: Backoff::new(OFFLINE_FIRST, OFFLINE_BACKOFF),
            anilist: Backoff::new(FIRST_REST, LONGEST_REST),
            jikan: Backoff::new(JIKAN_REST, JIKAN_REST),
            generation: 0,
        }
    }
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
        self.lock().offline.resting_until(Instant::now())
    }

    pub(crate) fn fail(&self, generation: u64) -> Option<bool> {
        let mut state = self.lock();
        if state.generation != generation {
            return None;
        }
        let now = Instant::now();
        if state.offline.resting_until(now).is_some() {
            return Some(false);
        }
        state.offline.fail(now);
        Some(true)
    }

    pub(crate) fn ok(&self) {
        self.lock().offline.calm();
    }

    pub(crate) fn clear(&self) {
        let mut state = self.lock();
        state.offline.reset();
        state.generation += 1;
    }

    pub(crate) fn anilist_resting(&self) -> bool {
        *JIKAN_ONLY || self.anilist_rest_until().is_some()
    }

    pub(crate) fn anilist_rest_until(&self) -> Option<Instant> {
        self.lock().anilist.resting_until(Instant::now())
    }

    pub(crate) fn anilist_refused(&self, until: Option<Instant>) {
        let mut state = self.lock();
        match until {
            Some(until) => state.anilist.fail_until(until),
            None => {
                state.anilist.fail(Instant::now());
            }
        }
    }

    pub(crate) fn anilist_back(&self) {
        self.lock().anilist.reset();
    }

    pub(crate) fn jikan_resting(&self) -> bool {
        self.lock().jikan.resting_until(Instant::now()).is_some()
    }

    pub(crate) fn jikan_silent(&self) {
        self.lock().jikan.fail(Instant::now());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anilist_rests_longer_each_time_it_refuses_in_a_row() {
        let mut state = GateState::default();
        let now = Instant::now();
        for secs in [30, 60, 120, 240] {
            assert_eq!(state.anilist.fail(now), now + Duration::from_secs(secs));
        }
        for _ in 0..9 {
            state.anilist.fail(now);
        }
        assert_eq!(state.anilist.fail(now), now + Duration::from_secs(600));
    }
}
