use animeos_core::library::Series;
use animeos_core::resume::{Progress, ResumeState, classify};
use animeos_store::Store;
use egui::Ui;

use crate::action::Action;
use crate::fmt;
use crate::nav::{Keys, ListNav};
use crate::theme;
use crate::widgets::{self, Row};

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
                classify(record.map(|r| Progress { position: r.position, duration: r.duration }))
            })
            .collect();
        let mut nav = ListNav::new(series.episodes.len());
        nav.select(first_to_watch(&states));
        Self { index, nav, states }
    }
}

pub fn first_to_watch(states: &[ResumeState]) -> usize {
    states
        .iter()
        .position(|s| matches!(s, ResumeState::InProgress { .. }))
        .or_else(|| states.iter().position(|s| matches!(s, ResumeState::Unwatched)))
        .unwrap_or(0)
}

pub fn show(ui: &mut Ui, state: &mut SeriesState, keys: &Keys, series: &Series) -> Option<Action> {
    let moved = keys.apply(&mut state.nav);
    let index = state.index;
    let play = |i: usize| {
        series.episodes.get(i).map(|e| Action::Play { path: e.file.path.clone(), series: Some(index) })
    };
    let mut action = None;
    if keys.back {
        action = Some(Action::Back);
    } else if keys.enter {
        action = play(state.nav.index());
    }
    let selected = state.nav.index();
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.horizontal(|ui| {
            if ui.button("Back").clicked() {
                action = Some(Action::Back);
            }
            ui.label(egui::RichText::new(&series.title).heading().color(theme::TEXT));
        });
        for (i, episode) in series.episodes.iter().enumerate() {
            let label = fmt::episode_label(&episode.parsed).unwrap_or_else(|| "File".into());
            let name = fmt::file_name(&episode.file.path);
            let (marker, trailing, progress) = match state.states.get(i) {
                Some(ResumeState::Watched) => (theme::DONE, "watched".to_string(), None),
                Some(ResumeState::InProgress { position }) => {
                    (theme::ACCENT, format!("at {}", fmt::time(*position)), None)
                }
                _ => (theme::DIM, String::new(), None::<f32>),
            };
            let mut row = Row::new(&label).subtitle(&name).marker(marker);
            if !trailing.is_empty() {
                row = row.trailing(&trailing);
            }
            if let Some(p) = progress {
                row = row.progress(p);
            }
            let response = widgets::row(ui, i == selected, moved, row);
            if response.clicked() {
                state.nav.select(i);
                action = play(i);
            }
        }
    });
    action
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_in_progress_then_first_unwatched() {
        use ResumeState::*;
        assert_eq!(first_to_watch(&[Watched, InProgress { position: 5.0 }, Unwatched]), 1);
        assert_eq!(first_to_watch(&[Watched, Watched, Unwatched, Unwatched]), 2);
        assert_eq!(first_to_watch(&[Watched, Watched]), 0);
        assert_eq!(first_to_watch(&[]), 0);
    }
}
