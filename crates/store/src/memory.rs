use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use anyhow::Result;
use mio_core::media::MediaKey;

use crate::{Store, WatchRecord, check_blob_name, folder_string};

#[derive(Default)]
pub(crate) struct Data {
    pub watch: HashMap<MediaKey, WatchRecord>,
    pub folders: Vec<String>,
    pub settings: HashMap<String, String>,
    pub blobs: HashMap<String, Vec<u8>>,
}

#[derive(Default)]
pub struct MemoryStore {
    data: Mutex<Data>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn data(&self) -> MutexGuard<'_, Data> {
        self.data
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl MemoryStore {
    pub(crate) fn put_watch(&self, record: &WatchRecord) -> bool {
        let mut data = self.data();
        if data.watch.get(&record.key) == Some(record) {
            return false;
        }
        data.watch.insert(record.key.clone(), record.clone());
        true
    }

    pub(crate) fn drop_watch(&self, key: &MediaKey) -> bool {
        self.data().watch.remove(key).is_some()
    }

    pub(crate) fn put_folder(&self, path: &Path) -> bool {
        let path = folder_string(path);
        let mut data = self.data();
        if data.folders.contains(&path) {
            return false;
        }
        data.folders.push(path);
        true
    }

    pub(crate) fn drop_folder(&self, path: &Path) -> bool {
        let path = folder_string(path);
        let mut data = self.data();
        let before = data.folders.len();
        data.folders.retain(|folder| *folder != path);
        data.folders.len() != before
    }

    pub(crate) fn put_setting(&self, name: &str, value: &str) -> bool {
        let mut data = self.data();
        if data.settings.get(name).is_some_and(|old| old == value) {
            return false;
        }
        data.settings.insert(name.to_owned(), value.to_owned());
        true
    }

    pub(crate) fn drop_setting(&self, name: &str) -> bool {
        self.data().settings.remove(name).is_some()
    }
}

impl Store for MemoryStore {
    fn is_persistent(&self) -> bool {
        false
    }

    fn watch(&self, key: &MediaKey) -> Result<Option<WatchRecord>> {
        Ok(self.data().watch.get(key).cloned())
    }

    fn save_watch(&self, record: &WatchRecord) -> Result<()> {
        self.put_watch(record);
        Ok(())
    }

    fn history(&self, limit: usize) -> Result<Vec<WatchRecord>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let data = self.data();
        let cmp = |a: &&WatchRecord, b: &&WatchRecord| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.key.cmp(&b.key))
        };
        let mut refs: Vec<&WatchRecord> = data.watch.values().collect();
        if limit < refs.len() {
            refs.select_nth_unstable_by(limit, cmp);
            refs.truncate(limit);
        }
        refs.sort_by(cmp);
        Ok(refs.into_iter().cloned().collect())
    }

    fn forget_watch(&self, key: &MediaKey) -> Result<()> {
        self.drop_watch(key);
        Ok(())
    }

    fn folders(&self) -> Result<Vec<PathBuf>> {
        Ok(self
            .data()
            .folders
            .iter()
            .map(|path| MediaKey(path.clone()).to_path())
            .collect())
    }

    fn add_folder(&self, path: PathBuf) -> Result<()> {
        self.put_folder(&path);
        Ok(())
    }

    fn remove_folder(&self, path: &Path) -> Result<()> {
        self.drop_folder(path);
        Ok(())
    }

    fn setting(&self, name: &str) -> Result<Option<String>> {
        Ok(self.data().settings.get(name).cloned())
    }

    fn set_setting(&self, name: &str, value: &str) -> Result<()> {
        self.put_setting(name, value);
        Ok(())
    }

    fn remove_setting(&self, name: &str) -> Result<()> {
        self.drop_setting(name);
        Ok(())
    }

    fn settings_with_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let mut found: Vec<(String, String)> = self
            .data()
            .settings
            .iter()
            .filter(|(name, _)| name.starts_with(prefix))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        found.sort();
        Ok(found)
    }

    fn blob(&self, name: &str) -> Result<Option<Vec<u8>>> {
        check_blob_name(name)?;
        Ok(self.data().blobs.get(name).cloned())
    }

    fn set_blob(&self, name: &str, bytes: &[u8]) -> Result<()> {
        check_blob_name(name)?;
        self.data().blobs.insert(name.to_string(), bytes.to_vec());
        Ok(())
    }

    fn trim_blobs(&self, prefix: &str, max_bytes: u64) -> Result<u64> {
        let mut data = self.data();
        let mut matching: Vec<_> = data
            .blobs
            .iter()
            .filter(|(name, _)| name.starts_with(prefix))
            .map(|(name, value)| (name.clone(), value.len() as u64))
            .collect();
        let total: u64 = matching.iter().map(|(_, len)| *len).sum();
        let mut removed = 0;
        matching.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        for (name, len) in matching {
            if total - removed <= max_bytes && max_bytes != 0 {
                break;
            }
            data.blobs.remove(&name);
            removed += len;
        }
        Ok(removed)
    }
}
