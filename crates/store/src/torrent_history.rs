use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::Store;

pub const MAX_SHOWS: usize = 50;
const SETTING: &str = "torrent.history";
const OLD_BLOB: &str = "torrent-history";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub show: i64,
    pub title: String,
    pub episode: String,
    pub link: String,
    pub hash: String,
    pub file: usize,
    pub size: u64,
    pub date: i64,
}

impl Entry {
    fn same(&self, other: &Entry) -> bool {
        if self.show != 0 || other.show != 0 { self.show == other.show } else { self.hash == other.hash }
    }
}

#[derive(Deserialize)]
struct OldEntry {
    hash: String,
    title: String,
    size: u64,
    date: i64,
    file: usize,
    magnet: Option<String>,
}

pub fn load(store: &dyn Store) -> Vec<Entry> {
    if let Some(entries) = store
        .setting(SETTING)
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str::<Vec<Entry>>(&text).ok())
    {
        return entries;
    }
    store
        .blob(OLD_BLOB)
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Vec<OldEntry>>(&bytes).ok())
        .map(|old| {
            old.into_iter()
                .take(MAX_SHOWS)
                .map(|o| Entry {
                    show: 0,
                    title: o.title,
                    episode: format!("bt:{}:{}", o.hash, o.file),
                    link: o.magnet.unwrap_or_else(|| o.hash.clone()),
                    hash: o.hash,
                    file: o.file,
                    size: o.size,
                    date: o.date,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn save(store: &dyn Store, entries: &[Entry]) -> Result<()> {
    store.set_setting(SETTING, &serde_json::to_string(entries)?)
}

pub fn record(store: &dyn Store, entry: Entry) -> Result<Vec<Entry>> {
    let mut entries = load(store);
    entries.retain(|e| !e.same(&entry));
    entries.insert(0, entry);
    let dropped = entries.split_off(entries.len().min(MAX_SHOWS));
    save(store, &entries)?;
    Ok(dropped)
}

pub fn clear(store: &dyn Store) -> Result<()> {
    store.set_setting(SETTING, "[]")?;
    store.set_blob(OLD_BLOB, b"[]")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MemoryStore, SqliteStore};

    fn entry(show: i64, hash: &str, date: i64) -> Entry {
        Entry {
            show,
            title: format!("Show {show}"),
            episode: format!("al:{show}:1"),
            link: format!("magnet:?xt=urn:btih:{hash}"),
            hash: hash.into(),
            file: 0,
            size: 1 << 30,
            date,
        }
    }

    #[test]
    fn one_entry_per_show_newest_first() {
        let store = MemoryStore::new();
        record(&store, entry(1, "aa", 10)).unwrap();
        record(&store, entry(2, "bb", 20)).unwrap();
        let mut again = entry(1, "cc", 30);
        again.episode = "al:1:2".into();
        record(&store, again.clone()).unwrap();
        let list = load(&store);
        assert_eq!(list.iter().map(|e| e.show).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(list[0], again);
    }

    #[test]
    fn the_51st_show_drops_the_oldest() {
        let store = SqliteStore::open_in_memory().unwrap();
        for show in 1..=MAX_SHOWS as i64 {
            assert!(record(&store, entry(show, &format!("{show:040}"), show)).unwrap().is_empty());
        }
        assert_eq!(load(&store).len(), MAX_SHOWS);
        let dropped = record(&store, entry(99, &"9".repeat(40), 99)).unwrap();
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].show, 1);
        let list = load(&store);
        assert_eq!(list.len(), MAX_SHOWS);
        assert_eq!(list[0].show, 99);
        assert!(list.iter().all(|e| e.show != 1));
    }

    #[test]
    fn unknown_shows_are_told_apart_by_torrent() {
        let store = MemoryStore::new();
        record(&store, entry(0, "aa", 1)).unwrap();
        record(&store, entry(0, "bb", 2)).unwrap();
        record(&store, entry(0, "aa", 3)).unwrap();
        let list = load(&store);
        assert_eq!(list.iter().map(|e| e.hash.as_str()).collect::<Vec<_>>(), ["aa", "bb"]);
    }

    #[test]
    fn clearing_empties_the_history() {
        let store = MemoryStore::new();
        record(&store, entry(1, "aa", 10)).unwrap();
        clear(&store).unwrap();
        assert!(load(&store).is_empty());
        record(&store, entry(2, "bb", 20)).unwrap();
        assert_eq!(load(&store).len(), 1);
    }

    #[test]
    fn the_history_of_the_first_milestone_is_read_once() {
        let store = SqliteStore::open_in_memory().unwrap();
        let old = serde_json::json!([{ "hash": "aa", "title": "T", "size": 5, "date": 7, "file": 2, "magnet": "magnet:?xt=urn:btih:aa" }]);
        store.set_blob("torrent-history", old.to_string().as_bytes()).unwrap();
        let list = load(&store);
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].show, list[0].episode.as_str(), list[0].file), (0, "bt:aa:2", 2));
        record(&store, entry(1, "bb", 20)).unwrap();
        assert_eq!(load(&store).len(), 2);
    }
}
