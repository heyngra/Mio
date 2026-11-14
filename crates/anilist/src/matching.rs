use mio_core::library::{Series, meaningful_title, series_key};

#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub key: String,
    pub title: String,
    pub season: u32,
    pub year: Option<u32>,
    pub files: usize,
    pub max_episode: Option<u32>,
    pub signals: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Candidate {
    pub id: i64,
    pub titles: Vec<String>,
    pub format: String,
    pub episodes: Option<u32>,
    pub year: Option<u32>,
}

pub fn match_key(series_key: &str, season: u32) -> String {
    format!("{series_key}#{season}")
}

pub fn queries(series: &Series) -> Vec<Query> {
    if !meaningful_title(&series.title) {
        return Vec::new();
    }
    let title = series.title.clone();
    let key = series_key(&title);
    let mut seasons: Vec<u32> = series
        .episodes
        .iter()
        .map(|e| e.parsed.season.unwrap_or(1).max(1))
        .collect();
    seasons.sort_unstable();
    seasons.dedup();
    seasons
        .into_iter()
        .map(|season| {
            let episodes: Vec<_> = series
                .episodes
                .iter()
                .filter(|e| e.parsed.season.unwrap_or(1).max(1) == season)
                .collect();
            Query {
                key: match_key(&key, season),
                title: title.clone(),
                season,
                year: episodes.iter().find_map(|e| e.parsed.year),
                files: episodes.len(),
                max_episode: episodes
                    .iter()
                    .filter_map(|e| {
                        e.parsed
                            .episode
                            .as_ref()
                            .map(|n| n.last.unwrap_or(n.number))
                    })
                    .max(),
                signals: episodes.iter().any(|e| {
                    e.parsed.group.is_some()
                        || e.parsed.episode.is_some()
                        || e.parsed.season.is_some()
                }),
            }
        })
        .collect()
}

pub fn normalize(text: &str) -> String {
    series_key(&text.replace('&', " and "))
}

pub fn split_season(normalized: &str) -> (String, Option<u32>) {
    let words: Vec<&str> = normalized.split(' ').filter(|w| !w.is_empty()).collect();
    let n = words.len();
    let number = |w: &str| w.parse::<u32>().ok();
    let ordinal = |w: &str| {
        let digits = w.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let suffix = &w[digits.len()..];
        matches!(suffix, "st" | "nd" | "rd" | "th")
            .then(|| number(digits))
            .flatten()
    };
    let roman = |w: &str| match w {
        "ii" => Some(2),
        "iii" => Some(3),
        "iv" => Some(4),
        "v" => Some(5),
        "vi" => Some(6),
        _ => None,
    };
    let join = |end: usize| words[..end].join(" ");
    if n >= 3 && words[n - 2] == "season" && number(words[n - 1]).is_some() {
        return (join(n - 2), number(words[n - 1]));
    }
    if n >= 3 && words[n - 1] == "season" && ordinal(words[n - 2]).is_some() {
        return (join(n - 2), ordinal(words[n - 2]));
    }
    if n >= 2 {
        let last = words[n - 1];
        if let Some(s) = last
            .strip_prefix('s')
            .and_then(number)
            .filter(|s| (1..=30).contains(s))
        {
            return (join(n - 1), Some(s));
        }
        if let Some(s) = number(last)
            .filter(|s| (2..=9).contains(s))
            .or_else(|| roman(last))
        {
            return (join(n - 1), Some(s));
        }
    }
    (normalized.to_string(), None)
}

pub fn similarity(a: &str, b: &str) -> f32 {
    if a == b {
        return 1.0;
    }
    let pairs = |s: &str| -> Vec<(char, char)> {
        let chars: Vec<char> = s.chars().collect();
        chars.windows(2).map(|w| (w[0], w[1])).collect()
    };
    let x = pairs(a);
    let mut y = pairs(b);
    if x.is_empty() || y.is_empty() {
        return 0.0;
    }
    let total = x.len() + y.len();
    let mut common = 0;
    for pair in x {
        if let Some(i) = y.iter().position(|p| *p == pair) {
            y.swap_remove(i);
            common += 1;
        }
    }
    2.0 * common as f32 / total as f32
}

fn title_fit(wanted: &str, title: &str, prefix: bool) -> f32 {
    let mut fit = similarity(wanted, title);
    let (short, long) = if wanted.len() <= title.len() {
        (wanted, title)
    } else {
        (title, wanted)
    };
    if prefix && short.len() >= 4 && long.starts_with(short) && long[short.len()..].starts_with(' ')
    {
        fit = fit.max(0.8 + 0.15 * short.len() as f32 / long.len() as f32);
    }
    fit
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Score {
    pub value: f32,
    pub season_named: bool,
}

pub fn score(query: &Query, candidate: &Candidate, rank: usize) -> Score {
    let whole = normalize(&query.title);
    let (wanted, _) = split_season(&whole);
    let mut best = f32::MIN;
    let mut season_named = false;
    for title in &candidate.titles {
        let normalized = normalize(title);
        if normalized.is_empty() {
            continue;
        }
        let (base, season) = split_season(&normalized);
        let fit = title_fit(&wanted, &base, query.signals).max(title_fit(
            &whole,
            &normalized,
            query.signals,
        ));
        let adjust = match season {
            Some(s) if s == query.season && s > 1 => 0.15,
            Some(s) if s != query.season && !(s == 1 && query.season == 1) => -0.25,
            None if query.season > 1 => -0.1,
            _ => 0.0,
        };
        if season == Some(query.season) && query.season > 1 && fit >= 0.6 {
            season_named = true;
        }
        best = best.max(fit + adjust);
    }
    if best == f32::MIN {
        return Score {
            value: 0.0,
            season_named: false,
        };
    }
    let episodic = matches!(candidate.format.as_str(), "TV" | "TV_SHORT" | "ONA");
    if query.files > 1 && episodic {
        best += 0.05;
    }
    if query.files > 1 && candidate.format == "MOVIE" {
        best -= 0.1;
    }
    if query.files == 1 && query.max_episode.is_none() && candidate.format == "MOVIE" {
        best += 0.05;
    }
    if let (Some(max), Some(count)) = (query.max_episode, candidate.episodes)
        && max > count
    {
        best -= 0.1;
    }
    if let (Some(a), Some(b)) = (query.year, candidate.year) {
        best += if a == b {
            0.1
        } else if a.abs_diff(b) > 1 {
            -0.1
        } else {
            0.0
        };
    }
    best += 0.03 * (1.0 - (rank.min(8) as f32 / 8.0));
    Score {
        value: best,
        season_named,
    }
}

pub fn threshold(query: &Query) -> f32 {
    if query.signals { 0.62 } else { 0.88 }
}

pub fn best(query: &Query, candidates: &[Candidate]) -> Option<(usize, Score)> {
    candidates
        .iter()
        .enumerate()
        .map(|(rank, c)| (rank, score(query, c, rank)))
        .filter(|(_, s)| s.value >= threshold(query))
        .max_by(|a, b| a.1.value.total_cmp(&b.1.value))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use mio_core::library::build_library;
    use mio_core::media::FileEntry;

    use super::*;

    fn query(title: &str, season: u32, files: usize, max_episode: Option<u32>) -> Query {
        Query {
            key: String::new(),
            title: title.into(),
            season,
            year: None,
            files,
            max_episode,
            signals: true,
        }
    }

    fn candidate(id: i64, titles: &[&str], format: &str, episodes: Option<u32>) -> Candidate {
        Candidate {
            id,
            titles: titles.iter().map(|t| t.to_string()).collect(),
            format: format.into(),
            episodes,
            year: None,
        }
    }

    fn library(names: &[&str]) -> Vec<Series> {
        build_library(names.iter().map(|n| FileEntry {
            path: PathBuf::from(n),
            size: 1,
            modified: 0,
        }))
        .series
    }

    #[test]
    fn season_markers_come_off_the_title() {
        assert_eq!(
            split_season("kaguya sama season 2"),
            ("kaguya sama".into(), Some(2))
        );
        assert_eq!(
            split_season("kaguya sama wa kokurasetai 3rd season"),
            ("kaguya sama wa kokurasetai".into(), Some(3))
        );
        assert_eq!(
            split_season("oshi no ko s2"),
            ("oshi no ko".into(), Some(2))
        );
        assert_eq!(split_season("overlord iii"), ("overlord".into(), Some(3)));
        assert_eq!(
            split_season("tensai tachi no renai zunousen 3"),
            ("tensai tachi no renai zunousen".into(), Some(3))
        );
        assert_eq!(
            split_season("mob psycho 100"),
            ("mob psycho 100".into(), None)
        );
        assert_eq!(
            split_season("steins gate 0"),
            ("steins gate 0".into(), None)
        );
        assert_eq!(split_season("frieren"), ("frieren".into(), None));
    }

    #[test]
    fn similarity_is_one_for_the_same_text_and_low_for_strangers() {
        assert_eq!(similarity("frieren", "frieren"), 1.0);
        assert!(similarity("sousou no frieren", "sousou no frieren 2") > 0.9);
        assert!(similarity("cowboy bebop", "bocchi the rock") < 0.3);
        assert_eq!(similarity("a", "b"), 0.0);
    }

    #[test]
    fn the_right_show_wins_over_its_movie_and_sequel() {
        let q = query("Sousou no Frieren", 1, 28, Some(28));
        let candidates = [
            candidate(
                1,
                &[
                    "Sousou no Frieren 2nd Season",
                    "Frieren: Beyond Journey's End Season 2",
                ],
                "TV",
                Some(10),
            ),
            candidate(
                2,
                &[
                    "Sousou no Frieren",
                    "Frieren: Beyond Journey's End",
                    "葬送のフリーレン",
                ],
                "TV",
                Some(28),
            ),
            candidate(3, &["Sousou no Frieren: Mini Anime"], "ONA", Some(10)),
        ];
        assert_eq!(
            best(&q, &candidates).map(|(i, _)| candidates[i].id),
            Some(2)
        );
    }

    #[test]
    fn a_later_season_picks_the_entry_that_names_it() {
        let q = query("Kaguya-sama wa Kokurasetai", 3, 12, Some(12));
        let candidates = [
            candidate(
                1,
                &[
                    "Kaguya-sama wa Kokurasetai: Tensai-tachi no Renai Zunousen",
                    "Kaguya-sama: Love is War",
                ],
                "TV",
                Some(12),
            ),
            candidate(
                2,
                &[
                    "Kaguya-sama wa Kokurasetai? Tensai-tachi no Renai Zunousen",
                    "Kaguya-sama wa Kokurasetai Season 2",
                ],
                "TV",
                Some(12),
            ),
            candidate(
                3,
                &[
                    "Kaguya-sama wa Kokurasetai: Ultra Romantic",
                    "Kaguya-sama wa Kokurasetai 3rd Season",
                ],
                "TV",
                Some(13),
            ),
        ];
        let (i, s) = best(&q, &candidates).unwrap();
        assert_eq!(candidates[i].id, 3);
        assert!(s.season_named);
    }

    #[test]
    fn a_later_season_without_a_named_entry_falls_back_to_the_first() {
        let q = query("Show", 2, 12, Some(12));
        let candidates = [candidate(7, &["Show"], "TV", Some(12))];
        let (i, s) = best(&q, &candidates).unwrap();
        assert_eq!(candidates[i].id, 7);
        assert!(!s.season_named);
    }

    #[test]
    fn a_single_file_prefers_the_movie() {
        let q = query("Kimi no Na wa", 1, 1, None);
        let candidates = [
            candidate(1, &["Kimi no Na wa. Special"], "SPECIAL", Some(1)),
            candidate(2, &["Kimi no Na wa.", "Your Name."], "MOVIE", Some(1)),
        ];
        assert_eq!(
            best(&q, &candidates).map(|(i, _)| candidates[i].id),
            Some(2)
        );
    }

    #[test]
    fn names_without_anime_signals_need_a_near_exact_title() {
        let mut q = query("Holiday", 1, 1, None);
        q.signals = false;
        let candidates = [candidate(1, &["Holiday Love"], "TV", Some(12))];
        assert_eq!(best(&q, &candidates), None);
        q.signals = true;
        assert!(best(&q, &[candidate(1, &["Totally Different"], "TV", None)]).is_none());
    }

    #[test]
    fn queries_split_a_series_by_season() {
        let series = library(&[
            "D:/a/[G] Show S01E01.mkv",
            "D:/a/[G] Show S01E02.mkv",
            "D:/a/[G] Show S02E01.mkv",
        ]);
        let qs = queries(&series[0]);
        assert_eq!(qs.len(), 2);
        assert_eq!(qs[0].key, "show#1");
        assert_eq!(
            (qs[0].files, qs[0].max_episode, qs[0].signals),
            (2, Some(2), true)
        );
        assert_eq!(qs[1].key, "show#2");
        assert_eq!(qs[1].season, 2);
    }

    #[test]
    fn titles_that_name_nothing_are_not_looked_up() {
        let series = library(&["Episode 01.mkv"]);
        assert!(queries(&series[0]).is_empty());
    }
}
