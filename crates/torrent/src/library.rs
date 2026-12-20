use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;

use librqbit_core::magnet::Magnet;
use mio_core::library::{is_video_file, torrent_source};
use mio_core::media::FileEntry;

use crate::{FileMeta, Link};

const MAX_TORRENT: u64 = 4 << 20;
const MAX_MAGNET: u64 = 64 << 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub info_hash: String,
    pub files: Vec<FileMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    File {
        bytes: Vec<u8>,
        listing: Listing,
        index: usize,
    },
    Magnet(String),
}

fn component(part: &str) -> String {
    match part {
        "" | "." | ".." => "_".into(),
        part => part.replace(['/', '\\', ':', '\0'], "_"),
    }
}

pub fn listing(bytes: &[u8]) -> Option<Listing> {
    let torrent = librqbit::torrent_from_bytes(bytes).ok()?;
    let info_hash = torrent.info_hash.as_string();
    let info = torrent.info.data.validate().ok()?;
    let folder = info
        .info()
        .files
        .is_some()
        .then(|| info.name().map(|n| component(&n)))
        .flatten();
    let mut files: Vec<FileMeta> = info
        .iter_file_details()
        .enumerate()
        .filter(|(_, d)| !d.attrs().padding)
        .map(|(index, d)| {
            let path = d
                .filename
                .iter_components()
                .map(|c| component(&c))
                .collect::<Vec<_>>()
                .join("/");
            FileMeta {
                index,
                path: match &folder {
                    Some(folder) => format!("{folder}/{path}"),
                    None => path,
                },
                size: d.len,
            }
        })
        .collect();
    let mut reserved: HashSet<String> = files.iter().map(|file| file.path.clone()).collect();
    let mut seen = HashSet::new();
    for file in &mut files {
        if !seen.insert(file.path.clone()) {
            let (parent, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
            for attempt in 0.. {
                let group = format!("File {}-{}", file.index + 1, attempt + 1);
                let candidate = if parent.is_empty() {
                    format!("{group}/{name}")
                } else {
                    format!("{parent}/{group}/{name}")
                };
                if reserved.insert(candidate.clone()) {
                    file.path = candidate;
                    break;
                }
            }
        }
    }
    Some(Listing { info_hash, files })
}

pub fn magnets(text: &str) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    let mut hashes = HashSet::new();
    let mut names = HashSet::new();
    let mut next_suffix: HashMap<String, usize> = HashMap::new();
    for line in text.lines() {
        let Some(Link::Magnet(magnet)) = Link::parse(line) else {
            continue;
        };
        let Some(hash) = Link::Magnet(magnet.clone()).info_hash() else {
            continue;
        };
        if !hashes.insert(hash.clone()) {
            continue;
        }
        let base = Magnet::parse(&magnet)
            .ok()
            .and_then(|m| m.name)
            .map(|n| component(n.trim()))
            .filter(|n| !n.is_empty())
            .unwrap_or(hash);
        let name = if names.insert(base.clone()) {
            base
        } else {
            let next = next_suffix.entry(base.clone()).or_insert(2);
            loop {
                let candidate = format!("{base} ({})", *next);
                *next += 1;
                if names.insert(candidate.clone()) {
                    break candidate;
                }
            }
        };
        found.push((name, magnet));
    }
    found
}

fn is_magnet_list(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("magnet"))
}

fn read_capped(path: &Path) -> Option<Vec<u8>> {
    let cap = if is_magnet_list(path) {
        MAX_MAGNET
    } else {
        MAX_TORRENT
    };
    read_file(path, cap)
}

fn read_file(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

pub fn read_torrent_file(path: &Path) -> Option<Vec<u8>> {
    read_file(path, crate::TORRENT_FILE_LIMIT)
}

pub fn entries(source: &FileEntry, bytes: &[u8]) -> Vec<FileEntry> {
    let entry = |name: &str, size: u64| FileEntry {
        path: source.path.join(name),
        size,
        modified: source.modified,
    };
    if is_magnet_list(&source.path) {
        return magnets(&String::from_utf8_lossy(bytes))
            .iter()
            .map(|(name, _)| entry(name, 0))
            .collect();
    }
    listing(bytes).map_or_else(Vec::new, |listing| {
        listing
            .files
            .iter()
            .filter(|f| is_video_file(Path::new(&f.path)))
            .map(|f| entry(&f.path, f.size))
            .collect()
    })
}

pub fn scan_entries(source: &FileEntry) -> Vec<FileEntry> {
    read_capped(&source.path).map_or_else(Vec::new, |bytes| entries(source, &bytes))
}

fn inner(path: &Path, source: &Path) -> Option<String> {
    Some(
        path.strip_prefix(source)
            .ok()?
            .to_string_lossy()
            .replace('\\', "/"),
    )
}

pub fn resolve(path: &Path) -> Option<Source> {
    let source = torrent_source(path)?;
    let inner = inner(path, source)?;
    let bytes = read_capped(source)?;
    if is_magnet_list(source) {
        return magnets(&String::from_utf8_lossy(&bytes))
            .into_iter()
            .find(|(name, _)| *name == inner)
            .map(|(_, magnet)| Source::Magnet(magnet));
    }
    let listing = listing(&bytes)?;
    let index = listing.files.iter().find(|f| f.path == inner)?.index;
    Some(Source::File {
        bytes,
        listing,
        index,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn bencode_str(s: &str) -> String {
        format!("{}:{s}", s.len())
    }

    fn multi(name: &str, files: &[(&[&str], u64)]) -> Vec<u8> {
        let total: u64 = files.iter().map(|(_, len)| len).sum();
        let pieces = total.div_ceil(16384).max(1);
        let list: String = files
            .iter()
            .map(|(path, len)| {
                let parts: String = path.iter().map(|p| bencode_str(p)).collect();
                format!("d6:lengthi{len}e4:pathl{parts}ee")
            })
            .collect();
        let mut out = format!(
            "d4:infod5:filesl{list}e4:name{}12:piece lengthi16384e6:pieces{}:",
            bencode_str(name),
            pieces * 20
        )
        .into_bytes();
        out.extend(std::iter::repeat_n(b'x', (pieces * 20) as usize));
        out.extend(b"ee");
        out
    }

    fn single(name: &str, len: u64) -> Vec<u8> {
        let mut out = format!(
            "d4:infod6:lengthi{len}e4:name{}12:piece lengthi16384e6:pieces20:",
            bencode_str(name)
        )
        .into_bytes();
        out.extend([b'x'; 20]);
        out.extend(b"ee");
        out
    }

    fn source(path: &str) -> FileEntry {
        FileEntry {
            path: PathBuf::from(path),
            size: 1,
            modified: 7,
        }
    }

    #[test]
    fn a_torrent_lists_its_videos_under_its_folder() {
        let bytes = multi(
            "Show S1",
            &[
                (&["[G] Show - 01.mkv"], 100),
                (&["notes.txt"], 3),
                (&["Extras", "[G] Show - NCOP.mkv"], 50),
            ],
        );
        let listing = listing(&bytes).unwrap();
        assert_eq!(listing.info_hash.len(), 40);
        assert_eq!(listing.files[2].path, "Show S1/Extras/[G] Show - NCOP.mkv");
        assert_eq!(listing.files[2].index, 2);
        let found = entries(&source("D:/a/show.torrent"), &bytes);
        let paths: Vec<_> = found.iter().map(|e| e.key().0).collect();
        assert_eq!(
            paths,
            [
                "D:/a/show.torrent/Show S1/[G] Show - 01.mkv",
                "D:/a/show.torrent/Show S1/Extras/[G] Show - NCOP.mkv",
            ]
        );
        assert_eq!((found[0].size, found[0].modified), (100, 7));
    }

    #[test]
    fn a_single_file_torrent_is_one_entry_named_after_the_file() {
        let bytes = single("[G] Movie (2020).mp4", 10);
        let found = entries(&source("D:/a/m.torrent"), &bytes);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].key().0, "D:/a/m.torrent/[G] Movie (2020).mp4");
    }

    #[test]
    fn a_magnet_list_gives_one_entry_per_link() {
        let hash = "c12fe1c06bba254a9dc9f519b335aa7c1367a88a";
        let text = format!(
            "magnet:?xt=urn:btih:{hash}&dn=%5BG%5D+Show+-+05+%281080p%29&tr=udp%3A%2F%2Ft\r\n\
             \n\
             not a link\n\
             magnet:?xt=urn:btih:{}\n\
             magnet:?xt=urn:btih:{hash}&dn=%5BG%5D+Show+-+05+%281080p%29\n",
            "a".repeat(40)
        );
        let found = magnets(&text);
        let names: Vec<_> = found.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["[G] Show - 05 (1080p)", "a".repeat(40).as_str()]);
        let listed = entries(&source("D:/a/list.magnet"), text.as_bytes());
        assert_eq!(listed[0].key().0, "D:/a/list.magnet/[G] Show - 05 (1080p)");
    }

    #[test]
    fn equal_magnet_titles_still_resolve_to_distinct_hashes() {
        let text = format!(
            "magnet:?xt=urn:btih:{}&dn=Episode\nmagnet:?xt=urn:btih:{}&dn=Episode",
            "a".repeat(40),
            "b".repeat(40)
        );
        let found = magnets(&text);
        assert_eq!(found.len(), 2);
        assert_ne!(found[0].0, found[1].0);
    }

    #[test]
    fn broken_files_give_nothing() {
        assert!(entries(&source("D:/a/x.torrent"), b"not bencode").is_empty());
        assert!(entries(&source("D:/a/x.torrent"), b"d4:infod4:name1:xee").is_empty());
        assert!(entries(&source("D:/a/x.magnet"), b"\xff\xfe junk").is_empty());
        assert!(scan_entries(&source("D:/nowhere/x.torrent")).is_empty());
    }

    #[test]
    fn an_episode_resolves_back_to_its_file_or_link() {
        let dir = std::env::temp_dir().join(format!("mio-lib-torrent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let torrent = dir.join("show.torrent");
        std::fs::write(
            &torrent,
            multi("Show", &[(&["a.mkv"], 10), (&["[G] Show - 02.mkv"], 10)]),
        )
        .unwrap();
        let magnet = dir.join("list.magnet");
        let hash = "b".repeat(40);
        std::fs::write(
            &magnet,
            format!("magnet:?xt=urn:btih:{hash}&dn=Show+-+03\n"),
        )
        .unwrap();

        match resolve(&torrent.join("Show").join("[G] Show - 02.mkv")) {
            Some(Source::File { index, listing, .. }) => {
                assert_eq!(index, 1);
                assert_eq!(listing.files.len(), 2);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            resolve(&magnet.join("Show - 03")),
            Some(Source::Magnet(format!(
                "magnet:?xt=urn:btih:{hash}&dn=Show+-+03"
            )))
        );
        assert_eq!(resolve(&magnet.join("Show - 04")), None);
        assert_eq!(resolve(&dir.join("plain.mkv")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
