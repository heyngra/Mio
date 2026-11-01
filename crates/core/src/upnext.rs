use crate::chapters::{Chapter, ending};

pub fn search_point(duration: f64) -> f64 {
    duration * 4.0 / 5.0
}
pub const PREBUFFER_LAST: f64 = 90.0;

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
