use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use mio_sources::net::{Net, Share};

use super::post;

const STALL: Duration = Duration::from_secs(4);
const ABORT_EVERY: Duration = Duration::from_millis(500);
const ABORT_LIMIT: u32 = 240;

static WATCHING: AtomicBool = AtomicBool::new(false);
static GUARD: OnceLock<Guard> = OnceLock::new();

#[derive(Default)]
struct State {
    depth: u32,
    turn: u64,
    shares: Vec<Share>,
    aborting: bool,
}

#[derive(Default)]
struct Guard {
    state: Mutex<State>,
    wake: Condvar,
}

pub(super) struct Busy(bool);

pub(super) fn busy() -> Busy {
    if !WATCHING.load(Ordering::Relaxed) {
        return Busy(false);
    }
    let Some(guard) = GUARD.get() else {
        return Busy(false);
    };
    let Ok(mut state) = guard.state.lock() else {
        return Busy(false);
    };
    state.depth += 1;
    if state.depth == 1 {
        state.turn += 1;
        guard.wake.notify_one();
    }
    Busy(true)
}

impl Drop for Busy {
    fn drop(&mut self) {
        if !self.0 {
            return;
        }
        let Some(guard) = GUARD.get() else {
            return;
        };
        if let Ok(mut state) = guard.state.lock() {
            state.depth = state.depth.saturating_sub(1);
            if state.depth == 0 && state.aborting {
                guard.wake.notify_one();
            }
        }
    }
}

pub(super) fn watch(shares: Vec<Share>) {
    WATCHING.store(!shares.is_empty(), Ordering::Relaxed);
    let mut started = false;
    let guard = GUARD.get_or_init(|| {
        started = true;
        Guard::default()
    });
    if let Ok(mut state) = guard.state.lock() {
        state.shares = shares;
    }
    if started {
        std::thread::spawn(|| run(GUARD.get().expect("the stall guard is set")));
    }
}

fn run(guard: &'static Guard) {
    let Ok(mut state) = guard.state.lock() else {
        return;
    };
    loop {
        while state.depth == 0 || state.shares.is_empty() {
            let Ok(next) = guard.wake.wait(state) else {
                return;
            };
            state = next;
        }
        let turn = state.turn;
        let Ok((next, _)) = guard
            .wake
            .wait_timeout_while(state, STALL, |s| s.depth > 0 && s.turn == turn)
        else {
            return;
        };
        state = next;
        if state.depth == 0 || state.turn != turn {
            continue;
        }
        let shares = state.shares.clone();
        drop(state);
        let lost = unanswered(&shares);
        let Ok(next) = guard.state.lock() else {
            return;
        };
        state = next;
        if !lost.is_empty() {
            let stop = Arc::new(AtomicBool::new(false));
            for id in &lost {
                let id = id.clone();
                let stop = Arc::clone(&stop);
                std::thread::spawn(move || abort_until(&id, &stop));
            }
            state.aborting = true;
            let Ok((next, _)) =
                guard
                    .wake
                    .wait_timeout_while(state, ABORT_EVERY * ABORT_LIMIT, |s| {
                        s.depth > 0 && s.turn == turn
                    })
            else {
                return;
            };
            state = next;
            state.aborting = false;
            stop.store(true, Ordering::Relaxed);
            post(move |app| app.shares_lost(lost));
        }
        while state.depth > 0 && state.turn == turn {
            let Ok(next) = guard.wake.wait(state) else {
                return;
            };
            state = next;
        }
    }
}

fn unanswered(shares: &[Share]) -> Vec<String> {
    let net = Net::system();
    std::thread::scope(|scope| {
        let checks: Vec<_> = shares
            .iter()
            .map(|share| scope.spawn(|| (!net.answers(share)).then(|| share.id.clone())))
            .collect();
        checks
            .into_iter()
            .filter_map(|check| check.join().ok().flatten())
            .collect()
    })
}

fn abort_until(id: &str, stop: &AtomicBool) {
    let net = Net::system();
    while !stop.load(Ordering::Relaxed) {
        net.abort(id);
        std::thread::sleep(ABORT_EVERY);
    }
}
