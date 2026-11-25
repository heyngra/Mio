use std::path::Path;
use std::sync::{Arc, PoisonError, RwLock};

use anyhow::Result;
use mio_store::{Store, WatchRecord};

pub(crate) struct SessionCache {
    store: Arc<dyn Store>,
    active: RwLock<bool>,
    read_shared: bool,
}

impl SessionCache {
    pub(crate) fn new(store: Arc<dyn Store>, read_shared: bool) -> Self {
        Self {
            store,
            active: RwLock::new(true),
            read_shared,
        }
    }

    pub(crate) fn retire(&self) {
        *self.active.write().unwrap_or_else(PoisonError::into_inner) = false;
    }

    fn use_cache<T>(&self, use_store: impl FnOnce(&dyn Store) -> T) -> Option<T> {
        let active = self.active.read().unwrap_or_else(PoisonError::into_inner);
        (*active).then(|| use_store(&*self.store))
    }
}

impl Store for SessionCache {
    fn is_persistent(&self) -> bool {
        self.store.is_persistent()
    }

    fn watch(&self, key: &mio_core::media::MediaKey) -> Result<Option<WatchRecord>> {
        self.store.watch(key)
    }

    fn save_watch(&self, record: &WatchRecord) -> Result<()> {
        self.store.save_watch(record)
    }

    fn history(&self, limit: usize) -> Result<Vec<WatchRecord>> {
        self.store.history(limit)
    }

    fn forget_watch(&self, key: &mio_core::media::MediaKey) -> Result<()> {
        self.store.forget_watch(key)
    }

    fn folders(&self) -> Result<Vec<std::path::PathBuf>> {
        self.store.folders()
    }

    fn add_folder(&self, path: std::path::PathBuf) -> Result<()> {
        self.store.add_folder(path)
    }

    fn remove_folder(&self, path: &Path) -> Result<()> {
        self.store.remove_folder(path)
    }

    fn setting(&self, name: &str) -> Result<Option<String>> {
        self.store.setting(name)
    }

    fn set_setting(&self, name: &str, value: &str) -> Result<()> {
        self.store.set_setting(name, value)
    }

    fn remove_setting(&self, name: &str) -> Result<()> {
        self.store.remove_setting(name)
    }

    fn settings_with_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        self.store.settings_with_prefix(prefix)
    }

    fn blob(&self, name: &str) -> Result<Option<Vec<u8>>> {
        self.use_cache(|store| store.blob(name)).unwrap_or(Ok(None))
    }

    fn set_blob(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.use_cache(|store| store.set_blob(name, bytes))
            .unwrap_or(Ok(()))
    }

    fn trim_blobs(&self, prefix: &str, max_bytes: u64) -> Result<u64> {
        self.use_cache(|store| store.trim_blobs(prefix, max_bytes))
            .unwrap_or(Ok(0))
    }

    fn shared(&self, kind: &str, query: &str) -> Option<Vec<u8>> {
        if !self.read_shared {
            return None;
        }
        self.use_cache(|store| store.shared(kind, query)).flatten()
    }

    fn share(&self, kind: &str, query: &str, bytes: &[u8]) {
        self.use_cache(|store| store.share(kind, query, bytes));
    }

    fn trim_shared(&self, max_bytes: u64) -> u64 {
        self.use_cache(|store| store.trim_shared(max_bytes))
            .unwrap_or(0)
    }
}
