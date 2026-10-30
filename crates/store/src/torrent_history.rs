use animeos_core::batch::Wanted;
use animeos_core::media::MediaKey;
use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::Store;

pub const MAX_SHOWS: usize = 50;
const SETTING: &str = "torrent.history";
const OLD_BLOB: &str = "torrent-history";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Want {
    pub episode: u32,
    pub absolute: Option<u32>,
    pub season: Option<u32>,
    pub episode_count: Option<u32>,
    pub movie: bool,
}

impl From<Wanted> for Want {
    fn from(w: Wanted) -> Self {
        Self {
            episode: w.episode,
            absolute: w.absolute,
            season: w.season,
            episode_count: w.episode_count,
            movie: w.movie,
        }
    }
}

impl From<Want> for Wanted {
    fn from(w: Want) -> Self {
        Self {
            episode: w.episode,
            absolute: w.absolute,
            season: w.season,
            episode_count: w.episode_count,
            movie: w.movie,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Played {
    pub episode: String,
    pub link: String,
    pub hash: String,
    pub file: usize,
    pub wanted: Option<Want>,
}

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
    #[serde(default)]
    pub wanted: Option<Want>,
    #[serde(default)]
    pub episodes: Vec<Played>,
}

impl Entry {
    fn same(&self, other: &Entry) -> bool {
        if self.show != 0 || other.show != 0 { self.show == other.show } else { self.hash == other.hash }
    }

    fn played(&self) -> Played {
        let wanted = self.wanted.or_else(|| {
            MediaKey(self.episode.clone()).parse_al().map(|(_, episode)| Want { episode, ..Want::default() })
        });
        Played {
            episode: self.episode.clone(),
            link: self.link.clone(),
            hash: self.hash.clone(),
            file: self.file,
            wanted,
        }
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
    let mut entries = read(store);
    for entry in &mut entries {
        if entry.episodes.is_empty() {
            entry.episodes.push(entry.played());
        }
    }
    entries
}

fn read(store: &dyn Store) -> Vec<Entry> {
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
                    wanted: None,
                    episodes: Vec::new(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn save(store: &dyn Store, entries: &[Entry]) -> Result<()> {
    store.set_setting(SETTING, &serde_json::to_string(entries)?)
}

pub fn record(store: &dyn Store, mut entry: Entry) -> Result<Vec<Entry>> {
    let mut entries = load(store);
    let mut episodes = vec![entry.played()];
    if let Some(old) = entries.iter().find(|e| e.same(&entry)) {
        episodes.extend(old.episodes.iter().filter(|p| p.episode != entry.episode).cloned());
    }
    entry.episodes = episodes;
    entries.retain(|e| !e.same(&entry));
    entries.insert(0, entry);
    let dropped = entries.split_off(entries.len().min(MAX_SHOWS));
    save(store, &entries)?;
    Ok(dropped)
}

pub fn find_episode<'a>(history: &'a [Entry], key: &str) -> Option<(&'a Entry, &'a Played)> {
    history
        .iter()
        .find_map(|entry| entry.episodes.iter().find(|p| p.episode == key).map(|p| (entry, p)))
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
            wanted: None,
            episodes: Vec::new(),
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
        assert_eq!((list[0].hash.as_str(), list[0].episode.as_str(), list[0].date), ("cc", "al:1:2", 30));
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
    fn each_episode_keeps_the_torrent_and_file_it_played_from() {
        let store = MemoryStore::new();
        let third = Want { episode: 3, absolute: Some(28), season: Some(2), episode_count: Some(12), movie: false };
        let mut from_a = entry(1, "aa", 10);
        from_a.episode = "al:1:3".into();
        from_a.file = 2;
        from_a.wanted = Some(third);
        record(&store, from_a).unwrap();
        let mut from_b = entry(1, "bb", 20);
        from_b.episode = "al:1:7".into();
        from_b.file = 5;
        from_b.wanted = Some(Want { episode: 7, ..Want::default() });
        record(&store, from_b).unwrap();

        let list = load(&store);
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].episode.as_str(), list[0].hash.as_str()), ("al:1:7", "bb"));
        let (row, three) = find_episode(&list, "al:1:3").unwrap();
        assert_eq!(row.show, 1);
        assert_eq!((three.hash.as_str(), three.file, three.wanted), ("aa", 2, Some(third)));
        let (_, seven) = find_episode(&list, "al:1:7").unwrap();
        assert_eq!((seven.hash.as_str(), seven.file), ("bb", 5));
        assert!(find_episode(&list, "al:1:9").is_none());
    }

    #[test]
    fn playing_an_episode_again_replaces_its_record() {
        let store = MemoryStore::new();
        let mut first = entry(1, "aa", 10);
        first.episode = "al:1:3".into();
        record(&store, first).unwrap();
        let mut again = entry(1, "cc", 20);
        again.episode = "al:1:3".into();
        record(&store, again).unwrap();
        let list = load(&store);
        assert_eq!(list[0].episodes.len(), 1);
        assert_eq!(find_episode(&list, "al:1:3").map(|(_, p)| p.hash.as_str()), Some("cc"));
    }

    #[test]
    fn an_entry_from_before_the_episode_list_reads_as_its_one_episode() {
        let store = MemoryStore::new();
        let old = serde_json::json!([{
            "show": 1,
            "title": "Show",
            "episode": "al:1:4",
            "link": "magnet:?xt=urn:btih:aa",
            "hash": "aa",
            "file": 0,
            "size": 5,
            "date": 7
        }]);
        store.set_setting("torrent.history", &old.to_string()).unwrap();
        let list = load(&store);
        assert_eq!(list.len(), 1);
        let (_, four) = find_episode(&list, "al:1:4").unwrap();
        assert_eq!((four.hash.as_str(), four.file, four.wanted.map(|w| w.episode)), ("aa", 0, Some(4)));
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
