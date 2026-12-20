use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use mio_core::library::is_video_file;
use mio_core::media::FileEntry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Dir,
    Video,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirEntry {
    pub name: String,
    pub path: PathBuf,
    pub kind: EntryKind,
    pub size: u64,
    pub files: usize,
    pub folders: usize,
    pub counts_known: bool,
    pub modified: i64,
    pub hidden: bool,
    pub unreadable: bool,
}

const CACHED_FOLDERS: usize = 16;
const CACHE_TTL: Duration = Duration::from_secs(30);
const COUNT_FOLDERS: usize = 24;
const COUNT_ENTRIES: usize = 256;

type Cached = (PathBuf, SystemTime, Instant, Vec<DirEntry>);

static LISTINGS: Mutex<Vec<Cached>> = Mutex::new(Vec::new());

const SYSTEM_ENTRIES: [&str; 2] = ["System Volume Information", "$RECYCLE.BIN"];

fn is_hidden(name: &str) -> bool {
    name.starts_with('.') || SYSTEM_ENTRIES.iter().any(|s| name.eq_ignore_ascii_case(s))
}

fn count_children(dir: &Path) -> std::io::Result<Option<(usize, usize)>> {
    let read = fs::read_dir(dir)?;
    let mut files = 0;
    let mut folders = 0;
    for (index, entry) in read.enumerate() {
        if index == COUNT_ENTRIES {
            return Ok(None);
        }
        let entry = entry?;
        if is_hidden(&entry.file_name().to_string_lossy()) {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => folders += 1,
            Ok(_) => files += 1,
            Err(_) => {}
        }
    }
    Ok(Some((files, folders)))
}

pub fn list_dir(dir: &Path) -> Result<Vec<DirEntry>> {
    let read =
        fs::read_dir(dir).with_context(|| format!("cannot read folder {}", dir.display()))?;
    let mut entries = Vec::new();
    let mut remaining = if dir.starts_with(crate::net::NET_ROOT) {
        0
    } else {
        COUNT_FOLDERS
    };
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let hidden = is_hidden(&name);
        let path = entry.path();
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let (kind, size) = if meta.is_dir() {
            (EntryKind::Dir, 0)
        } else if is_video_file(&path) {
            (EntryKind::Video, meta.len())
        } else {
            (EntryKind::Other, meta.len())
        };
        let counted = if kind == EntryKind::Dir && remaining > 0 {
            remaining -= 1;
            count_children(&path)
        } else {
            Ok(None)
        };
        let unreadable = counted.is_err();
        let counted = counted.ok().flatten();
        let (files, folders) = counted.unwrap_or_default();
        entries.push(DirEntry {
            name,
            path,
            kind,
            size,
            files,
            folders,
            counts_known: counted.is_some(),
            modified: modified_secs(&meta),
            hidden,
            unreadable,
        });
    }
    entries.sort_by(|a, b| {
        let a_file = a.kind != EntryKind::Dir;
        let b_file = b.kind != EntryKind::Dir;
        a_file
            .cmp(&b_file)
            .then_with(|| natural_cmp(&a.name, &b.name))
    });
    Ok(entries)
}

pub fn list_dir_cached(dir: &Path) -> Result<Vec<DirEntry>> {
    let stamp = fs::metadata(dir)
        .and_then(|m| m.modified())
        .with_context(|| format!("cannot read folder {}", dir.display()))?;
    let mut cache = LISTINGS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(at) = cache.iter().position(|(path, ..)| path == dir) {
        let hit = cache.remove(at);
        if hit.1 == stamp && hit.2.elapsed() < CACHE_TTL {
            let entries = hit.3.clone();
            cache.push(hit);
            return Ok(entries);
        }
    }
    drop(cache);
    let entries = list_dir(dir)?;
    let mut cache = LISTINGS.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(path, ..)| path != dir);
    if cache.len() >= CACHED_FOLDERS {
        cache.remove(0);
    }
    cache.push((dir.to_path_buf(), stamp, Instant::now(), entries.clone()));
    Ok(entries)
}

fn modified_secs(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

pub fn scan_videos(root: &Path, max_depth: usize) -> Vec<FileEntry> {
    scan_files(root, max_depth, is_video_file)
}

pub fn scan_files(root: &Path, max_depth: usize, keep: impl Fn(&Path) -> bool) -> Vec<FileEntry> {
    scan_files_checked(root, max_depth, keep).unwrap_or_default()
}

pub fn scan_files_checked(
    root: &Path,
    max_depth: usize,
    keep: impl Fn(&Path) -> bool,
) -> std::io::Result<Vec<FileEntry>> {
    scan_files_cancellable(root, max_depth, keep, || false)
}

pub fn scan_files_cancellable(
    root: &Path,
    max_depth: usize,
    keep: impl Fn(&Path) -> bool,
    cancelled: impl Fn() -> bool,
) -> std::io::Result<Vec<FileEntry>> {
    let mut first = Some(fs::read_dir(root)?);
    let mut found = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if cancelled() {
            return Ok(Vec::new());
        }
        let Ok(read) = first.take().map_or_else(|| fs::read_dir(&dir), Ok) else {
            continue;
        };
        for entry in read.flatten() {
            if cancelled() {
                return Ok(Vec::new());
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_hidden(&name) {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if file_type.is_dir() {
                if depth < max_depth {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !keep(&path) {
                continue;
            }
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            if meta.is_file() {
                found.push(FileEntry {
                    path,
                    size: meta.len(),
                    modified: modified_secs(&meta),
                });
            }
        }
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(found)
}

fn chunks(s: &str) -> impl Iterator<Item = (bool, &str)> {
    let mut rest = s;
    std::iter::from_fn(move || {
        let first = rest.chars().next()?;
        let digit = first.is_ascii_digit();
        let end = rest
            .find(|c: char| c.is_ascii_digit() != digit)
            .unwrap_or(rest.len());
        let (head, tail) = rest.split_at(end);
        rest = tail;
        Some((digit, head))
    })
}

pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut left = chunks(a);
    let mut right = chunks(b);
    loop {
        let ord = match (left.next(), right.next()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some((true, x)), Some((true, y))) => {
                let x = x.trim_start_matches('0');
                let y = y.trim_start_matches('0');
                x.len().cmp(&y.len()).then_with(|| x.cmp(y))
            }
            (Some((_, x)), Some((_, y))) => x.to_lowercase().cmp(&y.to_lowercase()),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(entries: &[DirEntry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["Ep 10", "ep 2", "Ep 1", "abc", "Abd"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["abc", "Abd", "Ep 1", "ep 2", "Ep 10"]);
    }

    #[test]
    fn natural_order_is_total_on_equal_numbers() {
        assert_ne!(natural_cmp("a01", "a1"), Ordering::Equal);
        assert_eq!(natural_cmp("a1", "a1"), Ordering::Equal);
        assert_eq!(natural_cmp("a", "a1"), Ordering::Less);
    }

    #[test]
    fn lists_dirs_first_and_hides_system_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir(root.join("Zeta")).unwrap();
        fs::create_dir(root.join("alpha 10")).unwrap();
        fs::create_dir(root.join("alpha 2")).unwrap();
        fs::create_dir(root.join(".hidden")).unwrap();
        fs::create_dir(root.join("System Volume Information")).unwrap();
        fs::create_dir(root.join("$RECYCLE.BIN")).unwrap();
        fs::write(root.join("b.txt"), b"hello").unwrap();
        fs::write(root.join("A.nfo"), b"").unwrap();
        fs::write(root.join(".secret"), b"").unwrap();

        let all = list_dir(root).unwrap();
        assert_eq!(all.iter().filter(|e| e.hidden).count(), 4);
        let entries: Vec<DirEntry> = all.into_iter().filter(|e| !e.hidden).collect();
        assert_eq!(
            names(&entries),
            ["alpha 2", "alpha 10", "Zeta", "A.nfo", "b.txt"]
        );
        assert!(
            entries[..3]
                .iter()
                .all(|e| e.kind == EntryKind::Dir && e.size == 0)
        );
        assert_eq!(entries[4].kind, EntryKind::Other);
        assert_eq!(entries[4].size, 5);
        assert_eq!(entries[4].path, root.join("b.txt"));
    }

    #[test]
    fn video_kind_follows_core() {
        let tmp = tempfile::tempdir().unwrap();
        let video = tmp.path().join("ep.mkv");
        fs::write(&video, b"1234").unwrap();
        let entries = list_dir(tmp.path()).unwrap();
        let expected = if is_video_file(&video) {
            EntryKind::Video
        } else {
            EntryKind::Other
        };
        assert_eq!(entries[0].kind, expected);
        assert_eq!(entries[0].size, 4);
    }

    #[test]
    fn a_cached_listing_is_reused_until_the_folder_changes() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a.txt"), b"").unwrap();
        assert_eq!(list_dir_cached(tmp.path()).unwrap().len(), 1);
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(tmp.path().join("b.txt"), b"").unwrap();
        assert_eq!(list_dir_cached(tmp.path()).unwrap().len(), 2);
        assert!(list_dir_cached(&tmp.path().join("missing")).is_err());
    }

    #[test]
    fn unreadable_dir_is_error() {
        let tmp = tempfile::tempdir().unwrap();
        let err = list_dir(&tmp.path().join("missing")).unwrap_err();
        assert!(err.to_string().contains("missing"));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_dir_counts_as_dir_and_is_not_scanned() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir(root.join("real")).unwrap();
        fs::write(root.join("real").join("a.mkv"), b"x").unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        std::os::unix::fs::symlink(root, root.join("real").join("loop")).unwrap();

        let entries = list_dir(root).unwrap();
        assert!(entries.iter().all(|e| e.kind == EntryKind::Dir));
        assert_eq!(entries.len(), 2);

        let found = scan_videos(root, 10);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, root.join("real").join("a.mkv"));
    }

    #[test]
    fn scan_respects_depth_hidden_and_sorts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let deep = root.join("a").join("b");
        fs::create_dir_all(&deep).unwrap();
        fs::create_dir_all(root.join(".hid")).unwrap();
        for p in [
            root.join("z.mkv"),
            root.join("a").join("one.mkv"),
            deep.join("two.mp4"),
            root.join(".hid").join("no.mkv"),
            root.join("note.txt"),
        ] {
            fs::write(p, b"data").unwrap();
        }

        let all = scan_videos(root, 5);
        let paths: Vec<_> = all.iter().map(|f| f.path.clone()).collect();
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(paths, sorted);
        assert_eq!(paths.len(), 3);
        assert!(all.iter().all(|f| f.size == 4));

        assert_eq!(scan_videos(root, 0).len(), 1);
        assert_eq!(scan_videos(root, 1).len(), 2);
        assert!(scan_videos(&root.join("nope"), 3).is_empty());
    }

    #[test]
    fn the_scan_keeps_what_it_is_asked_for() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for name in ["a.mkv", "b.torrent", "c.magnet", "d.txt"] {
            fs::write(root.join(name), b"data").unwrap();
        }
        let found = scan_files(root, 0, |p| {
            is_video_file(p) || mio_core::library::is_torrent_source(p)
        });
        let names: Vec<_> = found
            .iter()
            .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.mkv", "b.torrent", "c.magnet"]);
    }
}
