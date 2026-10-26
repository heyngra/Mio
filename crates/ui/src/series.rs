use animeos_core::library::Series;
use animeos_core::resume::{Progress, ResumeState, classify};
use animeos_store::Store;

use crate::fmt;
use crate::nav::ListNav;
use crate::rows::{Marker, Row};
use crate::screen::Action;

pub struct SeriesState {
    pub index: usize,
    pub nav: ListNav,
    pub states: Vec<ResumeState>,
}

impl SeriesState {
    pub fn open(index: usize, series: &Series, store: &dyn Store) -> Self {
        let states: Vec<ResumeState> = series
            .episodes
            .iter()
            .map(|e| {
                let record = store.watch(&e.file.key()).ok().flatten();
                classify(record.map(|r| Progress {
                    position: r.position,
                    duration: r.duration,
                }))
            })
            .collect();
        let mut nav = ListNav::new(series.episodes.len());
        nav.select(first_to_watch(&states));
        Self { index, nav, states }
    }

    pub fn rows(&self, series: &Series) -> Vec<Row> {
        series
            .episodes
            .iter()
            .enumerate()
            .map(|(i, episode)| {
                let label = fmt::episode_label(&episode.parsed).unwrap_or_else(|| "File".into());
                let row = Row::new(i, label).subtitle(fmt::file_name(&episode.file.path));
                match self.states.get(i) {
                    Some(ResumeState::Watched) => row.marker(Marker::Done).trailing("watched"),
                    Some(ResumeState::InProgress { position }) => row
                        .marker(Marker::Accent)
                        .trailing(format!("at {}", fmt::time(*position))),
                    _ => row.marker(Marker::Dim),
                }
            })
            .collect()
    }

    pub fn activate(&self, i: usize, series: &Series) -> Option<Action> {
        series.episodes.get(i).map(|e| Action::Play {
            path: e.file.path.clone(),
            series: Some(self.index),
        })
    }
}

pub fn first_to_watch(states: &[ResumeState]) -> usize {
    states
        .iter()
        .position(|s| matches!(s, ResumeState::InProgress { .. }))
        .or_else(|| {
            states
                .iter()
                .position(|s| matches!(s, ResumeState::Unwatched))
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_in_progress_then_first_unwatched() {
        use ResumeState::*;
        assert_eq!(
            first_to_watch(&[Watched, InProgress { position: 5.0 }, Unwatched]),
            1
        );
        assert_eq!(first_to_watch(&[Watched, Watched, Unwatched, Unwatched]), 2);
        assert_eq!(first_to_watch(&[Watched, Watched]), 0);
        assert_eq!(first_to_watch(&[]), 0);
    }
}
