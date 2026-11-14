use super::*;

pub(crate) fn ask_loop(
    rx: Receiver<Option<Ask>>,
    mut worker: Worker,
    gate: &Gate,
    cancelled: &Mutex<HashSet<u64>>,
) {
    let mut owed: Vec<(Instant, Ask)> = Vec::new();
    let mut browse_tries = 0;
    let mut generation = gate.generation();
    while let Ok(first) = wait_for(&rx, &owed) {
        let first = first.flatten();
        if matches!(first, Some(Ask::Details(_))) {
            std::thread::sleep(COALESCE);
        }
        let mut fresh: Vec<Ask> = first.into_iter().collect();
        fresh.extend(rx.try_iter().flatten());
        let time = Instant::now();
        wake_owed(&mut owed, gate, &mut generation, time);
        if fresh.iter().any(|a| matches!(a, Ask::Browse { .. })) {
            browse_tries = 0;
            owed.retain(|(_, ask)| !matches!(ask, Ask::Browse { .. }));
        }
        drop_cancelled(
            &mut owed,
            &cancelled.lock().unwrap_or_else(PoisonError::into_inner),
        );
        let mut asks: Vec<Ask> = take_due(&mut owed, time);
        asks.extend(fresh);
        let (shows, asks): (Vec<Ask>, Vec<Ask>) = latest(asks)
            .into_iter()
            .partition(|a| matches!(a, Ask::Show(_) | Ask::Details(_)));
        let opened = shows.iter().any(|a| matches!(a, Ask::Show(_)));
        if opened {
            worker.shows(&show_ids(&shows), Priority::Page);
            owe(&mut owed, &mut worker, &shows, time + RETRY_FLOOR);
        }
        for ask in asks {
            worker.ask(ask.clone());
            let at = worker.later.take();
            if kept(&ask) {
                if let Some(at) = at {
                    owed.push((at.max(time + RETRY_FLOOR), ask));
                }
            } else if worker.failed && browse_tries < BROWSE_TRIES {
                browse_tries += 1;
                let at = at.map_or(time + BROWSE_RETRY, |at| at.min(time + BROWSE_RETRY));
                owed.push((at.max(time + RETRY_FLOOR), ask));
            } else if !worker.failed {
                browse_tries = 0;
            }
        }
        if !opened && !shows.is_empty() {
            worker.shows(&show_ids(&shows), Priority::Visible);
            owe(&mut owed, &mut worker, &shows, time + RETRY_FLOOR);
        }
    }
}

pub(crate) fn latest(asks: Vec<Ask>) -> Vec<Ask> {
    let mut out: Vec<Ask> = Vec::new();
    for ask in asks.into_iter().rev() {
        let seen = out.iter().any(|o| match (o, &ask) {
            (Ask::Browse { .. }, Ask::Browse { .. })
            | (Ask::Schedule { .. }, Ask::Schedule { .. }) => true,
            (Ask::Shelves { key: a, .. }, Ask::Shelves { key: b, .. }) => a == b,
            (Ask::Show(a) | Ask::Details(a), Ask::Show(b) | Ask::Details(b)) => a == b,
            (Ask::Recommended(a), Ask::Recommended(b)) => a == b,
            _ => false,
        });
        if !seen {
            out.push(ask);
        } else if let Ask::Show(id) = ask
            && let Some(slot) = out.iter_mut().find(|o| **o == Ask::Details(id))
        {
            *slot = Ask::Show(id);
        }
    }
    out.sort_by_key(|a| match a {
        Ask::Show(_) => 0,
        Ask::Browse { .. } => 1,
        Ask::Schedule { .. } => 2,
        Ask::Shelves { .. } => 3,
        Ask::Recommended(_) => 4,
        Ask::Details(_) => 5,
    });
    out
}

pub(crate) fn show_ids(asks: &[Ask]) -> Vec<i64> {
    asks.iter()
        .filter_map(|a| match a {
            Ask::Show(id) | Ask::Details(id) => Some(*id),
            _ => None,
        })
        .collect()
}

pub(crate) fn owe(
    owed: &mut Vec<(Instant, Ask)>,
    worker: &mut Worker,
    asks: &[Ask],
    floor: Instant,
) {
    if let Some(at) = worker.later.take() {
        owed.extend(asks.iter().map(|ask| (at.max(floor), ask.clone())));
    }
}

pub(crate) fn joined(
    handle: std::thread::ScopedJoinHandle<'_, anyhow::Result<episodes::Episodes>>,
) -> anyhow::Result<episodes::Episodes> {
    handle
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("the episode lookup crashed")))
}

pub(crate) fn kept(ask: &Ask) -> bool {
    !matches!(ask, Ask::Browse { .. })
}

pub(crate) fn page_token(ask: &Ask) -> Option<u64> {
    match ask {
        Ask::Browse { token, .. } | Ask::Schedule { token, .. } => Some(*token),
        Ask::Show(_) | Ask::Details(_) | Ask::Shelves { .. } | Ask::Recommended(_) => None,
    }
}

pub(crate) const CANCELLED_KEPT: usize = 64;

pub(crate) fn remember_cancelled(cancelled: &mut HashSet<u64>, token: u64) {
    cancelled.insert(token);
    while cancelled.len() > CANCELLED_KEPT {
        let Some(oldest) = cancelled.iter().min().copied() else {
            break;
        };
        cancelled.remove(&oldest);
    }
}

pub(crate) fn drop_cancelled(owed: &mut Vec<(Instant, Ask)>, cancelled: &HashSet<u64>) {
    owed.retain(|(_, ask)| !page_token(ask).is_some_and(|token| cancelled.contains(&token)));
}

pub(crate) struct Closed;

pub(crate) fn wait_for<T>(
    rx: &Receiver<T>,
    owed: &[(Instant, impl Sized)],
) -> Result<Option<T>, Closed> {
    match owed.iter().map(|(at, _)| *at).min() {
        Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
            Ok(message) => Ok(Some(message)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(Closed),
        },
        None => rx.recv().map(Some).map_err(|_| Closed),
    }
}

pub(crate) fn take_due<T>(owed: &mut Vec<(Instant, T)>, time: Instant) -> Vec<T> {
    let (due, waiting): (Vec<_>, Vec<_>) = std::mem::take(owed)
        .into_iter()
        .partition(|(at, _)| *at <= time);
    *owed = waiting;
    due.into_iter().map(|(_, item)| item).collect()
}
