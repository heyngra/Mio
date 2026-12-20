use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use mio_core::media::MediaKey;
use serde::{Deserialize, Serialize};

use crate::crypt::{self, DeviceKeys};
use crate::{CommonCache, MemoryStore, Store, WatchRecord, check_blob_name};

const SEALED_FILE: &str = "store.bin";
const PLAIN_FILE: &str = "store.json";
const SEALED_WATCH_FILE: &str = "watch.bin";
const PLAIN_WATCH_FILE: &str = "watch.json";
const HOT_WATCH_LIMIT: usize = 32;
const BLOB_DIR: &str = "cache";
const ACCOUNT_SETTING: &str = "accounts";
const MARK_USED_AFTER: Duration = Duration::from_secs(86_400);
const WRITE_DELAY: Duration = Duration::from_millis(250);

#[derive(Deserialize, Default)]
#[serde(default)]
struct Snapshot {
    watch: Vec<Watch>,
    folders: Vec<String>,
    settings: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Watch {
    key: String,
    title: String,
    position: f64,
    duration: f64,
    updated_at: i64,
}

#[derive(Serialize)]
struct SnapshotRef<'a> {
    watch: Vec<WatchRef<'a>>,
    folders: &'a [String],
    settings: BTreeMap<&'a str, &'a str>,
}

#[derive(Serialize)]
struct WatchRef<'a> {
    key: &'a str,
    title: &'a str,
    position: f64,
    duration: f64,
    updated_at: i64,
}

type DetachHook = Box<dyn Fn() + Send + Sync>;

#[derive(Clone, Copy)]
enum Lock {
    Sealed([u8; 32]),
    Plain,
}

impl Lock {
    fn file_name(self) -> &'static str {
        match self {
            Lock::Sealed(_) => SEALED_FILE,
            Lock::Plain => PLAIN_FILE,
        }
    }

    fn watch_file_name(self) -> &'static str {
        match self {
            Lock::Sealed(_) => SEALED_WATCH_FILE,
            Lock::Plain => PLAIN_WATCH_FILE,
        }
    }

    fn seal(self, plain: &[u8]) -> Result<Vec<u8>> {
        match self {
            Lock::Sealed(key) => crypt::seal(&key, plain),
            Lock::Plain => Ok(plain.to_vec()),
        }
    }

    fn open(self, bytes: Vec<u8>) -> Result<Vec<u8>> {
        match self {
            Lock::Sealed(key) => crypt::open(&key, &bytes),
            Lock::Plain => Ok(bytes),
        }
    }
}

#[derive(Default)]
struct Queue {
    requested: u64,
    written: u64,
    urgent: usize,
    snapshot_dirty: bool,
    watch_dirty: bool,
    hot_watch: HashSet<MediaKey>,
    blobs: HashMap<String, Vec<u8>>,
    blob_bytes: usize,
    inflight: Option<Arc<HashMap<String, Vec<u8>>>>,
    inflight_bytes: usize,
    shutdown: bool,
    dead: bool,
}

impl Queue {
    fn clear_blobs(&mut self) {
        self.blobs.clear();
        self.blob_bytes = 0;
    }

    fn retain_blobs(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.blobs.retain(|name, bytes| {
            let kept = keep(name);
            if !kept {
                self.blob_bytes = self.blob_bytes.saturating_sub(bytes.len());
            }
            kept
        });
    }
}

struct RoundOutcome {
    snapshot_saved: bool,
    failed_blobs: Vec<String>,
}

struct Shared {
    dir: PathBuf,
    lock: Lock,
    credentials: Option<Credentials>,
    mem: MemoryStore,
    attached: AtomicBool,
    full: AtomicBool,
    on_detach: Mutex<Option<DetachHook>>,
    writing: Mutex<()>,
    queue: Mutex<Queue>,
    wake: Condvar,
    done: Condvar,
    delay: Duration,
    writes: AtomicU64,
    last_error: Mutex<Option<String>>,
}

pub struct FileStore {
    shared: Arc<Shared>,
    writer: Option<JoinHandle<()>>,
    common: OnceLock<CommonCache>,
    sharing: AtomicBool,
    pub recovered: bool,
}

struct Credentials {
    path: PathBuf,
    saved: Mutex<Option<Option<String>>>,
}

impl FileStore {
    pub fn open(dir: &Path, keys: &DeviceKeys) -> Result<Self> {
        Self::open_with(dir, Lock::Sealed(keys.key), WRITE_DELAY)
    }

    pub fn open_plain(dir: &Path) -> Result<Self> {
        Self::open_with(dir, Lock::Plain, WRITE_DELAY)
    }

    pub fn open_profile(dir: &Path, keys: &DeviceKeys, credentials: PathBuf) -> Result<Self> {
        Self::open_store(dir, Lock::Sealed(keys.key), WRITE_DELAY, Some(credentials))
    }

    pub fn retire_legacy_credentials(dir: &Path, keys: &DeviceKeys) -> Result<()> {
        let path = dir.join(SEALED_FILE);
        let sealed = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let mut snapshot: serde_json::Value =
            serde_json::from_slice(&crypt::open(&keys.key, &sealed)?)?;
        if let Some(settings) = snapshot
            .get_mut("settings")
            .and_then(serde_json::Value::as_object_mut)
            && settings.remove(ACCOUNT_SETTING).is_some()
        {
            let sealed = crypt::seal(&keys.key, &serde_json::to_vec(&snapshot)?)?;
            crypt::write_atomic(&path, &sealed)?;
        }
        Ok(())
    }

    fn open_with(dir: &Path, lock: Lock, delay: Duration) -> Result<Self> {
        Self::open_store(dir, lock, delay, None)
    }

    fn open_store(
        dir: &Path,
        lock: Lock,
        delay: Duration,
        credentials: Option<PathBuf>,
    ) -> Result<Self> {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        remove_temp_files(dir);
        remove_temp_files(&dir.join(BLOB_DIR));
        let file = dir.join(lock.file_name());
        let mem = MemoryStore::new();
        let mut recovered = false;
        match fs::read(&file) {
            Ok(bytes) => match lock
                .open(bytes)
                .and_then(|plain| Ok(serde_json::from_slice::<Snapshot>(&plain)?))
            {
                Ok(snapshot) => restore(&mem, snapshot),
                Err(e) => {
                    let now = SystemTime::now()
                        .duration_since(SystemTime::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs());
                    let bad = quarantine(&file, dir, lock.file_name(), now)?;
                    eprintln!(
                        "mio: {}: {e:#}; starting empty and keeping the old file as {bad}",
                        file.display()
                    );
                    keep_newest_bad(dir, lock.file_name());
                    recovered = true;
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
        }
        let watch_file = dir.join(lock.watch_file_name());
        if let Ok(bytes) = fs::read(&watch_file) {
            match lock
                .open(bytes)
                .and_then(|plain| Ok(serde_json::from_slice::<Vec<Watch>>(&plain)?))
            {
                Ok(records) => restore_watch_overlay(&mem, records),
                Err(e) => {
                    eprintln!(
                        "mio: {}: {e:#}; ignoring damaged progress overlay",
                        watch_file.display()
                    );
                    let _ = fs::remove_file(&watch_file);
                }
            }
        }
        let mut strip_legacy = false;
        let credentials = if let Some(path) = credentials {
            let legacy = mem.setting(ACCOUNT_SETTING)?;
            strip_legacy = legacy.is_some();
            let saved = match fs::read(&path) {
                Ok(bytes) => Some(serde_json::from_slice::<Option<String>>(
                    &lock.open(bytes)?,
                )?),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && legacy.is_some() => {
                    write_credentials(lock, &path, legacy.as_deref())?;
                    Some(legacy)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e).context("reading profile credentials"),
            };
            match saved.as_ref().and_then(Option::as_ref) {
                Some(value) => mem.set_setting(ACCOUNT_SETTING, value)?,
                None => mem.remove_setting(ACCOUNT_SETTING)?,
            }
            Some(Credentials {
                path,
                saved: Mutex::new(saved),
            })
        } else {
            None
        };
        let shared = Arc::new(Shared {
            dir: dir.to_path_buf(),
            lock,
            credentials,
            mem,
            attached: AtomicBool::new(true),
            full: AtomicBool::new(false),
            on_detach: Mutex::new(None),
            writing: Mutex::new(()),
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
            done: Condvar::new(),
            delay,
            writes: AtomicU64::new(0),
            last_error: Mutex::new(None),
        });
        if strip_legacy {
            shared.write_snapshot()?;
        }
        let worker = shared.clone();
        let writer = std::thread::Builder::new()
            .name("store-writer".into())
            .spawn(move || worker.run())
            .context("starting the store writer")?;
        Ok(Self {
            shared,
            writer: Some(writer),
            common: OnceLock::new(),
            sharing: AtomicBool::new(false),
            recovered,
        })
    }

    pub fn share_with(&self, cache: CommonCache) {
        let _ = self.common.set(cache);
    }

    fn common(&self) -> Option<&CommonCache> {
        self.common
            .get()
            .filter(|_| self.sharing.load(Ordering::Acquire))
            .filter(|_| self.shared.attached.load(Ordering::Acquire))
    }

    pub fn set_on_detach(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self.shared.hook() = Some(Box::new(hook));
    }

    pub fn writes(&self) -> u64 {
        self.shared.writes.load(Ordering::Acquire)
    }
}

impl Drop for FileStore {
    fn drop(&mut self) {
        self.shared.queue().shutdown = true;
        self.shared.wake.notify_all();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

struct Deadman<'a>(&'a Shared);

impl Drop for Deadman<'_> {
    fn drop(&mut self) {
        self.0.queue().dead = true;
        self.0.done.notify_all();
    }
}

impl Shared {
    fn hook(&self) -> MutexGuard<'_, Option<DetachHook>> {
        self.on_detach.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn last_error(&self) -> Option<String> {
        self.last_error
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn set_last_error(&self, error: Option<String>) {
        *self.last_error.lock().unwrap_or_else(|p| p.into_inner()) = error;
    }

    fn file(&self) -> PathBuf {
        self.dir.join(self.lock.file_name())
    }

    fn watch_file(&self) -> PathBuf {
        self.dir.join(self.lock.watch_file_name())
    }

    fn mark_used(&self, path: &Path) {
        if !self.attached.load(Ordering::Acquire) {
            return;
        }
        let unused_for = fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok());
        if unused_for.is_some_and(|age| age > MARK_USED_AFTER) {
            let _ = fs::File::options()
                .write(true)
                .open(path)
                .and_then(|file| file.set_modified(SystemTime::now()));
        }
    }

    fn request(&self) {
        let mut queue = self.queue();
        if !self.attached.load(Ordering::Acquire) {
            return;
        }
        queue.requested += 1;
        queue.snapshot_dirty = true;
        drop(queue);
        self.wake.notify_one();
    }

    fn request_watch(&self, key: MediaKey) {
        let mut queue = self.queue();
        if !self.attached.load(Ordering::Acquire) {
            return;
        }
        queue.requested += 1;
        queue.hot_watch.insert(key);
        if queue.hot_watch.len() >= HOT_WATCH_LIMIT {
            queue.snapshot_dirty = true;
        } else {
            queue.watch_dirty = true;
        }
        drop(queue);
        self.wake.notify_one();
    }

    fn request_blob(&self, name: &str, bytes: &[u8]) {
        const MAX_QUEUED_BLOB_BYTES: usize = 32 << 20;
        let mut queue = self.queue();
        if !self.attached.load(Ordering::Acquire) || self.full.load(Ordering::Acquire) {
            return;
        }
        let existing = queue.blobs.get(name).map_or(0, Vec::len);
        let next_total = queue
            .blob_bytes
            .saturating_sub(existing)
            .saturating_add(queue.inflight_bytes)
            .saturating_add(bytes.len());
        if bytes.len() > existing && next_total > MAX_QUEUED_BLOB_BYTES {
            return;
        }
        queue.blob_bytes = queue
            .blob_bytes
            .saturating_sub(existing)
            .saturating_add(bytes.len());
        queue.requested += 1;
        queue.blobs.insert(name.to_owned(), bytes.to_vec());
        drop(queue);
        self.wake.notify_one();
    }

    fn pending_blob(&self, name: &str) -> Option<Vec<u8>> {
        let queue = self.queue();
        queue
            .blobs
            .get(name)
            .or_else(|| queue.inflight.as_ref().and_then(|map| map.get(name)))
            .cloned()
    }

    fn flush(&self) -> Result<()> {
        let mut queue = self.queue();
        if queue.requested == queue.written
            && self.attached.load(Ordering::Acquire)
            && (queue.snapshot_dirty || queue.watch_dirty || !queue.blobs.is_empty())
        {
            queue.requested += 1;
        }
        let target = queue.requested;
        if queue.written < target {
            queue.urgent += 1;
            self.wake.notify_one();
            while queue.written < target && !queue.dead {
                queue = self.done.wait(queue).unwrap_or_else(|p| p.into_inner());
            }
            queue.urgent -= 1;
            if queue.written < target {
                anyhow::bail!("the store writer has stopped");
            }
        }
        drop(queue);
        match self.last_error() {
            Some(why) => Err(anyhow::anyhow!(why)),
            None => Ok(()),
        }
    }

    fn run(&self) {
        let _deadman = Deadman(self);
        loop {
            let mut queue = self.queue();
            while queue.requested == queue.written && !queue.shutdown {
                queue = self.wake.wait(queue).unwrap_or_else(|p| p.into_inner());
            }
            if queue.requested == queue.written {
                return;
            }
            let deadline = Instant::now() + self.delay;
            while !queue.shutdown && queue.urgent == 0 {
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                queue = self
                    .wake
                    .wait_timeout(queue, left)
                    .unwrap_or_else(|p| p.into_inner())
                    .0;
            }
            drop(queue);
            let _writing = self.writing.lock().unwrap_or_else(|p| p.into_inner());
            let mut queue = self.queue();
            if queue.requested == queue.written {
                continue;
            }
            let target = queue.requested;
            let mut dirty = std::mem::take(&mut queue.snapshot_dirty);
            let watch_dirty = std::mem::take(&mut queue.watch_dirty);
            let hot_watch = if dirty {
                Vec::new()
            } else if watch_dirty {
                queue.hot_watch.iter().cloned().collect()
            } else {
                Vec::new()
            };
            let blobs = std::mem::take(&mut queue.blobs);
            let blob_bytes = std::mem::take(&mut queue.blob_bytes);
            queue.inflight = (!blobs.is_empty()).then(|| Arc::new(blobs));
            queue.inflight_bytes = blob_bytes;
            drop(queue);
            if !dirty && watch_dirty && !self.file().exists() {
                dirty = true;
            }
            let outcome = self.write_round(dirty, watch_dirty, &hot_watch);
            let mut queue = self.queue();
            let inflight = queue.inflight.take();
            queue.inflight_bytes = 0;
            if dirty {
                if outcome.snapshot_saved {
                    queue.hot_watch.clear();
                } else {
                    queue.snapshot_dirty = true;
                }
            } else if watch_dirty && !outcome.snapshot_saved {
                queue.watch_dirty = true;
            }
            if !outcome.failed_blobs.is_empty()
                && self.attached.load(Ordering::Acquire)
                && !self.full.load(Ordering::Acquire)
                && let Some(blobs) = inflight
            {
                let mut blobs = Arc::unwrap_or_clone(blobs);
                for name in outcome.failed_blobs {
                    if let Some(bytes) = blobs.remove(&name)
                        && !queue.blobs.contains_key(&name)
                    {
                        queue.blob_bytes = queue.blob_bytes.saturating_add(bytes.len());
                        queue.blobs.insert(name, bytes);
                    }
                }
            }
            queue.written = queue.written.max(target);
            self.done.notify_all();
        }
    }

    fn write_blobs(&self) -> (Option<anyhow::Error>, Vec<String>) {
        let Some(blobs) = self.queue().inflight.clone() else {
            return (None, Vec::new());
        };
        let mut first = None;
        let mut failed = Vec::new();
        for (name, bytes) in blobs.iter() {
            let result = self.lock.seal(bytes).and_then(|sealed| {
                crypt::write_atomic(&self.dir.join(BLOB_DIR).join(name), &sealed)
            });
            if let Err(e) = result {
                failed.push(name.clone());
                if first.is_none() {
                    first = Some(e);
                }
            }
        }
        (first, failed)
    }

    fn write_account_setting(&self) -> Result<()> {
        if let Some(credentials) = &self.credentials {
            let accounts = self.mem.setting(ACCOUNT_SETTING)?;
            let mut saved = credentials.saved.lock().unwrap_or_else(|p| p.into_inner());
            if saved.as_ref() != Some(&accounts) {
                write_credentials(self.lock, &credentials.path, accounts.as_deref())?;
                *saved = Some(accounts);
            }
        }
        Ok(())
    }

    fn write_snapshot(&self) -> Result<()> {
        let snapshot = snapshot_json(&self.mem.data(), self.credentials.is_some());
        let result = snapshot
            .and_then(|plain| self.lock.seal(&plain))
            .and_then(|sealed| crypt::write_atomic(&self.file(), &sealed));
        self.writes.fetch_add(1, Ordering::AcqRel);
        if result.is_ok() {
            let _ = fs::remove_file(self.watch_file());
        }
        result
    }

    fn write_watch_overlay(&self, keys: &[MediaKey]) -> Result<()> {
        let overlay = watch_overlay_json(&self.mem.data(), keys);
        let result = overlay
            .and_then(|plain| self.lock.seal(&plain))
            .and_then(|sealed| crypt::write_atomic(&self.watch_file(), &sealed));
        self.writes.fetch_add(1, Ordering::AcqRel);
        result
    }

    fn write_round(&self, dirty: bool, watch_dirty: bool, hot_watch: &[MediaKey]) -> RoundOutcome {
        if !self.attached.load(Ordering::Acquire) {
            return RoundOutcome {
                snapshot_saved: false,
                failed_blobs: Vec::new(),
            };
        }
        let credential_error = if dirty {
            self.write_account_setting().err()
        } else {
            None
        };
        let (blob_error, failed_blobs) = self.write_blobs();
        let snapshot_error = if blob_error.is_none() && credential_error.is_none() {
            if dirty {
                self.write_snapshot().err()
            } else if watch_dirty {
                self.write_watch_overlay(hot_watch).err()
            } else {
                None
            }
        } else {
            None
        };
        let store_error = snapshot_error.as_ref().or(credential_error.as_ref());
        match store_error.or(blob_error.as_ref()) {
            None => {
                self.set_last_error(None);
                if self.full.swap(false, Ordering::AcqRel) {
                    self.notify();
                }
            }
            Some(e) if out_of_space(e) => {
                eprintln!("mio: cannot save to the stick, it is full: {e:#}");
                self.set_last_error(Some(format!("{e:#}")));
                if !self.full.swap(true, Ordering::AcqRel) {
                    self.notify();
                }
            }
            Some(e) => {
                eprintln!("mio: cannot save to the stick: {e:#}");
                self.set_last_error(Some(format!("{e:#}")));
                if store_error.is_some() {
                    if matches!(self.lock, Lock::Plain) {
                        self.notify();
                    } else {
                        self.detach();
                    }
                }
            }
        }
        RoundOutcome {
            snapshot_saved: store_error.is_none() && blob_error.is_none(),
            failed_blobs,
        }
    }

    fn notify(&self) {
        if let Some(hook) = self.hook().as_ref() {
            hook();
        }
    }

    fn detach(&self) {
        if self.attached.swap(false, Ordering::AcqRel) {
            self.queue().clear_blobs();
            if let Some(hook) = self.hook().as_ref() {
                hook();
            }
        }
    }
}

fn remove_temp_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().ends_with(".tmp") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn set_aside(file: &Path, bad: &Path) -> Result<()> {
    fs::File::create_new(bad).with_context(|| format!("reserving {}", bad.display()))?;
    if let Err(e) = fs::rename(file, bad) {
        let _ = fs::remove_file(bad);
        return Err(e)
            .with_context(|| format!("preserving {} as {}", file.display(), bad.display()));
    }
    Ok(())
}

fn quarantine(file: &Path, dir: &Path, name: &str, mut stamp: u64) -> Result<String> {
    for _ in 0..100 {
        let bad = format!("{name}.{stamp}.bad");
        match set_aside(file, &dir.join(&bad)) {
            Ok(()) => return Ok(bad),
            Err(e)
                if e.root_cause()
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists) =>
            {
                let Some(next) = stamp.checked_add(1) else {
                    return Err(e);
                };
                stamp = next;
            }
            Err(e) => return Err(e),
        }
    }
    let bad = format!("{name}.{stamp}.bad");
    set_aside(file, &dir.join(&bad))?;
    Ok(bad)
}

const KEEP_BAD: usize = 3;

fn keep_newest_bad(dir: &Path, name: &str) {
    let prefix = format!("{name}.");
    let mut bad: Vec<(u64, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name().to_str()?.to_owned();
            let secs = file
                .strip_prefix(&prefix)?
                .strip_suffix(".bad")?
                .parse()
                .ok()?;
            Some((secs, entry.path()))
        })
        .collect();
    bad.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, path) in bad.into_iter().skip(KEEP_BAD) {
        let _ = fs::remove_file(path);
    }
}

pub fn rekey(from: &Path, old: &DeviceKeys, to: &Path, new: &DeviceKeys) -> Result<()> {
    let staging = to.with_extension("moving");
    let _ = fs::remove_dir_all(&staging);
    let moved = (|| -> Result<()> {
        match fs::read(from.join(SEALED_FILE)) {
            Ok(store) => {
                let plain = crypt::open(&old.key, &store)?;
                crypt::write_atomic(&staging.join(SEALED_FILE), &crypt::seal(&new.key, &plain)?)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::create_dir_all(&staging)?,
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("reading {}", from.join(SEALED_FILE).display()));
            }
        }
        if let Ok(bytes) = fs::read(from.join(SEALED_WATCH_FILE)) {
            let plain = crypt::open(&old.key, &bytes).context("decrypting progress overlay")?;
            crypt::write_atomic(
                &staging.join(SEALED_WATCH_FILE),
                &crypt::seal(&new.key, &plain)?,
            )?;
        }
        let cache = from.join(BLOB_DIR);
        match fs::read_dir(&cache) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    let name = entry.file_name();
                    if name.to_string_lossy().ends_with(".tmp") {
                        continue;
                    }
                    let path = entry.path();
                    let bytes =
                        fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
                    let plain = crypt::open(&old.key, &bytes)
                        .with_context(|| format!("decrypting {}", path.display()))?;
                    crypt::write_atomic(
                        &staging.join(BLOB_DIR).join(&name),
                        &crypt::seal(&new.key, &plain)?,
                    )?;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("listing {}", cache.display())),
        }
        #[cfg(unix)]
        fs::File::open(&staging)?.sync_all()?;
        fs::rename(&staging, to).with_context(|| format!("renaming to {}", to.display()))
    })();
    if let Err(e) = moved {
        let _ = fs::remove_dir_all(&staging);
        return Err(e);
    }
    #[cfg(unix)]
    {
        let parent = to
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if let Err(e) = fs::File::open(parent).and_then(|f| f.sync_all()) {
            eprintln!(
                "mio: keeping the old profile blobs because the new directory could not be synced: {e}"
            );
            return Ok(());
        }
    }
    let _ = fs::remove_dir_all(from.join(BLOB_DIR));
    Ok(())
}

pub fn out_of_space(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
            io.kind() == std::io::ErrorKind::StorageFull || io.raw_os_error() == Some(28)
        })
    })
}

fn write_credentials(lock: Lock, path: &Path, value: Option<&str>) -> Result<()> {
    let sealed = lock.seal(&serde_json::to_vec(&value)?)?;
    crypt::write_atomic(path, &sealed)
}

fn snapshot_json(data: &crate::memory::Data, separate_accounts: bool) -> Result<Vec<u8>> {
    let mut watch: Vec<WatchRef> = data
        .watch
        .values()
        .map(|r| WatchRef {
            key: &r.key.0,
            title: &r.title,
            position: r.position,
            duration: r.duration,
            updated_at: r.updated_at,
        })
        .collect();
    watch.sort_by(|a, b| a.key.cmp(b.key));
    let snapshot = SnapshotRef {
        watch,
        folders: &data.folders,
        settings: data
            .settings
            .iter()
            .filter(|(key, _)| !separate_accounts || key.as_str() != ACCOUNT_SETTING)
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect(),
    };
    Ok(serde_json::to_vec(&snapshot)?)
}

fn watch_overlay_json(data: &crate::memory::Data, keys: &[MediaKey]) -> Result<Vec<u8>> {
    let mut watch: Vec<WatchRef> = keys
        .iter()
        .filter_map(|key| data.watch.get(key))
        .map(|r| WatchRef {
            key: &r.key.0,
            title: &r.title,
            position: r.position,
            duration: r.duration,
            updated_at: r.updated_at,
        })
        .collect();
    watch.sort_by(|a, b| a.key.cmp(b.key));
    Ok(serde_json::to_vec(&watch)?)
}

fn restore_watch_overlay(mem: &MemoryStore, records: Vec<Watch>) {
    let mut data = mem.data();
    for w in records {
        let key = MediaKey(w.key);
        let replace = data
            .watch
            .get(&key)
            .is_none_or(|cur| w.updated_at >= cur.updated_at);
        if replace {
            data.watch.insert(
                key.clone(),
                WatchRecord {
                    key,
                    title: w.title,
                    position: w.position,
                    duration: w.duration,
                    updated_at: w.updated_at,
                },
            );
        }
    }
}

fn restore(mem: &MemoryStore, snapshot: Snapshot) {
    let mut data = mem.data();
    for w in snapshot.watch {
        let key = MediaKey(w.key);
        data.watch.insert(
            key.clone(),
            WatchRecord {
                key,
                title: w.title,
                position: w.position,
                duration: w.duration,
                updated_at: w.updated_at,
            },
        );
    }
    data.folders = snapshot.folders;
    data.settings = snapshot.settings.into_iter().collect();
}

impl Store for FileStore {
    fn is_persistent(&self) -> bool {
        self.shared.attached.load(Ordering::Acquire)
    }

    fn data_dir(&self) -> Option<PathBuf> {
        Some(self.shared.dir.clone())
    }

    fn is_full(&self) -> bool {
        self.shared.full.load(Ordering::Acquire)
    }

    fn flush(&self) -> Result<()> {
        if let Some(common) = self.common() {
            common.flush();
        }
        self.shared.flush()
    }

    fn flush_and_detach(&self) -> Result<()> {
        let shared = &self.shared;
        loop {
            self.flush()?;
            let queue = shared.queue();
            if queue.written == queue.requested {
                let was_attached = shared.attached.swap(false, Ordering::AcqRel);
                drop(queue);
                if was_attached {
                    shared.notify();
                }
                return Ok(());
            }
        }
    }

    fn last_error(&self) -> Option<String> {
        self.shared.last_error()
    }

    fn watch(&self, key: &MediaKey) -> Result<Option<WatchRecord>> {
        self.shared.mem.watch(key)
    }

    fn save_watch(&self, record: &WatchRecord) -> Result<()> {
        if self.shared.mem.put_watch(record) {
            self.shared.request_watch(record.key.clone());
        }
        Ok(())
    }

    fn history(&self, limit: usize) -> Result<Vec<WatchRecord>> {
        self.shared.mem.history(limit)
    }

    fn forget_watch(&self, key: &MediaKey) -> Result<()> {
        if self.shared.mem.drop_watch(key) {
            self.shared.request();
        }
        Ok(())
    }

    fn folders(&self) -> Result<Vec<PathBuf>> {
        self.shared.mem.folders()
    }

    fn add_folder(&self, path: PathBuf) -> Result<()> {
        if self.shared.mem.put_folder(&path) {
            self.shared.request();
        }
        Ok(())
    }

    fn remove_folder(&self, path: &Path) -> Result<()> {
        if self.shared.mem.drop_folder(path) {
            self.shared.request();
        }
        Ok(())
    }

    fn setting(&self, name: &str) -> Result<Option<String>> {
        self.shared.mem.setting(name)
    }

    fn set_setting(&self, name: &str, value: &str) -> Result<()> {
        if self.shared.mem.put_setting(name, value) {
            self.shared.request();
        }
        Ok(())
    }

    fn remove_setting(&self, name: &str) -> Result<()> {
        if self.shared.mem.drop_setting(name) {
            self.shared.request();
        }
        Ok(())
    }

    fn settings_with_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        self.shared.mem.settings_with_prefix(prefix)
    }

    fn blob(&self, name: &str) -> Result<Option<Vec<u8>>> {
        check_blob_name(name)?;
        if let Some(bytes) = self.shared.pending_blob(name) {
            return Ok(Some(bytes));
        }
        let path = self.shared.dir.join(BLOB_DIR).join(name);
        match fs::read(&path) {
            Ok(bytes) => {
                let plain = self.shared.lock.open(bytes).ok();
                if plain.is_some() {
                    self.shared.mark_used(&path);
                }
                Ok(plain)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn trim_blobs(&self, prefix: &str, max_bytes: u64) -> Result<u64> {
        if !self.shared.attached.load(Ordering::Acquire) {
            return Ok(0);
        }
        let _writing = if max_bytes == 0 {
            let writing = self
                .shared
                .writing
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            self.shared
                .queue()
                .retain_blobs(|name| !name.starts_with(prefix));
            Some(writing)
        } else {
            self.shared.flush()?;
            None
        };
        let dir = self.shared.dir.join(BLOB_DIR);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e).with_context(|| format!("listing {}", dir.display())),
        };
        let mut files = Vec::new();
        let mut total = 0;
        for entry in entries.flatten() {
            if !entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(prefix))
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_file() {
                total += meta.len();
                files.push((
                    meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    meta.len(),
                    entry.path(),
                ));
            }
        }
        if total <= max_bytes {
            return Ok(0);
        }
        files.sort_by_key(|(used, ..)| *used);
        let goal = max_bytes / 4 * 3;
        let mut freed = 0;
        for (_, len, path) in files {
            if total - freed <= goal {
                break;
            }
            match fs::remove_file(&path) {
                Ok(()) => freed += len,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("removing {}", path.display())),
            }
        }
        Ok(freed)
    }

    fn set_blob(&self, name: &str, bytes: &[u8]) -> Result<()> {
        check_blob_name(name)?;
        if !self.shared.attached.load(Ordering::Acquire) || self.shared.full.load(Ordering::Acquire)
        {
            return Ok(());
        }
        self.shared.request_blob(name, bytes);
        Ok(())
    }

    fn shared(&self, kind: &str, query: &str) -> Option<Vec<u8>> {
        self.common()?.get(kind, query)
    }

    fn share(&self, kind: &str, query: &str, bytes: &[u8]) {
        if let Some(common) = self.common() {
            common.put(kind, query, bytes);
        }
    }

    fn trim_shared(&self, max_bytes: u64) -> u64 {
        self.common().map_or(0, |c| c.trim(max_bytes))
    }

    fn set_sharing(&self, on: bool) {
        self.sharing.store(on, Ordering::Release);
    }

    fn detach(&self) {
        self.shared.detach();
    }

    fn reattach(&self) {
        let _ = fs::create_dir_all(&self.shared.dir);
        self.shared.attached.store(true, Ordering::Release);
        self.shared.request();
        let _ = self.shared.flush();
    }

    fn forget_device(&self) -> Result<()> {
        let shared = &self.shared;
        if matches!(shared.lock, Lock::Plain) {
            bail!("this store has nothing to forget");
        }
        let _writing = shared.writing.lock().unwrap_or_else(|p| p.into_inner());
        if !shared.attached.load(Ordering::Acquire) {
            bail!("plug in the stick before forgetting this device");
        }
        if let Some(credentials) = &shared.credentials {
            let mut saved = credentials.saved.lock().unwrap_or_else(|p| p.into_inner());
            if saved.as_ref() != Some(&None) {
                write_credentials(shared.lock, &credentials.path, None)?;
                *saved = Some(None);
            }
        }
        match fs::remove_dir_all(&shared.dir) {
            Ok(()) =>
            {
                #[cfg(unix)]
                if let Some(parent) = shared.dir.parent() {
                    fs::File::open(parent)?.sync_all()?;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| format!("deleting {}", shared.dir.display()));
            }
        }
        {
            let mut data = shared.mem.data();
            *data = Default::default();
        }
        {
            let mut queue = shared.queue();
            shared.attached.store(false, Ordering::Release);
            queue.written = queue.requested;
            queue.snapshot_dirty = false;
            queue.watch_dirty = false;
            queue.hot_watch.clear();
            queue.clear_blobs();
        }
        shared.done.notify_all();
        shared.set_last_error(None);
        shared.full.store(false, Ordering::Release);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::crypt::{SALT_LEN, derive};
    use crate::machine_id::MachineId;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("mio-filestore-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn keys(byte: u8) -> DeviceKeys {
        derive(
            Some(&MachineId {
                digest: [byte; 32],
                sources: vec!["product_uuid"],
            }),
            &[5u8; SALT_LEN],
        )
    }

    fn record(key: &str) -> WatchRecord {
        WatchRecord {
            key: MediaKey(key.into()),
            title: "進撃の巨人".into(),
            position: 12.5,
            duration: 1400.0,
            updated_at: 9,
        }
    }

    #[test]
    fn blobs_are_sealed_files_and_skipped_while_detached() {
        let dir = TempDir::new("blobs");
        let store = FileStore::open(&dir.0, &keys(3)).unwrap();
        crate::tests::blobs_contract(&store);
        store.set_blob("show-1", b"Sousou no Frieren").unwrap();
        store.flush().unwrap();
        let raw = fs::read(dir.0.join(BLOB_DIR).join("show-1")).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("Frieren"));
        let other = FileStore::open(&dir.0, &keys(4)).unwrap();
        assert_eq!(other.blob("show-1").unwrap(), None);
        store.detach();
        store.set_blob("later", b"x").unwrap();
        assert_eq!(store.blob("later").unwrap(), None);
    }

    #[test]
    fn a_queued_blob_reads_back_at_once_and_the_newest_write_wins() {
        let dir = TempDir::new("blob-queue");
        let store =
            FileStore::open_with(&dir.0, Lock::Sealed(keys(6).key), Duration::from_secs(3600))
                .unwrap();
        store.set_blob("show-1", b"one").unwrap();
        store.set_blob("show-1", b"two").unwrap();
        assert_eq!(store.blob("show-1").unwrap().as_deref(), Some(&b"two"[..]));
        assert!(!dir.0.join(BLOB_DIR).join("show-1").exists());
        store.flush().unwrap();
        assert_eq!(store.blob("show-1").unwrap().as_deref(), Some(&b"two"[..]));
        let other = FileStore::open(&dir.0, &keys(6)).unwrap();
        assert_eq!(other.blob("show-1").unwrap().as_deref(), Some(&b"two"[..]));
    }

    #[test]
    fn dropping_the_store_writes_the_queued_blobs() {
        let dir = TempDir::new("blob-drop");
        {
            let store =
                FileStore::open_with(&dir.0, Lock::Sealed(keys(7).key), Duration::from_secs(3600))
                    .unwrap();
            store.set_blob("art-1", b"picture").unwrap();
        }
        let store = FileStore::open(&dir.0, &keys(7)).unwrap();
        assert_eq!(
            store.blob("art-1").unwrap().as_deref(),
            Some(&b"picture"[..])
        );
    }

    #[test]
    fn one_blob_saved_from_many_threads_stays_readable() {
        let dir = TempDir::new("blob-race");
        let store = FileStore::open(&dir.0, &keys(5)).unwrap();
        std::thread::scope(|s| {
            for i in 0..16u8 {
                let store = &store;
                s.spawn(move || {
                    for _ in 0..20 {
                        store.set_blob("show-1", &[i; 4096]).unwrap();
                    }
                });
            }
        });
        let bytes = store.blob("show-1").unwrap().unwrap();
        assert_eq!(bytes.len(), 4096);
        assert!(bytes.iter().all(|&b| b == bytes[0]));
    }

    #[test]
    fn trimming_drops_the_least_recently_used_blobs_of_a_kind() {
        let dir = TempDir::new("trim");
        let store = FileStore::open(&dir.0, &keys(3)).unwrap();
        let age = |name: &str, days: u64| {
            let at = SystemTime::now() - Duration::from_secs(days * 86_400);
            fs::File::options()
                .write(true)
                .open(dir.0.join(BLOB_DIR).join(name))
                .unwrap()
                .set_modified(at)
                .unwrap();
        };
        for (name, days) in [("art-old", 9), ("art-used", 8), ("art-new", 1)] {
            store.set_blob(name, &[7; 1000]).unwrap();
            store.flush().unwrap();
            age(name, days);
        }
        store.set_blob("show-1", &[1; 5000]).unwrap();
        assert!(store.blob("art-used").unwrap().is_some());
        assert_eq!(store.trim_blobs("art-", 1 << 20).unwrap(), 0);
        assert!(store.trim_blobs("art-", 2900).unwrap() > 0);
        assert_eq!(store.blob("art-old").unwrap(), None);
        assert!(store.blob("art-used").unwrap().is_some());
        assert!(store.blob("art-new").unwrap().is_some());
        assert!(store.blob("show-1").unwrap().is_some());
    }

    #[test]
    fn data_survives_reopen_and_is_not_plain_text() {
        let dir = TempDir::new("reopen");
        let keys = keys(1);
        {
            let store = FileStore::open(&dir.0, &keys).unwrap();
            assert!(store.is_persistent());
            store.save_watch(&record("/mnt/アニメ/ep1.mkv")).unwrap();
            store.add_folder(PathBuf::from("/mnt/anime")).unwrap();
            store.set_setting("wifi.6162", "hunter2-password").unwrap();
        }
        let raw = fs::read(dir.0.join(SEALED_FILE)).unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.contains("hunter2") && !text.contains("anime") && !text.contains("進撃"));
        assert!(
            fs::read_dir(&dir.0)
                .unwrap()
                .flatten()
                .all(|e| !e.file_name().to_string_lossy().ends_with(".tmp"))
        );

        let store = FileStore::open(&dir.0, &keys).unwrap();
        assert!(!store.recovered);
        assert_eq!(
            store
                .watch(&MediaKey("/mnt/アニメ/ep1.mkv".into()))
                .unwrap(),
            Some(record("/mnt/アニメ/ep1.mkv"))
        );
        assert_eq!(store.folders().unwrap(), vec![PathBuf::from("/mnt/anime")]);
        assert_eq!(
            store.setting("wifi.6162").unwrap().as_deref(),
            Some("hunter2-password")
        );
    }

    #[test]
    fn another_machines_key_cannot_read_it_and_the_file_is_kept() {
        let dir = TempDir::new("otherkey");
        {
            let store = FileStore::open(&dir.0, &keys(1)).unwrap();
            store.set_setting("a", "b").unwrap();
        }
        let other = FileStore::open(&dir.0, &keys(2)).unwrap();
        assert!(other.recovered);
        assert_eq!(other.setting("a").unwrap(), None);
        assert!(
            fs::read_dir(&dir.0)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().ends_with(".bad"))
        );
    }

    #[test]
    fn leftover_temp_files_are_removed_on_open() {
        let dir = TempDir::new("leftover");
        fs::create_dir_all(dir.0.join(BLOB_DIR)).unwrap();
        fs::write(dir.0.join("store.bin.1-0.tmp"), b"x").unwrap();
        fs::write(dir.0.join(BLOB_DIR).join("art.1-0.tmp"), b"x").unwrap();
        let _store = FileStore::open(&dir.0, &keys(1)).unwrap();
        assert!(!dir.0.join("store.bin.1-0.tmp").exists());
        assert!(!dir.0.join(BLOB_DIR).join("art.1-0.tmp").exists());
    }

    #[test]
    fn rekeying_moves_the_data_to_the_new_folder_and_key() {
        let old = TempDir::new("rekey-old");
        let new = TempDir::new("rekey-new");
        let _ = fs::remove_dir_all(&new.0);
        {
            let store = FileStore::open(&old.0, &keys(1)).unwrap();
            store.set_setting("a", "b").unwrap();
            store.set_blob("art", b"poster").unwrap();
        }
        rekey(&old.0, &keys(1), &new.0, &keys(2)).unwrap();
        assert!(!old.0.join(BLOB_DIR).exists());
        let before = FileStore::open(&old.0, &keys(1)).unwrap();
        assert_eq!(before.setting("a").unwrap().as_deref(), Some("b"));
        let store = FileStore::open(&new.0, &keys(2)).unwrap();
        assert!(!store.recovered);
        assert_eq!(store.setting("a").unwrap().as_deref(), Some("b"));
        assert_eq!(store.blob("art").unwrap().as_deref(), Some(&b"poster"[..]));
    }

    #[test]
    fn failed_rekey_keeps_the_old_profile_and_its_blobs() {
        let dir = TempDir::new("rekey-failed");
        let old = dir.0.join("old");
        let new = dir.0.join("new");
        {
            let store = FileStore::open(&old, &keys(1)).unwrap();
            store.set_blob("vpn", b"profile").unwrap();
        }
        let corrupt = old.join(BLOB_DIR).join("unreadable");
        fs::write(&corrupt, b"damaged").unwrap();
        assert!(rekey(&old, &keys(1), &new, &keys(2)).is_err());
        assert!(!new.exists());
        assert!(!new.with_extension("moving").exists());
        assert_eq!(fs::read(corrupt).unwrap(), b"damaged");
        let store = FileStore::open(&old, &keys(1)).unwrap();
        assert_eq!(store.blob("vpn").unwrap().as_deref(), Some(&b"profile"[..]));
    }

    #[test]
    fn a_backup_collision_preserves_both_files() {
        let dir = TempDir::new("backup-collision");
        let file = dir.0.join(SEALED_FILE);
        let bad = dir.0.join("store.bin.42.bad");
        fs::write(&file, b"current").unwrap();
        fs::write(&bad, b"previous").unwrap();
        assert!(set_aside(&file, &bad).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"current");
        assert_eq!(fs::read(&bad).unwrap(), b"previous");

        let moved = quarantine(&file, &dir.0, SEALED_FILE, 42).unwrap();
        assert_eq!(moved, "store.bin.43.bad");
        assert!(!file.exists());
        assert_eq!(fs::read(&bad).unwrap(), b"previous");
        assert_eq!(fs::read(dir.0.join(moved)).unwrap(), b"current");
    }

    #[test]
    fn a_damaged_file_is_set_aside() {
        let dir = TempDir::new("damaged");
        fs::write(dir.0.join(SEALED_FILE), b"garbage garbage garbage garbage").unwrap();
        let store = FileStore::open(&dir.0, &keys(1)).unwrap();
        assert!(store.recovered);
        store.set_setting("x", "y").unwrap();
        store.flush().unwrap();
        assert!(FileStore::open(&dir.0, &keys(1)).is_ok_and(|s| s.setting("x").unwrap().is_some()));
    }

    #[test]
    fn a_folder_without_a_store_still_moves() {
        let old = TempDir::new("rekey-empty-old");
        let new = TempDir::new("rekey-empty-new");
        let _ = fs::remove_dir_all(&new.0);
        fs::create_dir_all(old.0.join(BLOB_DIR)).unwrap();
        rekey(&old.0, &keys(1), &new.0, &keys(2)).unwrap();
        assert!(new.0.is_dir());
        assert!(FileStore::open(&new.0, &keys(2)).is_ok_and(|s| !s.recovered));
    }

    #[test]
    fn only_the_newest_damaged_copies_are_kept() {
        let dir = TempDir::new("damaged-many");
        for secs in [10, 20, 30, 40] {
            fs::write(dir.0.join(format!("{SEALED_FILE}.{secs}.bad")), b"old").unwrap();
        }
        fs::write(dir.0.join(SEALED_FILE), b"garbage garbage garbage garbage").unwrap();
        let store = FileStore::open(&dir.0, &keys(1)).unwrap();
        assert!(store.recovered);
        let mut bad: Vec<String> = fs::read_dir(&dir.0)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".bad"))
            .collect();
        bad.sort();
        assert_eq!(bad.len(), 3);
        assert!(!bad.contains(&format!("{SEALED_FILE}.10.bad")));
        assert!(!bad.contains(&format!("{SEALED_FILE}.20.bad")));
    }

    #[test]
    fn a_failed_write_detaches_once_and_keeps_working_in_ram() {
        let dir = TempDir::new("detach");
        let store = FileStore::open(&dir.0, &keys(1)).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        store.set_on_detach(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        store.set_setting("before", "1").unwrap();
        store.flush().unwrap();
        fs::remove_dir_all(&dir.0).unwrap();
        fs::write(&dir.0, b"not a folder any more").unwrap();
        store.set_setting("after", "2").unwrap();
        assert!(store.flush().is_err());
        assert!(store.last_error().is_some());
        assert!(!store.is_persistent());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        store.set_setting("later", "3").unwrap();
        store.detach();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(store.setting("after").unwrap().as_deref(), Some("2"));
        assert_eq!(store.setting("later").unwrap().as_deref(), Some("3"));
        fs::remove_file(&dir.0).unwrap();
        fs::create_dir_all(&dir.0).unwrap();
    }

    #[test]
    fn a_full_stick_is_told_apart_from_a_missing_one() {
        let full =
            anyhow::Error::from(std::io::Error::from_raw_os_error(28)).context("writing the store");
        assert!(out_of_space(&full));
        let gone = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert!(!out_of_space(&gone));
    }

    #[test]
    fn detaching_stops_writes() {
        let dir = TempDir::new("stop");
        let store = FileStore::open(&dir.0, &keys(1)).unwrap();
        store.set_setting("a", "1").unwrap();
        store.flush().unwrap();
        store.detach();
        store.set_setting("b", "2").unwrap();
        store.flush().unwrap();
        let reopened = FileStore::open(&dir.0, &keys(1)).unwrap();
        assert_eq!(reopened.setting("a").unwrap().as_deref(), Some("1"));
        assert_eq!(reopened.setting("b").unwrap(), None);
    }

    #[test]
    fn forgetting_the_device_deletes_its_folder_and_starts_clean() {
        let dir = TempDir::new("forget");
        let machine = dir.0.join("machines").join("abc");
        let store = FileStore::open(&machine, &keys(1)).unwrap();
        store.set_setting("a", "1").unwrap();
        store.flush().unwrap();
        assert!(machine.join(SEALED_FILE).exists());
        store.forget_device().unwrap();
        assert!(!machine.exists());
        assert_eq!(store.setting("a").unwrap(), None);
        store.set_setting("b", "2").unwrap();
        store.flush().unwrap();
        assert!(!machine.join(SEALED_FILE).exists());
    }

    #[test]
    fn forgetting_a_detached_device_leaves_the_profile_intact() {
        let dir = TempDir::new("forget-detached");
        let store = slow(&dir, 1);
        store.set_setting("a", "1").unwrap();
        store.flush().unwrap();
        store.detach();
        assert!(store.forget_device().is_err());
        assert_eq!(store.setting("a").unwrap().as_deref(), Some("1"));
        assert!(dir.0.join(SEALED_FILE).is_file());
    }

    #[test]
    fn a_failed_blob_defers_the_snapshot_until_the_next_flush() {
        let dir = TempDir::new("retry-blob");
        let store = slow(&dir, 1);
        let blocked = dir.0.join(BLOB_DIR).join("episode");
        fs::create_dir_all(&blocked).unwrap();
        store.set_blob("episode", b"metadata").unwrap();
        store.set_setting("resume", "episode").unwrap();
        assert!(store.flush().is_err());
        assert!(!dir.0.join(SEALED_FILE).exists());
        assert_eq!(store.blob("episode").unwrap().unwrap(), b"metadata");
        fs::remove_dir(&blocked).unwrap();
        store.flush().unwrap();
        let reopened = FileStore::open(&dir.0, &keys(1)).unwrap();
        assert_eq!(
            reopened.setting("resume").unwrap().as_deref(),
            Some("episode")
        );
        assert_eq!(reopened.blob("episode").unwrap().unwrap(), b"metadata");
    }

    #[test]
    fn a_legacy_snapshot_cannot_restore_signed_out_accounts() {
        let dir = TempDir::new("legacy-account-restore");
        let profile = dir.0.join("machines/profile");
        let credentials = dir.0.join("credentials/profile");
        let keys = keys(2);
        let store = FileStore::open(&profile, &keys).unwrap();
        store.set_setting(ACCOUNT_SETTING, "old session").unwrap();
        store.flush().unwrap();
        drop(store);
        let backup = fs::read(profile.join(SEALED_FILE)).unwrap();

        let store = FileStore::open_profile(&profile, &keys, credentials.clone()).unwrap();
        assert_eq!(
            store.setting(ACCOUNT_SETTING).unwrap().as_deref(),
            Some("old session")
        );
        let main_store = FileStore::open(&profile, &keys).unwrap();
        assert_eq!(main_store.setting(ACCOUNT_SETTING).unwrap(), None);
        drop(main_store);
        store.remove_setting(ACCOUNT_SETTING).unwrap();
        store.flush().unwrap();
        drop(store);

        fs::write(profile.join(SEALED_FILE), backup).unwrap();
        let restored = FileStore::open_profile(&profile, &keys, credentials).unwrap();
        assert_eq!(restored.setting(ACCOUNT_SETTING).unwrap(), None);
    }

    #[test]
    fn a_plain_folder_refuses_to_forget_and_keeps_its_files() {
        let dir = TempDir::new("plain-forget");
        let store = FileStore::open_plain(&dir.0).unwrap();
        fs::write(dir.0.join("mine.txt"), b"keep").unwrap();
        store.set_setting("a", "1").unwrap();
        store.flush().unwrap();
        assert!(store.forget_device().is_err());
        assert!(dir.0.join("mine.txt").exists());
        assert!(dir.0.join(PLAIN_FILE).exists());
        assert_eq!(store.setting("a").unwrap().as_deref(), Some("1"));
    }

    #[test]
    fn a_plain_folder_reports_a_failed_write_and_keeps_trying() {
        let dir = TempDir::new("plain-error");
        let store = FileStore::open_plain(&dir.0).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        store.set_on_detach(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        fs::remove_dir_all(&dir.0).unwrap();
        fs::write(&dir.0, b"not a folder any more").unwrap();
        store.set_setting("a", "1").unwrap();
        assert!(store.flush().is_err());
        assert!(store.last_error().is_some());
        assert!(store.is_persistent());
        assert!(calls.load(Ordering::SeqCst) >= 1);
        fs::remove_file(&dir.0).unwrap();
        fs::create_dir_all(&dir.0).unwrap();
        store.set_setting("b", "2").unwrap();
        store.flush().unwrap();
        assert_eq!(store.last_error(), None);
        let reopened = FileStore::open_plain(&dir.0).unwrap();
        assert_eq!(reopened.setting("b").unwrap().as_deref(), Some("2"));
    }

    fn slow(dir: &TempDir, byte: u8) -> FileStore {
        FileStore::open_with(
            &dir.0,
            Lock::Sealed(keys(byte).key),
            Duration::from_secs(30),
        )
        .unwrap()
    }

    #[test]
    fn a_burst_of_changes_is_one_write() {
        let dir = TempDir::new("coalesce");
        let store = slow(&dir, 1);
        for i in 0..200 {
            store.set_setting("volume", &i.to_string()).unwrap();
            store
                .save_watch(&record(&format!("/ep{}.mkv", i % 7)))
                .unwrap();
        }
        assert_eq!(store.writes(), 0);
        store.flush().unwrap();
        assert_eq!(store.writes(), 1);
        store.flush().unwrap();
        assert_eq!(store.writes(), 1);
    }

    #[test]
    fn unchanged_values_cost_nothing() {
        let dir = TempDir::new("unchanged");
        let store = slow(&dir, 1);
        store.set_setting("a", "1").unwrap();
        store.add_folder(PathBuf::from("/m")).unwrap();
        store.save_watch(&record("/x.mkv")).unwrap();
        store.flush().unwrap();
        assert_eq!(store.writes(), 1);
        store.set_setting("a", "1").unwrap();
        store.add_folder(PathBuf::from("/m")).unwrap();
        store.save_watch(&record("/x.mkv")).unwrap();
        store.remove_setting("missing").unwrap();
        store.forget_watch(&MediaKey("/none".into())).unwrap();
        store.flush().unwrap();
        assert_eq!(store.writes(), 1);
    }

    #[test]
    fn dropping_the_store_flushes_what_is_pending() {
        let dir = TempDir::new("drop");
        {
            let store = slow(&dir, 1);
            store.set_setting("last", "words").unwrap();
            store.add_folder(PathBuf::from("/m")).unwrap();
            assert!(!dir.0.join(SEALED_FILE).exists());
        }
        let store = FileStore::open(&dir.0, &keys(1)).unwrap();
        assert_eq!(store.setting("last").unwrap().as_deref(), Some("words"));
        assert_eq!(store.folders().unwrap(), vec![PathBuf::from("/m")]);
    }

    #[test]
    fn the_newest_snapshot_wins() {
        let dir = TempDir::new("newest");
        let store =
            FileStore::open_with(&dir.0, Lock::Sealed(keys(1).key), Duration::from_millis(1))
                .unwrap();
        std::thread::scope(|s| {
            for t in 0..4 {
                let store = &store;
                s.spawn(move || {
                    for i in 0..100 {
                        store.set_setting(&format!("t{t}"), &i.to_string()).unwrap();
                    }
                });
            }
        });
        store.set_setting("final", "yes").unwrap();
        store.set_setting("final", "newest").unwrap();
        drop(store);
        let reopened = FileStore::open(&dir.0, &keys(1)).unwrap();
        for t in 0..4 {
            assert_eq!(
                reopened.setting(&format!("t{t}")).unwrap().as_deref(),
                Some("99")
            );
        }
        assert_eq!(
            reopened.setting("final").unwrap().as_deref(),
            Some("newest")
        );
    }

    #[test]
    fn a_failed_write_is_reported_to_flush_and_last_error() {
        let dir = TempDir::new("failure");
        let store = slow(&dir, 1);
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        store.set_on_detach(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        store.set_setting("a", "1").unwrap();
        store.flush().unwrap();
        assert_eq!(store.last_error(), None);
        fs::remove_dir_all(&dir.0).unwrap();
        fs::write(&dir.0, b"not a folder any more").unwrap();
        store.set_setting("b", "2").unwrap();
        assert!(store.flush().is_err());
        assert!(store.last_error().is_some());
        assert!(!store.is_persistent());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(store.setting("b").unwrap().as_deref(), Some("2"));
        drop(store);
        fs::remove_file(&dir.0).unwrap();
        fs::create_dir_all(&dir.0).unwrap();
    }

    #[test]
    fn reattaching_writes_again_and_a_pulled_stick_stays_quiet() {
        let dir = TempDir::new("reattach");
        let store = slow(&dir, 1);
        store.set_setting("a", "1").unwrap();
        store.flush().unwrap();
        store.detach();
        store.set_setting("b", "2").unwrap();
        let writes = store.writes();
        store.flush().unwrap();
        assert_eq!(store.writes(), writes);
        store.reattach();
        assert!(store.is_persistent());
        drop(store);
        let reopened = FileStore::open(&dir.0, &keys(1)).unwrap();
        assert_eq!(reopened.setting("b").unwrap().as_deref(), Some("2"));
    }

    #[test]
    fn it_honours_the_store_contract() {
        let dir = TempDir::new("contract");
        let store = FileStore::open(&dir.0, &keys(1)).unwrap();
        crate::tests::run_all(&store);
    }

    #[test]
    fn a_plain_folder_honours_the_store_contract() {
        let dir = TempDir::new("plain-contract");
        let store = FileStore::open_plain(&dir.0).unwrap();
        crate::tests::run_all(&store);
        crate::tests::blobs_contract(&store);
    }

    #[test]
    fn a_plain_folder_is_readable_json_that_survives_reopen() {
        let dir = TempDir::new("plain");
        {
            let store = FileStore::open_plain(&dir.0).unwrap();
            store.save_watch(&record("/mnt/ep1.mkv")).unwrap();
            store.set_setting("developer_mode", "on").unwrap();
            store.set_blob("show-1", b"{}").unwrap();
        }
        assert!(!dir.0.join(SEALED_FILE).exists());
        let raw = fs::read_to_string(dir.0.join(PLAIN_FILE)).unwrap();
        let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(json["settings"]["developer_mode"], "on");
        assert_eq!(
            fs::read(dir.0.join(BLOB_DIR).join("show-1")).unwrap(),
            b"{}"
        );

        fs::write(
            dir.0.join(PLAIN_FILE),
            r#"{"watch":[],"folders":["/media"],"settings":{"a":"1"}}"#,
        )
        .unwrap();
        let store = FileStore::open_plain(&dir.0).unwrap();
        assert_eq!(store.setting("a").unwrap().as_deref(), Some("1"));
        assert_eq!(store.folders().unwrap(), vec![PathBuf::from("/media")]);
    }

    #[test]
    fn hot_watch_updates_write_small_overlay_and_fold_on_snapshot() {
        let dir = TempDir::new("hot-watch-overlay");
        let keys = keys(7);
        let store = FileStore::open_with(&dir.0, Lock::Sealed(keys.key), Duration::ZERO).unwrap();
        for i in 0..200 {
            let mut r = record(&format!("/mnt/show/ep{i:03}.mkv"));
            r.updated_at = i as i64;
            store.save_watch(&r).unwrap();
        }
        store.flush().unwrap();
        let snap_before = fs::read(dir.0.join(SEALED_FILE)).unwrap();
        assert!(snap_before.len() > 10_000);
        assert!(!dir.0.join(SEALED_WATCH_FILE).exists());

        let mut updated = record("/mnt/show/ep001.mkv");
        updated.position = 777.0;
        updated.updated_at = 999;
        store.save_watch(&updated).unwrap();
        store.flush().unwrap();

        let overlay = fs::read(dir.0.join(SEALED_WATCH_FILE)).unwrap();
        assert!(overlay.len() < 512, "overlay was {} bytes", overlay.len());
        assert_eq!(fs::read(dir.0.join(SEALED_FILE)).unwrap(), snap_before);
        drop(store);

        let reopened = FileStore::open(&dir.0, &keys).unwrap();
        assert_eq!(
            reopened.watch(&updated.key).unwrap().unwrap().position,
            777.0
        );
        reopened.set_setting("fold", "now").unwrap();
        reopened.flush().unwrap();
        assert!(!dir.0.join(SEALED_WATCH_FILE).exists());
        drop(reopened);

        let after_fold = FileStore::open(&dir.0, &keys).unwrap();
        assert_eq!(
            after_fold.watch(&updated.key).unwrap().unwrap().position,
            777.0
        );
    }
}
