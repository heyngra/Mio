use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use mio_core::media::MediaKey;
use serde::{Deserialize, Serialize};

use crate::crypt::{self, DeviceKeys};
use crate::{MemoryStore, Store, WatchRecord, check_blob_name};

const FILE_NAME: &str = "store.bin";
const BLOB_DIR: &str = "cache";
const MARK_USED_AFTER: Duration = Duration::from_secs(86_400);
const WRITE_DELAY: Duration = Duration::from_millis(250);

#[derive(Deserialize, Default)]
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

#[derive(Default)]
struct Queue {
    requested: u64,
    written: u64,
    urgent: usize,
    shutdown: bool,
    dead: bool,
}

struct Shared {
    dir: PathBuf,
    key: [u8; 32],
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

pub struct SecureStore {
    shared: Arc<Shared>,
    writer: Option<JoinHandle<()>>,
    pub recovered: bool,
}

impl SecureStore {
    pub fn open(dir: &Path, keys: &DeviceKeys) -> Result<Self> {
        Self::open_with_delay(dir, keys, WRITE_DELAY)
    }

    fn open_with_delay(dir: &Path, keys: &DeviceKeys, delay: Duration) -> Result<Self> {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let file = dir.join(FILE_NAME);
        let mem = MemoryStore::new();
        let mut recovered = false;
        match fs::read(&file) {
            Ok(bytes) => match crypt::open(&keys.key, &bytes)
                .and_then(|plain| Ok(serde_json::from_slice::<Snapshot>(&plain)?))
            {
                Ok(snapshot) => restore(&mem, snapshot),
                Err(e) => {
                    eprintln!(
                        "mio: {}: {e:#}; starting empty and keeping the old file as store.bad",
                        file.display()
                    );
                    let _ = fs::rename(&file, dir.join("store.bad"));
                    recovered = true;
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
        }
        let shared = Arc::new(Shared {
            dir: dir.to_path_buf(),
            key: keys.key,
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
        let worker = shared.clone();
        let writer = std::thread::Builder::new()
            .name("store-writer".into())
            .spawn(move || worker.run())
            .context("starting the store writer")?;
        Ok(Self {
            shared,
            writer: Some(writer),
            recovered,
        })
    }

    pub fn set_on_detach(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self.shared.hook() = Some(Box::new(hook));
    }

    pub fn writes(&self) -> u64 {
        self.shared.writes.load(Ordering::Acquire)
    }
}

impl Drop for SecureStore {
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
        self.dir.join(FILE_NAME)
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
        if !self.attached.load(Ordering::Acquire) {
            return;
        }
        self.queue().requested += 1;
        self.wake.notify_one();
    }

    fn flush(&self) -> Result<()> {
        let mut queue = self.queue();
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
            let target = queue.requested;
            drop(queue);
            self.write_snapshot();
            let mut queue = self.queue();
            queue.written = queue.written.max(target);
            self.done.notify_all();
        }
    }

    fn write_snapshot(&self) {
        if !self.attached.load(Ordering::Acquire) {
            return;
        }
        let _writing = self.writing.lock().unwrap_or_else(|p| p.into_inner());
        let result = snapshot_json(&self.mem)
            .and_then(|plain| crypt::seal(&self.key, &plain))
            .and_then(|sealed| crypt::write_atomic(&self.file(), &sealed));
        self.writes.fetch_add(1, Ordering::AcqRel);
        match result {
            Ok(()) => {
                self.set_last_error(None);
                if self.full.swap(false, Ordering::AcqRel) {
                    self.notify();
                }
            }
            Err(e) if out_of_space(&e) => {
                eprintln!("mio: cannot save to the stick, it is full: {e:#}");
                self.set_last_error(Some(format!("{e:#}")));
                if !self.full.swap(true, Ordering::AcqRel) {
                    self.notify();
                }
            }
            Err(e) => {
                eprintln!("mio: cannot save to the stick: {e:#}");
                self.set_last_error(Some(format!("{e:#}")));
                self.detach();
            }
        }
    }

    fn notify(&self) {
        if let Some(hook) = self.hook().as_ref() {
            hook();
        }
    }

    fn detach(&self) {
        if self.attached.swap(false, Ordering::AcqRel)
            && let Some(hook) = self.hook().as_ref()
        {
            hook();
        }
    }
}

pub fn out_of_space(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
            io.kind() == std::io::ErrorKind::StorageFull || io.raw_os_error() == Some(28)
        })
    })
}

fn snapshot_json(mem: &MemoryStore) -> Result<Vec<u8>> {
    let data = mem.data();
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
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect(),
    };
    Ok(serde_json::to_vec(&snapshot)?)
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

impl Store for SecureStore {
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
        self.shared.flush()
    }

    fn last_error(&self) -> Option<String> {
        self.shared.last_error()
    }

    fn watch(&self, key: &MediaKey) -> Result<Option<WatchRecord>> {
        self.shared.mem.watch(key)
    }

    fn save_watch(&self, record: &WatchRecord) -> Result<()> {
        if self.shared.mem.put_watch(record) {
            self.shared.request();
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
        let path = self.shared.dir.join(BLOB_DIR).join(name);
        match fs::read(&path) {
            Ok(bytes) => {
                let plain = crypt::open(&self.shared.key, &bytes).ok();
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
            if fs::remove_file(&path).is_ok() {
                freed += len;
            }
        }
        Ok(freed)
    }

    fn set_blob(&self, name: &str, bytes: &[u8]) -> Result<()> {
        check_blob_name(name)?;
        if !self.shared.attached.load(Ordering::Acquire) {
            return Ok(());
        }
        let sealed = crypt::seal(&self.shared.key, bytes)?;
        crypt::write_atomic(&self.shared.dir.join(BLOB_DIR).join(name), &sealed)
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
        let _writing = shared.writing.lock().unwrap_or_else(|p| p.into_inner());
        {
            let mut data = shared.mem.data();
            *data = Default::default();
        }
        {
            let mut queue = shared.queue();
            queue.written = queue.requested;
        }
        shared.done.notify_all();
        if shared.attached.load(Ordering::Acquire) {
            match fs::remove_dir_all(&shared.dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(e).with_context(|| format!("deleting {}", shared.dir.display()));
                }
            }
        }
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
                std::env::temp_dir().join(format!("mio-secure-{name}-{}", std::process::id()));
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
        let store = SecureStore::open(&dir.0, &keys(3)).unwrap();
        crate::tests::blobs_contract(&store);
        store.set_blob("show-1", b"Sousou no Frieren").unwrap();
        let raw = fs::read(dir.0.join(BLOB_DIR).join("show-1")).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("Frieren"));
        let other = SecureStore::open(&dir.0, &keys(4)).unwrap();
        assert_eq!(other.blob("show-1").unwrap(), None);
        store.detach();
        store.set_blob("later", b"x").unwrap();
        assert_eq!(store.blob("later").unwrap(), None);
    }

    #[test]
    fn one_blob_saved_from_many_threads_stays_readable() {
        let dir = TempDir::new("blob-race");
        let store = SecureStore::open(&dir.0, &keys(5)).unwrap();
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
        let store = SecureStore::open(&dir.0, &keys(3)).unwrap();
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
            let store = SecureStore::open(&dir.0, &keys).unwrap();
            assert!(store.is_persistent());
            store.save_watch(&record("/mnt/アニメ/ep1.mkv")).unwrap();
            store.add_folder(PathBuf::from("/mnt/anime")).unwrap();
            store.set_setting("wifi.6162", "hunter2-password").unwrap();
        }
        let raw = fs::read(dir.0.join(FILE_NAME)).unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.contains("hunter2") && !text.contains("anime") && !text.contains("進撃"));
        assert!(
            fs::read_dir(&dir.0)
                .unwrap()
                .flatten()
                .all(|e| !e.file_name().to_string_lossy().ends_with(".tmp"))
        );

        let store = SecureStore::open(&dir.0, &keys).unwrap();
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
            let store = SecureStore::open(&dir.0, &keys(1)).unwrap();
            store.set_setting("a", "b").unwrap();
        }
        let other = SecureStore::open(&dir.0, &keys(2)).unwrap();
        assert!(other.recovered);
        assert_eq!(other.setting("a").unwrap(), None);
        assert!(dir.0.join("store.bad").exists());
    }

    #[test]
    fn a_damaged_file_is_set_aside() {
        let dir = TempDir::new("damaged");
        fs::write(dir.0.join(FILE_NAME), b"garbage garbage garbage garbage").unwrap();
        let store = SecureStore::open(&dir.0, &keys(1)).unwrap();
        assert!(store.recovered);
        store.set_setting("x", "y").unwrap();
        store.flush().unwrap();
        assert!(
            SecureStore::open(&dir.0, &keys(1)).is_ok_and(|s| s.setting("x").unwrap().is_some())
        );
    }

    #[test]
    fn a_failed_write_detaches_once_and_keeps_working_in_ram() {
        let dir = TempDir::new("detach");
        let store = SecureStore::open(&dir.0, &keys(1)).unwrap();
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
        let store = SecureStore::open(&dir.0, &keys(1)).unwrap();
        store.set_setting("a", "1").unwrap();
        store.flush().unwrap();
        store.detach();
        store.set_setting("b", "2").unwrap();
        store.flush().unwrap();
        let reopened = SecureStore::open(&dir.0, &keys(1)).unwrap();
        assert_eq!(reopened.setting("a").unwrap().as_deref(), Some("1"));
        assert_eq!(reopened.setting("b").unwrap(), None);
    }

    #[test]
    fn forgetting_the_device_deletes_its_folder_and_starts_clean() {
        let dir = TempDir::new("forget");
        let machine = dir.0.join("machines").join("abc");
        let store = SecureStore::open(&machine, &keys(1)).unwrap();
        store.set_setting("a", "1").unwrap();
        store.flush().unwrap();
        assert!(machine.join(FILE_NAME).exists());
        store.forget_device().unwrap();
        assert!(!machine.exists());
        assert_eq!(store.setting("a").unwrap(), None);
        store.set_setting("b", "2").unwrap();
        store.flush().unwrap();
        assert!(machine.join(FILE_NAME).exists());
    }

    fn slow(dir: &TempDir, byte: u8) -> SecureStore {
        SecureStore::open_with_delay(&dir.0, &keys(byte), Duration::from_secs(30)).unwrap()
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
    fn callers_do_not_wait_for_the_disk() {
        let dir = TempDir::new("nowait");
        let store = slow(&dir, 1);
        for i in 0..500 {
            store.set_setting("k", &i.to_string()).unwrap();
        }
        assert!(!dir.0.join(FILE_NAME).exists());
    }

    #[test]
    fn dropping_the_store_flushes_what_is_pending() {
        let dir = TempDir::new("drop");
        {
            let store = slow(&dir, 1);
            store.set_setting("last", "words").unwrap();
            store.add_folder(PathBuf::from("/m")).unwrap();
            assert!(!dir.0.join(FILE_NAME).exists());
        }
        let store = SecureStore::open(&dir.0, &keys(1)).unwrap();
        assert_eq!(store.setting("last").unwrap().as_deref(), Some("words"));
        assert_eq!(store.folders().unwrap(), vec![PathBuf::from("/m")]);
    }

    #[test]
    fn the_newest_snapshot_wins() {
        let dir = TempDir::new("newest");
        let store =
            SecureStore::open_with_delay(&dir.0, &keys(1), Duration::from_millis(1)).unwrap();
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
        let reopened = SecureStore::open(&dir.0, &keys(1)).unwrap();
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
        let reopened = SecureStore::open(&dir.0, &keys(1)).unwrap();
        assert_eq!(reopened.setting("b").unwrap().as_deref(), Some("2"));
    }

    #[test]
    fn it_honours_the_store_contract() {
        let dir = TempDir::new("contract");
        let store = SecureStore::open(&dir.0, &keys(1)).unwrap();
        crate::tests::run_all(&store);
    }
}
