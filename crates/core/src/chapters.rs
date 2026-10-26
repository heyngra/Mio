const OPENING_WORDS: [&str; 3] = ["op", "opening", "ncop"];
const OPENING_PHRASES: [&str; 5] = ["オープニング", "片头曲", "片頭曲", "片头", "片頭"];
const NOT_AN_OPENING: [&str; 6] = ["ending", "ed", "nced", "preview", "next", "recap"];
const OPENING_MIN_LEN: f64 = 15.0;
const OPENING_MAX_LEN: f64 = 300.0;
const SKIP_LEAD_IN: f64 = 1.0;
const ADJACENT_GAP: f64 = 1.0;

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

fn is_opening_title(title: &str) -> bool {
    let title = title.to_lowercase();
    let tokens: Vec<&str> = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.iter().any(|t| NOT_AN_OPENING.contains(t)) {
        return false;
    }
    tokens.iter().any(|t| is_opening_token(t))
        || OPENING_PHRASES.iter().any(|phrase| title.contains(phrase))
}

fn openings(chapters: &[Chapter]) -> impl Iterator<Item = &Chapter> {
    chapters.iter().filter(|chapter| {
        let len = chapter.end - chapter.start;
        (OPENING_MIN_LEN..=OPENING_MAX_LEN).contains(&len) && is_opening_title(&chapter.title)
    })
}

pub fn opening(chapters: &[Chapter]) -> Option<&Chapter> {
    openings(chapters).next()
}

fn opening_runs(chapters: &[Chapter]) -> Vec<(f64, f64)> {
    let mut runs: Vec<(f64, f64)> = Vec::new();
    for chapter in openings(chapters) {
        match runs.last_mut() {
            Some(last) if chapter.start - last.1 <= ADJACENT_GAP => {
                last.1 = last.1.max(chapter.end)
            }
            _ => runs.push((chapter.start, chapter.end)),
        }
    }
    runs
}

pub fn skip_target(chapters: &[Chapter], position: f64) -> Option<f64> {
    opening_runs(chapters)
        .into_iter()
        .find(|(start, end)| position >= start - SKIP_LEAD_IN && position <= end - SKIP_LEAD_IN)
        .map(|(_, end)| end)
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
        assert_eq!(skip_target(&chapters, 1500.0), None);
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
}
