use std::sync::LazyLock;

use regex::Regex;

use crate::library::is_video_file;
use crate::parse::{Kind, parse_filename};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchFile {
    pub index: usize,
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Wanted {
    pub episode: u32,
    pub absolute: Option<u32>,
    pub season: Option<u32>,
    pub episode_count: Option<u32>,
    pub movie: bool,
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static regex is valid")
}

static EXTRA: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)\b(?:ncop|nced|creditless|clean[ ._-]?(?:op|ed|opening|ending)|extras?|specials?|bonus|trailers?|previews?|menus?|samples?|featurettes?|behind[ ._-]the[ ._-]scenes|pv|cm|ova|oad|nc)\b")
});
static FOLDER_SEASON: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(?:season[ ._-]?(\d{1,2})|s(\d{1,2}))$"));

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn folder_season(path: &str) -> Option<u32> {
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    parts.iter().rev().find_map(|p| {
        FOLDER_SEASON
            .captures(p.trim())
            .and_then(|c| c.get(1).or_else(|| c.get(2)))
            .and_then(|m| m.as_str().parse().ok())
    })
}

fn is_extra(path: &str) -> bool {
    let mut parts: Vec<&str> = path.split('/').collect();
    let file = parts.pop().unwrap_or("");
    parts.iter().any(|p| EXTRA.is_match(p)) || (EXTRA.is_match(file) && parse_filename(file).kind != Kind::Episode)
}

#[derive(Debug, Clone)]
struct Candidate {
    index: usize,
    size: u64,
    season: Option<u32>,
    first: u32,
    last: u32,
    version: u32,
}

fn candidates(files: &[BatchFile]) -> Vec<Candidate> {
    files
        .iter()
        .filter(|f| is_video_file(std::path::Path::new(&f.path)))
        .filter(|f| !is_extra(&f.path))
        .filter_map(|f| {
            let parsed = parse_filename(name_of(&f.path));
            if parsed.kind != Kind::Episode {
                return None;
            }
            let number = parsed.episode?;
            Some(Candidate {
                index: f.index,
                size: f.size,
                season: parsed.season.or_else(|| folder_season(&f.path)),
                first: number.number,
                last: number.last.unwrap_or(number.number).max(number.number),
                version: number.version.unwrap_or(1),
            })
        })
        .collect()
}

fn best(found: Vec<&Candidate>) -> Option<usize> {
    found.into_iter().max_by_key(|c| (c.version, c.size)).map(|c| c.index)
}

pub fn pick_episode(files: &[BatchFile], wanted: Wanted) -> Option<usize> {
    let videos: Vec<&BatchFile> = files.iter().filter(|f| is_video_file(std::path::Path::new(&f.path))).collect();
    if let [only] = videos.as_slice() {
        return Some(only.index);
    }
    let found = candidates(files);
    let covers = |c: &Candidate, n: u32| c.first <= n && n <= c.last;

    if let (Some(absolute), Some(count)) = (wanted.absolute, wanted.episode_count)
        && absolute != wanted.episode
        && found.iter().any(|c| c.last > count)
    {
        let hits: Vec<&Candidate> = found.iter().filter(|c| covers(c, absolute)).collect();
        if !hits.is_empty() {
            return best(hits);
        }
    }

    let mut seasons: Vec<u32> = found.iter().filter_map(|c| c.season).collect();
    seasons.sort_unstable();
    seasons.dedup();
    let season = wanted.season.filter(|s| seasons.contains(s)).or_else(|| seasons.first().copied());

    let by_episode: Vec<&Candidate> = found
        .iter()
        .filter(|c| covers(c, wanted.episode))
        .filter(|c| c.season.is_none() || season.is_none() || c.season == season)
        .collect();
    if !by_episode.is_empty() {
        return best(by_episode);
    }
    wanted.absolute.and_then(|a| best(found.iter().filter(|c| covers(c, a)).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: &[&str]) -> Vec<BatchFile> {
        names
            .iter()
            .enumerate()
            .map(|(index, path)| BatchFile { index, path: (*path).to_string(), size: 300 << 20 })
            .collect()
    }

    fn want(episode: u32) -> Wanted {
        Wanted { episode, ..Wanted::default() }
    }

    fn season_of_twelve() -> Vec<BatchFile> {
        let mut names: Vec<String> = (1..=12)
            .map(|n| format!("[SubsPlease] Sousou no Frieren - {n:02} (1080p) [ABCD{n:04}].mkv"))
            .collect();
        names.push("[SubsPlease] Sousou no Frieren (01-12) (1080p)/info.nfo".into());
        files(&names.iter().map(String::as_str).collect::<Vec<_>>())
    }

    #[test]
    fn a_season_of_twelve_gives_each_episode_its_file() {
        let torrent = season_of_twelve();
        for n in 1..=12 {
            assert_eq!(pick_episode(&torrent, want(n)), Some(n as usize - 1), "episode {n}");
        }
        assert_eq!(pick_episode(&torrent, want(13)), None);
    }

    #[test]
    fn a_season_pack_is_told_apart_by_its_season() {
        let mut names: Vec<String> = Vec::new();
        for season in 1..=2 {
            for n in 1..=8 {
                names.push(format!("Show (2020)/Season {season}/Show S{season:02}E{n:02} 1080p WEB-DL.mkv"));
            }
        }
        let torrent = files(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let second = Wanted { episode: 5, season: Some(2), ..Wanted::default() };
        assert_eq!(pick_episode(&torrent, second), Some(8 + 4));
        let first = Wanted { episode: 5, season: Some(1), ..Wanted::default() };
        assert_eq!(pick_episode(&torrent, first), Some(4));
        assert_eq!(pick_episode(&torrent, want(5)), Some(4));
    }

    #[test]
    fn season_in_the_folder_only_counts_too() {
        let torrent = files(&["Show/S01/Show - 03.mkv", "Show/S02/Show - 03.mkv"]);
        let second = Wanted { episode: 3, season: Some(2), ..Wanted::default() };
        assert_eq!(pick_episode(&torrent, second), Some(1));
    }

    #[test]
    fn a_long_show_is_found_by_its_absolute_number() {
        let names: Vec<String> = (1085..=1095).map(|n| format!("[Group] One Piece - {n} [1080p].mkv")).collect();
        let torrent = files(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let wanted = Wanted { episode: 6, absolute: Some(1090), season: None, episode_count: Some(12) };
        assert_eq!(pick_episode(&torrent, wanted), Some(5));
        assert_eq!(pick_episode(&torrent, want(1090)), Some(5));
    }

    #[test]
    fn plain_numbers_win_when_the_files_stay_inside_the_entry() {
        let torrent = season_of_twelve();
        let wanted = Wanted { episode: 4, absolute: Some(28), season: Some(1), episode_count: Some(12) };
        assert_eq!(pick_episode(&torrent, wanted), Some(3));
    }

    #[test]
    fn openings_endings_and_extras_are_left_out() {
        let torrent = files(&[
            "Show/NCOP/Show - NCOP 1 (BD 1080p).mkv",
            "Show/NCED/Show - NCED 1 (BD 1080p).mkv",
            "Show/Extras/Show - 01 Commentary.mkv",
            "Show/Specials/Show - 01.mkv",
            "Show/[Group] Show - 01 (BD 1080p).mkv",
            "Show/[Group] Show - 02 (BD 1080p).mkv",
            "Show/[Group] Show - NCOP1 (BD 1080p).mkv",
            "Show/[Group] Show - Creditless Ending (BD 1080p).mkv",
            "Show/sample.mkv",
            "Show/cover.jpg",
        ]);
        assert_eq!(pick_episode(&torrent, want(1)), Some(4));
        assert_eq!(pick_episode(&torrent, want(2)), Some(5));
        assert_eq!(pick_episode(&torrent[..4], want(1)), None);
    }

    #[test]
    fn a_title_with_a_special_word_is_still_an_episode() {
        let torrent = files(&["[G] Special A - 01 [720p].mkv", "[G] Special A - 02 [720p].mkv"]);
        assert_eq!(pick_episode(&torrent, want(2)), Some(1));
    }

    #[test]
    fn a_single_video_is_the_episode() {
        let torrent = files(&["[G] Some Movie [BD 1080p].mkv", "poster.jpg"]);
        assert_eq!(pick_episode(&torrent, want(1)), Some(0));
        assert_eq!(pick_episode(&torrent, want(7)), Some(0));
    }

    #[test]
    fn ranges_and_versions() {
        let torrent = files(&["[G] Show - 05v1 [1080p].mkv", "[G] Show - 05v2 [1080p].mkv", "[G] Show - 06-07 [1080p].mkv"]);
        assert_eq!(pick_episode(&torrent, want(5)), Some(1));
        assert_eq!(pick_episode(&torrent, want(7)), Some(2));
    }
}
