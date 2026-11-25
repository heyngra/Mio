mod common;
pub mod crypt;
pub mod devmode;
mod file;
mod json;
pub mod keys;
pub mod machine_id;
mod memory;
pub mod torrent_history;

use std::path::{Path, PathBuf};

use anyhow::Result;
use mio_core::media::MediaKey;

pub use common::CommonCache;
pub use crypt::{DeviceKeys, Salt, derive, load_or_create_salt};
pub use file::{FileStore, out_of_space, rekey};
pub use json::{load_json, save_json};
pub use keys::AliasStore;
pub use memory::MemoryStore;

#[derive(Debug, Clone, PartialEq)]
pub struct WatchRecord {
    pub key: MediaKey,
    pub title: String,
    pub position: f64,
    pub duration: f64,
    pub updated_at: i64,
}

pub trait Store: Send + Sync {
    fn is_persistent(&self) -> bool;
    fn data_dir(&self) -> Option<PathBuf> {
        None
    }
    fn watch(&self, key: &MediaKey) -> Result<Option<WatchRecord>>;
    fn save_watch(&self, record: &WatchRecord) -> Result<()>;
    fn history(&self, limit: usize) -> Result<Vec<WatchRecord>>;
    fn forget_watch(&self, key: &MediaKey) -> Result<()>;
    fn folders(&self) -> Result<Vec<PathBuf>>;
    fn add_folder(&self, path: PathBuf) -> Result<()>;
    fn remove_folder(&self, path: &Path) -> Result<()>;
    fn setting(&self, name: &str) -> Result<Option<String>>;
    fn set_setting(&self, name: &str, value: &str) -> Result<()>;
    fn remove_setting(&self, name: &str) -> Result<()>;
    fn flag(&self, name: &str, default: bool) -> bool {
        match self.setting(name).ok().flatten() {
            None => default,
            Some(value) if default => value != "off",
            Some(value) => value == "on",
        }
    }
    fn set_flag(&self, name: &str, on: bool) -> Result<()> {
        self.set_setting(name, if on { "on" } else { "off" })
    }
    fn settings_with_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>>;
    fn is_full(&self) -> bool {
        false
    }
    fn flush(&self) -> Result<()> {
        Ok(())
    }
    fn flush_and_detach(&self) -> Result<()> {
        self.flush()?;
        self.detach();
        Ok(())
    }
    fn last_error(&self) -> Option<String> {
        None
    }
    fn detach(&self) {}
    fn reattach(&self) {}
    fn blob(&self, _name: &str) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn set_blob(&self, _name: &str, _bytes: &[u8]) -> Result<()> {
        Ok(())
    }
    fn trim_blobs(&self, _prefix: &str, _max_bytes: u64) -> Result<u64> {
        Ok(0)
    }
    fn shared(&self, _kind: &str, _query: &str) -> Option<Vec<u8>> {
        None
    }
    fn share(&self, _kind: &str, _query: &str, _bytes: &[u8]) {}
    fn set_sharing(&self, _on: bool) {}
    fn trim_shared(&self, _max_bytes: u64) -> u64 {
        0
    }
    fn forget_device(&self) -> Result<()> {
        anyhow::bail!("this store has nothing to forget")
    }
}

fn check_blob_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 96
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        anyhow::bail!("bad blob name {name:?}");
    }
    Ok(())
}

fn folder_string(path: &Path) -> String {
    mio_core::media::MediaKey::from_path(path).0
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;

    use super::*;

    fn record(key: &str, title: &str, position: f64, updated_at: i64) -> WatchRecord {
        WatchRecord {
            key: MediaKey(key.into()),
            title: title.into(),
            position,
            duration: 1400.0,
            updated_at,
        }
    }

    fn contract(store: &dyn Store) {
        let a = MediaKey("/mnt/a/ep1.mkv".into());
        assert_eq!(store.watch(&a).unwrap(), None);
        assert!(store.history(10).unwrap().is_empty());

        let first = record("/mnt/a/ep1.mkv", "Show - 01", 120.5, 100);
        store.save_watch(&first).unwrap();
        assert_eq!(store.watch(&a).unwrap(), Some(first.clone()));

        let overwritten = record("/mnt/a/ep1.mkv", "Show - 01", 600.25, 200);
        store.save_watch(&overwritten).unwrap();
        assert_eq!(store.watch(&a).unwrap(), Some(overwritten.clone()));
        assert_eq!(store.history(10).unwrap(), vec![overwritten.clone()]);

        let b = record("/mnt/a/ep2.mkv", "Show - 02", 10.0, 300);
        let c = record("/mnt/a/ep3.mkv", "Show - 03", 20.0, 150);
        let d = record("/mnt/a/ep4.mkv", "Show - 04", 30.0, 400);
        for r in [&b, &c, &d] {
            store.save_watch(r).unwrap();
        }
        assert_eq!(
            store.history(10).unwrap(),
            vec![d.clone(), b.clone(), overwritten.clone(), c.clone()]
        );
        assert_eq!(store.history(2).unwrap(), vec![d.clone(), b.clone()]);
        assert!(store.history(0).unwrap().is_empty());

        let tie_x = record("/tie/x.mkv", "X", 1.0, 400);
        store.save_watch(&tie_x).unwrap();
        assert_eq!(store.history(2).unwrap(), vec![d.clone(), tie_x.clone()]);
        store.forget_watch(&tie_x.key).unwrap();

        store.forget_watch(&b.key).unwrap();
        assert_eq!(store.watch(&b.key).unwrap(), None);
        assert_eq!(store.history(10).unwrap(), vec![d, overwritten, c]);
        store.forget_watch(&b.key).unwrap();

        let unicode = record(
            "/mnt/アニメ/第1話 \u{1F338}.mkv",
            "進撃の巨人 - 第1話 \"quote\" 'q'; --",
            1.5,
            500,
        );
        store.save_watch(&unicode).unwrap();
        assert_eq!(store.watch(&unicode.key).unwrap(), Some(unicode.clone()));
        assert_eq!(store.history(1).unwrap(), vec![unicode]);
    }

    fn folders_contract(store: &dyn Store) {
        assert!(store.folders().unwrap().is_empty());
        store.add_folder(PathBuf::from("/media/b")).unwrap();
        store.add_folder(PathBuf::from("/media/a")).unwrap();
        store.add_folder(PathBuf::from("/media/c")).unwrap();
        store.add_folder(PathBuf::from("/media/b")).unwrap();
        let expected: Vec<PathBuf> = ["/media/b", "/media/a", "/media/c"]
            .map(PathBuf::from)
            .into();
        assert_eq!(store.folders().unwrap(), expected);

        #[cfg(windows)]
        store.add_folder(PathBuf::from("D:\\Anime\\Shows")).unwrap();
        store.add_folder(PathBuf::from("D:/Anime/Shows")).unwrap();
        assert_eq!(store.folders().unwrap().len(), 4);
        assert_eq!(store.folders().unwrap()[3], PathBuf::from("D:/Anime/Shows"));

        store.remove_folder(Path::new("/media/a")).unwrap();
        store.remove_folder(Path::new("/not/there")).unwrap();
        store.remove_folder(Path::new("D:/Anime/Shows")).unwrap();
        let expected: Vec<PathBuf> = ["/media/b", "/media/c"].map(PathBuf::from).into();
        assert_eq!(store.folders().unwrap(), expected);

        store.add_folder(PathBuf::from("/media/a")).unwrap();
        let expected: Vec<PathBuf> = ["/media/b", "/media/c", "/media/a"]
            .map(PathBuf::from)
            .into();
        assert_eq!(store.folders().unwrap(), expected);
    }

    fn settings_contract(store: &dyn Store) {
        assert_eq!(store.setting("volume").unwrap(), None);
        store.set_setting("volume", "80").unwrap();
        assert_eq!(store.setting("volume").unwrap().as_deref(), Some("80"));
        store.set_setting("volume", "35").unwrap();
        assert_eq!(store.setting("volume").unwrap().as_deref(), Some("35"));
        store.set_setting("lang", "日本語").unwrap();
        store.set_setting("empty", "").unwrap();
        assert_eq!(store.setting("lang").unwrap().as_deref(), Some("日本語"));
        assert_eq!(store.setting("empty").unwrap().as_deref(), Some(""));
        assert_eq!(store.setting("volume").unwrap().as_deref(), Some("35"));
        store.set_setting("wifi.b", "2").unwrap();
        store.set_setting("wifi.a", "1").unwrap();
        store.set_setting("wifiX", "no").unwrap();
        let found = store.settings_with_prefix("wifi.").unwrap();
        assert_eq!(
            found,
            vec![
                ("wifi.a".to_string(), "1".to_string()),
                ("wifi.b".to_string(), "2".to_string())
            ]
        );
        store.remove_setting("wifi.a").unwrap();
        store.remove_setting("wifi.nothing").unwrap();
        assert_eq!(store.setting("wifi.a").unwrap(), None);
        assert_eq!(store.settings_with_prefix("wifi.").unwrap().len(), 1);
    }

    pub(crate) fn blobs_contract(store: &dyn Store) {
        assert_eq!(store.blob("art-1").unwrap(), None);
        store.set_blob("art-1", b"one").unwrap();
        store.set_blob("art-1", &[0, 255, 7]).unwrap();
        store.set_blob("show_2", b"").unwrap();
        assert_eq!(
            store.blob("art-1").unwrap().as_deref(),
            Some(&[0u8, 255, 7][..])
        );
        assert_eq!(store.blob("show_2").unwrap().as_deref(), Some(&b""[..]));
        assert!(store.set_blob("../escape", b"x").is_err());
        assert!(store.blob("a/b").is_err());
    }

    pub(crate) fn run_all(store: &dyn Store) {
        contract(store);
        folders_contract(store);
        settings_contract(store);
    }

    #[test]
    fn memory_store_contract() {
        let store = MemoryStore::new();
        assert!(!store.is_persistent());
        run_all(&store);
        blobs_contract(&store);
    }
}
