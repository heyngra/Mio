use super::super::App;
use crate::CardData;
use crate::art;
use crate::home::{Card, Cell};
use crate::icons::icon;
use crate::screen::Screen;
use mio_anilist::{ArtKind, Show};
use mio_core::library::Episode;
use slint::{Image, ModelRc, SharedString, VecModel};

pub(super) fn episode_number(episode: &Episode, index: usize) -> String {
    use mio_core::parse::Kind;
    match (&episode.parsed.kind, &episode.parsed.episode) {
        (Kind::Special(label), Some(e)) => format!("{label} {}", e.number),
        (Kind::Special(label), None) => label.clone(),
        (Kind::Episode, Some(e)) => e.number.to_string(),
        (Kind::Episode, None) => (index + 1).to_string(),
    }
}

pub(super) fn card_data(
    card: &Card,
    show: Option<&Show>,
    art: Image,
    badge: (i32, SharedString),
) -> CardData {
    let (c1, c2) = art::colors(&card.art);
    let title = match show {
        Some(show) if card.title == card.art => show.title().to_string(),
        _ => card.title.clone(),
    };
    CardData {
        title: title.into(),
        meta: card.meta.clone().into(),
        sub: card.sub.clone().into(),
        on_art: card.on_art.clone().into(),
        count: card.count as i32,
        fresh: card.fresh,
        progress: card.progress.unwrap_or(-1.0),
        source: icon(card.source),
        folder: false,
        art,
        c1: art::color(c1),
        c2: art::color(c2),
        initials: art::initials(&card.art).into(),
        list_status: badge.0,
        list_progress: badge.1,
    }
}

pub(crate) fn series_facts(show: &Show, files: usize) -> Vec<String> {
    let head = [show.format_label().to_string(), show.season_label()]
        .into_iter()
        .filter(|f| !f.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let length = [
        episode_count(show, files),
        show.duration
            .map_or_else(String::new, |m| format!("{m} min")),
    ]
    .into_iter()
    .filter(|f| !f.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    [head, length, show.studio.clone()]
        .into_iter()
        .filter(|f| !f.is_empty())
        .collect()
}

pub(super) fn show_facts(show: &Show, episodes: usize) -> Vec<String> {
    [
        show.format_label().to_string(),
        show.season_label(),
        episode_count(show, episodes),
        show.studio.clone(),
    ]
    .into_iter()
    .filter(|f| !f.is_empty())
    .collect()
}

pub(super) fn episode_count(show: &Show, files: usize) -> String {
    match (show.is_movie(), show.episodes.map_or(files, |n| n as usize)) {
        (true, _) | (_, 0) => String::new(),
        (_, 1) => "1 episode".to_string(),
        (_, n) => format!("{n} episodes"),
    }
}

pub(crate) fn strings(list: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        list.into_iter().map(SharedString::from).collect::<Vec<_>>(),
    ))
}

impl App {
    pub(super) fn cards_model(
        &self,
        cards: &[Card],
        cells: &[Cell],
        wide: bool,
    ) -> ModelRc<CardData> {
        let data: Vec<CardData> = cards
            .iter()
            .enumerate()
            .map(|(i, card)| {
                let (show, art) = self.card_art(card, cells.get(i), wide);
                let id = show.map(|s| s.id).or(match cells.get(i) {
                    Some(Cell::Show(id)) => Some(*id),
                    _ => None,
                });
                let badge = if wide {
                    (0, SharedString::new())
                } else {
                    self.list_badge(id)
                };
                card_data(card, show, art, badge)
            })
            .collect();
        ModelRc::new(VecModel::from(data))
    }

    pub(super) fn card_art(
        &self,
        card: &Card,
        cell: Option<&Cell>,
        wide: bool,
    ) -> (Option<&Show>, Image) {
        let series = match cell {
            Some(Cell::Series(i)) => Some(*i),
            Some(Cell::Continue { series, .. }) => *series,
            _ => None,
        }
        .and_then(|i| self.library.series.get(i));
        let by_id = match cell {
            Some(Cell::Show(id) | Cell::NextUp { show: id, .. }) => self.meta.data.by_id(*id),
            Some(Cell::Continue {
                record,
                series: None,
            }) => record
                .key
                .parse_al()
                .and_then(|(id, _)| self.meta.data.by_id(id)),
            _ => None,
        };
        let show = by_id
            .or_else(|| series.and_then(|s| self.meta.data.series(s)))
            .or_else(|| self.meta.data.titled(&card.art));
        let Some(show) = show else {
            let cover = match cell {
                Some(Cell::Show(id)) => self
                    .list_entry(*id)
                    .map(|e| e.cover.as_str())
                    .filter(|c| !c.is_empty()),
                _ => None,
            };
            return (
                None,
                cover.map_or_else(Image::default, |url| {
                    self.meta.data.image(url, ArtKind::Cover)
                }),
            );
        };
        if !wide {
            return (
                Some(show),
                self.meta.data.image(&show.cover, ArtKind::Cover),
            );
        }
        let still = match (cell, series) {
            (Some(Cell::Continue { record, .. }), Some(series)) => series
                .episodes
                .iter()
                .find(|e| e.file.key() == record.key)
                .and_then(|e| self.meta.data.episode(series, e))
                .and_then(|(_, info)| info)
                .map(|info| info.image.as_str())
                .filter(|url| !url.is_empty()),
            (Some(Cell::NextUp { episode, .. }), _) => show
                .episode(*episode)
                .map(|info| info.image.as_str())
                .filter(|url| !url.is_empty()),
            _ => None,
        };
        let art = match still {
            Some(url) => self.meta.data.image(url, ArtKind::Still),
            None if !show.banner.is_empty() => self.meta.data.image(&show.banner, ArtKind::Still),
            None => self.meta.data.image(&show.cover, ArtKind::Cover),
        };
        (Some(show), art)
    }

    pub(crate) fn grid_cols(&mut self, cols: usize) {
        self.library_view.set_cols(cols);
        if self.screen == Screen::Library {
            self.sync_library();
        }
    }
}
