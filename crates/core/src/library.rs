use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use crate::media::{FileEntry, MediaKey};
use crate::parse::{
    EpisodeNumber, Kind, ParsedName, SUBTITLE_EXTENSIONS, VIDEO_EXTENSIONS, leads_with_episode,
    parse_filename,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Episode {
    pub file: FileEntry,
    pub parsed: ParsedName,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub key: String,
    pub title: String,
    pub episodes: Vec<Episode>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Library {
    pub series: Vec<Series>,
}

impl Library {
    pub fn series_of(&self, key: &MediaKey) -> Option<usize> {
        self.series
            .iter()
            .position(|s| s.episodes.iter().any(|e| e.file.is_key(key)))
    }
}

pub fn is_video_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| VIDEO_EXTENSIONS.iter().any(|v| ext.eq_ignore_ascii_case(v)))
}

pub fn is_torrent_source(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("torrent") || ext.eq_ignore_ascii_case("magnet")
        })
}

pub fn torrent_source(path: &Path) -> Option<&Path> {
    path.ancestors().skip(1).find(|a| is_torrent_source(a))
}

pub fn is_subtitle_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            SUBTITLE_EXTENSIONS
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
        })
}

pub fn series_key(title: &str) -> String {
    let mut spaced = String::with_capacity(title.len());
    for c in title.chars() {
        if matches!(c, '\'' | '\u{2019}' | '`') {
            continue;
        }
        if c.is_alphanumeric() {
            spaced.extend(c.to_lowercase());
        } else {
            spaced.push(' ');
        }
    }
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn build_library(files: impl IntoIterator<Item = FileEntry>) -> Library {
    let mut groups: BTreeMap<String, Vec<Episode>> = BTreeMap::new();
    for file in files {
        let name = file.path.file_name().map_or_else(
            || file.path.to_string_lossy().into_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let mut parsed = parse_filename(&name);
        if is_opening_or_ending(&parsed, &name) {
            continue;
        }
        title_from_folders(&file.path, &mut parsed);
        let mut key = series_key(&parsed.title);
        if key.is_empty() {
            key = parsed.title.to_lowercase();
        }
        groups
            .entry(key)
            .or_default()
            .push(Episode { file, parsed });
    }

    let mut series: Vec<Series> = groups
        .into_iter()
        .map(|(key, mut episodes)| {
            drop_shadowed(&mut episodes);
            episodes.sort_by_cached_key(episode_order);
            let title = common_title(&episodes);
            Series {
                key,
                title,
                episodes,
            }
        })
        .collect();
    series.sort_by_cached_key(|s| (s.title.to_lowercase(), s.title.clone(), s.key.clone()));
    Library { series }
}

pub fn in_extras_folder(path: &Path) -> bool {
    path.ancestors().skip(1).take(3).any(|folder| {
        folder
            .file_name()
            .is_some_and(|name| crate::batch::is_extra_folder(&name.to_string_lossy()))
    })
}

pub fn is_opening_or_ending(parsed: &ParsedName, name: &str) -> bool {
    if let Kind::Special(label) = &parsed.kind
        && matches!(label.as_str(), "NCOP" | "NCED" | "OP" | "ED")
    {
        return true;
    }
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            let word = word.to_ascii_lowercase();
            word == "creditless"
                || ["ncop", "nced"].iter().any(|nc| {
                    word.strip_prefix(nc)
                        .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
                })
        })
}

pub fn meaningful_title(title: &str) -> bool {
    let key = series_key(title);
    let words: Vec<&str> = key
        .split(' ')
        .filter(|w| !w.chars().all(|c| c.is_ascii_digit()))
        .collect();
    key.chars().filter(|c| c.is_alphabetic()).count() >= 2
        && !matches!(
            words.join(" ").as_str(),
            "" | "episode" | "ep" | "e" | "video" | "movie" | "film" | "track" | "title"
        )
}

fn season_folder(name: &str) -> Option<Option<u32>> {
    let key = series_key(name);
    if matches!(key.as_str(), "specials" | "special" | "extras" | "sp") {
        return Some(None);
    }
    let words: Vec<&str> = key.split(' ').collect();
    let number = match words.as_slice() {
        ["season", n] => n.parse().ok(),
        [n, "season"] => n
            .trim_end_matches(|c: char| c.is_ascii_alphabetic())
            .parse()
            .ok(),
        [s] if s.len() <= 3 && s.starts_with('s') => s[1..].parse().ok(),
        _ => None,
    }?;
    Some(Some(number))
}

fn title_from_folders(path: &Path, parsed: &mut ParsedName) {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let led = leads_with_episode(&name);
    let titled = meaningful_title(&parsed.title) && !led;
    if titled && !matches!(parsed.kind, Kind::Special(_)) {
        return;
    }
    if led && parsed.episode.is_none() {
        parsed.kind = Kind::Special("SPECIAL".to_string());
    }
    let mut extras = false;
    for folder in path.ancestors().skip(1).take(3) {
        let Some(name) = folder.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            return;
        };
        if let Some(season) = season_folder(&name) {
            extras |= season.is_none();
            if parsed.season.is_none() {
                parsed.season = season;
            }
            continue;
        }
        let folder = parse_filename(&name);
        if meaningful_title(&folder.title) {
            if titled && !extras && !starts_with_title(&parsed.title, &folder.title) {
                return;
            }
            if parsed.episode.is_none()
                && let Ok(number) = parsed.title.trim().parse::<u32>()
                && number < 10_000
            {
                parsed.episode = Some(EpisodeNumber {
                    number,
                    ..EpisodeNumber::default()
                });
            }
            parsed.title = folder.title;
            parsed.season = parsed.season.or(folder.season);
            parsed.year = parsed.year.or(folder.year);
        }
        return;
    }
}

fn starts_with_title(title: &str, lead: &str) -> bool {
    let (title, lead) = (series_key(title), series_key(lead));
    title
        .strip_prefix(&lead)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

fn slot(episode: &Episode) -> Option<(u32, String, u32)> {
    let parsed = &episode.parsed;
    let number = parsed.episode.as_ref().filter(|n| n.last.is_none())?;
    let label = match &parsed.kind {
        Kind::Episode => String::new(),
        Kind::Special(label) => label.clone(),
    };
    Some((parsed.season.unwrap_or(1), label, number.number))
}

fn drop_shadowed(episodes: &mut Vec<Episode>) {
    let streamed = |e: &Episode| torrent_source(&e.file.path).is_some();
    let local: HashSet<_> = episodes
        .iter()
        .filter(|e| !streamed(e))
        .filter_map(slot)
        .collect();
    let mut kept: HashMap<(u32, String, u32), (u64, usize)> = HashMap::new();
    let mut dropped = vec![false; episodes.len()];
    for (i, episode) in episodes.iter().enumerate() {
        if !streamed(episode) {
            continue;
        }
        let Some(slot) = slot(episode) else {
            continue;
        };
        if local.contains(&slot) {
            dropped[i] = true;
            continue;
        }
        let size = episode.file.size;
        match kept.get(&slot) {
            Some(&(best, _)) if best >= size => dropped[i] = true,
            Some(&(_, at)) => {
                dropped[at] = true;
                kept.insert(slot, (size, i));
            }
            None => {
                kept.insert(slot, (size, i));
            }
        }
    }
    let mut flags = dropped.into_iter();
    episodes.retain(|_| !flags.next().unwrap_or(false));
}

type EpisodeOrder = (bool, u32, String, u32, String, String);

fn episode_order(episode: &Episode) -> EpisodeOrder {
    let parsed = &episode.parsed;
    let label = match &parsed.kind {
        Kind::Episode => String::new(),
        Kind::Special(label) => label.clone(),
    };
    let file_name = episode
        .file
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    (
        matches!(parsed.kind, Kind::Special(_)),
        parsed.season.unwrap_or(1),
        label,
        parsed.episode.as_ref().map_or(0, |e| e.number),
        file_name,
        episode.file.key().0,
    )
}

fn common_title(episodes: &[Episode]) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for episode in episodes {
        *counts.entry(episode.parsed.title.as_str()).or_default() += 1;
    }
    let mut best: Option<(&str, usize)> = None;
    for (title, count) in counts {
        if best.is_none_or(|(_, best_count)| count > best_count) {
            best = Some((title, count));
        }
    }
    best.map(|(title, _)| title.to_string()).unwrap_or_default()
}

impl Series {
    pub fn next_after(&self, current: &Path) -> Option<&Episode> {
        let key = MediaKey::from_path(current);
        let index = self.episodes.iter().position(|e| e.file.is_key(&key))?;
        self.episodes.get(index + 1)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn file(path: &str) -> FileEntry {
        FileEntry {
            path: PathBuf::from(path),
            size: 1,
            modified: 0,
        }
    }

    fn names(series: &Series) -> Vec<String> {
        series
            .episodes
            .iter()
            .map(|e| {
                e.file
                    .path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    #[test]
    fn video_extensions_are_recognised_case_insensitively() {
        for name in [
            "a.mkv",
            "a.MP4",
            "a.avi",
            "a.webm",
            "a.MOV",
            "a.m4v",
            "a.ts",
            "a.m2ts",
            "a.wmv",
            "a.flv",
            "a.ogv",
            "a.mpg",
            "a.MPEG",
            "/x/y/z.Mkv",
        ] {
            assert!(is_video_file(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn non_video_files_are_rejected() {
        for name in [
            "a.srt",
            "a.txt",
            "mkv",
            "a",
            "",
            "a.mkv.part",
            ".mkv",
            "a.jpg",
            "dir/",
        ] {
            assert!(!is_video_file(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn series_key_ignores_case_and_punctuation() {
        let a = series_key("Steins;Gate");
        assert_eq!(a, "steins gate");
        assert_eq!(a, series_key("Steins Gate"));
        assert_eq!(a, series_key("STEINS GATE"));
        assert_eq!(a, series_key("  steins:  gate!! "));
    }

    #[test]
    fn series_key_is_unicode_aware() {
        assert_eq!(series_key("Fran\u{c7}ois"), "fran\u{e7}ois");
        assert_eq!(
            series_key("\u{846c}\u{9001}\u{306e}\u{30d5}\u{30ea}\u{30fc}\u{30ec}\u{30f3}"),
            "\u{846c}\u{9001}\u{306e}\u{30d5}\u{30ea}\u{30fc}\u{30ec}\u{30f3}"
        );
    }

    #[test]
    fn series_key_drops_apostrophes_and_handles_empty() {
        assert_eq!(
            series_key("Frieren's Journey"),
            series_key("Frierens Journey")
        );
        assert_eq!(series_key(""), "");
        assert_eq!(series_key("!!! ???"), "");
    }

    #[test]
    fn series_key_keeps_season_markers_and_numbers() {
        assert_ne!(series_key("Steins;Gate 0"), series_key("Steins;Gate"));
        assert_ne!(series_key("Mob Psycho 100"), series_key("Mob Psycho"));
    }

    #[test]
    fn empty_input_gives_empty_library() {
        assert_eq!(build_library(Vec::new()), Library::default());
    }

    #[test]
    fn groups_across_release_groups_and_punctuation() {
        let lib = build_library([
            file("/m/[SubsPlease] Steins;Gate - 01 (1080p) [AAAA1111].mkv"),
            file("/m/[Erai-raws] Steins Gate - 02 [720p].mkv"),
            file("/m/STEINS GATE - 03.mkv"),
        ]);
        assert_eq!(lib.series.len(), 1);
        assert_eq!(lib.series[0].key, "steins gate");
        assert_eq!(lib.series[0].episodes.len(), 3);
    }

    #[test]
    fn seasons_group_under_one_series_and_sort_by_season() {
        let lib = build_library([
            file("/m/Title S02E01.mkv"),
            file("/m/Title 2nd Season - 02.mkv"),
            file("/m/Title - 02.mkv"),
            file("/m/Title - 01.mkv"),
        ]);
        assert_eq!(lib.series.len(), 1);
        assert_eq!(
            names(&lib.series[0]),
            [
                "Title - 01.mkv",
                "Title - 02.mkv",
                "Title S02E01.mkv",
                "Title 2nd Season - 02.mkv"
            ]
        );
    }

    #[test]
    fn numeric_titles_are_not_merged() {
        let lib = build_library([
            file("/m/Steins;Gate 0 - 01.mkv"),
            file("/m/Steins;Gate - 01.mkv"),
        ]);
        assert_eq!(lib.series.len(), 2);
    }

    #[test]
    fn titles_told_apart_by_a_parenthetical_are_not_merged() {
        let lib = build_library([
            file("/m/04/[MTBB] Nekomonogatari (Black) - 01v2 [9AD4CBD1].mkv"),
            file("/m/04/[MTBB] Nekomonogatari (Black) - 02v2 [1AA860BA].mkv"),
            file("/m/05/[MTBB] Nekomonogatari (White) - 01 [2BB971CB].mkv"),
            file("/m/06/[Other] Nekomonogatari (White) - 02 (1080p).mkv"),
        ]);
        let keys: Vec<_> = lib.series.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["nekomonogatari black", "nekomonogatari white"]);
        assert_eq!(lib.series[0].title, "Nekomonogatari (Black)");
        assert_eq!(lib.series[1].episodes.len(), 2);
    }

    #[test]
    fn episodes_sort_numerically_not_lexically() {
        let lib = build_library([
            file("/m/Show - 10.mkv"),
            file("/m/Show - 2.mkv"),
            file("/m/Show - 1.mkv"),
        ]);
        assert_eq!(
            names(&lib.series[0]),
            ["Show - 1.mkv", "Show - 2.mkv", "Show - 10.mkv"]
        );
    }

    #[test]
    fn specials_sort_last() {
        let lib = build_library([
            file("/m/Show - OVA.mkv"),
            file("/m/Show - 02.mkv"),
            file("/m/Show - NCOP1.mkv"),
            file("/m/Show S02E01.mkv"),
            file("/m/Show - 01.mkv"),
            file("/m/Show - NCED1.mkv"),
        ]);
        assert_eq!(
            names(&lib.series[0]),
            [
                "Show - 01.mkv",
                "Show - 02.mkv",
                "Show S02E01.mkv",
                "Show - OVA.mkv",
            ]
        );
    }

    #[test]
    fn files_named_by_episode_take_the_folder_title() {
        let dir = "/m/Link Click S01+OVA 1080p BDRip 10 bits DD+ x265-EMBER";
        let lib = build_library([
            file(&format!("{dir}/S01E10-Trap [16B58C1B].mkv")),
            file(&format!("{dir}/S01E02-Secret Recipe [F2ED8987].mkv")),
            file(&format!("{dir}/S01E01-Emma [014B80C6].mkv")),
            file(&format!(
                "{dir}/S01E5.5 [OVA]-Marrying by Contesting [E4123DA3].mkv"
            )),
        ]);
        assert_eq!(lib.series.len(), 1);
        assert_eq!(lib.series[0].title, "Link Click");
        let half = lib.series[0]
            .episodes
            .iter()
            .find(|e| e.parsed.episode.is_none())
            .expect("the half episode stays in the show");
        assert_eq!(half.parsed.kind, Kind::Special("SPECIAL".to_string()));
        assert_eq!(half.parsed.season, Some(1));
    }

    #[test]
    fn specials_in_a_show_folder_join_the_show() {
        let show = "/m/anime/Yamada-kun to 7-nin no Majo";
        let lib = build_library([
            file(&format!(
                "{show}/[DB]Yamada-kun to 7-nin no Majo_-_01_(10bit_BD1080p_x265).mkv"
            )),
            file(&format!(
                "{show}/Extras/[DB]Yamada-kun to 7-nin no Majo Mou Hitotsu no Suzaku-sai_-_OVA01_(10bit_DVD576p_x265).mkv"
            )),
            file(&format!(
                "{show}/Extras/[DB]Yankee-kun na Yamada-kun to Megane-chan to Majo_-_SP_(10bit_BD1080p_x265).mkv"
            )),
            file("/m/anime/Other Show - OVA.mkv"),
        ]);
        let titles: Vec<_> = lib.series.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Other Show", "Yamada-kun to 7-nin no Majo"]);
        assert_eq!(lib.series[1].episodes.len(), 3);
    }

    #[test]
    fn extras_folders_are_told_apart() {
        assert!(in_extras_folder(Path::new(
            "/m/Show/Extras/[DB]Show_-_SP.mkv"
        )));
        assert!(in_extras_folder(Path::new(
            "/m/Show/Specials/OVA/Show - 01.mkv"
        )));
        assert!(!in_extras_folder(Path::new(
            "/m/Show/Season 1/Show - 01.mkv"
        )));
        assert!(!in_extras_folder(Path::new("/m/Extras Show/Show - 01.mkv")));
    }

    #[test]
    fn openings_and_endings_are_not_episodes() {
        let lib = build_library([
            file("/m/Show/Extras/[DB]Show_-_NCED_(10bit_BD1080p_x265).mkv"),
            file("/m/Show/Extras/[DB]Show_-_NCOP_(10bit_BD1080p_x265).mkv"),
            file("/m/Show/Extras/[DB]Show Mou Hitotsu_-_OVA01_(10bit_DVD576p_x265).mkv"),
            file("/m/Show/[G] Show - OP2.mkv"),
            file("/m/Show/[G] Show - ED1.mkv"),
            file("/m/Show/[G] Show Creditless Opening.mkv"),
            file("/m/Show/[G] Show - 01.mkv"),
            file("/m/Show/[G] Edo - 01.mkv"),
        ]);
        let all: Vec<String> = lib.series.iter().flat_map(names).collect();
        assert_eq!(
            all.iter()
                .filter(|n| !n.contains("OVA01"))
                .collect::<Vec<_>>(),
            ["[G] Edo - 01.mkv", "[G] Show - 01.mkv"]
        );
        assert!(all.iter().any(|n| n.contains("OVA01")));
    }

    #[test]
    fn same_episode_ties_break_by_file_name() {
        let lib = build_library([file("/m/[B] Show - 01.mkv"), file("/m/[A] Show - 01.mkv")]);
        assert_eq!(
            names(&lib.series[0]),
            ["[A] Show - 01.mkv", "[B] Show - 01.mkv"]
        );
    }

    #[test]
    fn series_sort_case_insensitively_by_title() {
        let lib = build_library([
            file("/m/bleach - 01.mkv"),
            file("/m/Naruto - 01.mkv"),
            file("/m/Akira - 01.mkv"),
            file("/m/death note - 01.mkv"),
        ]);
        let titles: Vec<_> = lib.series.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Akira", "bleach", "death note", "Naruto"]);
    }

    #[test]
    fn series_title_is_most_common_cleaned_title() {
        let lib = build_library([
            file("/m/Steins;Gate - 01.mkv"),
            file("/m/Steins Gate - 02.mkv"),
            file("/m/Steins Gate - 03.mkv"),
        ]);
        assert_eq!(lib.series[0].title, "Steins Gate");
    }

    #[test]
    fn series_title_ties_break_alphabetically() {
        let lib = build_library([
            file("/m/Steins;Gate - 01.mkv"),
            file("/m/Steins Gate - 02.mkv"),
        ]);
        assert_eq!(lib.series[0].title, "Steins Gate");
        let reversed = build_library([
            file("/m/Steins Gate - 02.mkv"),
            file("/m/Steins;Gate - 01.mkv"),
        ]);
        assert_eq!(lib, reversed);
    }

    #[test]
    fn result_is_independent_of_input_order() {
        let paths = [
            "/m/[A] Show - 03.mkv",
            "/m/[B] Show - 03.mkv",
            "/m/Show - 01.mkv",
            "/m/Other Show S01E02.mkv",
            "/m/Show - SP1.mkv",
            "/n/Show - 02.mkv",
        ];
        let forward = build_library(paths.iter().map(|p| file(p)));
        let backward = build_library(paths.iter().rev().map(|p| file(p)));
        assert_eq!(forward, backward);
    }

    #[test]
    fn same_name_in_different_directories_is_kept_and_ordered_by_path() {
        let lib = build_library([file("/b/Show - 01.mkv"), file("/a/Show - 01.mkv")]);
        let paths: Vec<_> = lib.series[0]
            .episodes
            .iter()
            .map(|e| e.file.path.clone())
            .collect();
        assert_eq!(
            paths,
            [
                PathBuf::from("/a/Show - 01.mkv"),
                PathBuf::from("/b/Show - 01.mkv")
            ]
        );
    }

    #[test]
    fn unparseable_names_still_land_in_the_library() {
        let lib = build_library([file("/m/.mkv"), file("/m/Movie.mkv")]);
        assert_eq!(lib.series.len(), 2);
    }

    #[test]
    fn next_after_returns_following_episode() {
        let lib = build_library([
            file("/m/Show - 01.mkv"),
            file("/m/Show - 02.mkv"),
            file("/m/Show - 03.mkv"),
        ]);
        let series = &lib.series[0];
        let next = series.next_after(Path::new("/m/Show - 01.mkv")).unwrap();
        assert_eq!(next.file.path, PathBuf::from("/m/Show - 02.mkv"));
        let next = series.next_after(Path::new("/m/Show - 02.mkv")).unwrap();
        assert_eq!(next.file.path, PathBuf::from("/m/Show - 03.mkv"));
    }

    #[test]
    fn next_after_is_none_at_end_and_when_missing() {
        let lib = build_library([file("/m/Show - 01.mkv"), file("/m/Show - 02.mkv")]);
        let series = &lib.series[0];
        assert!(series.next_after(Path::new("/m/Show - 02.mkv")).is_none());
        assert!(series.next_after(Path::new("/m/Show - 99.mkv")).is_none());
        assert!(series.next_after(Path::new("")).is_none());
    }

    #[test]
    fn next_after_crosses_from_episodes_into_specials() {
        let lib = build_library([file("/m/Show - 01.mkv"), file("/m/Show - OVA.mkv")]);
        let next = lib.series[0]
            .next_after(Path::new("/m/Show - 01.mkv"))
            .unwrap();
        assert_eq!(next.parsed.kind, Kind::Special("OVA".to_string()));
    }

    #[test]
    fn next_after_uses_platform_path_separators() {
        let lib = build_library([file("/m/Show - 01.mkv"), file("/m/Show - 02.mkv")]);
        let next = lib.series[0].next_after(Path::new("\\m\\Show - 01.mkv"));
        assert_eq!(next.is_some(), cfg!(not(unix)));
    }

    #[test]
    fn next_after_on_empty_series_is_none() {
        let series = Series {
            key: String::new(),
            title: String::new(),
            episodes: Vec::new(),
        };
        assert!(series.next_after(Path::new("/m/a.mkv")).is_none());
    }

    #[test]
    fn bare_episode_names_take_the_show_and_season_from_their_folders() {
        let library = build_library([
            file("/m/Bocchi the Rock/Season 1/Episode 01.mkv"),
            file("/m/Bocchi the Rock/Season 1/Episode 02.mkv"),
            file("/m/Bocchi the Rock/Season 2/Episode 01.mkv"),
            file("/m/[Group] Mushishi (2005) [BD 1080p]/03.mkv"),
        ]);
        assert_eq!(library.series.len(), 2);
        let bocchi = &library.series[0];
        assert_eq!(bocchi.title, "Bocchi the Rock");
        assert_eq!(bocchi.episodes.len(), 3);
        let seasons: Vec<_> = bocchi.episodes.iter().map(|e| e.parsed.season).collect();
        assert_eq!(seasons, [Some(1), Some(1), Some(2)]);
        let mushishi = &library.series[1];
        assert_eq!(mushishi.title, "Mushishi");
        assert_eq!(mushishi.episodes[0].parsed.year, Some(2005));
        assert_eq!(
            mushishi.episodes[0]
                .parsed
                .episode
                .as_ref()
                .map(|e| e.number),
            Some(3)
        );
    }

    #[test]
    fn named_files_keep_their_own_title() {
        let library = build_library([file("/m/Season 2/[G] Show - 01.mkv")]);
        assert_eq!(library.series[0].title, "Show");
        assert_eq!(library.series[0].episodes[0].parsed.season, None);
    }

    #[test]
    fn torrent_episodes_are_found_under_their_source_file() {
        let inside = Path::new("D:/anime/Show.torrent/Show/[G] Show - 01.mkv");
        assert_eq!(
            torrent_source(inside),
            Some(Path::new("D:/anime/Show.torrent"))
        );
        assert_eq!(
            torrent_source(Path::new("D:/a/list.MAGNET/Show - 02")),
            Some(Path::new("D:/a/list.MAGNET"))
        );
        assert_eq!(
            torrent_source(Path::new("D:/anime/[G] Show - 01.mkv")),
            None
        );
        assert!(is_torrent_source(Path::new("x.Torrent")));
        assert!(!is_torrent_source(Path::new("x.txt")));
    }

    #[test]
    fn a_file_on_disk_wins_over_the_same_episode_in_a_torrent() {
        let sized = |path: &str, size: u64| FileEntry { size, ..file(path) };
        let library = build_library([
            file("D:/anime/[G] Show - 01.mkv"),
            sized("D:/anime/a.torrent/[G] Show - 01.mkv", 5),
            sized("D:/anime/a.torrent/[G] Show - 02.mkv", 5),
            sized("D:/anime/b.torrent/[H] Show - 02.mkv", 9),
            sized("D:/anime/b.torrent/[H] Show - 03.mkv", 9),
            file("D:/anime/c.magnet/[G] Show (01-12)"),
        ]);
        let mut paths: Vec<String> = library.series[0]
            .episodes
            .iter()
            .map(|e| e.file.key().0)
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                "D:/anime/[G] Show - 01.mkv",
                "D:/anime/b.torrent/[H] Show - 02.mkv",
                "D:/anime/b.torrent/[H] Show - 03.mkv",
                "D:/anime/c.magnet/[G] Show (01-12)",
            ]
        );
    }

    #[test]
    fn meaningful_titles() {
        assert!(meaningful_title("Bocchi the Rock"));
        assert!(meaningful_title("Mob Psycho 100"));
        assert!(!meaningful_title("Episode 01"));
        assert!(!meaningful_title("01"));
        assert!(!meaningful_title("EP 5"));
    }
}
