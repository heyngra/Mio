use anyhow::Result;
use mio_core::batch::Wanted;
use mio_core::media::MediaKey;
use serde::{Deserialize, Serialize};

use crate::Store;

pub const MAX_SHOWS: usize = 50;
pub const MAX_EPISODES: usize = 100;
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub release: String,
    #[serde(default)]
    pub videos: usize,
}

impl Entry {
    fn same(&self, other: &Entry) -> bool {
        if self.show != 0 || other.show != 0 {
            self.show == other.show
        } else {
            self.hash == other.hash
        }
    }

    fn replaced_by(&self, newer: &Entry) -> bool {
        self.same(newer) || self.show == 0 && self.hash == newer.hash
    }

    fn played(&self) -> Played {
        let wanted = self.wanted.or_else(|| {
            MediaKey(self.episode.clone())
                .parse_al()
                .map(|(_, episode)| Want {
                    episode,
                    ..Want::default()
                })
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
        let mut links: Vec<(String, String)> = vec![(entry.hash.clone(), entry.link.clone())];
        for played in &mut entry.episodes {
            if played.link.is_empty() {
                if let Some((_, link)) = links.iter().find(|(hash, _)| *hash == played.hash) {
                    played.link = link.clone();
                }
            } else if !links.iter().any(|(hash, _)| *hash == played.hash) {
                links.push((played.hash.clone(), played.link.clone()));
            }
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
                    release: String::new(),
                    videos: 0,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn save(store: &dyn Store, entries: &[Entry]) -> Result<()> {
    let compact: Vec<Entry> = entries
        .iter()
        .map(|entry| {
            let mut entry = entry.clone();
            let mut written: Vec<(String, String)> = vec![(entry.hash.clone(), entry.link.clone())];
            for played in &mut entry.episodes {
                if written
                    .iter()
                    .any(|(hash, link)| *hash == played.hash && *link == played.link)
                {
                    played.link.clear();
                } else if !written.iter().any(|(hash, _)| *hash == played.hash) {
                    written.push((played.hash.clone(), played.link.clone()));
                }
            }
            entry
        })
        .collect();
    store.set_setting(SETTING, &serde_json::to_string(&compact)?)
}

#[derive(Debug, Default)]
pub struct Recorded {
    pub entries: Vec<Entry>,
    pub dropped: Vec<Played>,
}

pub fn blob_name(hash: &str) -> String {
    format!("torrent-{hash}")
}

pub fn record(store: &dyn Store, mut entry: Entry) -> Result<Recorded> {
    let mut entries = load(store);
    let mut episodes = vec![entry.played()];
    for played in entries
        .iter()
        .filter(|e| e.replaced_by(&entry))
        .flat_map(|e| &e.episodes)
    {
        if episodes.iter().all(|p| p.episode != played.episode) {
            episodes.push(played.clone());
        }
    }
    let mut dropped = episodes.split_off(episodes.len().min(MAX_EPISODES));
    entry.episodes = episodes;
    entries.retain(|e| !e.replaced_by(&entry));
    entries.insert(0, entry);
    let gone = entries.split_off(entries.len().min(MAX_SHOWS));
    dropped.extend(gone.into_iter().flat_map(|e| e.episodes));
    save(store, &entries)?;
    forget_files(store, &entries, &dropped);
    Ok(Recorded { entries, dropped })
}

fn unused_files<'a>(kept: &[Entry], dropped: &'a [Played]) -> Vec<&'a Played> {
    let used: std::collections::HashSet<&str> = kept
        .iter()
        .flat_map(|e| e.episodes.iter().map(|p| p.hash.as_str()))
        .collect();
    dropped
        .iter()
        .filter(|p| {
            !p.link.starts_with("magnet:")
                && !p.link.starts_with("http")
                && !used.contains(p.hash.as_str())
        })
        .collect()
}

fn held_files(store: &dyn Store, kept: &[Entry], dropped: &[Played]) -> Vec<(String, Vec<u8>)> {
    unused_files(kept, dropped)
        .into_iter()
        .filter_map(|p| {
            let name = blob_name(&p.hash);
            let bytes = store.blob(&name).ok().flatten().filter(|b| !b.is_empty())?;
            Some((name, bytes))
        })
        .collect()
}

fn forget_files(store: &dyn Store, kept: &[Entry], dropped: &[Played]) {
    for gone in unused_files(kept, dropped) {
        let _ = store.set_blob(&blob_name(&gone.hash), &[]);
    }
}

pub fn find_episode<'a>(history: &'a [Entry], key: &str) -> Option<(&'a Entry, &'a Played)> {
    history.iter().find_map(|entry| {
        entry
            .episodes
            .iter()
            .find(|p| p.episode == key)
            .map(|p| (entry, p))
    })
}

pub fn rekey(store: &dyn Store, moves: &[(MediaKey, MediaKey)]) -> Result<bool> {
    let mut entries = load(store);
    let mut changed = false;
    let mut change = |key: &mut String| {
        if let Some((_, new)) = moves.iter().find(|(old, _)| old.0 == *key) {
            *key = new.0.clone();
            changed = true;
        }
    };
    for entry in &mut entries {
        change(&mut entry.episode);
        for played in &mut entry.episodes {
            change(&mut played.episode);
        }
    }
    if !changed {
        return Ok(false);
    }
    for entry in &mut entries {
        if entry.show == 0
            && let Some((show, _)) = MediaKey(entry.episode.clone()).parse_al()
        {
            entry.show = show;
        }
    }
    let (entries, dropped) = merge_shows(entries);
    save(store, &entries)?;
    forget_files(store, &entries, &dropped);
    Ok(true)
}

fn merge_shows(entries: Vec<Entry>) -> (Vec<Entry>, Vec<Played>) {
    let mut kept: Vec<Entry> = Vec::with_capacity(entries.len());
    let mut dropped = Vec::new();
    for entry in entries {
        let Some(first) = kept.iter_mut().find(|k| k.same(&entry)) else {
            kept.push(entry);
            continue;
        };
        for played in entry.episodes {
            if first.episodes.iter().any(|p| p.episode == played.episode) {
                continue;
            }
            if first.episodes.len() < MAX_EPISODES {
                first.episodes.push(played);
            } else {
                dropped.push(played);
            }
        }
    }
    (kept, dropped)
}

#[derive(Debug, Clone)]
pub struct Removed {
    at: usize,
    entry: Entry,
    files: Vec<(String, Vec<u8>)>,
}

impl Removed {
    pub fn entry(&self) -> &Entry {
        &self.entry
    }
}

pub fn remove_show(store: &dyn Store, show: i64) -> Result<Option<Removed>> {
    let mut entries = load(store);
    let Some(at) = entries.iter().position(|e| e.show == show) else {
        return Ok(None);
    };
    let entry = entries.remove(at);
    save(store, &entries)?;
    let files = held_files(store, &entries, &entry.episodes);
    forget_files(store, &entries, &entry.episodes);
    Ok(Some(Removed { at, entry, files }))
}

pub fn restore_show(store: &dyn Store, removed: Removed) -> Result<()> {
    let Removed { at, entry, files } = removed;
    let mut entries = load(store);
    if entries.iter().any(|e| e.same(&entry)) {
        return Ok(());
    }
    for (name, bytes) in files {
        store.set_blob(&name, &bytes)?;
    }
    entries.insert(at.min(entries.len()), entry);
    entries.truncate(MAX_SHOWS);
    save(store, &entries)
}

pub fn clear(store: &dyn Store) -> Result<()> {
    let all: Vec<Played> = load(store).into_iter().flat_map(|e| e.episodes).collect();
    forget_files(store, &[], &all);
    store.set_setting(SETTING, "[]")?;
    store.set_blob(OLD_BLOB, b"[]")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryStore;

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
            release: String::new(),
            videos: 0,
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
        assert_eq!(
            (
                list[0].hash.as_str(),
                list[0].episode.as_str(),
                list[0].date
            ),
            ("cc", "al:1:2", 30)
        );
    }

    #[test]
    fn the_51st_show_drops_the_oldest() {
        let store = MemoryStore::new();
        for show in 1..=MAX_SHOWS as i64 {
            assert!(
                record(&store, entry(show, &format!("{show:040}"), show))
                    .unwrap()
                    .dropped
                    .is_empty()
            );
        }
        assert_eq!(load(&store).len(), MAX_SHOWS);
        let dropped = record(&store, entry(99, &"9".repeat(40), 99))
            .unwrap()
            .dropped;
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].episode, "al:1:1");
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
        assert_eq!(
            list.iter().map(|e| e.hash.as_str()).collect::<Vec<_>>(),
            ["aa", "bb"]
        );
    }

    #[test]
    fn a_known_show_replaces_the_unknown_entry_of_its_torrent() {
        let store = MemoryStore::new();
        let mut second = entry(1, "aa", 10);
        second.episode = "al:1:2".into();
        record(&store, second).unwrap();
        let mut stray = entry(0, "aa", 20);
        stray.episode = "bt:aa:0".into();
        record(&store, stray.clone()).unwrap();
        assert_eq!(load(&store).len(), 2);
        record(&store, entry(1, "aa", 30)).unwrap();
        let list = load(&store);
        assert_eq!(list.iter().map(|e| e.show).collect::<Vec<_>>(), [1]);
        let episodes: Vec<_> = list[0]
            .episodes
            .iter()
            .map(|p| p.episode.as_str())
            .collect();
        assert_eq!(episodes, ["al:1:1", "bt:aa:0", "al:1:2"]);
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
        let third = Want {
            episode: 3,
            absolute: Some(28),
            season: Some(2),
            episode_count: Some(12),
            movie: false,
        };
        let mut from_a = entry(1, "aa", 10);
        from_a.episode = "al:1:3".into();
        from_a.file = 2;
        from_a.wanted = Some(third);
        record(&store, from_a).unwrap();
        let mut from_b = entry(1, "bb", 20);
        from_b.episode = "al:1:7".into();
        from_b.file = 5;
        from_b.wanted = Some(Want {
            episode: 7,
            ..Want::default()
        });
        record(&store, from_b).unwrap();

        let list = load(&store);
        assert_eq!(list.len(), 1);
        assert_eq!(
            (list[0].episode.as_str(), list[0].hash.as_str()),
            ("al:1:7", "bb")
        );
        let (row, three) = find_episode(&list, "al:1:3").unwrap();
        assert_eq!(row.show, 1);
        assert_eq!(
            (three.hash.as_str(), three.file, three.wanted),
            ("aa", 2, Some(third))
        );
        let (_, seven) = find_episode(&list, "al:1:7").unwrap();
        assert_eq!((seven.hash.as_str(), seven.file), ("bb", 5));
        assert!(find_episode(&list, "al:1:9").is_none());
    }

    fn episode_of(show: i64, n: u32, hash: &str, link: &str) -> Entry {
        let mut e = entry(show, hash, i64::from(n));
        e.episode = format!("al:{show}:{n}");
        e.link = link.into();
        e
    }

    #[test]
    fn a_show_keeps_its_newest_hundred_episodes() {
        let store = MemoryStore::new();
        let mut dropped = Vec::new();
        for n in 1..=120 {
            dropped.extend(
                record(
                    &store,
                    episode_of(7, n, &format!("{n:040}"), "magnet:?xt=urn:btih:x"),
                )
                .unwrap()
                .dropped,
            );
        }
        let list = load(&store);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].episodes.len(), MAX_EPISODES);
        assert_eq!(list[0].episodes[0].episode, "al:7:120");
        assert_eq!(list[0].episodes[MAX_EPISODES - 1].episode, "al:7:21");
        assert!(find_episode(&list, "al:7:20").is_none());
        assert_eq!(dropped.len(), 20);
        record(&store, episode_of(7, 50, "aa", "aa")).unwrap();
        assert_eq!(load(&store)[0].episodes.len(), MAX_EPISODES);
    }

    #[test]
    fn a_dropped_episodes_torrent_file_goes_unless_a_kept_episode_uses_it() {
        let store = MemoryStore::new();
        let blob = |hash: &str| store.blob(&blob_name(hash)).unwrap().unwrap_or_default();
        store.set_blob(&blob_name("aa"), b"file-a").unwrap();
        store.set_blob(&blob_name("bb"), b"file-b").unwrap();
        record(&store, episode_of(7, 1, "aa", "aa")).unwrap();
        for n in 2..=101 {
            record(&store, episode_of(7, n, "bb", "bb")).unwrap();
        }
        assert_eq!(load(&store)[0].episodes.len(), MAX_EPISODES);
        assert!(blob("aa").is_empty());
        assert_eq!(blob("bb"), b"file-b");
        record(&store, episode_of(7, 102, "bb", "bb")).unwrap();
        assert_eq!(blob("bb"), b"file-b");
    }

    #[test]
    fn clearing_also_clears_the_kept_torrent_files() {
        let store = MemoryStore::new();
        store.set_blob(&blob_name("aa"), b"file-a").unwrap();
        record(&store, episode_of(1, 1, "aa", "aa")).unwrap();
        clear(&store).unwrap();
        assert!(load(&store).is_empty());
        assert!(
            store
                .blob(&blob_name("aa"))
                .unwrap()
                .unwrap_or_default()
                .is_empty()
        );
    }

    #[test]
    fn a_matched_torrents_episodes_move_to_their_al_keys() {
        let store = MemoryStore::new();
        let mut by_hand = entry(0, "abc", 10);
        by_hand.episode = "bt:abc:2".into();
        by_hand.file = 2;
        record(&store, by_hand).unwrap();
        assert!(find_episode(&load(&store), "al:5:3").is_none());
        let moves = [(MediaKey("bt:abc:2".into()), MediaKey::al(5, 3))];
        assert!(rekey(&store, &moves).unwrap());
        let list = load(&store);
        let (row, played) = find_episode(&list, "al:5:3").unwrap();
        assert_eq!((played.hash.as_str(), played.file), ("abc", 2));
        assert_eq!(row.episode, "al:5:3");
        assert!(find_episode(&list, "bt:abc:2").is_none());
        assert_eq!(row.show, 5);
        assert!(!rekey(&store, &moves).unwrap());
    }

    #[test]
    fn a_matched_torrent_joins_its_shows_entry_instead_of_making_a_second_row() {
        let store = MemoryStore::new();
        let mut by_hand = entry(0, "abc", 10);
        by_hand.episode = "bt:abc:2".into();
        by_hand.file = 2;
        record(&store, by_hand).unwrap();
        record(&store, episode_of(5, 1, "def", "magnet:?xt=urn:btih:def")).unwrap();
        assert_eq!(load(&store).len(), 2);
        rekey(&store, &[(MediaKey("bt:abc:2".into()), MediaKey::al(5, 3))]).unwrap();
        let list = load(&store);
        assert_eq!(list.len(), 1, "one row per show");
        assert_eq!(list[0].show, 5);
        assert_eq!(list[0].episode, "al:5:1", "the newer entry stays the row");
        let (_, played) = find_episode(&list, "al:5:3").unwrap();
        assert_eq!((played.hash.as_str(), played.file), ("abc", 2));
    }

    #[test]
    fn a_batchs_link_is_saved_once_and_read_back_for_every_episode() {
        let store = MemoryStore::new();
        let magnet = format!(
            "magnet:?xt=urn:btih:bb&dn=Batch{}",
            "&tr=udp%3A%2F%2Ftracker".repeat(20)
        );
        for n in 1..=12 {
            record(&store, episode_of(7, n, "bb", &magnet)).unwrap();
        }
        let saved = store.setting(SETTING).unwrap().unwrap();
        assert_eq!(
            saved.matches("tracker").count(),
            20,
            "the magnet is written once, not once per episode"
        );
        let list = load(&store);
        assert_eq!(list[0].episodes.len(), 12);
        assert!(list[0].episodes.iter().all(|p| p.link == magnet));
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
        assert_eq!(
            find_episode(&list, "al:1:3").map(|(_, p)| p.hash.as_str()),
            Some("cc")
        );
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
        store
            .set_setting("torrent.history", &old.to_string())
            .unwrap();
        let list = load(&store);
        assert_eq!(list.len(), 1);
        let (_, four) = find_episode(&list, "al:1:4").unwrap();
        assert_eq!(
            (
                four.hash.as_str(),
                four.file,
                four.wanted.map(|w| w.episode)
            ),
            ("aa", 0, Some(4))
        );
    }

    #[test]
    fn the_history_of_the_first_milestone_is_read_once() {
        let store = MemoryStore::new();
        let old = serde_json::json!([{ "hash": "aa", "title": "T", "size": 5, "date": 7, "file": 2, "magnet": "magnet:?xt=urn:btih:aa" }]);
        store
            .set_blob("torrent-history", old.to_string().as_bytes())
            .unwrap();
        let list = load(&store);
        assert_eq!(list.len(), 1);
        assert_eq!(
            (list[0].show, list[0].episode.as_str(), list[0].file),
            (0, "bt:aa:2", 2)
        );
        record(&store, entry(1, "bb", 20)).unwrap();
        assert_eq!(load(&store).len(), 2);
    }

    #[test]
    fn removing_a_show_forgets_it_and_restoring_puts_it_back_in_place() {
        let store = MemoryStore::new();
        record(&store, entry(1, "aa", 1)).unwrap();
        record(
            &store,
            Entry {
                link: "bb".into(),
                ..entry(2, "bb", 2)
            },
        )
        .unwrap();
        record(&store, entry(3, "cc", 3)).unwrap();
        store.set_blob(&blob_name("bb"), b"file").unwrap();
        let removed = remove_show(&store, 2).unwrap().unwrap();
        assert_eq!(removed.entry().show, 2);
        let shows: Vec<i64> = load(&store).iter().map(|e| e.show).collect();
        assert_eq!(shows, [3, 1]);
        assert!(remove_show(&store, 2).unwrap().is_none());
        restore_show(&store, removed).unwrap();
        assert_eq!(
            store.blob(&blob_name("bb")).unwrap().as_deref(),
            Some(&b"file"[..])
        );
        let shows: Vec<i64> = load(&store).iter().map(|e| e.show).collect();
        assert_eq!(shows, [3, 2, 1]);
    }
}
