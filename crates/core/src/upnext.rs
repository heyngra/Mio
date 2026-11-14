use crate::chapters::{Chapter, ending};

pub fn search_point(duration: f64) -> f64 {
    duration * 4.0 / 5.0
}
pub const PREBUFFER_LAST: f64 = 90.0;
pub const CARD_CUE: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Card {
    pub left: f64,
    pub fraction: f64,
}

fn cue(chapters: &[Chapter]) -> Option<(f64, f64)> {
    let ending = ending(chapters)?;
    let end = (ending.start + CARD_CUE).min(ending.end);
    (end > ending.start).then_some((ending.start, end))
}

pub fn card_at(position: f64, duration: f64, chapters: &[Chapter], lead: f64) -> Option<Card> {
    if duration <= 0.0 {
        return None;
    }
    let left = (duration - position).max(0.0);
    let lead = lead.min(duration / 2.0);
    if left <= lead {
        let fraction = if lead > 0.0 { 1.0 - left / lead } else { 1.0 };
        return Some(Card {
            left,
            fraction: fraction.clamp(0.0, 1.0),
        });
    }
    let (start, end) = cue(chapters)?;
    (position >= start && position < end).then(|| Card {
        left,
        fraction: ((position - start) / (end - start)).clamp(0.0, 1.0),
    })
}

pub fn card_change(position: f64, duration: f64, chapters: &[Chapter], lead: f64) -> Option<f64> {
    if duration <= 0.0 {
        return None;
    }
    let mut at = vec![duration - lead.min(duration / 2.0)];
    if let Some((start, end)) = cue(chapters) {
        at.extend([start, end]);
    }
    at.into_iter()
        .filter(|t| *t > position)
        .map(|t| (t - position).max(0.25))
        .reduce(f64::min)
}

pub fn search_due(position: f64, duration: f64) -> bool {
    duration > 0.0 && position >= search_point(duration)
}

pub fn prebuffer_due(position: f64, duration: f64, chapters: &[Chapter]) -> bool {
    if duration <= 0.0 {
        return false;
    }
    let from = ending(chapters)
        .map_or(duration - PREBUFFER_LAST, |c| c.start)
        .max(search_point(duration));
    position >= from
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Search,
    Prebuffer,
    Wait(f64),
    Done,
}

pub fn next_step(
    search: bool,
    searched: bool,
    prebuffered: bool,
    position: f64,
    duration: f64,
    chapters: &[Chapter],
) -> Step {
    if duration <= 0.0 {
        return Step::Done;
    }
    if search && !searched {
        return if search_due(position, duration) {
            Step::Search
        } else {
            Step::Wait(search_point(duration) - position)
        };
    }
    if prebuffered {
        return Step::Done;
    }
    if prebuffer_due(position, duration, chapters) {
        return Step::Prebuffer;
    }
    let from = ending(chapters)
        .map_or(duration - PREBUFFER_LAST, |c| c.start)
        .max(search_point(duration));
    Step::Wait(from - position)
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

    #[test]
    fn the_search_starts_at_eighty_percent() {
        assert!(!search_due(1151.0, 1440.0));
        assert!(search_due(1152.0, 1440.0));
        assert!(search_due(1439.0, 1440.0));
        assert!(!search_due(100.0, 0.0));
    }

    #[test]
    fn the_prebuffer_starts_at_the_ending_chapter() {
        let chapters = [
            ch("Part A", 90.0, 1300.0),
            ch("Ending", 1300.0, 1390.0),
            ch("Preview", 1390.0, 1440.0),
        ];
        assert!(!prebuffer_due(1299.0, 1440.0, &chapters));
        assert!(prebuffer_due(1300.0, 1440.0, &chapters));
    }

    #[test]
    fn without_an_ending_the_prebuffer_starts_ninety_seconds_before_the_end() {
        assert!(!prebuffer_due(1349.0, 1440.0, &[]));
        assert!(prebuffer_due(1350.0, 1440.0, &[]));
        let chapters = [ch("Opening", 0.0, 90.0), ch("Part A", 90.0, 1440.0)];
        assert!(!prebuffer_due(1349.0, 1440.0, &chapters));
        assert!(prebuffer_due(1350.0, 1440.0, &chapters));
    }

    #[test]
    fn the_prebuffer_never_starts_before_the_search() {
        let chapters = [
            ch("Part A", 0.0, 600.0),
            ch("Ending", 600.0, 700.0),
            ch("Preview", 700.0, 1000.0),
        ];
        assert!(!prebuffer_due(700.0, 1000.0, &chapters));
        assert!(prebuffer_due(800.0, 1000.0, &chapters));
        assert!(!prebuffer_due(10.0, 60.0, &[]));
    }

    #[test]
    fn the_card_shows_at_the_ending_for_ten_seconds_and_in_the_final_thirty() {
        let chapters = [ch("Part A", 0.0, 1300.0), ch("Ending", 1300.0, 1390.0)];
        assert_eq!(card_at(1299.0, 1440.0, &chapters, 30.0), None);
        let at_start = card_at(1300.0, 1440.0, &chapters, 30.0).unwrap();
        assert_eq!(at_start.left, 140.0);
        assert_eq!(at_start.fraction, 0.0);
        assert!(card_at(1309.0, 1440.0, &chapters, 30.0).is_some());
        assert_eq!(card_at(1310.0, 1440.0, &chapters, 30.0), None);
        assert_eq!(card_at(1385.0, 1440.0, &chapters, 30.0), None);
        let last = card_at(1410.0, 1440.0, &chapters, 30.0).unwrap();
        assert_eq!(last.left, 30.0);
        assert_eq!(last.fraction, 0.0);
        assert_eq!(card_at(1440.0, 1440.0, &chapters, 30.0).unwrap().left, 0.0);
        assert_eq!(
            card_at(1440.0, 1440.0, &chapters, 30.0).unwrap().fraction,
            1.0
        );
    }

    #[test]
    fn without_an_ending_the_card_shows_only_in_the_final_thirty_seconds() {
        assert_eq!(card_at(1409.0, 1440.0, &[], 30.0), None);
        assert!(card_at(1410.0, 1440.0, &[], 30.0).is_some());
        assert_eq!(card_at(10.0, 0.0, &[], 30.0), None);
    }

    #[test]
    fn the_lead_sets_how_long_the_card_counts_down() {
        assert_eq!(card_at(1429.0, 1440.0, &[], 10.0), None);
        let card = card_at(1435.0, 1440.0, &[], 10.0).unwrap();
        assert_eq!((card.left, card.fraction), (5.0, 0.5));
        assert_eq!(card_change(1400.0, 1440.0, &[], 10.0), Some(30.0));
    }

    #[test]
    fn without_a_lead_the_card_waits_at_the_end() {
        assert_eq!(card_at(1439.0, 1440.0, &[], 0.0), None);
        let card = card_at(1440.0, 1440.0, &[], 0.0).unwrap();
        assert_eq!((card.left, card.fraction), (0.0, 1.0));
        assert_eq!(card_change(1439.0, 1440.0, &[], 0.0), Some(1.0));
    }

    #[test]
    fn the_card_wakes_at_its_next_change_only() {
        let chapters = [ch("Part A", 0.0, 1300.0), ch("Ending", 1300.0, 1390.0)];
        assert_eq!(card_change(1000.0, 1440.0, &chapters, 30.0), Some(300.0));
        assert_eq!(card_change(1300.0, 1440.0, &chapters, 30.0), Some(10.0));
        assert_eq!(card_change(1310.0, 1440.0, &chapters, 30.0), Some(100.0));
        assert_eq!(card_change(1410.0, 1440.0, &chapters, 30.0), None);
        assert_eq!(card_change(1000.0, 1440.0, &[], 30.0), Some(410.0));
        assert_eq!(card_change(1420.0, 1440.0, &[], 30.0), None);
    }

    #[test]
    fn the_steps_follow_the_playhead() {
        let chapters = [ch("Part A", 0.0, 1300.0), ch("Ending", 1300.0, 1440.0)];
        assert_eq!(
            next_step(true, false, false, 1000.0, 1440.0, &chapters),
            Step::Wait(152.0)
        );
        assert_eq!(
            next_step(true, false, false, 1152.0, 1440.0, &chapters),
            Step::Search
        );
        assert_eq!(
            next_step(true, true, false, 1200.0, 1440.0, &chapters),
            Step::Wait(100.0)
        );
        assert_eq!(
            next_step(true, true, false, 1300.0, 1440.0, &chapters),
            Step::Prebuffer
        );
        assert_eq!(
            next_step(true, true, true, 1300.0, 1440.0, &chapters),
            Step::Done
        );
        assert_eq!(
            next_step(false, false, false, 1000.0, 1440.0, &[]),
            Step::Wait(350.0)
        );
        assert_eq!(
            next_step(false, false, false, 1350.0, 1440.0, &[]),
            Step::Prebuffer
        );
        assert_eq!(next_step(true, false, false, 10.0, 0.0, &[]), Step::Done);
    }
}
