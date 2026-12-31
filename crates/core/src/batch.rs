use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use crate::library::is_video_file;
use crate::parse::{Kind, bare_words, parse_filename, re};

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

static EXTRA: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(?:ncop|nced|creditless|clean[ ._-]?(?:op|ed|opening|ending)|extras?|specials?|bonus|trailers?|previews?|menus?|samples?|featurettes?|behind[ ._-]the[ ._-]scenes|pv|cm|ova|oad|nc)\b",
    )
});
static EXTRA_FOLDER: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^(?:ncop|nced|creditless|clean(?:op|ed|opening|ending)|extras?|specials?|sp|bonus|ova|oad|nc|pv|cm|trailers?|previews?|menus?|samples?|featurettes?|behindthescenes)$",
    )
});
static FOLDER_SEASON: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(?:season[ ._-]?(\d{1,2})|s(\d{1,2}))$"));
static BARE_NUMBER: LazyLock<Regex> = LazyLock::new(|| re(r"^(\d{1,3})(?:v(\d{1,2}))?\.?$"));
static NOT_A_SERIES: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?:^|\s)(?:op|opening|ed|ending|nc|ncop|nced|pv|cm|movies?|films?|parts?|vol|volume|disc|disk|cd|dvd|ova|oad|special|sp|extra|bonus|trailer|preview|menu|season|sample)\.?$",
    )
});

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

fn folder_word(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphabetic())
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn is_extra_folder(name: &str) -> bool {
    EXTRA_FOLDER.is_match(&folder_word(name))
}

fn is_extra(path: &str) -> bool {
    let mut parts: Vec<&str> = path.split('/').collect();
    let file = parts.pop().unwrap_or("");
    parts.iter().skip(1).any(|p| is_extra_folder(p))
        || (EXTRA.is_match(file) && parse_filename(file).kind != Kind::Episode)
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
    let named = named_candidates(files);
    if !named.is_empty() {
        return named;
    }
    let numbered = numbered_candidates(files);
    if !numbered.is_empty() {
        return numbered;
    }
    special_candidates(files)
}

fn bare_numbers(words: &str) -> Vec<(String, u32, u32)> {
    let tokens: Vec<&str> = words.split(' ').collect();
    tokens
        .iter()
        .enumerate()
        .filter_map(|(at, token)| {
            let caps = BARE_NUMBER.captures(token)?;
            let before = tokens[..at].join(" ");
            if NOT_A_SERIES.is_match(&before) {
                return None;
            }
            let version = caps.get(2).and_then(|v| v.as_str().parse().ok());
            Some((before, caps[1].parse().ok()?, version.unwrap_or(1)))
        })
        .collect()
}

fn numbered_candidates(files: &[BatchFile]) -> Vec<Candidate> {
    let numbered: Vec<_> = files
        .iter()
        .filter(|f| is_video_file(std::path::Path::new(&f.path)))
        .filter(|f| !is_extra(&f.path))
        .map(|f| (f, bare_numbers(&bare_words(name_of(&f.path)))))
        .collect();
    let mut series: HashMap<&str, HashSet<u32>> = HashMap::new();
    for (before, number, _) in numbered.iter().flat_map(|(_, found)| found) {
        series.entry(before).or_default().insert(*number);
    }
    numbered
        .iter()
        .filter_map(|(f, found)| {
            let mut chosen: Option<(usize, u32, u32)> = None;
            for (before, number, version) in found {
                let size = series[before.as_str()].len();
                if size > 1 && chosen.is_none_or(|(most, ..)| size > most) {
                    chosen = Some((size, *number, *version));
                }
            }
            let (_, number, version) = chosen?;
            Some(Candidate {
                index: f.index,
                size: f.size,
                season: folder_season(&f.path),
                first: number,
                last: number,
                version,
            })
        })
        .collect()
}

fn named_candidates(files: &[BatchFile]) -> Vec<Candidate> {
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

fn special_candidates(files: &[BatchFile]) -> Vec<Candidate> {
    files
        .iter()
        .filter(|f| is_video_file(std::path::Path::new(&f.path)))
        .filter(|f| !is_extra(&f.path))
        .filter_map(|f| {
            let parsed = parse_filename(name_of(&f.path));
            if parsed.season != Some(0) {
                return None;
            }
            let number = parsed.episode?;
            Some(Candidate {
                index: f.index,
                size: f.size,
                season: Some(0),
                first: number.number,
                last: number.last.unwrap_or(number.number).max(number.number),
                version: number.version.unwrap_or(1),
            })
        })
        .collect()
}

fn best(found: Vec<&Candidate>) -> Option<usize> {
    found
        .into_iter()
        .max_by_key(|c| (c.version, c.size))
        .map(|c| c.index)
}

fn single_video_fits(file: &BatchFile, wanted: Wanted) -> bool {
    if wanted.movie {
        return true;
    }
    let parsed = parse_filename(name_of(&file.path));
    let Some(number) = parsed.episode.filter(|_| parsed.kind == Kind::Episode) else {
        return true;
    };
    let last = number.last.unwrap_or(number.number).max(number.number);
    let within = |n: u32| number.number <= n && n <= last;
    if wanted.absolute.is_some_and(within) {
        return true;
    }
    let season = parsed.season.or_else(|| folder_season(&file.path));
    let same_season = !matches!((season, wanted.season), (Some(a), Some(b)) if a != b);
    within(wanted.episode) && same_season
}

pub fn pick_episode(files: &[BatchFile], wanted: Wanted) -> Option<usize> {
    let videos: Vec<&BatchFile> = files
        .iter()
        .filter(|f| is_video_file(std::path::Path::new(&f.path)))
        .collect();
    if let [only] = videos.as_slice() {
        return single_video_fits(only, wanted).then_some(only.index);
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
    let season = wanted
        .season
        .filter(|s| seasons.contains(s))
        .or_else(|| seasons.first().copied());

    let by_episode: Vec<&Candidate> = found
        .iter()
        .filter(|c| covers(c, wanted.episode))
        .filter(|c| c.season.is_none() || season.is_none() || c.season == season)
        .collect();
    if !by_episode.is_empty() {
        return best(by_episode);
    }
    if let Some(hit) = wanted
        .absolute
        .and_then(|a| best(found.iter().filter(|c| covers(c, a)).collect()))
    {
        return Some(hit);
    }

    let in_season: Vec<&Candidate> = found
        .iter()
        .filter(|c| c.season.is_none() || season.is_none() || c.season == season)
        .collect();
    let base = in_season.iter().map(|c| c.first).min()?;
    let last = in_season.iter().map(|c| c.last).max()?;
    let offset_allowed =
        season == Some(0) || wanted.episode_count.is_some_and(|count| base > count);
    let within_count = wanted
        .episode_count
        .is_none_or(|count| wanted.episode <= count);
    if base > 1
        && offset_allowed
        && within_count
        && (base..=last).all(|n| in_season.iter().any(|c| covers(c, n)))
    {
        let shifted = base.checked_add(wanted.episode.checked_sub(1)?)?;
        return best(
            in_season
                .into_iter()
                .filter(|c| covers(c, shifted))
                .collect(),
        );
    }
    None
}

pub fn next_file(files: &[BatchFile], current: usize) -> Option<usize> {
    let found = candidates(files);
    let now = found.iter().find(|c| c.index == current)?;
    let lowest = |season: Option<u32>, after: u32| {
        let first = found
            .iter()
            .filter(|c| c.season == season && c.first > after)
            .map(|c| c.first)
            .min()?;
        best(
            found
                .iter()
                .filter(|c| c.season == season && c.first == first)
                .collect(),
        )
    };
    if let Some(next) = lowest(now.season, now.last) {
        return Some(next);
    }
    let season = now.season?;
    let later = found
        .iter()
        .filter_map(|c| c.season)
        .filter(|s| *s > season)
        .min()?;
    lowest(Some(later), 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_file_of_a_hand_added_torrent_follows_the_names() {
        let batch = files(&[
            "Show/Show - 01.mkv",
            "Show/Show - 02.mkv",
            "Show/Show - 02v2.mkv",
            "Show/Show - 04.mkv",
            "Show/Extras/Show - NCOP 01.mkv",
            "Show/Show - 03.srt",
        ]);
        assert_eq!(
            next_file(&batch, 0),
            Some(2),
            "the later version of episode 2"
        );
        assert_eq!(
            next_file(&batch, 2),
            Some(3),
            "a missing episode 3 is stepped over"
        );
        assert_eq!(next_file(&batch, 3), None, "the last episode has no next");
        assert_eq!(next_file(&batch, 4), None, "an extra is not an episode");
    }

    #[test]
    fn a_season_pack_goes_on_to_the_next_season() {
        let pack = files(&[
            "Pack/Season 1/Show S01E11.mkv",
            "Pack/Season 1/Show S01E12.mkv",
            "Pack/Season 2/Show S02E01.mkv",
            "Pack/Season 2/Show S02E02.mkv",
        ]);
        assert_eq!(next_file(&pack, 0), Some(1));
        assert_eq!(
            next_file(&pack, 1),
            Some(2),
            "season 1's last episode goes on to season 2's first"
        );
        assert_eq!(next_file(&pack, 3), None);
    }

    fn files(names: &[&str]) -> Vec<BatchFile> {
        names
            .iter()
            .enumerate()
            .map(|(index, path)| BatchFile {
                index,
                path: (*path).to_string(),
                size: 300 << 20,
            })
            .collect()
    }

    fn want(episode: u32) -> Wanted {
        Wanted {
            episode,
            ..Wanted::default()
        }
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
            assert_eq!(
                pick_episode(&torrent, want(n)),
                Some(n as usize - 1),
                "episode {n}"
            );
        }
        assert_eq!(pick_episode(&torrent, want(13)), None);
    }

    #[test]
    fn bare_numbers_are_read_by_comparing_the_files() {
        for style in [
            "03 Lucky Star [DVD][ABCD1234].mkv",
            "Tengen Toppa Gurren Lagann 03 [720p].mkv",
            "Lucky_Star_03_[DVD].avi",
            "Lucky.Star.03.avi",
            "Mob Psycho 100 03 [1080p].mkv",
            "Show 03 Some Name.mkv",
            "03. Some Name.mkv",
            "03.mkv",
            "Gurren Lagann 1x03.mkv",
        ] {
            let names: Vec<String> = (1..=12)
                .map(|n| format!("Pack/{}", style.replace("03", &format!("{n:02}"))))
                .collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let torrent = files(&names);
            for n in 1..=12 {
                assert_eq!(
                    pick_episode(&torrent, want(n)),
                    Some(n as usize - 1),
                    "{style} {n}"
                );
            }
            assert_eq!(pick_episode(&torrent, want(13)), None, "{style}");
            assert_eq!(next_file(&torrent, 2), Some(3), "{style}");
        }
    }

    #[test]
    fn numbers_that_are_not_episodes_are_not_guessed() {
        for names in [
            ["Mob Psycho 100 Alpha.mkv", "Mob Psycho 100 Beta.mkv"],
            ["Show Movie 1.mkv", "Show Movie 2.mkv"],
            ["Show Opening 1.mkv", "Show Opening 2.mkv"],
            ["Show Disc 1.mkv", "Show Disc 2.mkv"],
        ] {
            let torrent = files(&names);
            assert_eq!(pick_episode(&torrent, want(1)), None, "{names:?}");
            assert_eq!(pick_episode(&torrent, want(100)), None, "{names:?}");
        }
        let mixed = files(&["Show - 01.mkv", "Show 02 Making.mkv", "Show 03 Making.mkv"]);
        assert_eq!(pick_episode(&mixed, want(2)), None);
    }

    #[test]
    fn a_season_pack_is_told_apart_by_its_season() {
        let mut names: Vec<String> = Vec::new();
        for season in 1..=2 {
            for n in 1..=8 {
                names.push(format!(
                    "Show (2020)/Season {season}/Show S{season:02}E{n:02} 1080p WEB-DL.mkv"
                ));
            }
        }
        let torrent = files(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let second = Wanted {
            episode: 5,
            season: Some(2),
            ..Wanted::default()
        };
        assert_eq!(pick_episode(&torrent, second), Some(8 + 4));
        let first = Wanted {
            episode: 5,
            season: Some(1),
            ..Wanted::default()
        };
        assert_eq!(pick_episode(&torrent, first), Some(4));
        assert_eq!(pick_episode(&torrent, want(5)), Some(4));
    }

    #[test]
    fn season_in_the_folder_only_counts_too() {
        let torrent = files(&["Show/S01/Show - 03.mkv", "Show/S02/Show - 03.mkv"]);
        let second = Wanted {
            episode: 3,
            season: Some(2),
            ..Wanted::default()
        };
        assert_eq!(pick_episode(&torrent, second), Some(1));
    }

    #[test]
    fn a_long_show_is_found_by_its_absolute_number() {
        let names: Vec<String> = (1085..=1095)
            .map(|n| format!("[Group] One Piece - {n} [1080p].mkv"))
            .collect();
        let torrent = files(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let wanted = Wanted {
            episode: 6,
            absolute: Some(1090),
            season: None,
            episode_count: Some(12),
            movie: false,
        };
        assert_eq!(pick_episode(&torrent, wanted), Some(5));
        assert_eq!(pick_episode(&torrent, want(1090)), Some(5));
    }

    #[test]
    fn plain_numbers_win_when_the_files_stay_inside_the_entry() {
        let torrent = season_of_twelve();
        let wanted = Wanted {
            episode: 4,
            absolute: Some(28),
            season: Some(1),
            episode_count: Some(12),
            movie: false,
        };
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
        let torrent = files(&[
            "[G] Special A - 01 [720p].mkv",
            "[G] Special A - 02 [720p].mkv",
        ]);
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
        let torrent = files(&[
            "[G] Show - 05v1 [1080p].mkv",
            "[G] Show - 05v2 [1080p].mkv",
            "[G] Show - 06-07 [1080p].mkv",
        ]);
        assert_eq!(pick_episode(&torrent, want(5)), Some(1));
        assert_eq!(pick_episode(&torrent, want(7)), Some(2));
    }

    #[test]
    fn the_torrents_own_folder_and_a_title_with_an_extras_word_are_not_extras() {
        let torrent = files(&[
            "Show S1 + OVA [BD]/[G] Show - 01.mkv",
            "Show S1 + OVA [BD]/[G] Show - 02.mkv",
            "Show S1 + OVA [BD]/[G] Show - 03.mkv",
        ]);
        assert_eq!(pick_episode(&torrent, want(3)), Some(2));
        let bonus = files(&[
            "[Group] Show (Bonus Edition)/[G] Show - 01.mkv",
            "[Group] Show (Bonus Edition)/[G] Show - 02.mkv",
        ]);
        assert_eq!(pick_episode(&bonus, want(2)), Some(1));
    }

    #[test]
    fn a_folder_that_is_only_an_extras_word_is_an_extra() {
        let torrent = files(&[
            "Show/[G] Show - 03.mkv",
            "Show/Specials/Show - 03.mkv",
            "Show/[NCOP 1]/Show - 03.mkv",
            "Show/ bonus /Show - 03.mkv",
        ]);
        assert_eq!(pick_episode(&torrent, want(3)), Some(0));
    }

    #[test]
    fn a_single_video_is_refused_when_its_name_says_another_episode() {
        let torrent = files(&["Show - 07.mkv"]);
        assert_eq!(pick_episode(&torrent, want(3)), None);
        assert_eq!(pick_episode(&torrent, want(7)), Some(0));
        let season_two = files(&["Show S02E03.mkv"]);
        assert_eq!(
            pick_episode(
                &season_two,
                Wanted {
                    episode: 3,
                    season: Some(1),
                    ..Wanted::default()
                }
            ),
            None
        );
        assert_eq!(
            pick_episode(
                &season_two,
                Wanted {
                    episode: 3,
                    season: Some(2),
                    ..Wanted::default()
                }
            ),
            Some(0)
        );
    }

    #[test]
    fn a_single_movie_is_taken_whatever_its_name() {
        let movie = files(&["[G] Some Movie [BD 1080p].mkv"]);
        assert_eq!(pick_episode(&movie, want(1)), Some(0));
        let flagged = Wanted {
            episode: 1,
            movie: true,
            ..Wanted::default()
        };
        assert_eq!(pick_episode(&files(&["Show - 07.mkv"]), flagged), Some(0));
    }

    #[test]
    fn season_zero_specials_with_offset_numbering_match_entry_episodes() {
        let torrent = files(&[
            "Monogatari.S00E42.1080p.AMZN.WEB-DL.JPN.DDP2.0.H.264-ToonsHub.mkv",
            "Monogatari.S00E43.1080p.AMZN.WEB-DL.JPN.DDP2.0.H.264-ToonsHub.mkv",
        ]);
        let two = |episode| Wanted {
            episode,
            episode_count: Some(2),
            ..Wanted::default()
        };
        assert_eq!(pick_episode(&torrent, two(1)), Some(0));
        assert_eq!(pick_episode(&torrent, two(2)), Some(1));
        assert_eq!(pick_episode(&torrent, two(3)), None);
        assert_eq!(pick_episode(&torrent, want(1)), Some(0));
        assert_eq!(pick_episode(&torrent, want(2)), Some(1));
        assert_eq!(next_file(&torrent, 0), Some(1));
        assert_eq!(next_file(&torrent, 1), None);
    }

    #[test]
    fn continued_numbering_beyond_episode_count_maps_by_offset() {
        let names: Vec<String> = (13..=24)
            .map(|n| format!("[Group] Show - {n:02} [1080p].mkv"))
            .collect();
        let torrent = files(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let cour_two = |episode| Wanted {
            episode,
            episode_count: Some(12),
            ..Wanted::default()
        };
        assert_eq!(pick_episode(&torrent, cour_two(1)), Some(0));
        assert_eq!(pick_episode(&torrent, cour_two(12)), Some(11));
        assert_eq!(pick_episode(&torrent, cour_two(25)), None);
        assert_eq!(pick_episode(&torrent[..6], cour_two(7)), None);
    }

    #[test]
    fn partial_and_gapped_batches_are_not_shifted() {
        let partial = files(&[
            "[Group] Show - 07 [1080p].mkv",
            "[Group] Show - 08 [1080p].mkv",
        ]);
        let twelve = Wanted {
            episode: 1,
            episode_count: Some(12),
            ..Wanted::default()
        };
        assert_eq!(pick_episode(&partial, twelve), None);

        let gapped = files(&["Show S00E10.mkv", "Show S00E42.mkv"]);
        assert_eq!(pick_episode(&gapped, want(1)), None);

        let mixed = files(&["Show S00E01.mkv", "Show S01E01.mkv", "Show S01E02.mkv"]);
        assert_eq!(pick_episode(&mixed, want(1)), Some(1));
    }
}
