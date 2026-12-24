use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, RwLockReadGuard};

use anyhow::Result;
use mio_core::media::MediaKey;
use mio_core::resume::{Progress, ResumeState, classify};

use crate::{Store, WatchRecord};

#[derive(Default)]
struct Aliases {
    forward: HashMap<String, String>,
    back: HashMap<String, String>,
}

impl Aliases {
    fn from_pairs(pairs: impl IntoIterator<Item = (MediaKey, MediaKey)>) -> Self {
        let mut next = Self::default();
        for (file, episode) in pairs {
            next.back
                .entry(episode.0.clone())
                .or_insert_with(|| file.0.clone());
            next.forward.insert(file.0, episode.0);
        }
        next
    }

    fn episode_key(&self, key: &MediaKey) -> MediaKey {
        self.forward
            .get(&key.0)
            .map_or_else(|| key.clone(), |k| MediaKey(k.clone()))
    }

    fn file_key(&self, key: &MediaKey) -> MediaKey {
        self.back
            .get(&key.0)
            .map_or_else(|| key.clone(), |k| MediaKey(k.clone()))
    }
}

pub struct AliasStore {
    inner: Arc<dyn Store>,
    aliases: RwLock<Aliases>,
}

impl AliasStore {
    pub fn new(inner: Arc<dyn Store>) -> Self {
        Self {
            inner,
            aliases: RwLock::default(),
        }
    }

    pub fn inner(&self) -> &Arc<dyn Store> {
        &self.inner
    }

    pub fn set_aliases(&self, pairs: impl IntoIterator<Item = (MediaKey, MediaKey)>) -> bool {
        let next = Aliases::from_pairs(pairs);
        let mut current = self.aliases.write().unwrap_or_else(|p| p.into_inner());
        let changed = current.forward != next.forward;
        *current = next;
        changed
    }

    pub fn align(
        &self,
        pairs: impl IntoIterator<Item = (MediaKey, MediaKey)>,
    ) -> Result<Option<usize>> {
        let pairs: Vec<(MediaKey, MediaKey)> = pairs.into_iter().collect();
        let next = Aliases::from_pairs(pairs.iter().cloned());
        let mut current = self.aliases.write().unwrap_or_else(|p| p.into_inner());
        if current.forward == next.forward {
            return Ok(None);
        }
        let moved = migrate(&*self.inner, &pairs)?;
        *current = next;
        Ok(Some(moved))
    }

    pub fn same(&self, a: &MediaKey, b: &MediaKey) -> bool {
        let mapping = self.mapping();
        a == b || mapping.episode_key(a) == mapping.episode_key(b)
    }

    fn mapping(&self) -> RwLockReadGuard<'_, Aliases> {
        self.aliases.read().unwrap_or_else(|p| p.into_inner())
    }
}

impl Store for AliasStore {
    fn is_persistent(&self) -> bool {
        self.inner.is_persistent()
    }

    fn data_dir(&self) -> Option<std::path::PathBuf> {
        self.inner.data_dir()
    }

    fn watch(&self, key: &MediaKey) -> Result<Option<WatchRecord>> {
        let mapping = self.mapping();
        let episode = self.inner.watch(&mapping.episode_key(key))?;
        let own = self.inner.watch(key)?;
        let record = match (episode, own) {
            (Some(e), Some(o)) => Some(if o.updated_at > e.updated_at { o } else { e }),
            (e, o) => e.or(o),
        };
        Ok(record.map(|mut r| {
            r.key = key.clone();
            r
        }))
    }

    fn save_watch(&self, record: &WatchRecord) -> Result<()> {
        let mapping = self.mapping();
        let mut record = record.clone();
        record.key = mapping.episode_key(&record.key);
        self.inner.save_watch(&record)
    }

    fn history(&self, limit: usize) -> Result<Vec<WatchRecord>> {
        let mapping = self.mapping();
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for mut record in self
            .inner
            .history(limit.saturating_mul(2).saturating_add(8))?
        {
            record.key = mapping.file_key(&record.key);
            if seen.insert(record.key.0.clone()) {
                out.push(record);
            }
        }
        out.truncate(limit);
        Ok(out)
    }

    fn forget_watch(&self, key: &MediaKey) -> Result<()> {
        let mapping = self.mapping();
        self.inner.forget_watch(&mapping.episode_key(key))?;
        self.inner.forget_watch(key)
    }

    fn folders(&self) -> Result<Vec<PathBuf>> {
        self.inner.folders()
    }

    fn add_folder(&self, path: PathBuf) -> Result<()> {
        self.inner.add_folder(path)
    }

    fn remove_folder(&self, path: &Path) -> Result<()> {
        self.inner.remove_folder(path)
    }

    fn setting(&self, name: &str) -> Result<Option<String>> {
        self.inner.setting(name)
    }

    fn set_setting(&self, name: &str, value: &str) -> Result<()> {
        self.inner.set_setting(name, value)
    }

    fn remove_setting(&self, name: &str) -> Result<()> {
        self.inner.remove_setting(name)
    }

    fn settings_with_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        self.inner.settings_with_prefix(prefix)
    }

    fn is_full(&self) -> bool {
        self.inner.is_full()
    }

    fn flush(&self) -> Result<()> {
        self.inner.flush()
    }

    fn flush_and_detach(&self) -> Result<()> {
        self.inner.flush_and_detach()
    }

    fn last_error(&self) -> Option<String> {
        self.inner.last_error()
    }

    fn detach(&self) {
        self.inner.detach();
    }

    fn reattach(&self) {
        self.inner.reattach();
    }

    fn blob(&self, name: &str) -> Result<Option<Vec<u8>>> {
        self.inner.blob(name)
    }

    fn set_blob(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.inner.set_blob(name, bytes)
    }

    fn trim_blobs(&self, prefix: &str, max_bytes: u64) -> Result<u64> {
        self.inner.trim_blobs(prefix, max_bytes)
    }

    fn shared(&self, kind: &str, query: &str) -> Option<Vec<u8>> {
        self.inner.shared(kind, query)
    }

    fn share(&self, kind: &str, query: &str, bytes: &[u8]) {
        self.inner.share(kind, query, bytes)
    }

    fn trim_shared(&self, max_bytes: u64) -> u64 {
        self.inner.trim_shared(max_bytes)
    }

    fn set_sharing(&self, on: bool) {
        self.inner.set_sharing(on)
    }

    fn forget_device(&self) -> Result<()> {
        self.inner.forget_device()
    }
}

fn watched(record: &WatchRecord) -> bool {
    classify(Some(Progress {
        position: record.position,
        duration: record.duration,
    })) == ResumeState::Watched
}

pub fn merge(old: &WatchRecord, new: &WatchRecord) -> WatchRecord {
    let (newest, other) = if old.updated_at > new.updated_at {
        (old, new)
    } else {
        (new, old)
    };
    let mut merged = newest.clone();
    if classify(Some(Progress {
        position: newest.position,
        duration: newest.duration,
    })) == ResumeState::Unwatched
        && watched(other)
    {
        merged.position = other.position;
        merged.duration = other.duration;
    }
    merged.updated_at = old.updated_at.max(new.updated_at);
    merged
}

pub fn migrate(store: &dyn Store, moves: &[(MediaKey, MediaKey)]) -> Result<usize> {
    let mut moved = 0;
    for (old_key, new_key) in moves {
        if old_key == new_key {
            continue;
        }
        let Some(old) = store.watch(old_key)? else {
            continue;
        };
        let merged = match store.watch(new_key)? {
            Some(new) => merge(
                &old,
                &WatchRecord {
                    key: new_key.clone(),
                    ..new
                },
            ),
            None => old,
        };
        store.save_watch(&WatchRecord {
            key: new_key.clone(),
            ..merged
        })?;
        store.forget_watch(old_key)?;
        moved += 1;
    }
    Ok(moved)
}

fn moved_path(path: &str, old: &str, new: &str) -> Option<String> {
    let rest = path.strip_prefix(old)?;
    (rest.is_empty() || rest.starts_with('/')).then(|| format!("{new}{rest}"))
}

pub fn move_folder(store: &dyn Store, old: &Path, new: &Path) -> Result<usize> {
    if old == new {
        return Ok(0);
    }
    let moves: Vec<(MediaKey, MediaKey)> = store
        .history(usize::MAX)?
        .into_iter()
        .filter_map(|r| {
            let path = r.key.to_path();
            let rest = path.strip_prefix(old).ok()?;
            let to = if rest.as_os_str().is_empty() {
                new.to_path_buf()
            } else {
                new.join(rest)
            };
            Some((r.key, MediaKey::from_path(&to)))
        })
        .collect();
    let mut moved = migrate(store, &moves)?;
    for folder in store.folders()? {
        let Ok(rest) = folder.strip_prefix(old) else {
            continue;
        };
        let to = if rest.as_os_str().is_empty() {
            new.to_path_buf()
        } else {
            new.join(rest)
        };
        if to == folder {
            continue;
        }
        store.add_folder(to)?;
        store.remove_folder(&folder)?;
        moved += 1;
    }
    let (old, new) = (MediaKey::from_path(old).0, MediaKey::from_path(new).0);
    for (name, value) in store.settings_with_prefix("")? {
        let renamed = name.find(&old).and_then(|at| {
            Some(format!(
                "{}{}",
                &name[..at],
                moved_path(&name[at..], &old, &new)?
            ))
        });
        if let Some(to) = renamed {
            store.set_setting(&to, &value)?;
            store.remove_setting(&name)?;
            moved += 1;
        }
    }
    Ok(moved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryStore;

    #[test]
    fn moving_a_folder_moves_history_library_folders_and_settings() {
        let store = MemoryStore::new();
        let at = |p: &str| record(p, 100.0, 5);
        store.save_watch(&at("/run/mio/mnt/Anime/a/1.mkv")).unwrap();
        store.save_watch(&at("/run/mio/mnt/Anime-2/b.mkv")).unwrap();
        store.save_watch(&at("al:1:2")).unwrap();
        store
            .add_folder(PathBuf::from("/run/mio/mnt/Anime/a"))
            .unwrap();
        store
            .add_folder(PathBuf::from("/run/mio/mnt/Animex"))
            .unwrap();
        store
            .set_setting("match./run/mio/mnt/Anime/a", "21")
            .unwrap();
        store.set_setting("other", "/run/mio/mnt/Anime").unwrap();
        let moved = move_folder(
            &store,
            Path::new("/run/mio/mnt/Anime"),
            Path::new("/run/mio/mnt/0123-ABCD"),
        )
        .unwrap();
        assert_eq!(moved, 3);
        let mut keys: Vec<String> = store
            .history(10)
            .unwrap()
            .into_iter()
            .map(|r| r.key.0)
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "/run/mio/mnt/0123-ABCD/a/1.mkv",
                "/run/mio/mnt/Anime-2/b.mkv",
                "al:1:2"
            ]
        );
        let mut folders = store.folders().unwrap();
        folders.sort();
        assert_eq!(
            folders,
            [
                PathBuf::from("/run/mio/mnt/0123-ABCD/a"),
                PathBuf::from("/run/mio/mnt/Animex")
            ]
        );
        assert_eq!(
            store
                .setting("match./run/mio/mnt/0123-ABCD/a")
                .unwrap()
                .as_deref(),
            Some("21")
        );
        assert_eq!(
            store.setting("other").unwrap().as_deref(),
            Some("/run/mio/mnt/Anime")
        );
    }

    fn record(key: &str, position: f64, updated_at: i64) -> WatchRecord {
        WatchRecord {
            key: MediaKey(key.into()),
            title: key.into(),
            position,
            duration: 1400.0,
            updated_at,
        }
    }

    fn key(s: &str) -> MediaKey {
        MediaKey(s.into())
    }

    #[test]
    fn the_newest_position_wins() {
        let merged = merge(&record("a", 300.0, 10), &record("b", 600.0, 20));
        assert_eq!((merged.position, merged.updated_at), (600.0, 20));
        let merged = merge(&record("a", 900.0, 30), &record("b", 600.0, 20));
        assert_eq!((merged.position, merged.updated_at), (900.0, 30));
    }

    #[test]
    fn a_rewatch_resumes_where_it_was_played_again() {
        let merged = merge(&record("a", 1399.0, 10), &record("b", 100.0, 20));
        assert_eq!(
            (merged.position, super::watched(&merged), merged.updated_at),
            (100.0, false, 20)
        );
        assert!(super::watched(&merge(
            &record("a", 100.0, 10),
            &record("b", 1399.0, 20)
        )));
        assert!(!super::watched(&merge(
            &record("a", 100.0, 1),
            &record("b", 200.0, 2)
        )));
    }

    #[test]
    fn a_newer_record_that_never_started_keeps_the_watched_state() {
        let merged = merge(&record("a", 1399.0, 10), &record("b", 3.0, 20));
        assert!(super::watched(&merged));
        assert_eq!((merged.position, merged.updated_at), (1399.0, 20));
    }

    #[test]
    fn moving_keys_merges_and_forgets_the_old_one() {
        let store = MemoryStore::new();
        store
            .save_watch(&record("D:/a/ep1.mkv", 300.0, 10))
            .unwrap();
        store.save_watch(&record("al:5:1", 700.0, 5)).unwrap();
        store
            .save_watch(&record("D:/a/ep2.mkv", 400.0, 11))
            .unwrap();
        store.save_watch(&record("bt:abc:3", 1399.0, 12)).unwrap();
        store
            .save_watch(&record("D:/a/other.mkv", 50.0, 13))
            .unwrap();
        let moves = [
            (key("D:/a/ep1.mkv"), key("al:5:1")),
            (key("D:/a/ep2.mkv"), key("al:5:2")),
            (key("bt:abc:3"), key("al:5:3")),
            (key("D:/a/missing.mkv"), key("al:5:9")),
        ];
        assert_eq!(migrate(&store, &moves).unwrap(), 3);
        assert_eq!(
            store.watch(&key("al:5:1")).unwrap().unwrap().position,
            300.0
        );
        assert_eq!(
            store.watch(&key("al:5:2")).unwrap().unwrap().position,
            400.0
        );
        assert!(super::watched(
            &store.watch(&key("al:5:3")).unwrap().unwrap()
        ));
        assert_eq!(store.watch(&key("D:/a/ep1.mkv")).unwrap(), None);
        assert_eq!(store.watch(&key("bt:abc:3")).unwrap(), None);
        assert!(store.watch(&key("D:/a/other.mkv")).unwrap().is_some());
        assert_eq!(store.watch(&key("al:5:9")).unwrap(), None);
    }

    #[test]
    fn moving_twice_changes_nothing() {
        let store = MemoryStore::new();
        store
            .save_watch(&record("D:/a/ep1.mkv", 300.0, 10))
            .unwrap();
        let moves = [(key("D:/a/ep1.mkv"), key("al:5:1"))];
        assert_eq!(migrate(&store, &moves).unwrap(), 1);
        let after = store.history(10).unwrap();
        assert_eq!(migrate(&store, &moves).unwrap(), 0);
        assert_eq!(store.history(10).unwrap(), after);
    }

    #[test]
    fn matches_that_arrive_in_two_batches_move_every_record() {
        let store = AliasStore::new(Arc::new(MemoryStore::new()));
        let files = [
            "D:/a/ep1.mkv",
            "D:/a/ep2.mkv",
            "D:/a/ep3.mkv",
            "D:/a/ep4.mkv",
        ];
        for (n, file) in files.iter().enumerate() {
            store
                .inner()
                .save_watch(&record(file, 300.0 + n as f64, 10 + n as i64))
                .unwrap();
        }
        let pair = |n: usize| (key(files[n - 1]), key(&format!("al:5:{n}")));
        assert_eq!(store.align([pair(1), pair(2)]).unwrap(), Some(2));
        assert!(store.inner().watch(&key(files[2])).unwrap().is_some());
        assert_eq!(store.align((1..=4).map(pair)).unwrap(), Some(2));
        for (n, file) in files.iter().enumerate() {
            assert_eq!(store.inner().watch(&key(file)).unwrap(), None);
            let moved = store
                .inner()
                .watch(&key(&format!("al:5:{}", n + 1)))
                .unwrap();
            assert_eq!(moved.map(|r| r.position), Some(300.0 + n as f64));
        }
        assert_eq!(store.align((1..=4).map(pair)).unwrap(), None);
    }

    #[test]
    fn the_newer_of_a_file_and_its_episode_record_counts() {
        let store = AliasStore::new(Arc::new(MemoryStore::new()));
        store.set_aliases([(key("D:/a/ep1.mkv"), key("al:5:1"))]);
        store
            .inner()
            .save_watch(&record("al:5:1", 500.0, 10))
            .unwrap();
        store
            .inner()
            .save_watch(&record("D:/a/ep1.mkv", 900.0, 20))
            .unwrap();
        assert_eq!(
            store.watch(&key("D:/a/ep1.mkv")).unwrap().unwrap().position,
            900.0
        );
        store
            .inner()
            .save_watch(&record("al:5:1", 700.0, 30))
            .unwrap();
        assert_eq!(
            store.watch(&key("D:/a/ep1.mkv")).unwrap().unwrap().position,
            700.0
        );
    }

    #[test]
    fn a_matched_file_and_a_stream_share_one_position() {
        let store = AliasStore::new(Arc::new(MemoryStore::new()));
        assert!(store.set_aliases([(key("D:/a/ep1.mkv"), key("al:5:1"))]));
        store.save_watch(&record("al:5:1", 500.0, 10)).unwrap();
        let read = store.watch(&key("D:/a/ep1.mkv")).unwrap().unwrap();
        assert_eq!(
            (read.key.0.as_str(), read.position),
            ("D:/a/ep1.mkv", 500.0)
        );
        store
            .save_watch(&record("D:/a/ep1.mkv", 900.0, 20))
            .unwrap();
        assert_eq!(
            store
                .inner()
                .watch(&key("al:5:1"))
                .unwrap()
                .unwrap()
                .position,
            900.0
        );
        assert_eq!(store.inner().watch(&key("D:/a/ep1.mkv")).unwrap(), None);
        let history = store.history(10).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].key.0, "D:/a/ep1.mkv");
        store.save_watch(&record("al:5:2", 30.0, 30)).unwrap();
        assert_eq!(store.history(10).unwrap()[0].key.0, "al:5:2");
        assert!(!store.set_aliases([(key("D:/a/ep1.mkv"), key("al:5:1"))]));
    }

    #[test]
    fn a_file_played_before_it_was_matched_keeps_its_own_record_until_moved() {
        let store = AliasStore::new(Arc::new(MemoryStore::new()));
        store
            .inner()
            .save_watch(&record("D:/a/ep1.mkv", 300.0, 10))
            .unwrap();
        store.set_aliases([(key("D:/a/ep1.mkv"), key("al:5:1"))]);
        assert_eq!(
            store.watch(&key("D:/a/ep1.mkv")).unwrap().unwrap().position,
            300.0
        );
        store.forget_watch(&key("D:/a/ep1.mkv")).unwrap();
        assert_eq!(store.watch(&key("D:/a/ep1.mkv")).unwrap(), None);
    }
}
