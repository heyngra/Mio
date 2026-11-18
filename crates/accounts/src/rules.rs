use serde::{Deserialize, Serialize};

use crate::list::{Entry, ListStatus};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub status: Option<ListStatus>,
    pub progress: Option<u32>,
    pub repeat: Option<u32>,
    pub started: Option<String>,
    pub finished: Option<String>,
    pub score: Option<f64>,
    pub notes: Option<String>,
    pub private: Option<bool>,
    pub hidden: Option<bool>,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        *self == Change::default()
    }

    pub fn apply(&self, entry: &mut Entry) {
        if let Some(status) = self.status {
            entry.status = status;
        }
        if let Some(progress) = self.progress {
            entry.progress = progress;
        }
        if let Some(repeat) = self.repeat {
            entry.repeat = repeat;
        }
        if let Some(day) = &self.started {
            entry.started = Some(day.clone()).filter(|d| !d.is_empty());
        }
        if let Some(day) = &self.finished {
            entry.finished = Some(day.clone()).filter(|d| !d.is_empty());
        }
        if let Some(score) = self.score {
            entry.score_raw = score;
        }
        if let Some(notes) = &self.notes {
            entry.notes.clone_from(notes);
        }
        if let Some(private) = self.private {
            entry.private = private;
        }
        if let Some(hidden) = self.hidden {
            entry.hidden = hidden;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Nothing,
    Write(Change),
    Ask(Change),
}

pub fn decide(remote: Option<&Entry>, episode: u32, total: Option<u32>, today: &str) -> Decision {
    let last = total.is_some_and(|n| n > 0 && episode >= n);
    let finish = |change: &mut Change| {
        change.status = Some(ListStatus::Completed);
        change.finished = Some(today.to_string());
    };
    let Some(entry) = remote else {
        let mut change = Change {
            status: Some(ListStatus::Watching),
            progress: Some(episode),
            started: Some(today.to_string()),
            ..Change::default()
        };
        if last {
            finish(&mut change);
        }
        return Decision::Write(change);
    };
    let ahead = episode > entry.progress;
    match entry.status {
        ListStatus::Completed => Decision::Nothing,
        ListStatus::Watching | ListStatus::Rewatching if !ahead => Decision::Nothing,
        ListStatus::Watching => {
            let mut change = Change {
                progress: Some(episode),
                ..Change::default()
            };
            if last {
                finish(&mut change);
            }
            if entry.started.is_none() {
                change.started = Some(today.to_string());
            }
            Decision::Write(change)
        }
        ListStatus::Rewatching => {
            let mut change = Change {
                progress: Some(episode),
                ..Change::default()
            };
            if last {
                change.status = Some(ListStatus::Completed);
                change.repeat = Some(entry.repeat + 1);
            }
            Decision::Write(change)
        }
        ListStatus::Planning | ListStatus::Paused | ListStatus::Dropped => {
            let mut change = Change {
                status: Some(ListStatus::Watching),
                progress: ahead.then_some(episode),
                ..Change::default()
            };
            if entry.started.is_none() {
                change.started = Some(today.to_string());
            }
            if last && ahead {
                finish(&mut change);
            }
            Decision::Ask(change)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: &str = "2026-11-08";

    fn entry(status: ListStatus, progress: u32) -> Entry {
        Entry {
            media: 1,
            mal: None,
            status,
            progress,
            episodes: Some(12),
            score_raw: 0.0,
            repeat: 0,
            started: Some("2026-01-01".into()),
            finished: None,
            notes: String::new(),
            private: false,
            hidden: false,
            adult: false,
            updated_at: 0,
            created_at: None,
            title: String::new(),
            title_english: String::new(),
            title_native: String::new(),
            cover: String::new(),
            format: None,
        }
    }

    #[test]
    fn progress_never_goes_down() {
        let at_five = entry(ListStatus::Watching, 5);
        assert_eq!(
            decide(Some(&at_five), 3, Some(12), TODAY),
            Decision::Nothing
        );
        assert_eq!(
            decide(Some(&at_five), 5, Some(12), TODAY),
            Decision::Nothing
        );
        assert_eq!(
            decide(Some(&at_five), 7, Some(12), TODAY),
            Decision::Write(Change {
                progress: Some(7),
                ..Change::default()
            })
        );
    }

    #[test]
    fn a_show_not_on_the_list_is_added_as_watching_with_a_start_date() {
        assert_eq!(
            decide(None, 1, Some(12), TODAY),
            Decision::Write(Change {
                status: Some(ListStatus::Watching),
                progress: Some(1),
                started: Some(TODAY.into()),
                ..Change::default()
            })
        );
    }

    #[test]
    fn a_one_episode_movie_off_the_list_is_completed_at_once() {
        let Decision::Write(change) = decide(None, 1, Some(1), TODAY) else {
            panic!()
        };
        assert_eq!(change.status, Some(ListStatus::Completed));
        assert_eq!(change.finished.as_deref(), Some(TODAY));
    }

    #[test]
    fn the_last_episode_completes_with_a_finish_date() {
        let Decision::Write(change) =
            decide(Some(&entry(ListStatus::Watching, 11)), 12, Some(12), TODAY)
        else {
            panic!()
        };
        assert_eq!(change.status, Some(ListStatus::Completed));
        assert_eq!(change.progress, Some(12));
        assert_eq!(change.finished.as_deref(), Some(TODAY));
    }

    #[test]
    fn completed_is_never_touched() {
        assert_eq!(
            decide(Some(&entry(ListStatus::Completed, 12)), 3, Some(12), TODAY),
            Decision::Nothing
        );
    }

    #[test]
    fn planning_paused_and_dropped_ask_first() {
        for status in [
            ListStatus::Planning,
            ListStatus::Paused,
            ListStatus::Dropped,
        ] {
            let Decision::Ask(change) = decide(Some(&entry(status, 5)), 7, Some(12), TODAY) else {
                panic!()
            };
            assert_eq!(change.status, Some(ListStatus::Watching));
            assert_eq!(change.progress, Some(7));
            let Decision::Ask(change) = decide(Some(&entry(status, 5)), 3, Some(12), TODAY) else {
                panic!()
            };
            assert_eq!(change.progress, None);
        }
        let mut planned = entry(ListStatus::Planning, 0);
        planned.started = None;
        let Decision::Ask(change) = decide(Some(&planned), 1, Some(12), TODAY) else {
            panic!()
        };
        assert_eq!(change.started.as_deref(), Some(TODAY));
    }

    #[test]
    fn a_rewatch_finishing_completes_and_counts_the_rewatch() {
        let rewatch = entry(ListStatus::Rewatching, 11);
        let Decision::Write(change) = decide(Some(&rewatch), 12, Some(12), TODAY) else {
            panic!()
        };
        assert_eq!(change.status, Some(ListStatus::Completed));
        assert_eq!(change.repeat, Some(1));
        assert_eq!(change.finished, None);
        assert_eq!(
            decide(Some(&rewatch), 4, Some(12), TODAY),
            Decision::Nothing
        );
    }

    #[test]
    fn an_unknown_length_never_completes() {
        let Decision::Write(change) =
            decide(Some(&entry(ListStatus::Watching, 100)), 101, None, TODAY)
        else {
            panic!()
        };
        assert_eq!(change.status, None);
    }

    #[test]
    fn a_change_applies_to_the_cached_entry() {
        let mut cached = entry(ListStatus::Watching, 5);
        Change {
            status: Some(ListStatus::Completed),
            progress: Some(12),
            ..Change::default()
        }
        .apply(&mut cached);
        assert_eq!(
            (cached.status, cached.progress),
            (ListStatus::Completed, 12)
        );
        assert!(Change::default().is_empty());
    }
}
