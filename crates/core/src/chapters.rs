const OPENING_KEYWORDS: [&str; 4] = ["opening", "intro", "オープニング", "op"];
const OPENING_MIN_LEN: f64 = 20.0;
const OPENING_MAX_LEN: f64 = 240.0;
const SKIP_LEAD_IN: f64 = 1.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Chapter {
    pub title: String,
    pub start: f64,
    pub end: f64,
}

fn is_opening_title(title: &str) -> bool {
    let title = title.trim().to_lowercase();
    OPENING_KEYWORDS.iter().any(|keyword| {
        title.strip_prefix(keyword).is_some_and(|rest| {
            let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
            rest.chars().next().is_none_or(|c| !c.is_alphanumeric())
        })
    })
}

pub fn opening(chapters: &[Chapter]) -> Option<&Chapter> {
    chapters.iter().find(|chapter| {
        let len = chapter.end - chapter.start;
        (OPENING_MIN_LEN..=OPENING_MAX_LEN).contains(&len) && is_opening_title(&chapter.title)
    })
}

pub fn skip_target(chapters: &[Chapter], position: f64) -> Option<f64> {
    let opening = opening(chapters)?;
    (position >= opening.start - SKIP_LEAD_IN && position <= opening.end - SKIP_LEAD_IN)
        .then_some(opening.end)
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
    fn matches_opening_titles() {
        for title in [
            "OP",
            "op",
            " Opening ",
            "OPENING",
            "Intro",
            "オープニング",
            "OP1",
            "op9",
            "Opening 1",
            "Opening Credits",
            "OP - Song Name",
            "Intro: cold open",
            "OP2 (Creditless)",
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
            "Opera",
            "Prologue",
            "Ending",
            "ED",
            "Episode",
            "Preview",
            "Chapter OP",
            "",
            "OP1a",
        ] {
            assert!(!matches(title), "{title}");
        }
    }

    #[test]
    fn length_bounds() {
        assert!(opening(&[ch("OP", 0.0, 19.9)]).is_none());
        assert!(opening(&[ch("OP", 0.0, 20.0)]).is_some());
        assert!(opening(&[ch("OP", 10.0, 250.0)]).is_some());
        assert!(opening(&[ch("OP", 0.0, 240.1)]).is_none());
        assert!(opening(&[ch("OP", 50.0, 40.0)]).is_none());
    }

    #[test]
    fn first_match_wins() {
        let chapters = [
            ch("Intro", 0.0, 10.0),
            ch("Opening", 10.0, 100.0),
            ch("OP", 200.0, 290.0),
        ];
        assert_eq!(opening(&chapters), Some(&chapters[1]));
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
