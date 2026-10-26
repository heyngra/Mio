use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use animeos_core::media::MediaKey;
use anyhow::Result;

use crate::{Store, WatchRecord, folder_string};

#[derive(Default)]
pub(crate) struct Data {
    pub watch: HashMap<MediaKey, WatchRecord>,
    pub folders: Vec<String>,
    pub settings: HashMap<String, String>,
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

impl Store for MemoryStore {
    fn is_persistent(&self) -> bool {
        false
    }

    fn watch(&self, key: &MediaKey) -> Result<Option<WatchRecord>> {
        Ok(self.data().watch.get(key).cloned())
    }

    fn save_watch(&self, record: &WatchRecord) -> Result<()> {
        self.data().watch.insert(record.key.clone(), record.clone());
        Ok(())
    }

    fn history(&self, limit: usize) -> Result<Vec<WatchRecord>> {
        let mut records: Vec<WatchRecord> = self.data().watch.values().cloned().collect();
        records.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.key.cmp(&b.key))
        });
        records.truncate(limit);
        Ok(records)
    }

    fn forget_watch(&self, key: &MediaKey) -> Result<()> {
        self.data().watch.remove(key);
        Ok(())
    }

    fn folders(&self) -> Result<Vec<PathBuf>> {
        Ok(self.data().folders.iter().map(PathBuf::from).collect())
    }

    fn add_folder(&self, path: PathBuf) -> Result<()> {
        let path = folder_string(&path);
        let mut data = self.data();
        if !data.folders.contains(&path) {
            data.folders.push(path);
        }
        Ok(())
    }

    fn remove_folder(&self, path: &Path) -> Result<()> {
        let path = folder_string(path);
        self.data().folders.retain(|folder| *folder != path);
        Ok(())
    }

    fn setting(&self, name: &str) -> Result<Option<String>> {
        Ok(self.data().settings.get(name).cloned())
    }

    fn set_setting(&self, name: &str, value: &str) -> Result<()> {
        self.data()
            .settings
            .insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    fn remove_setting(&self, name: &str) -> Result<()> {
        self.data().settings.remove(name);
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
}
