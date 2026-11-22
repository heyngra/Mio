use std::sync::atomic::{AtomicU8, Ordering};

const UNWATCHED_BELOW: f64 = 10.0;
const WATCHED_PERCENT: u8 = 90;
const WATCHED_REMAINING: f64 = 60.0;
const SHORT_DURATION: f64 = 120.0;
const SHORT_WATCHED_FRACTION: f64 = 0.95;
const REWIND: f64 = 3.0;
const SAVE_MIN_POSITION: f64 = 5.0;
const PLAYED_BEFORE_MARK: f64 = 15.0;
const ENDING_AFTER_SHARE: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Progress {
    pub position: f64,
    pub duration: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ResumeState {
    Unwatched,
    InProgress { position: f64 },
    Watched,
}

static WATCHED_AT: AtomicU8 = AtomicU8::new(WATCHED_PERCENT);

pub fn set_watched_percent(percent: u8) {
    WATCHED_AT.store(percent.clamp(1, 100), Ordering::Relaxed);
}

pub fn played_to(runs: &[(f64, f64)], mark: f64, need: f64) -> bool {
    runs.iter()
        .any(|(start, end)| *end >= mark && mark - start >= need)
}

pub fn played_needed(duration: f64) -> f64 {
    PLAYED_BEFORE_MARK.min(duration / 2.0)
}

pub fn watched_mark(duration: f64, percent: u8, ending: Option<f64>) -> f64 {
    let from = watched_from_at(duration, percent);
    ending
        .filter(|start| *start > duration * ENDING_AFTER_SHARE && *start < from)
        .unwrap_or(from)
}

pub fn earned_at(runs: &[(f64, f64)], duration: f64, percent: u8, ending: Option<f64>) -> bool {
    duration > 0.0
        && played_to(
            runs,
            watched_mark(duration, percent, ending),
            played_needed(duration),
        )
}

pub fn earned(runs: &[(f64, f64)], duration: f64, ending: Option<f64>) -> bool {
    earned_at(runs, duration, WATCHED_AT.load(Ordering::Relaxed), ending)
}

pub fn saved_position_at(position: f64, duration: f64, percent: u8, earned: bool) -> f64 {
    let from = watched_from_at(duration, percent);
    if earned {
        duration
    } else if position < from {
        position
    } else {
        (from - 1.0).max(0.0)
    }
}

pub fn saved_position(position: f64, duration: f64, earned: bool) -> f64 {
    saved_position_at(
        position,
        duration,
        WATCHED_AT.load(Ordering::Relaxed),
        earned,
    )
}

pub fn watched_from(duration: f64) -> f64 {
    watched_from_at(duration, WATCHED_AT.load(Ordering::Relaxed))
}

pub fn watched_from_at(duration: f64, percent: u8) -> f64 {
    if duration < SHORT_DURATION {
        duration * SHORT_WATCHED_FRACTION
    } else {
        (duration * f64::from(percent) / 100.0).min((duration - WATCHED_REMAINING).next_up())
    }
}

pub fn classify(progress: Option<Progress>) -> ResumeState {
    classify_at(progress, WATCHED_AT.load(Ordering::Relaxed))
}

pub fn classify_at(progress: Option<Progress>, percent: u8) -> ResumeState {
    let Some(Progress { position, duration }) = progress else {
        return ResumeState::Unwatched;
    };
    if !position.is_finite()
        || !duration.is_finite()
        || duration <= 0.0
        || position < UNWATCHED_BELOW
    {
        return ResumeState::Unwatched;
    }
    if position >= watched_from_at(duration, percent) {
        ResumeState::Watched
    } else {
        ResumeState::InProgress { position }
    }
}

pub fn resume_position(progress: Option<Progress>) -> f64 {
    match classify(progress) {
        ResumeState::InProgress { position } => (position - REWIND).max(0.0),
        ResumeState::Unwatched | ResumeState::Watched => 0.0,
    }
}

pub fn watched_duration(known: f64) -> f64 {
    known.max(UNWATCHED_BELOW)
}

pub fn worth_saving(progress: Progress) -> bool {
    progress.position.is_finite()
        && progress.duration.is_finite()
        && progress.duration > 0.0
        && progress.position >= SAVE_MIN_POSITION
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(position: f64, duration: f64) -> Option<Progress> {
        Some(Progress { position, duration })
    }

    #[test]
    fn only_play_before_the_mark_counts() {
        assert!(!played_to(&[(0.0, 300.0), (1300.0, 1310.0)], 1150.0, 15.0));
        assert!(!played_to(&[(0.0, 300.0), (1300.0, 1316.0)], 1150.0, 15.0));
        assert!(!played_to(&[(1150.0, 1440.0)], 1150.0, 15.0));
        assert!(played_to(&[(1130.0, 1151.0)], 1150.0, 15.0));
        assert!(!played_to(&[(1140.0, 1151.0)], 1150.0, 15.0));
    }

    #[test]
    fn the_list_and_continue_agree_on_every_played_run() {
        let duration = 1440.0;
        let ending = Some(1290.0);
        for percent in [50u8, 70, 80, 90, 99, 100] {
            for (start, end) in [
                (0.0, 600.0),
                (0.0, 1289.0),
                (0.0, 1300.0),
                (1280.0, 1300.0),
                (1285.0, 1300.0),
                (0.0, 1100.0),
                (0.0, 1160.0),
                (0.0, 1390.0),
                (1370.0, 1440.0),
                (1435.0, 1440.0),
            ] {
                let runs = [(start, end)];
                for ending in [None, ending, Some(500.0)] {
                    let listed = earned_at(&runs, duration, percent, ending);
                    let saved = saved_position_at(end, duration, percent, listed);
                    let shown = classify_at(p(saved, duration), percent) == ResumeState::Watched;
                    assert_eq!(listed, shown, "{percent}% {start}-{end} {ending:?}");
                    if listed {
                        for later in [50u8, 80, 100] {
                            let still = classify_at(p(saved, duration), later);
                            assert_eq!(still, ResumeState::Watched, "raised to {later}%");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn an_ending_before_half_or_after_the_mark_does_not_move_it() {
        assert_eq!(
            watched_mark(1440.0, 80, Some(600.0)),
            watched_from_at(1440.0, 80)
        );
        assert_eq!(
            watched_mark(1440.0, 80, Some(1300.0)),
            watched_from_at(1440.0, 80)
        );
        assert_eq!(watched_mark(1440.0, 90, Some(1200.0)), 1200.0);
    }

    #[test]
    fn watched_from_matches_classify() {
        let from = watched_from_at(1440.0, 80);
        assert_eq!(classify_at(p(from, 1440.0), 80), ResumeState::Watched);
        assert!(matches!(
            classify_at(p(from - 1.0, 1440.0), 80),
            ResumeState::InProgress { .. }
        ));
        let from = watched_from_at(1440.0, 99);
        assert!(matches!(
            classify_at(p(from - 1.0, 1440.0), 99),
            ResumeState::InProgress { .. }
        ));
    }

    #[test]
    fn a_marked_episode_counts_as_watched_without_a_known_duration() {
        for known in [0.0, 1.0, 1440.0] {
            let d = watched_duration(known);
            assert_eq!(classify(p(d, d)), ResumeState::Watched, "{known}");
        }
        assert_eq!(watched_duration(1440.0), 1440.0);
    }

    #[test]
    fn none_is_unwatched() {
        assert_eq!(classify(None), ResumeState::Unwatched);
        assert_eq!(resume_position(None), 0.0);
    }

    #[test]
    fn start_boundary() {
        assert_eq!(classify(p(9.99, 1400.0)), ResumeState::Unwatched);
        assert_eq!(
            classify(p(10.0, 1400.0)),
            ResumeState::InProgress { position: 10.0 }
        );
    }

    #[test]
    fn invalid_duration_is_unwatched() {
        assert_eq!(classify(p(100.0, 0.0)), ResumeState::Unwatched);
        assert_eq!(classify(p(100.0, -5.0)), ResumeState::Unwatched);
    }

    #[test]
    fn watched_by_fraction() {
        assert_eq!(
            classify(p(1259.9, 1400.0)),
            ResumeState::InProgress { position: 1259.9 }
        );
        assert_eq!(classify(p(1260.0, 1400.0)), ResumeState::Watched);
    }

    #[test]
    fn the_watched_share_follows_the_setting() {
        assert_eq!(classify_at(p(1120.0, 1400.0), 80), ResumeState::Watched);
        assert_eq!(
            classify_at(p(1119.0, 1400.0), 80),
            ResumeState::InProgress { position: 1119.0 }
        );
        assert_eq!(
            classify_at(p(1260.0, 1400.0), 95),
            ResumeState::InProgress { position: 1260.0 }
        );
    }

    #[test]
    fn watched_by_remaining_time() {
        assert_eq!(
            classify(p(3000.0, 3600.0)),
            ResumeState::InProgress { position: 3000.0 }
        );
        assert_eq!(
            classify(p(240.0, 300.0)),
            ResumeState::InProgress { position: 240.0 }
        );
        assert_eq!(classify(p(240.1, 300.0)), ResumeState::Watched);
        assert_eq!(classify(p(7140.0, 7200.0)), ResumeState::Watched);
    }

    #[test]
    fn short_media_needs_95_percent() {
        assert_eq!(
            classify(p(100.0, 119.0)),
            ResumeState::InProgress { position: 100.0 }
        );
        assert_eq!(
            classify(p(113.0, 119.0)),
            ResumeState::InProgress { position: 113.0 }
        );
        assert_eq!(classify(p(114.0, 119.0)), ResumeState::Watched);
        assert_eq!(
            classify(p(60.0, 90.0)),
            ResumeState::InProgress { position: 60.0 }
        );
        assert_eq!(classify(p(86.0, 90.0)), ResumeState::Watched);
        assert_eq!(
            classify(p(85.0, 90.0)),
            ResumeState::InProgress { position: 85.0 }
        );
    }

    #[test]
    fn duration_exactly_120_uses_regular_rules() {
        assert_eq!(classify(p(108.0, 120.0)), ResumeState::Watched);
        assert_eq!(classify(p(60.1, 120.0)), ResumeState::Watched);
        assert_eq!(
            classify(p(60.0, 120.0)),
            ResumeState::InProgress { position: 60.0 }
        );
    }

    #[test]
    fn non_finite_is_unwatched() {
        assert_eq!(classify(p(f64::NAN, 1400.0)), ResumeState::Unwatched);
        assert_eq!(classify(p(100.0, f64::NAN)), ResumeState::Unwatched);
        assert_eq!(classify(p(f64::INFINITY, 1400.0)), ResumeState::Unwatched);
        assert_eq!(classify(p(100.0, f64::INFINITY)), ResumeState::Unwatched);
        assert_eq!(
            classify(p(f64::NEG_INFINITY, 1400.0)),
            ResumeState::Unwatched
        );
    }

    #[test]
    fn resume_rewinds_three_seconds() {
        assert_eq!(resume_position(p(300.0, 1400.0)), 297.0);
        assert_eq!(resume_position(p(10.0, 1400.0)), 7.0);
    }

    #[test]
    fn resume_is_zero_when_not_in_progress() {
        assert_eq!(resume_position(p(5.0, 1400.0)), 0.0);
        assert_eq!(resume_position(p(1390.0, 1400.0)), 0.0);
        assert_eq!(resume_position(p(f64::NAN, 1400.0)), 0.0);
    }

    #[test]
    fn worth_saving_boundaries() {
        assert!(!worth_saving(Progress {
            position: 4.99,
            duration: 1400.0
        }));
        assert!(worth_saving(Progress {
            position: 5.0,
            duration: 1400.0
        }));
        assert!(!worth_saving(Progress {
            position: 100.0,
            duration: 0.0
        }));
        assert!(!worth_saving(Progress {
            position: 100.0,
            duration: -1.0
        }));
    }

    #[test]
    fn worth_saving_rejects_non_finite() {
        assert!(!worth_saving(Progress {
            position: f64::NAN,
            duration: 1400.0
        }));
        assert!(!worth_saving(Progress {
            position: f64::INFINITY,
            duration: 1400.0
        }));
        assert!(!worth_saving(Progress {
            position: 100.0,
            duration: f64::NAN
        }));
        assert!(!worth_saving(Progress {
            position: 100.0,
            duration: f64::INFINITY
        }));
    }
}
