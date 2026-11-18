use std::sync::atomic::{AtomicU8, Ordering};

const UNWATCHED_BELOW: f64 = 10.0;
const WATCHED_PERCENT: u8 = 90;
const WATCHED_REMAINING: f64 = 60.0;
const SHORT_DURATION: f64 = 120.0;
const SHORT_WATCHED_FRACTION: f64 = 0.95;
const REWIND: f64 = 3.0;
const SAVE_MIN_POSITION: f64 = 5.0;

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

pub fn watched_from(duration: f64) -> f64 {
    watched_from_at(duration, WATCHED_AT.load(Ordering::Relaxed))
}

pub fn watched_from_at(duration: f64, percent: u8) -> f64 {
    if duration < SHORT_DURATION {
        duration * SHORT_WATCHED_FRACTION
    } else {
        (duration * f64::from(percent) / 100.0).min(duration - WATCHED_REMAINING)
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
    let watched = if duration < SHORT_DURATION {
        position >= duration * SHORT_WATCHED_FRACTION
    } else {
        position >= duration * f64::from(percent) / 100.0 || duration - position < WATCHED_REMAINING
    };
    if watched {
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
