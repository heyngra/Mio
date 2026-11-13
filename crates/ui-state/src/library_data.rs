use crate::home::{Card, series_card};
use mio_accounts::ListStatus;
use mio_core::library::Library;
use mio_core::resume::{Progress, ResumeState, classify};
use mio_store::Store;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub series: usize,
    pub show: Option<i64>,
    pub title: String,
    pub card: Card,
    pub episodes: usize,
    pub watched: usize,
    pub watching: bool,
    pub last: i64,
    pub genres: Vec<String>,
    pub movie: Option<bool>,
    pub airing: bool,
    pub list: Option<ListStatus>,
}

pub(super) type Ident = (bool, i64);

pub(super) fn ident(entry: &Entry) -> Ident {
    match entry.show {
        Some(id) => (true, id),
        None => (false, entry.series as i64),
    }
}

pub(super) fn collect(library: &Library, store: &dyn Store) -> Vec<Entry> {
    library
        .series
        .iter()
        .enumerate()
        .map(|(series, show)| {
            let (mut watched, mut watching, mut last) = (0, false, 0);
            for episode in &show.episodes {
                let record = store.watch(&episode.file.key()).ok().flatten();
                last = last.max(record.as_ref().map_or(0, |r| r.updated_at));
                let state = classify(record.map(|r| Progress {
                    position: r.position,
                    duration: r.duration,
                }));
                match state {
                    ResumeState::Watched => watched += 1,
                    ResumeState::InProgress { .. } => watching = true,
                    ResumeState::Unwatched => {}
                }
            }
            let episodes = show.episodes.len();
            let mut card = series_card(show, "");
            card.progress = match (watched, episodes) {
                (0, _) | (_, 0) => None,
                (w, n) if w == n => None,
                (w, n) => Some(w as f32 / n as f32),
            };
            Entry {
                series,
                show: None,
                title: show.title.clone(),
                card,
                episodes,
                watched,
                watching,
                last,
                genres: Vec::new(),
                movie: None,
                airing: false,
                list: None,
            }
        })
        .collect()
}
