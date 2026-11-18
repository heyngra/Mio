const OPENING_WORDS: [&str; 3] = ["op", "opening", "ncop"];
const OPENING_PHRASES: [&str; 5] = ["オープニング", "片头曲", "片頭曲", "片头", "片頭"];
const NOT_AN_OPENING: [&str; 6] = ["ending", "ed", "nced", "preview", "next", "recap"];
const ENDING_WORDS: [&str; 3] = ["ed", "ending", "nced"];
const ENDING_PHRASES: [&str; 3] = ["エンディング", "片尾曲", "片尾"];
const RECAP_WORDS: [&str; 2] = ["recap", "previously"];
const RECAP_PHRASES: [&str; 2] = ["あらすじ", "前回"];
const RECAP_MAX_LEN: f64 = 600.0;
const MIXED: &str = "mixed";
const OPENING_MIN_LEN: f64 = 15.0;
const OPENING_MAX_LEN: f64 = 300.0;
const SKIP_LEAD_IN: f64 = 1.0;
const ADJACENT_GAP: f64 = 1.0;
const GUESS_MIN_LEN: f64 = 85.0;
const GUESS_MAX_LEN: f64 = 95.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Chapter {
    pub title: String,
    pub start: f64,
    pub end: f64,
}

fn is_opening_token(token: &str) -> bool {
    OPENING_WORDS.iter().any(|word| {
        token
            .strip_prefix(word)
            .is_some_and(|digits| digits.is_empty() || digits.chars().all(|c| c.is_ascii_digit()))
    })
}

fn words(title: &str) -> Vec<&str> {
    title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect()
}

fn is_opening_title(title: &str) -> bool {
    let title = title.to_lowercase();
    let tokens = words(&title);
    if tokens.iter().any(|t| NOT_AN_OPENING.contains(t)) {
        return false;
    }
    tokens.iter().any(|t| is_opening_token(t))
        || OPENING_PHRASES.iter().any(|phrase| title.contains(phrase))
}

fn is_ending_title(title: &str) -> bool {
    let title = title.to_lowercase();
    let tokens = words(&title);
    if tokens.iter().any(|t| is_opening_token(t))
        || OPENING_PHRASES.iter().any(|phrase| title.contains(phrase))
    {
        return false;
    }
    let word = |t: &&str| {
        ENDING_WORDS.iter().any(|word| {
            t.strip_prefix(word)
                .is_some_and(|rest| rest.is_empty() || rest.chars().all(|c| c.is_ascii_digit()))
        })
    };
    tokens.iter().any(word) || ENDING_PHRASES.iter().any(|phrase| title.contains(phrase))
}

fn is_recap_title(title: &str) -> bool {
    let title = title.to_lowercase();
    words(&title).iter().any(|t| RECAP_WORDS.contains(t))
        || RECAP_PHRASES.iter().any(|phrase| title.contains(phrase))
}

fn recaps(chapters: &[Chapter]) -> impl Iterator<Item = &Chapter> {
    chapters.iter().filter(|chapter| {
        let len = chapter.end - chapter.start;
        (OPENING_MIN_LEN..=RECAP_MAX_LEN).contains(&len) && is_recap_title(&chapter.title)
    })
}

fn openings(chapters: &[Chapter]) -> impl Iterator<Item = &Chapter> {
    chapters.iter().filter(|chapter| {
        let len = chapter.end - chapter.start;
        (OPENING_MIN_LEN..=OPENING_MAX_LEN).contains(&len) && is_opening_title(&chapter.title)
    })
}

fn endings(chapters: &[Chapter]) -> impl Iterator<Item = &Chapter> {
    chapters.iter().filter(|chapter| {
        let len = chapter.end - chapter.start;
        (OPENING_MIN_LEN..=OPENING_MAX_LEN).contains(&len) && is_ending_title(&chapter.title)
    })
}

pub fn opening(chapters: &[Chapter]) -> Option<&Chapter> {
    openings(chapters).next()
}

pub fn ending(chapters: &[Chapter]) -> Option<&Chapter> {
    endings(chapters).next()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Skip {
    Opening,
    Recap,
    Ending,
}

fn runs<'a>(chapters: impl Iterator<Item = &'a Chapter>) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for chapter in chapters {
        match out.last_mut() {
            Some(last) if chapter.start - last.1 <= ADJACENT_GAP => {
                last.1 = last.1.max(chapter.end)
            }
            _ => out.push((chapter.start, chapter.end)),
        }
    }
    out
}

pub fn skip(chapters: &[Chapter], position: f64) -> Option<(f64, Skip)> {
    let inside = |(start, end): &(f64, f64)| {
        position >= start - SKIP_LEAD_IN && position <= end - SKIP_LEAD_IN
    };
    if let Some((_, end)) = runs(openings(chapters)).into_iter().find(inside) {
        return Some((end, Skip::Opening));
    }
    if let Some((_, end)) = runs(recaps(chapters)).into_iter().find(inside) {
        return Some((end, Skip::Recap));
    }
    runs(endings(chapters))
        .into_iter()
        .find(inside)
        .map(|(_, end)| (end, Skip::Ending))
}

pub fn skip_target(chapters: &[Chapter], position: f64) -> Option<f64> {
    skip(chapters, position).map(|(at, _)| at)
}

pub fn auto_skip_target(chapters: &[Chapter], position: f64) -> Option<f64> {
    let plain: Vec<Chapter> = chapters
        .iter()
        .filter(|c| !words(&c.title.to_lowercase()).contains(&MIXED))
        .cloned()
        .collect();
    skip_target(&plain, position)
}

pub fn names_songs(chapters: &[Chapter]) -> bool {
    opening(chapters).is_some() || ending(chapters).is_some()
}

pub fn skip_chapters(
    chapters: &[Chapter],
    fetched: &[Chapter],
    guess: bool,
    duration: f64,
) -> Vec<Chapter> {
    if names_songs(chapters) {
        return chapters.to_vec();
    }
    if !fetched.is_empty() {
        let mut merged = fetched.to_vec();
        merged.extend(
            recaps(chapters)
                .filter(|r| fetched.iter().all(|f| r.end <= f.start || r.start >= f.end))
                .cloned(),
        );
        merged.sort_by(|a, b| a.start.total_cmp(&b.start));
        return merged;
    }
    let guessed = if guess {
        guessed(chapters, duration)
    } else {
        Vec::new()
    };
    if guessed.is_empty() {
        chapters.to_vec()
    } else {
        guessed
    }
}

fn unnamed(title: &str) -> bool {
    let title = title.trim().to_lowercase();
    let rest = title
        .strip_prefix("chapter")
        .or_else(|| title.strip_prefix("ch"))
        .unwrap_or(&title);
    rest.chars()
        .all(|c| c.is_ascii_digit() || c.is_whitespace() || c.is_ascii_punctuation())
}

pub fn guessed(chapters: &[Chapter], duration: f64) -> Vec<Chapter> {
    if duration <= 0.0 || !chapters.iter().all(|c| unnamed(&c.title)) {
        return Vec::new();
    }
    let song = |c: &&Chapter| (GUESS_MIN_LEN..=GUESS_MAX_LEN).contains(&(c.end - c.start));
    let opening = chapters
        .iter()
        .filter(song)
        .find(|c| c.start < duration * 0.25);
    let ending = chapters
        .iter()
        .filter(song)
        .find(|c| c.start >= duration * 0.75);
    [(opening, "Opening"), (ending, "Ending")]
        .into_iter()
        .filter_map(|(c, title)| {
            c.map(|c| Chapter {
                title: title.into(),
                ..c.clone()
            })
        })
        .collect()
}

pub fn chapter_at(chapters: &[Chapter], position: f64) -> Option<&Chapter> {
    chapters
        .iter()
        .find(|c| position >= c.start && position < c.end)
        .or_else(|| chapters.last().filter(|c| position >= c.start))
}

pub fn segments(chapters: &[Chapter], duration: f64) -> Vec<(f32, f32)> {
    if duration <= 0.0 || chapters.is_empty() {
        return vec![(0.0, 1.0)];
    }
    let mut out: Vec<(f32, f32)> = chapters
        .iter()
        .map(|c| {
            (
                (c.start / duration).clamp(0.0, 1.0) as f32,
                (c.end / duration).clamp(0.0, 1.0) as f32,
            )
        })
        .filter(|(a, b)| b > a)
        .collect();
    if let Some(first) = out.first_mut() {
        first.0 = 0.0;
    }
    if let Some(last) = out.last_mut() {
        last.1 = 1.0;
    }
    if out.is_empty() {
        out.push((0.0, 1.0));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(title: &str, start: f64, end: f64) -> Chapter {
        Chapter {
            title: title.into(),
            start,
            end,
        }
    }

    fn matches(title: &str) -> bool {
        opening(&[ch(title, 0.0, 90.0)]).is_some()
    }

    #[test]
    fn matches_common_opening_titles() {
        for title in [
            "OP",
            "op",
            " Opening ",
            "OPENING",
            "オープニング",
            "OP1",
            "op9",
            "Opening 1",
            "Opening2",
            "Opening Credits",
            "Opening Theme",
            "OP Theme",
            "OP - Song Name",
            "OP2 (Creditless)",
            "NCOP",
            "NCOP1",
            "[OP]",
            "(Opening)",
            "Op.",
            "Chapter OP",
            "Episode 3 - Opening",
            "Anime Opening Sequence",
            "OP/Title",
            "片头曲",
            "オープニングテーマ",
        ] {
            assert!(matches(title), "{title}");
        }
    }

    #[test]
    fn rejects_other_titles() {
        for title in [
            "Operation",
            "Open Season",
            "Introduction",
            "Intro",
            "Intro: cold open",
            "Prologue (Intro)",
            "Opera",
            "Prologue",
            "Ending",
            "ED",
            "NCED",
            "Episode",
            "Preview",
            "Next Episode Preview",
            "Recap",
            "OP and ED",
            "Stop",
            "Hop",
            "OP1a",
            "Chapter 01",
            "",
        ] {
            assert!(!matches(title), "{title}");
        }
    }

    #[test]
    fn a_recap_gets_its_own_skip() {
        let chapters = [
            ch("Recap", 0.0, 80.0),
            ch("Opening", 80.0, 170.0),
            ch("Part A", 170.0, 700.0),
        ];
        assert_eq!(skip(&chapters, 10.0), Some((80.0, Skip::Recap)));
        assert_eq!(skip(&chapters, 100.0), Some((170.0, Skip::Opening)));
        assert!(!names_songs(&[ch("Previously", 0.0, 60.0)]));
        assert!(names_songs(&[ch("Opening", 0.0, 90.0)]));
        assert!(opening(&[ch("Recap", 0.0, 60.0)]).is_none());
    }

    #[test]
    fn mixed_parts_are_not_skipped_on_their_own() {
        let chapters = [ch("Mixed opening", 0.0, 90.0), ch("Ending", 1300.0, 1390.0)];
        assert_eq!(skip(&chapters, 10.0), Some((90.0, Skip::Opening)));
        assert_eq!(auto_skip_target(&chapters, 10.0), None);
        assert_eq!(auto_skip_target(&chapters, 1310.0), Some(1390.0));
    }

    #[test]
    fn length_bounds() {
        assert!(opening(&[ch("OP", 0.0, 14.9)]).is_none());
        assert!(opening(&[ch("OP", 0.0, 15.0)]).is_some());
        assert!(opening(&[ch("OP", 10.0, 310.0)]).is_some());
        assert!(opening(&[ch("OP", 0.0, 300.1)]).is_none());
        assert!(opening(&[ch("OP", 50.0, 40.0)]).is_none());
    }

    #[test]
    fn an_opening_can_be_anywhere_in_the_file() {
        let late = [
            ch("Part A", 0.0, 400.0),
            ch("OP", 400.0, 490.0),
            ch("Part B", 490.0, 1300.0),
        ];
        assert_eq!(opening(&late), Some(&late[1]));
        assert_eq!(skip_target(&late, 450.0), Some(490.0));
        assert_eq!(skip_target(&late, 10.0), None);
    }

    #[test]
    fn an_intro_before_the_opening_is_not_an_opening() {
        let chapters = [
            ch("Intro", 0.0, 163.0),
            ch("OP", 163.0, 252.0),
            ch("Episode", 252.0, 1434.0),
            ch("ED", 1434.0, 1524.0),
            ch("Preview", 1524.0, 1560.0),
        ];
        assert_eq!(opening(&chapters), Some(&chapters[1]));
        assert_eq!(skip_target(&chapters, 10.0), None);
        assert_eq!(skip_target(&chapters, 161.9), None);
        assert_eq!(skip_target(&chapters, 162.0), Some(252.0));
        assert_eq!(skip_target(&chapters, 200.0), Some(252.0));
        assert_eq!(skip_target(&chapters, 252.0), None);
        assert_eq!(skip_target(&chapters, 1500.0), Some(1524.0));
    }

    #[test]
    fn matches_common_ending_titles() {
        for title in [
            "ED",
            "ed",
            " Ending ",
            "ENDING",
            "ED2",
            "ed 3",
            "NCED",
            "Ending Credits",
            "片尾曲",
            "エンディング",
        ] {
            assert_eq!(
                ending(&[ch(title, 1300.0, 1400.0)]).map(|c| c.start),
                Some(1300.0),
                "{title}"
            );
        }
    }

    #[test]
    fn rejects_other_titles_as_endings() {
        for title in [
            "",
            "Episode",
            "Preview",
            "Next Episode",
            "Recap",
            "OP and ED",
            "End card",
            "Editor",
        ] {
            assert!(ending(&[ch(title, 1300.0, 1400.0)]).is_none(), "{title}");
        }
    }

    #[test]
    fn the_skip_button_says_what_it_skips() {
        let chapters = [
            ch("OP", 60.0, 150.0),
            ch("Part B", 150.0, 1300.0),
            ch("ED", 1300.0, 1400.0),
        ];
        assert_eq!(skip(&chapters, 100.0), Some((150.0, Skip::Opening)));
        assert_eq!(skip(&chapters, 700.0), None);
        assert_eq!(skip(&chapters, 1350.0), Some((1400.0, Skip::Ending)));
        assert_eq!(skip(&chapters, 1401.0), None);
    }

    #[test]
    fn a_split_ending_skips_in_one_go() {
        let chapters = [
            ch("Part B", 0.0, 1300.0),
            ch("ED part 1", 1300.0, 1340.0),
            ch("ED part 2", 1340.0, 1400.0),
        ];
        assert_eq!(skip(&chapters, 1310.0), Some((1400.0, Skip::Ending)));
        assert_eq!(skip(&chapters, 1390.0), Some((1400.0, Skip::Ending)));
    }

    #[test]
    fn several_openings_each_get_their_own_window() {
        let chapters = [
            ch("OP1", 0.0, 90.0),
            ch("Part A", 90.0, 600.0),
            ch("OP2", 600.0, 690.0),
            ch("Part B", 690.0, 1400.0),
        ];
        assert_eq!(skip_target(&chapters, 30.0), Some(90.0));
        assert_eq!(skip_target(&chapters, 300.0), None);
        assert_eq!(skip_target(&chapters, 650.0), Some(690.0));
    }

    #[test]
    fn adjacent_opening_chapters_skip_to_the_end_of_the_run() {
        let chapters = [
            ch("Part A", 0.0, 60.0),
            ch("OP part 1", 60.0, 100.0),
            ch("OP part 2", 100.0, 150.0),
            ch("Part B", 150.0, 600.0),
        ];
        assert_eq!(skip_target(&chapters, 70.0), Some(150.0));
        assert_eq!(skip_target(&chapters, 120.0), Some(150.0));
    }

    #[test]
    fn no_chapters() {
        assert_eq!(opening(&[]), None);
        assert_eq!(skip_target(&[], 5.0), None);
    }

    #[test]
    fn skip_target_window() {
        let chapters = [
            ch("Part A", 0.0, 60.0),
            ch("OP", 60.0, 150.0),
            ch("Part B", 150.0, 600.0),
        ];
        assert_eq!(skip_target(&chapters, 58.9), None);
        assert_eq!(skip_target(&chapters, 59.0), Some(150.0));
        assert_eq!(skip_target(&chapters, 100.0), Some(150.0));
        assert_eq!(skip_target(&chapters, 149.0), Some(150.0));
        assert_eq!(skip_target(&chapters, 149.1), None);
        assert_eq!(skip_target(&chapters, 300.0), None);
    }

    #[test]
    fn skip_target_without_opening() {
        let chapters = [ch("Part A", 0.0, 600.0)];
        assert_eq!(skip_target(&chapters, 30.0), None);
    }

    #[test]
    fn named_chapters_win_over_fetched_skip_times() {
        let fetched = [ch("Opening", 30.0, 120.0), ch("Ending", 1300.0, 1390.0)];
        let named = [ch("Part A", 0.0, 60.0), ch("OP", 60.0, 150.0)];
        assert_eq!(skip_chapters(&named, &fetched, true, 1400.0), named);
        let plain = [ch("Chapter 1", 0.0, 700.0), ch("Chapter 2", 700.0, 1400.0)];
        assert_eq!(skip_chapters(&plain, &fetched, true, 1400.0), fetched);
        assert_eq!(
            skip_target(&skip_chapters(&plain, &fetched, false, 1400.0), 50.0),
            Some(120.0)
        );
        assert_eq!(skip_chapters(&plain, &[], true, 1400.0), plain);
        assert_eq!(skip_chapters(&[], &fetched, false, 1400.0), fetched);
        let recap = [ch("Previously", 0.0, 40.0), ch("Part A", 40.0, 1400.0)];
        assert_eq!(
            skip_chapters(&recap, &fetched, true, 1400.0),
            [fetched[0].clone(), fetched[1].clone()]
        );
        let early = [ch("Previously", 0.0, 28.0), ch("Part A", 28.0, 1400.0)];
        let fetched_late = [ch("Opening", 40.0, 130.0)];
        assert_eq!(
            skip_chapters(&early, &fetched_late, true, 1400.0),
            [early[0].clone(), fetched_late[0].clone()]
        );
    }

    fn unnamed_episode() -> [Chapter; 5] {
        [
            ch("", 0.0, 120.0),
            ch("", 120.0, 210.0),
            ch("", 210.0, 1300.0),
            ch("", 1300.0, 1389.5),
            ch("", 1389.5, 1420.0),
        ]
    }

    #[test]
    fn a_ninety_second_chapter_early_is_the_opening_and_late_is_the_ending() {
        let guessed = guessed(&unnamed_episode(), 1420.0);
        assert_eq!(
            guessed,
            [ch("Opening", 120.0, 210.0), ch("Ending", 1300.0, 1389.5)]
        );
        assert_eq!(skip(&guessed, 150.0), Some((210.0, Skip::Opening)));
        assert_eq!(skip(&guessed, 1320.0), Some((1389.5, Skip::Ending)));
    }

    #[test]
    fn the_guess_needs_the_length_the_place_and_no_names() {
        let middle = [
            ch("", 0.0, 600.0),
            ch("", 600.0, 690.0),
            ch("", 690.0, 1400.0),
        ];
        assert!(guessed(&middle, 1400.0).is_empty());
        let short = [ch("", 0.0, 84.0), ch("", 84.0, 1400.0)];
        assert!(guessed(&short, 1400.0).is_empty());
        let long = [ch("", 0.0, 96.0), ch("", 96.0, 1400.0)];
        assert!(guessed(&long, 1400.0).is_empty());
        let numbered = [ch("Chapter 01", 0.0, 90.0), ch("Chapter 02", 90.0, 1400.0)];
        assert_eq!(guessed(&numbered, 1400.0).len(), 1);
        let titled = [ch("Prologue", 0.0, 90.0), ch("Part A", 90.0, 1400.0)];
        assert!(guessed(&titled, 1400.0).is_empty());
        assert!(guessed(&unnamed_episode(), 0.0).is_empty());
    }

    #[test]
    fn named_chapters_then_fetched_times_then_the_guess() {
        let fetched = [ch("Opening", 30.0, 120.0)];
        let episode = unnamed_episode();
        assert_eq!(skip_chapters(&episode, &fetched, true, 1420.0), fetched);
        assert_eq!(skip_chapters(&episode, &[], true, 1420.0).len(), 2);
        assert_eq!(skip_chapters(&episode, &[], false, 1420.0), episode);
    }

    #[test]
    fn segments_cover_the_whole_bar() {
        let chapters = vec![ch("Opening", 10.0, 100.0), ch("Part A", 100.0, 900.0)];
        let segs = segments(&chapters, 1000.0);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].0, 0.0);
        assert_eq!(segs[1].1, 1.0);
    }

    #[test]
    fn no_chapters_is_one_segment() {
        assert_eq!(segments(&[], 1000.0), vec![(0.0, 1.0)]);
        assert_eq!(segments(&[ch("a", 0.0, 1.0)], 0.0), vec![(0.0, 1.0)]);
    }

    #[test]
    fn the_chapter_at_a_position() {
        let chapters = vec![ch("A", 0.0, 10.0), ch("B", 10.0, 20.0)];
        assert_eq!(chapter_at(&chapters, 5.0).unwrap().title, "A");
        assert_eq!(chapter_at(&chapters, 10.0).unwrap().title, "B");
        assert_eq!(chapter_at(&chapters, 25.0).unwrap().title, "B");
        assert!(chapter_at(&[], 1.0).is_none());
    }
}
