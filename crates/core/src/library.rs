use std::collections::BTreeMap;
use std::path::Path;

use crate::media::{FileEntry, MediaKey};
use crate::parse::{Kind, ParsedName, parse_filename};

const VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "avi", "webm", "mov", "m4v", "ts", "m2ts", "wmv", "flv", "ogv", "mpg", "mpeg",
];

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

pub fn is_video_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| VIDEO_EXTENSIONS.iter().any(|v| ext.eq_ignore_ascii_case(v)))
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
        let parsed = parse_filename(&name);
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
        let index = self.episodes.iter().position(|e| e.file.key() == key)?;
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
                "Show - NCED1.mkv",
                "Show - NCOP1.mkv",
                "Show - OVA.mkv",
            ]
        );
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
    fn next_after_tolerates_backslash_paths() {
        let lib = build_library([file("/m/Show - 01.mkv"), file("/m/Show - 02.mkv")]);
        let next = lib.series[0].next_after(Path::new("\\m\\Show - 01.mkv"));
        assert!(next.is_some());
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
}
