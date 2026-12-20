use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use mio_core::library::{is_torrent_source, is_video_file};
use mio_core::media::FileEntry;
use mio_sources::{local, net::NET_ROOT};

use super::{App, SCAN_DEPTH, post};

type Job = (u64, PathBuf);

#[derive(Default)]
struct Pending {
    local: VecDeque<Job>,
    remote: VecDeque<Job>,
    closed: bool,
}

impl Pending {
    fn queue(&mut self, remote: bool) -> &mut VecDeque<Job> {
        if remote {
            &mut self.remote
        } else {
            &mut self.local
        }
    }
}

#[derive(Default)]
struct Shared {
    pending: Mutex<Pending>,
    ready: Condvar,
    current_epoch: AtomicU64,
}

pub(super) struct Pool {
    shared: Arc<Shared>,
    epoch: u64,
}

impl Pool {
    pub(super) fn new() -> Self {
        let shared = Arc::new(Shared::default());
        for (name, remote) in [("mio-scan-local", false), ("mio-scan-remote", true)] {
            for _ in 0..2 {
                let shared = shared.clone();
                let spawned = std::thread::Builder::new()
                    .name(name.into())
                    .spawn(move || {
                        while let Some((epoch, root)) = next(&shared, remote) {
                            let cancelled =
                                || shared.current_epoch.load(Ordering::Acquire) != epoch;
                            if cancelled() {
                                continue;
                            }
                            let result = scan(&root, cancelled);
                            if cancelled() {
                                continue;
                            }
                            post(move |app: &mut App| app.finish_scan_root(epoch, root, result));
                        }
                    });
                if let Err(error) = spawned {
                    eprintln!("mio: cannot start {name}: {error}");
                }
            }
        }
        Self { shared, epoch: 0 }
    }

    pub(super) fn start(&mut self, roots: Vec<PathBuf>) {
        self.epoch = self.epoch.wrapping_add(1);
        self.shared
            .current_epoch
            .store(self.epoch, Ordering::Release);
        let mut pending = self
            .shared
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pending.local.clear();
        pending.remote.clear();
        for root in roots {
            pending
                .queue(root.starts_with(NET_ROOT))
                .push_back((self.epoch, root));
        }
        self.shared.ready.notify_all();
    }

    pub(super) fn accepts(&self, epoch: u64) -> bool {
        self.epoch == epoch
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let mut pending = self
            .shared
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pending.closed = true;
        self.shared.ready.notify_all();
    }
}

fn next(shared: &Shared, remote: bool) -> Option<Job> {
    let mut pending = shared.pending.lock().unwrap_or_else(|e| e.into_inner());
    while !pending.closed {
        if let Some(job) = pending.queue(remote).pop_front() {
            return Some(job);
        }
        pending = shared
            .ready
            .wait(pending)
            .unwrap_or_else(|e| e.into_inner());
    }
    None
}

fn scan(root: &Path, cancelled: impl Fn() -> bool) -> std::io::Result<Vec<FileEntry>> {
    let entries = local::scan_files_cancellable(
        root,
        SCAN_DEPTH,
        |path| is_video_file(path) || is_torrent_source(path),
        &cancelled,
    )?;
    let mut expanded = Vec::with_capacity(entries.len());
    for file in entries {
        if cancelled() {
            return Ok(Vec::new());
        }
        if is_torrent_source(&file.path) {
            expanded.extend(mio_torrent::library::scan_entries(&file));
        } else {
            expanded.push(file);
        }
    }
    Ok(expanded)
}
