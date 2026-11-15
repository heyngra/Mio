use std::collections::HashMap;
use std::path::{Path, PathBuf};

use mio_core::library::Series;
use mio_core::media::MediaKey;
use mio_sources::drives::Place;

use crate::fmt;

pub const PREFIX: &str = "match.";
const PLAIN: &str = "plain";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Show(i64),
    Plain,
}

impl Choice {
    pub fn show(self) -> Option<i64> {
        match self {
            Choice::Show(id) => Some(id),
            Choice::Plain => None,
        }
    }

    pub fn setting(self, folder: &Path) -> (String, String) {
        let value = match self {
            Choice::Show(id) => id.to_string(),
            Choice::Plain => PLAIN.to_owned(),
        };
        (format!("{PREFIX}{}", folder_key(folder)), value)
    }
}

pub fn folder_key(folder: &Path) -> String {
    folder.to_string_lossy().replace('\\', "/")
}

pub fn overrides(settings: impl IntoIterator<Item = (String, String)>) -> HashMap<String, Choice> {
    settings
        .into_iter()
        .filter_map(|(name, value)| {
            let folder = name.strip_prefix(PREFIX)?;
            let choice = if value == PLAIN {
                Choice::Plain
            } else {
                Choice::Show(value.parse().ok()?)
            };
            Some((folder.to_owned(), choice))
        })
        .collect()
}

pub fn series_folder(series: &Series) -> PathBuf {
    let mut dirs = series.episodes.iter().filter_map(|e| e.file.path.parent());
    let Some(first) = dirs.next() else {
        return PathBuf::new();
    };
    dirs.fold(first.to_path_buf(), |common, dir| {
        common
            .ancestors()
            .find(|a| dir.starts_with(a))
            .map_or_else(PathBuf::new, Path::to_path_buf)
    })
}

pub fn root_of<'a>(path: &Path, roots: &'a [Place]) -> Option<&'a Place> {
    roots
        .iter()
        .filter(|r| path.starts_with(&r.path))
        .max_by_key(|r| r.path.components().count())
}

pub fn place(folder: &Path, roots: &[Place]) -> String {
    let Some(root) = root_of(folder, roots) else {
        return folder_key(folder);
    };
    match folder.strip_prefix(&root.path).map(folder_key) {
        Ok(inner) if !inner.is_empty() => format!("{} · {inner}", root.name),
        _ => root.name.clone(),
    }
}

pub fn rekey(
    files: impl IntoIterator<Item = (MediaKey, Option<MediaKey>, Option<MediaKey>)>,
) -> Vec<(MediaKey, MediaKey)> {
    files
        .into_iter()
        .filter_map(|(file, old, new)| {
            let old = old?;
            let new = new.unwrap_or(file);
            (old != new).then_some((old, new))
        })
        .collect()
}

pub fn fits(numbers: &[u32], total: Option<u32>) -> Option<String> {
    let first = *numbers.iter().min()?;
    let last = *numbers.iter().max()?;
    if total.is_some_and(|t| last > t) {
        return None;
    }
    Some(format!(
        "{} fit E{first}–{last}",
        fmt::count(numbers.len(), "file")
    ))
}

pub fn anilist_id(text: &str) -> Option<i64> {
    let text = text.trim();
    let digits = match text.split_once("anilist.co/anime/") {
        Some((_, rest)) => rest.split(|c: char| !c.is_ascii_digit()).next()?,
        None => text,
    };
    digits.parse().ok().filter(|id| *id > 0)
}

#[cfg(test)]
mod tests {
    use mio_core::library::build_library;
    use mio_core::media::FileEntry;
    use mio_store::keys::migrate;
    use mio_store::{MemoryStore, Store, WatchRecord};

    use super::*;

    fn key(s: &str) -> MediaKey {
        MediaKey(s.into())
    }

    #[test]
    fn overrides_survive_the_settings_round_trip() {
        let folder = Path::new("D:\\Anime\\Frieren");
        let settings = vec![
            Choice::Show(154587).setting(folder),
            Choice::Plain.setting(Path::new("/m/clips")),
            ("match.bad".to_owned(), "x".to_owned()),
            ("volume".to_owned(), "40".to_owned()),
        ];
        let map = overrides(settings);
        assert_eq!(map.len(), 2);
        assert_eq!(map["D:/Anime/Frieren"], Choice::Show(154587));
        assert_eq!(map["/m/clips"], Choice::Plain);
        assert_eq!(map["/m/clips"].show(), None);
    }

    #[test]
    fn a_series_folder_is_the_deepest_one_holding_every_file() {
        let library = build_library(
            [
                "/m/Anime/Show/Season 1/[G] Show - 01.mkv",
                "/m/Anime/Show/Season 2/[G] Show S2 - 01.mkv",
            ]
            .into_iter()
            .map(|p| FileEntry {
                path: PathBuf::from(p),
                size: 1,
                modified: 0,
            }),
        );
        assert_eq!(
            series_folder(&library.series[0]),
            PathBuf::from("/m/Anime/Show")
        );
        let roots = [
            Place::plain("m", PathBuf::from("/m")),
            Place::plain("Anime", PathBuf::from("/m/Anime")),
        ];
        assert_eq!(place(Path::new("/m/Anime/Show"), &roots), "Anime · Show");
        assert_eq!(place(Path::new("/m/Anime"), &roots), "Anime");
        let share = [Place::plain(
            "192.168.1.16",
            PathBuf::from("/run/mio/net/c6bc7949"),
        )];
        assert_eq!(
            place(Path::new("/run/mio/net/c6bc7949/Demo Show"), &share),
            "192.168.1.16 · Demo Show"
        );
    }

    #[test]
    fn rekeying_moves_episode_keys_to_the_new_show_or_back_to_the_files() {
        let file = |n: u32| key(&format!("D:/a/ep{n}.mkv"));
        let moves = rekey([
            (file(1), Some(MediaKey::al(5, 1)), Some(MediaKey::al(9, 1))),
            (file(2), Some(MediaKey::al(5, 2)), None),
            (file(3), None, Some(MediaKey::al(9, 3))),
            (file(4), Some(MediaKey::al(9, 4)), Some(MediaKey::al(9, 4))),
        ]);
        assert_eq!(
            moves,
            vec![
                (MediaKey::al(5, 1), MediaKey::al(9, 1)),
                (MediaKey::al(5, 2), file(2)),
            ]
        );
    }

    #[test]
    fn rekeyed_history_follows_the_new_match_and_leaves_other_shows() {
        let store = MemoryStore::new();
        let record = |k: MediaKey, position: f64, updated_at: i64| WatchRecord {
            key: k,
            title: "Show".into(),
            position,
            duration: 1400.0,
            updated_at,
        };
        store
            .save_watch(&record(MediaKey::al(5, 1), 1399.0, 10))
            .unwrap();
        store
            .save_watch(&record(MediaKey::al(5, 2), 300.0, 20))
            .unwrap();
        store
            .save_watch(&record(MediaKey::al(7, 1), 50.0, 30))
            .unwrap();
        let moves = rekey((1..=2).map(|n| {
            (
                key(&format!("D:/a/ep{n}.mkv")),
                Some(MediaKey::al(5, n)),
                Some(MediaKey::al(9, n)),
            )
        }));
        assert_eq!(migrate(&store, &moves).unwrap(), 2);
        let keys: Vec<String> = store
            .history(10)
            .unwrap()
            .into_iter()
            .map(|r| r.key.0)
            .collect();
        assert_eq!(keys, ["al:7:1", "al:9:2", "al:9:1"]);
        assert_eq!(
            store.watch(&MediaKey::al(9, 2)).unwrap().unwrap().position,
            300.0
        );
    }

    #[test]
    fn files_fit_only_when_their_numbers_stay_within_the_show() {
        let numbers: Vec<u32> = (1..=10).collect();
        assert_eq!(
            fits(&numbers, Some(28)).as_deref(),
            Some("10 files fit E1–10")
        );
        assert_eq!(fits(&numbers, None).as_deref(), Some("10 files fit E1–10"));
        assert_eq!(fits(&numbers, Some(8)), None);
        assert_eq!(fits(&[], Some(8)), None);
    }

    #[test]
    fn ids_come_from_numbers_and_anilist_links() {
        assert_eq!(anilist_id(" 154587 "), Some(154587));
        assert_eq!(
            anilist_id("https://anilist.co/anime/154587/Sousou-no-Frieren/"),
            Some(154587)
        );
        assert_eq!(anilist_id("anilist.co/anime/21"), Some(21));
        assert_eq!(anilist_id("frieren"), None);
        assert_eq!(anilist_id("0"), None);
        assert_eq!(anilist_id("https://anilist.co/manga/30002"), None);
    }
}
