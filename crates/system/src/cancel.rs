use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Inner {
    flag: AtomicBool,
    next: AtomicU64,
    wakers: Mutex<Vec<(u64, Sender<()>)>>,
}

#[derive(Clone, Default)]
pub struct Cancel(Arc<Inner>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.flag.store(true, Ordering::Release);
        let wakers = self.0.wakers.lock().unwrap_or_else(|e| e.into_inner());
        for (_, waker) in wakers.iter() {
            let _ = waker.send(());
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.flag.load(Ordering::Acquire)
    }

    pub fn sleep(&self, duration: Duration) -> bool {
        self.waiter().until(duration, duration, || None::<()>);
        !self.is_cancelled()
    }

    pub fn waiter(&self) -> Waiter {
        let (tx, rx) = channel();
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        self.0
            .wakers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, tx.clone()));
        Waiter {
            cancel: self.clone(),
            id,
            tx,
            rx,
        }
    }
}

pub struct Waiter {
    cancel: Cancel,
    id: u64,
    tx: Sender<()>,
    rx: Receiver<()>,
}

impl Waiter {
    pub fn sender(&self) -> Sender<()> {
        self.tx.clone()
    }

    pub fn until<T>(
        &self,
        timeout: Duration,
        tick: Duration,
        mut check: impl FnMut() -> Option<T>,
    ) -> Option<T> {
        let deadline = Instant::now() + timeout;
        loop {
            while self.rx.try_recv().is_ok() {}
            if self.cancel.is_cancelled() {
                return None;
            }
            if let Some(found) = check() {
                return Some(found);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            match self.rx.recv_timeout(left.min(tick)) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        self.cancel
            .0
            .wakers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _)| *id != self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_runs_to_the_end_unless_cancelled() {
        let cancel = Cancel::new();
        assert!(cancel.sleep(Duration::from_millis(5)));
        let other = cancel.clone();
        let started = Instant::now();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            other.cancel();
        });
        assert!(!cancel.sleep(Duration::from_secs(10)));
        assert!(started.elapsed() < Duration::from_secs(5));
        thread.join().unwrap();
    }

    #[test]
    fn until_returns_on_a_wake_and_stops_at_the_deadline() {
        let cancel = Cancel::new();
        let waiter = cancel.waiter();
        let tx = waiter.sender();
        let mut calls = 0;
        let found = waiter.until(Duration::from_secs(10), Duration::from_secs(10), || {
            calls += 1;
            if calls == 1 {
                tx.send(()).unwrap();
                None
            } else {
                Some(calls)
            }
        });
        assert_eq!(found, Some(2));
        let none: Option<()> =
            waiter.until(Duration::from_millis(30), Duration::from_millis(10), || {
                None
            });
        assert_eq!(none, None);
    }

    #[test]
    fn a_cancelled_waiter_never_checks() {
        let cancel = Cancel::new();
        cancel.cancel();
        let waiter = cancel.waiter();
        let found = waiter.until(Duration::from_secs(1), Duration::from_secs(1), || Some(1));
        assert_eq!(found, None);
    }
}
