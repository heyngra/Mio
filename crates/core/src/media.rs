use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MediaKey(pub String);

impl MediaKey {
    pub fn from_path(path: &Path) -> Self {
        Self(path.to_string_lossy().replace('\\', "/"))
    }

    pub fn al(anilist_id: i64, episode: u32) -> Self {
        Self(format!("al:{anilist_id}:{episode}"))
    }

    pub fn parse_al(&self) -> Option<(i64, u32)> {
        let (id, episode) = self.0.strip_prefix("al:")?.split_once(':')?;
        Some((id.parse().ok()?, episode.parse().ok()?))
    }

    pub fn torrent(info_hash: &str, file: usize) -> Self {
        Self(format!("bt:{info_hash}:{file}"))
    }

    pub fn parse_torrent(&self) -> Option<(String, usize)> {
        let (hash, file) = self.0.strip_prefix("bt:")?.split_once(':')?;
        Some((hash.to_owned(), file.parse().ok()?))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileEntry {
    pub path: PathBuf,
    pub size: u64,
    pub modified: i64,
}

impl FileEntry {
    pub fn key(&self) -> MediaKey {
        MediaKey::from_path(&self.path)
    }

    pub fn is_key(&self, key: &MediaKey) -> bool {
        self.path
            .to_string_lossy()
            .chars()
            .map(|c| if c == '\\' { '/' } else { c })
            .eq(key.0.chars())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn al_keys_round_trip() {
        let key = MediaKey::al(154587, 6);
        assert_eq!(key.0, "al:154587:6");
        assert_eq!(key.parse_al(), Some((154587, 6)));
        assert_eq!(MediaKey::al(-52991, 1).parse_al(), Some((-52991, 1)));
        assert_eq!(MediaKey("D:/anime/a.mkv".into()).parse_al(), None);
        assert_eq!(MediaKey("al:x:1".into()).parse_al(), None);
        assert_eq!(MediaKey("bt:abc:1".into()).parse_al(), None);
    }

    #[test]
    fn torrent_keys_round_trip() {
        let key = MediaKey::torrent("abc123", 4);
        assert_eq!(key.0, "bt:abc123:4");
        assert_eq!(key.parse_torrent(), Some(("abc123".into(), 4)));
        assert_eq!(
            MediaKey::from_path(Path::new("D:\\a\\b.mkv")).parse_torrent(),
            None
        );
        assert_eq!(MediaKey::al(1, 2).parse_torrent(), None);
    }

    #[test]
    fn is_key_matches_the_allocated_key() {
        let entry = FileEntry {
            path: PathBuf::from("D:\\anime\\a.mkv"),
            size: 1,
            modified: 0,
        };
        assert!(entry.is_key(&entry.key()));
        assert!(entry.is_key(&MediaKey("D:/anime/a.mkv".into())));
        assert!(!entry.is_key(&MediaKey("D:/anime/b.mkv".into())));
        assert!(!entry.is_key(&MediaKey("D:/anime/a.mkv2".into())));
    }

    #[test]
    fn path_keys_use_forward_slashes() {
        assert_eq!(
            MediaKey::from_path(Path::new("D:\\anime\\a.mkv")).0,
            "D:/anime/a.mkv"
        );
    }
}
