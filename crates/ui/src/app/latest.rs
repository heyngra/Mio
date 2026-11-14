use super::{App, post};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Default)]
pub(super) struct Latest(Arc<AtomicU64>);

impl Latest {
    pub(super) fn bump(&self) -> u64 {
        self.0.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub(super) fn current(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    pub(super) fn is(&self, token: u64) -> bool {
        self.current() == token
    }

    pub(super) fn spawn<T: Send + 'static>(
        &self,
        name: &str,
        work: impl FnOnce() -> T + Send + 'static,
        apply: impl FnOnce(&mut App, T) + Send + 'static,
    ) {
        let token = self.bump();
        let latest = self.clone();
        let spawned = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let result = work();
                post(move |app| {
                    if latest.is(token) {
                        apply(app, result);
                    }
                });
            });
        if let Err(e) = spawned {
            eprintln!("mio: cannot start {name}: {e}");
        }
    }
}
