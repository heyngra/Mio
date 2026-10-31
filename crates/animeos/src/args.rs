use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Args {
    pub input: Option<PathBuf>,
    pub data: Option<PathBuf>,
    pub add_folders: Vec<PathBuf>,
    pub hwdec: Option<String>,
    pub video_sync: Option<String>,
    pub mute: bool,
    pub stats: bool,
    pub looping: bool,
    pub esc_quits: bool,
    pub selftest: bool,
    pub snapshots: Option<PathBuf>,
    pub torrent_repo: Option<String>,
    pub slow: bool,
    pub expect_hwdec: Option<String>,
    pub expect_rate: bool,
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Args {
    let mut out = Args::default();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--selftest" => out.selftest = true,
            "--snapshots" => out.snapshots = it.next().map(PathBuf::from),
            "--torrent-repo" => out.torrent_repo = it.next(),
            "--mute" => out.mute = true,
            "--stats" => out.stats = true,
            "--loop" => out.looping = true,
            "--esc-quits" => out.esc_quits = true,
            "--slow" => out.slow = true,
            "--expect-rate" => out.expect_rate = true,
            "--expect-hwdec" => out.expect_hwdec = it.next(),
            "--hwdec" => out.hwdec = it.next(),
            "--video-sync" => out.video_sync = it.next(),
            "--data" => out.data = it.next().map(PathBuf::from),
            "--add-folder" => out.add_folders.extend(it.next().map(PathBuf::from)),
            _ => out.input = Some(PathBuf::from(a)),
        }
    }
    out
}

pub fn data_dir(explicit: Option<PathBuf>) -> PathBuf {
    if let Some(dir) = explicit.or_else(|| std::env::var_os("ANIMEOS_DATA").map(PathBuf::from)) {
        return dir;
    }
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("animeos")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(s: &str) -> Args {
        parse(s.split_whitespace().map(String::from))
    }

    #[test]
    fn parses_flags_and_input() {
        let a = parse_str(
            "--selftest --mute --expect-hwdec vaapi --expect-rate --video-sync display-resample --data /tmp/x clip.mp4",
        );
        assert_eq!(a.video_sync.as_deref(), Some("display-resample"));
        assert!(a.selftest && a.mute && a.expect_rate);
        assert_eq!(a.expect_hwdec.as_deref(), Some("vaapi"));
        assert_eq!(a.data, Some(PathBuf::from("/tmp/x")));
        assert_eq!(a.input, Some(PathBuf::from("clip.mp4")));
    }

    #[test]
    fn empty_is_the_home_screen() {
        assert_eq!(parse_str(""), Args::default());
    }

    #[test]
    fn explicit_data_dir_wins() {
        assert_eq!(data_dir(Some(PathBuf::from("/d"))), PathBuf::from("/d"));
    }
}
