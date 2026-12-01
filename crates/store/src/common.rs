use std::collections::HashMap;
use std::fs;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use anyhow::{Context, Result};

use crate::crypt::{self, Salt};

const ROUNDS: u32 = 20_000;
const REMEMBERED: usize = 512;
const NAME_LEN: usize = 32;

#[derive(Clone, Copy)]
struct Derived {
    name: [u8; NAME_LEN],
    key: [u8; 32],
}

impl Derived {
    fn file(&self) -> String {
        self.name.iter().map(|b| format!("{b:02x}")).collect()
    }
}

struct Inner {
    dir: PathBuf,
    salt: Salt,
    rounds: NonZeroU32,
    derived: Mutex<HashMap<String, Derived>>,
}

impl Inner {
    fn derive(&self, kind: &str, query: &str) -> Derived {
        let input = format!("{kind}\0{query}");
        if let Some(found) = self.lock().get(&input) {
            return *found;
        }
        let mut out = [0u8; NAME_LEN + 32];
        ring::pbkdf2::derive(
            ring::pbkdf2::PBKDF2_HMAC_SHA256,
            self.rounds,
            &self.salt,
            input.as_bytes(),
            &mut out,
        );
        let mut derived = Derived {
            name: [0; NAME_LEN],
            key: [0; 32],
        };
        derived.name.copy_from_slice(&out[..NAME_LEN]);
        derived.key.copy_from_slice(&out[NAME_LEN..]);
        let mut map = self.lock();
        if map.len() >= REMEMBERED
            && let Some(old) = map.keys().next().cloned()
        {
            map.remove(&old);
        }
        map.insert(input, derived);
        derived
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Derived>> {
        self.derived.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, kind: &str, query: &str) -> Option<Vec<u8>> {
        let derived = self.derive(kind, query);
        let bytes = fs::read(self.dir.join(derived.file())).ok()?;
        crypt::open(&derived.key, &bytes).ok()
    }

    fn put(&self, kind: &str, query: &str, plain: &[u8]) -> Result<()> {
        let derived = self.derive(kind, query);
        if !self.dir.is_dir() {
            fs::create_dir(&self.dir)
                .with_context(|| format!("creating {}", self.dir.display()))?;
        }
        let sealed = crypt::seal(&derived.key, plain)?;
        crypt::write_atomic(&self.dir.join(derived.file()), &sealed)
    }
}

enum Job {
    Put(String, String, Vec<u8>),
    Flush(Sender<()>),
}

#[derive(Clone)]
pub struct CommonCache {
    inner: Arc<Inner>,
    jobs: Arc<Mutex<Option<SyncSender<Job>>>>,
}

impl CommonCache {
    pub fn new(dir: &Path, salt: &Salt) -> Self {
        Self::with_rounds(dir, salt, ROUNDS)
    }

    fn with_rounds(dir: &Path, salt: &Salt, rounds: u32) -> Self {
        Self {
            inner: Arc::new(Inner {
                dir: dir.to_path_buf(),
                salt: *salt,
                rounds: NonZeroU32::new(rounds.max(1)).expect("at least one round"),
                derived: Mutex::new(HashMap::new()),
            }),
            jobs: Arc::new(Mutex::new(None)),
        }
    }

    fn sender(&self) -> Option<SyncSender<Job>> {
        const QUEUE_CAP: usize = 128;
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tx) = jobs.as_ref() {
            return Some(tx.clone());
        }
        let (tx, rx) = sync_channel::<Job>(QUEUE_CAP);
        let inner = self.inner.clone();
        std::thread::Builder::new()
            .name("store-common".into())
            .spawn(move || {
                let mut failed = false;
                for job in rx {
                    match job {
                        Job::Put(kind, query, bytes) => match inner.put(&kind, &query, &bytes) {
                            Ok(()) => failed = false,
                            Err(e) if !failed => {
                                failed = true;
                                eprintln!("mio: cannot write the shared cache: {e:#}");
                            }
                            Err(_) => {}
                        },
                        Job::Flush(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            })
            .ok()?;
        *jobs = Some(tx.clone());
        Some(tx)
    }

    pub fn get(&self, kind: &str, query: &str) -> Option<Vec<u8>> {
        self.inner.get(kind, query)
    }

    pub fn put(&self, kind: &str, query: &str, bytes: &[u8]) {
        if let Some(tx) = self.sender() {
            let _ = tx.try_send(Job::Put(kind.into(), query.into(), bytes.to_vec()));
        }
    }

    pub fn flush(&self) {
        let Some(tx) = self.sender() else { return };
        let (done, wait) = channel();
        if tx.send(Job::Flush(done)).is_ok() {
            let _ = wait.recv();
        }
    }

    pub fn trim(&self, max_bytes: u64) -> u64 {
        let Ok(entries) = fs::read_dir(&self.inner.dir) else {
            return 0;
        };
        let mut files = Vec::new();
        let mut total = 0;
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().ends_with(".tmp") {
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
        files.sort();
        let mut freed = 0;
        for (_, len, path) in files {
            if total <= max_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total -= len;
                freed += len;
            }
        }
        freed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "mio-common-{name}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut out: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| {
                (
                    e.file_name().to_string_lossy().into_owned(),
                    fs::read(e.path()).unwrap(),
                )
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn another_machine_finds_an_entry_only_by_the_same_query() {
        let dir = TempDir::new("query");
        let salt = [7u8; 32];
        let one = CommonCache::with_rounds(&dir.0, &salt, 10);
        one.put("q", "sousou no frieren#1", b"{\"id\":154587}");
        one.flush();
        let other = CommonCache::with_rounds(&dir.0, &salt, 10);
        assert_eq!(
            other.get("q", "sousou no frieren#1").as_deref(),
            Some(&b"{\"id\":154587}"[..])
        );
        assert_eq!(other.get("q", "sousou no frieren#2"), None);
        assert_eq!(other.get("b", "sousou no frieren#1"), None);
    }

    #[test]
    fn a_detached_stick_gets_no_shared_folder_back() {
        let dir = TempDir::new("detached");
        let shared = dir.0.join("mio").join("shared");
        let cache = CommonCache::with_rounds(&shared, &[1; 32], 10);
        cache.put("q", "late", b"x");
        cache.flush();
        assert!(!dir.0.exists());
        fs::create_dir_all(dir.0.join("mio")).unwrap();
        cache.put("q", "back", b"y");
        cache.flush();
        assert_eq!(cache.get("q", "back").as_deref(), Some(&b"y"[..]));
    }

    #[test]
    fn the_files_name_and_hold_nothing_readable() {
        let dir = TempDir::new("opaque");
        let cache = CommonCache::with_rounds(&dir.0, &[1; 32], 10);
        cache.put("q", "kizumonogatari", b"Kizumonogatari Tekketsu-hen");
        cache.flush();
        let listed = files(&dir.0);
        assert_eq!(listed.len(), 1);
        let (name, bytes) = &listed[0];
        assert_eq!(name.len(), NAME_LEN * 2);
        assert!(!name.contains("kizu"));
        assert!(!String::from_utf8_lossy(bytes).contains("Kizu"));
        let elsewhere = CommonCache::with_rounds(&dir.0, &[2; 32], 10);
        assert_eq!(elsewhere.get("q", "kizumonogatari"), None);
    }

    #[test]
    fn a_damaged_entry_reads_as_missing_and_trim_drops_the_oldest() {
        let dir = TempDir::new("trim");
        let cache = CommonCache::with_rounds(&dir.0, &[3; 32], 10);
        cache.put("q", "a", &[0; 100]);
        cache.flush();
        let name = cache.inner.derive("q", "a").file();
        let mut bytes = fs::read(dir.0.join(&name)).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(dir.0.join(&name), bytes).unwrap();
        assert_eq!(cache.get("q", "a"), None);
        std::thread::sleep(std::time::Duration::from_millis(20));
        cache.put("q", "b", &[0; 100]);
        cache.flush();
        assert!(cache.trim(200) > 0);
        assert_eq!(cache.get("q", "b").map(|b| b.len()), Some(100));
        assert_eq!(files(&dir.0).len(), 1);
    }
}
