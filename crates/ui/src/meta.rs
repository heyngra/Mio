use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::art_cache::ArtCache;
use crate::rematch::{self, Choice};
use mio_anilist::matching::{self, Candidate};
use mio_anilist::specials;
use mio_anilist::{ArtKind, Ask, EpisodeInfo, Event, Query, Service, Show, match_key, queries};
use mio_core::library::{Episode, Library, Series, series_key};
use mio_core::parse::{Kind, episode_name, half_episode, parse_filename};
use mio_store::WatchRecord;
use slint::Image;

pub(crate) const ART_BUDGET: usize = 96 << 20;
pub(crate) const ART_IN_VIEW: Duration = Duration::from_secs(10);
const ART_AGAIN: Duration = Duration::from_secs(60);
const ART_MISSING_TTL: Duration = Duration::from_secs(3600);
const PREQUEL_STEPS: usize = 8;
const SPECIAL_ENTRIES: usize = 12;

#[derive(Default)]
pub struct Meta {
    service: Option<Service>,
    matches: HashMap<String, Option<i64>>,
    parts: HashMap<String, Vec<(u32, i64)>>,
    shows: HashMap<i64, Arc<Show>>,
    seasons: HashMap<String, Vec<(u32, String)>>,
    extra: HashMap<String, Vec<(u32, String)>>,
    extra_queries: HashMap<String, Query>,
    queries: HashMap<String, Query>,
    asked: HashSet<String>,
    art: RefCell<ArtCache>,
    tokens: Cell<u64>,
    full_asked: RefCell<HashSet<i64>>,
    missing: HashSet<i64>,
    overrides: HashMap<String, Choice>,
    recommended: HashMap<i64, Vec<Arc<Show>>>,
    recommended_asked: RefCell<HashSet<i64>>,
}

impl Meta {
    pub fn new(service: Service) -> Self {
        Self {
            service: Some(service),
            ..Self::default()
        }
    }

    pub fn take_service(&mut self) -> Option<Service> {
        self.service.take()
    }

    pub fn lookup(&mut self, library: &Library) {
        self.seasons.clear();
        let mut wanted = Vec::new();
        for series in &library.series {
            if let Some(choice) = self.override_of(series) {
                self.pin(series, choice);
                continue;
            }
            let list = queries(series);
            self.seasons.insert(
                series.key.clone(),
                list.iter().map(|q| (q.season, q.key.clone())).collect(),
            );
            self.queries
                .extend(list.iter().map(|q| (q.key.clone(), q.clone())));
            wanted
                .extend(list.into_iter().filter(|q| {
                    !self.matches.contains_key(&q.key) && !self.asked.contains(&q.key)
                }));
        }
        self.asked.extend(wanted.iter().map(|q| q.key.clone()));
        let active_keys: HashSet<&str> = self
            .seasons
            .values()
            .flat_map(|list| list.iter().map(|(_, k)| k.as_str()))
            .collect();
        self.queries.retain(|k, _| active_keys.contains(k.as_str()));
        if let Some(service) = &self.service {
            service.resolve(wanted);
        }
    }

    pub fn set_overrides(&mut self, overrides: HashMap<String, Choice>) {
        self.overrides = overrides;
    }

    pub fn set_override(&mut self, series: &Series, choice: Choice) {
        let folder = rematch::folder_key(&rematch::series_folder(series));
        self.overrides.insert(folder, choice);
        self.pin(series, choice);
    }

    fn override_of(&self, series: &Series) -> Option<Choice> {
        if self.overrides.is_empty() {
            return None;
        }
        let folder = rematch::folder_key(&rematch::series_folder(series));
        self.overrides.get(&folder).copied()
    }

    fn pin(&mut self, series: &Series, choice: Choice) {
        let key = format!(
            "manual:{}",
            rematch::folder_key(&rematch::series_folder(series))
        );
        self.seasons
            .insert(piece_of(&series.key).0.to_string(), vec![(1, key.clone())]);
        self.matches.insert(key, choice.show());
        if let Some(id) = choice.show() {
            self.full(id);
        }
    }

    pub fn recommended(&self, id: i64) -> &[Arc<Show>] {
        if self.recommended_asked.borrow_mut().insert(id) {
            self.ask(Ask::Recommended(id));
        }
        self.recommended.get(&id).map_or(&[], Vec::as_slice)
    }

    pub fn lookup_extra(&mut self, series: &Series) {
        let list = queries(series);
        self.extra.insert(
            series.key.clone(),
            list.iter().map(|q| (q.season, q.key.clone())).collect(),
        );
        self.extra_queries
            .extend(list.iter().map(|q| (q.key.clone(), q.clone())));
        self.queries
            .extend(list.iter().map(|q| (q.key.clone(), q.clone())));
        let wanted: Vec<_> = list
            .into_iter()
            .filter(|q| !self.matches.contains_key(&q.key) && !self.asked.contains(&q.key))
            .collect();
        self.asked.extend(wanted.iter().map(|q| q.key.clone()));
        let active_keys: HashSet<&str> = self
            .seasons
            .values()
            .flat_map(|list| list.iter().map(|(_, k)| k.as_str()))
            .collect();
        self.queries.retain(|k, _| active_keys.contains(k.as_str()));
        if let Some(service) = &self.service {
            service.resolve(wanted);
        }
    }

    pub fn waiting_for(&self, series_key: &str) -> bool {
        self.extra
            .get(series_key)
            .is_some_and(|list| list.iter().any(|(_, key)| self.asked.contains(key)))
    }

    pub fn retry(&mut self, library: &Library) {
        if let Some(service) = &self.service {
            service.network_changed();
        }
        self.asked.clear();
        self.full_asked.borrow_mut().clear();
        self.missing.clear();
        self.art
            .borrow_mut()
            .failed
            .retain(|_, (_, missing)| *missing);
        self.lookup(library);
        let again: Vec<Query> = self
            .extra_queries
            .values()
            .filter(|q| !self.matches.contains_key(&q.key))
            .cloned()
            .collect();
        self.asked.extend(again.iter().map(|q| q.key.clone()));
        if let Some(service) = &self.service {
            service.resolve(again);
        }
    }

    pub fn refresh(&mut self) {
        self.asked.clear();
        let all: Vec<Query> = self.queries.values().cloned().collect();
        self.asked.extend(all.iter().map(|q| q.key.clone()));
        if let Some(service) = &self.service {
            service.resolve(all);
        }
    }

    pub fn apply(&mut self, event: Event) -> bool {
        match event {
            Event::Matched(list) => {
                let mut changed = false;
                for (key, show) in list {
                    self.asked.remove(&key);
                    let id = show.map(|show| {
                        let id = show.id;
                        changed |= self.keep(show);
                        id
                    });
                    changed |= self.matches.insert(key, id) != Some(id);
                }
                changed
            }
            Event::Parts { parts, shows } => {
                let mut changed = false;
                for show in shows {
                    changed |= self.keep(show);
                }
                for (key, list) in parts {
                    changed |= if list.is_empty() {
                        self.parts.remove(&key).is_some()
                    } else {
                        self.parts.insert(key, list.clone()) != Some(list)
                    };
                }
                changed
            }
            Event::Missing(ids) => {
                let before = self.missing.len();
                self.missing.extend(ids);
                self.missing.len() != before
            }
            Event::Updated(show) => {
                if show.full {
                    self.full_asked.borrow_mut().remove(&show.id);
                    self.missing.remove(&show.id);
                }
                self.keep(show)
            }
            Event::Art {
                url,
                kind,
                picture,
                missing,
            } => self.art.borrow_mut().arrived((url, kind), picture, missing),
            Event::Offline => false,
            Event::Browsed { .. }
            | Event::Schedule { .. }
            | Event::Shelves { .. }
            | Event::Failed { .. } => false,
            Event::Recommended { id, shows } => {
                for show in &shows {
                    self.keep(show.clone());
                }
                self.recommended.insert(id, shows);
                true
            }
        }
    }

    pub fn keep(&mut self, show: Arc<Show>) -> bool {
        let merged = match self.shows.get(&show.id) {
            Some(old) if !show.supersedes(old) => match old.with_news(&show) {
                Some(merged) => Arc::new(merged),
                None => return false,
            },
            Some(old) => show.with_episodes_of(old).map_or(show, Arc::new),
            None => show,
        };
        self.shows.insert(merged.id, merged);
        true
    }

    pub fn missing(&self, id: i64) -> bool {
        self.missing.contains(&id)
    }

    pub fn by_id(&self, id: i64) -> Option<&Show> {
        self.shows.get(&id).map(|s| &**s)
    }

    pub fn full(&self, id: i64) -> Option<&Show> {
        let show = self.by_id(id);
        if show.is_none_or(|s| !s.full) && self.full_asked.borrow_mut().insert(id) {
            self.ask(Ask::Details(id));
        }
        show
    }

    pub fn open(&self, id: i64) -> Option<&Show> {
        self.full_asked.borrow_mut().insert(id);
        self.ask(Ask::Show(id));
        self.by_id(id)
    }

    pub fn split(&self, library: &Library) -> Library {
        let mut series = Vec::with_capacity(library.series.len());
        for whole in &library.series {
            let mut groups: Vec<(Option<i64>, Vec<Episode>)> = Vec::new();
            for episode in &whole.episodes {
                let id = self.episode_part(whole, episode).map(|(id, _)| id);
                match groups.iter_mut().find(|(group, _)| *group == id) {
                    Some((_, episodes)) => episodes.push(episode.clone()),
                    None => groups.push((id, vec![episode.clone()])),
                }
            }
            if groups.iter().all(|(id, _)| id.is_none()) {
                series.push(whole.clone());
                continue;
            }
            series.extend(groups.into_iter().map(|(id, episodes)| Series {
                key: id.map_or_else(|| whole.key.clone(), |id| piece_key(&whole.key, id)),
                title: whole.title.clone(),
                episodes,
            }));
        }
        Library { series }
    }

    pub fn owns_key(&self, series: &Series, key: &str) -> bool {
        let (base, _) = piece_of(&series.key);
        self.seasons
            .get(base)
            .or_else(|| self.extra.get(base))
            .is_some_and(|entries| entries.iter().any(|(_, k)| k == key))
    }

    pub fn open_series(&self, series: &Series) {
        let (base, piece) = piece_of(&series.key);
        if let Some(id) = piece {
            self.open(id);
            return;
        }
        let entries = self.seasons.get(base).or_else(|| self.extra.get(base));
        let ids: Vec<i64> = entries
            .into_iter()
            .flatten()
            .filter_map(|(_, key)| *self.matches.get(key)?)
            .collect();
        for id in ids {
            self.open(id);
        }
    }

    pub fn local_series(&self, library: &Library, id: i64) -> Option<usize> {
        if let Some(at) = library
            .series
            .iter()
            .position(|series| piece_of(&series.key).1 == Some(id))
        {
            return Some(at);
        }
        library.series.iter().position(|series| {
            let (base, piece) = piece_of(&series.key);
            piece.is_none()
                && self.seasons.get(base).is_some_and(|keys| {
                    keys.iter().any(|(_, key)| {
                        self.matches.get(key) == Some(&Some(id))
                            || self
                                .parts
                                .get(key)
                                .is_some_and(|parts| parts.iter().any(|(_, part)| *part == id))
                    })
                })
        })
    }

    fn part(&self, series_key: &str, season: u32, number: u32) -> Option<(i64, u32)> {
        let entries = self
            .seasons
            .get(series_key)
            .or_else(|| self.extra.get(series_key))?;
        let (_, key) = entries.iter().find(|(s, _)| *s == season)?;
        let &(first, id) = self
            .parts
            .get(key)?
            .iter()
            .rev()
            .find(|(first, _)| *first <= number)?;
        Some((id, number - first + 1))
    }

    fn episode_part(&self, series: &Series, episode: &Episode) -> Option<(i64, u32)> {
        let season = episode.parsed.season.unwrap_or(1).max(1);
        match (&episode.parsed.kind, &episode.parsed.episode) {
            (Kind::Episode, Some(number)) => {
                self.part(piece_of(&series.key).0, season, number.number)
            }
            (Kind::Special(_), _) => {
                let placed = self.special_part(series, episode)?;
                let clash = series.episodes.iter().any(|other| {
                    other.file.path != episode.file.path
                        && matches!(other.parsed.kind, Kind::Special(_))
                        && self.special_part(series, other) == Some(placed)
                });
                (!clash).then_some(placed)
            }
            (Kind::Episode, None) => None,
        }
    }

    fn special_part(&self, series: &Series, episode: &Episode) -> Option<(i64, u32)> {
        let Kind::Special(label) = &episode.parsed.kind else {
            return None;
        };
        let season = episode.parsed.season.unwrap_or(1).max(1);
        let main = self.season_show(piece_of(&series.key).0, season)?.id;
        let main = self.known_in_full(main)?;
        let mut entries = Vec::new();
        let mut pending = false;
        for related in main
            .related
            .iter()
            .filter(|r| specials::holds_specials(&r.relation) && r.show.id > 0)
            .take(SPECIAL_ENTRIES)
        {
            match self.known_in_full(related.show.id) {
                Some(show) => entries.push((related.relation.as_str(), show)),
                None => pending = true,
            }
        }
        if pending {
            return None;
        }
        let file = episode
            .file
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let half = half_episode(&file);
        let name = episode_name(&file, &series.title);
        let special = specials::Special {
            label,
            number: episode.parsed.episode.as_ref().map(|n| n.number),
            half: half.as_deref(),
            name: name.as_deref(),
        };
        specials::place(&special, &entries)
    }

    pub fn entry_number(&self, series: &Series, episode: &Episode) -> Option<u32> {
        self.episode_part(series, episode).map(|(_, number)| number)
    }

    pub fn episode_key(
        &self,
        series: &Series,
        episode: &Episode,
    ) -> Option<mio_core::media::MediaKey> {
        if let Some((id, number)) = self.episode_part(series, episode) {
            return Some(mio_core::media::MediaKey::al(id, number));
        }
        let (show, _) = self.episode(series, episode)?;
        let number = match (&episode.parsed.kind, &episode.parsed.episode) {
            (Kind::Episode, Some(n)) => n.number,
            (Kind::Episode, None) if show.is_movie() || series.episodes.len() == 1 => 1,
            _ => return None,
        };
        Some(mio_core::media::MediaKey::al(show.id, number))
    }

    pub fn token(&self) -> u64 {
        self.tokens.set(self.tokens.get() + 1);
        self.tokens.get()
    }

    pub fn ask(&self, ask: Ask) {
        if let Some(service) = &self.service {
            service.ask(ask);
        }
    }

    pub fn browse_cached(&self, filter: &mio_anilist::Filter, page: u32) -> bool {
        self.service
            .as_ref()
            .is_some_and(|service| service.browse_cached(filter, page))
    }

    pub fn cancel_retries(&self, token: u64) {
        if let Some(service) = &self.service {
            service.cancel_retries(token);
        }
    }

    fn show(&self, key: &str) -> Option<&Show> {
        let id = (*self.matches.get(key)?)?;
        self.shows.get(&id).map(|s| &**s)
    }

    pub fn series(&self, series: &Series) -> Option<&Show> {
        match piece_of(&series.key) {
            (_, Some(id)) => self.by_id(id),
            (base, None) => self.by_key(base),
        }
    }

    pub fn season_entry(&self, series: &Series, season: u32) -> Option<&Show> {
        match piece_of(&series.key) {
            (_, Some(id)) => self.by_id(id),
            (base, None) => self.season_show(base, season),
        }
    }

    pub fn ask_streamed(&self, history: &[WatchRecord]) {
        for record in history {
            if let Some((id, _)) = record.key.parse_al() {
                self.full(id);
            }
        }
    }

    pub fn titled(&self, title: &str) -> Option<&Show> {
        self.by_key(&series_key(title))
    }

    fn by_key(&self, key: &str) -> Option<&Show> {
        self.seasons
            .get(key)
            .or_else(|| self.extra.get(key))?
            .iter()
            .find_map(|(_, match_key)| self.show(match_key))
    }

    fn season_show(&self, key: &str, season: u32) -> Option<&Show> {
        let entries = self.seasons.get(key).or_else(|| self.extra.get(key))?;
        let own = entries
            .iter()
            .find(|(s, _)| *s == season)
            .and_then(|(_, match_key)| self.show(match_key));
        match own {
            Some(show) => Some(show),
            None if season == 1 => self.first_season_show(key, entries),
            None => None,
        }
    }

    fn first_season_show(&self, key: &str, entries: &[(u32, String)]) -> Option<&Show> {
        let earliest = entries
            .iter()
            .find_map(|(_, match_key)| self.show(match_key))?;
        let Chain::Root(root) = self.prequel_root(earliest) else {
            return None;
        };
        self.queries
            .get(&match_key(key, 1))
            .is_some_and(|query| matching::best(query, &[candidate_of(root)]).is_some())
            .then_some(root)
    }

    fn prequel_root<'a>(&'a self, earliest: &'a Show) -> Chain<'a> {
        let Some(mut show) = self.known_in_full(earliest.id) else {
            return Chain::Pending;
        };
        for _ in 0..PREQUEL_STEPS {
            let Some(prequel) = show
                .related
                .iter()
                .find(|r| r.relation == "PREQUEL" && r.show.id > 0)
            else {
                return Chain::Root(show);
            };
            match self.known_in_full(prequel.show.id) {
                Some(next) => show = next,
                None => return Chain::Pending,
            }
        }
        Chain::Root(show)
    }

    fn known_in_full(&self, id: i64) -> Option<&Show> {
        match self.by_id(id) {
            Some(show) if show.full => Some(show),
            _ => {
                self.full(id);
                None
            }
        }
    }

    pub fn file_show(&self, file_name: &str) -> Option<&Show> {
        let parsed = parse_filename(file_name);
        self.season_show(
            &series_key(&parsed.title),
            parsed.season.unwrap_or(1).max(1),
        )
    }

    pub fn torrent_file_key(&self, file_name: &str) -> Option<(mio_core::media::MediaKey, i64)> {
        let parsed = parse_filename(file_name);
        let number = parsed.episode.as_ref()?.number;
        let season = parsed.season.unwrap_or(1).max(1);
        let (id, number) = match self.part(&series_key(&parsed.title), season, number) {
            Some(part) => part,
            None => (self.file_show(file_name)?.id, number),
        };
        Some((mio_core::media::MediaKey::al(id, number), id))
    }

    pub fn episode(
        &self,
        series: &Series,
        episode: &Episode,
    ) -> Option<(&Show, Option<&EpisodeInfo>)> {
        if let Some((id, number)) = self.episode_part(series, episode) {
            let show = self.by_id(id)?;
            return Some((show, show.episode(number)));
        }
        let season = episode.parsed.season.unwrap_or(1).max(1);
        let show = self.season_entry(series, season)?;
        let info = match (&episode.parsed.kind, &episode.parsed.episode) {
            (Kind::Episode, Some(number)) => show.episode(number.number),
            (Kind::Episode, None) if show.is_movie() || series.episodes.len() == 1 => {
                show.episode(1)
            }
            _ => None,
        };
        Some((show, info))
    }

    pub fn image(&self, url: &str, kind: ArtKind) -> Image {
        if url.is_empty() {
            return Image::default();
        }
        let mut art = self.art.borrow_mut();
        let now = Instant::now();
        art.trim(now);
        let key = (url.to_string(), kind);
        if let Some((image, _, used)) = art.images.get_mut(&key) {
            *used = now;
            return image.clone();
        }
        match art.failed.get(&key) {
            Some((at, true)) if at.elapsed() < ART_MISSING_TTL => return Image::default(),
            Some((at, false)) if at.elapsed() < ART_AGAIN => return Image::default(),
            Some(_) => {
                art.failed.remove(&key);
            }
            None => {}
        }
        if art.wanted.insert(key)
            && let Some(service) = &self.service
        {
            service.art(url.to_string(), kind);
        }
        Image::default()
    }
}

enum Chain<'a> {
    Pending,
    Root(&'a Show),
}

const PIECE: char = '\u{1f}';

fn piece_key(base: &str, id: i64) -> String {
    format!("{base}{PIECE}{id}")
}

pub fn piece_of(key: &str) -> (&str, Option<i64>) {
    match key.split_once(PIECE) {
        Some((base, id)) => (base, id.parse().ok()),
        None => (key, None),
    }
}

fn candidate_of(show: &Show) -> Candidate {
    Candidate {
        id: show.id,
        titles: [&show.romaji, &show.english, &show.native]
            .into_iter()
            .cloned()
            .chain(show.synonyms.iter().cloned())
            .collect(),
        format: show.format.clone(),
        episodes: show.episodes,
        year: show.year,
        ..Candidate::default()
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use mio_anilist::Picture;
    use mio_core::library::build_library;
    use mio_core::media::FileEntry;

    use super::*;

    fn library() -> Library {
        build_library(
            [
                "[G] Show S01E01.mkv",
                "[G] Show S01E02.mkv",
                "[G] Show S02E01.mkv",
            ]
            .into_iter()
            .map(|n| FileEntry {
                path: PathBuf::from(format!("D:/anime/{n}")),
                size: 1,
                modified: 0,
            }),
        )
    }

    fn show(id: i64, title: &str) -> Arc<Show> {
        let mut show = Show {
            id,
            romaji: title.into(),
            ..Show::default()
        };
        show.episode_info.insert(
            1,
            EpisodeInfo {
                title: format!("{title} one"),
                ..EpisodeInfo::default()
            },
        );
        Arc::new(show)
    }

    #[test]
    fn episodes_find_the_show_of_their_season() {
        let library = library();
        let mut meta = Meta::default();
        meta.lookup(&library);
        assert_eq!(meta.asked.len(), 2);
        assert!(meta.series(&library.series[0]).is_none());
        meta.apply(Event::Matched(vec![
            ("show#1".into(), Some(show(1, "Show"))),
            ("show#2".into(), Some(show(2, "Show II"))),
        ]));
        assert!(meta.asked.is_empty());
        let series = &library.series[0];
        assert_eq!(meta.series(series).unwrap().id, 1);
        assert_eq!(meta.titled("[G] show").map(|s| s.id), None);
        assert_eq!(meta.titled("Show").map(|s| s.id), Some(1));
        let second = series
            .episodes
            .iter()
            .find(|e| e.parsed.season == Some(2))
            .unwrap();
        let (found, info) = meta.episode(series, second).unwrap();
        assert_eq!(found.id, 2);
        assert_eq!(info.unwrap().title, "Show II one");
        meta.lookup(&library);
        assert!(meta.asked.is_empty());
    }

    #[test]
    fn a_fixed_match_outlives_rescans_and_automatic_matches() {
        let library = library();
        let series = &library.series[0];
        let mut meta = Meta::default();
        meta.set_overrides([(rematch::folder_key(Path::new("D:/anime")), Choice::Show(9))].into());
        meta.keep(show(9, "Other"));
        meta.lookup(&library);
        assert!(meta.asked.is_empty());
        assert_eq!(meta.series(series).unwrap().id, 9);
        meta.apply(Event::Matched(vec![(
            "show#1".into(),
            Some(show(1, "Show")),
        )]));
        meta.lookup(&library);
        assert_eq!(meta.series(series).unwrap().id, 9);
        assert_eq!(meta.local_series(&library, 9), Some(0));
        assert_eq!(
            meta.episode_key(series, &series.episodes[0]),
            Some(mio_core::media::MediaKey::al(9, 1))
        );
        meta.set_override(series, Choice::Plain);
        assert!(meta.series(series).is_none());
        assert_eq!(meta.episode_key(series, &series.episodes[0]), None);
    }

    #[test]
    fn a_season_above_one_has_no_key_until_its_own_entry_is_known() {
        let library = library();
        let mut meta = Meta::default();
        meta.lookup(&library);
        meta.apply(Event::Matched(vec![(
            "show#1".into(),
            Some(show(1, "Show")),
        )]));
        let series = &library.series[0];
        let first = series
            .episodes
            .iter()
            .find(|e| e.parsed.season == Some(1) && e.parsed.episode.is_some())
            .unwrap();
        let second = series
            .episodes
            .iter()
            .find(|e| e.parsed.season == Some(2))
            .unwrap();
        assert_eq!(
            meta.episode_key(series, first),
            Some(mio_core::media::MediaKey::al(1, 1))
        );
        assert_eq!(meta.episode(series, second).map(|(s, _)| s.id), None);
        assert_eq!(meta.episode_key(series, second), None);
        meta.apply(Event::Matched(vec![("show#2".into(), None)]));
        assert_eq!(meta.episode_key(series, second), None);
        meta.apply(Event::Matched(vec![(
            "show#2".into(),
            Some(show(2, "Show II")),
        )]));
        assert_eq!(
            meta.episode_key(series, second),
            Some(mio_core::media::MediaKey::al(2, 1))
        );
    }

    #[test]
    fn a_hand_added_file_takes_the_show_of_its_own_season() {
        let torrent = build_library(
            ["[G] Show S01E03.mkv", "[G] Show S02E03.mkv"]
                .into_iter()
                .map(|n| FileEntry {
                    path: PathBuf::from(format!("bt/{n}")),
                    size: 1,
                    modified: 0,
                }),
        );
        let mut meta = Meta::default();
        meta.lookup_extra(&torrent.series[0]);
        meta.apply(Event::Matched(vec![(
            "show#1".into(),
            Some(show(1, "Show")),
        )]));
        assert_eq!(meta.torrent_file_key("[G] Show S02E03.mkv"), None);
        assert_eq!(
            meta.torrent_file_key("[G] Show S01E03.mkv"),
            Some((mio_core::media::MediaKey::al(1, 3), 1))
        );
        meta.apply(Event::Matched(vec![(
            "show#2".into(),
            Some(show(2, "Show II")),
        )]));
        assert_eq!(
            meta.torrent_file_key("[G] Show S02E03.mkv"),
            Some((mio_core::media::MediaKey::al(2, 3), 2))
        );
    }

    fn full_with_prequel(id: i64, title: &str, prequel: Option<i64>) -> Arc<Show> {
        let mut found = Show::clone(&show(id, title));
        found.full = true;
        found.related = prequel
            .map(|id| mio_anilist::Related {
                relation: "PREQUEL".into(),
                show: Show {
                    id,
                    ..Show::default()
                },
            })
            .into_iter()
            .collect();
        Arc::new(found)
    }

    #[test]
    fn the_first_season_takes_the_root_of_its_chain_when_its_own_entry_is_not_known() {
        let library = library();
        let mut meta = Meta::default();
        meta.lookup(&library);
        meta.apply(Event::Matched(vec![
            ("show#1".into(), None),
            ("show#2".into(), Some(show(2, "Show II"))),
        ]));
        let series = &library.series[0];
        let first = series
            .episodes
            .iter()
            .find(|e| e.parsed.season == Some(1) && e.parsed.episode.is_some())
            .unwrap();
        assert_eq!(meta.episode_key(series, first), None);
        meta.apply(Event::Updated(full_with_prequel(2, "Show II", Some(1))));
        assert_eq!(meta.episode_key(series, first), None);
        meta.apply(Event::Updated(full_with_prequel(1, "Show", None)));
        assert_eq!(
            meta.episode_key(series, first),
            Some(mio_core::media::MediaKey::al(1, 1))
        );
    }

    #[test]
    fn a_first_season_root_that_does_not_match_the_series_is_not_taken() {
        let library = library();
        let mut meta = Meta::default();
        meta.lookup(&library);
        meta.apply(Event::Matched(vec![
            ("show#1".into(), None),
            ("show#2".into(), Some(show(2, "Show II"))),
        ]));
        meta.apply(Event::Updated(full_with_prequel(2, "Show II", Some(1))));
        meta.apply(Event::Updated(full_with_prequel(1, "Something Else", None)));
        let series = &library.series[0];
        let first = series
            .episodes
            .iter()
            .find(|e| e.parsed.season == Some(1) && e.parsed.episode.is_some())
            .unwrap();
        assert_eq!(meta.episode_key(series, first), None);
        assert!(meta.season_entry(series, 1).is_none());
        let second = series
            .episodes
            .iter()
            .find(|e| e.parsed.season == Some(2))
            .unwrap();
        assert_eq!(
            meta.episode_key(series, second),
            Some(mio_core::media::MediaKey::al(2, 1))
        );
    }

    #[test]
    fn no_two_files_of_a_series_share_an_al_key() {
        let library = library();
        let series = &library.series[0];
        let keys = |meta: &Meta| {
            let mut keys: Vec<_> = series
                .episodes
                .iter()
                .filter_map(|episode| {
                    meta.episode_key(series, episode)
                        .map(|key| (key, episode.parsed.season))
                })
                .collect();
            keys.sort_by_key(|(key, _)| key.0.clone());
            keys
        };
        let distinct = |keys: &[(mio_core::media::MediaKey, Option<u32>)]| {
            keys.windows(2).all(|pair| pair[0].0 != pair[1].0)
        };
        let mut meta = Meta::default();
        meta.lookup(&library);
        assert!(distinct(&keys(&meta)));
        meta.apply(Event::Matched(vec![(
            "show#2".into(),
            Some(show(2, "Show II")),
        )]));
        assert!(distinct(&keys(&meta)));
        meta.apply(Event::Updated(full_with_prequel(2, "Show II", Some(1))));
        meta.apply(Event::Updated(full_with_prequel(1, "Something Else", None)));
        assert!(distinct(&keys(&meta)));
        meta.apply(Event::Matched(vec![(
            "show#1".into(),
            Some(show(1, "Show")),
        )]));
        let all = keys(&meta);
        assert_eq!(all.len(), 3);
        assert!(distinct(&all));
    }

    #[test]
    fn home_asks_for_the_streamed_shows_it_does_not_know() {
        let streamed = |id: i64| WatchRecord {
            key: mio_core::media::MediaKey::al(id, 3),
            title: String::new(),
            position: 100.0,
            duration: 1400.0,
            updated_at: 1,
        };
        let mut meta = Meta::default();
        meta.keep(Arc::new(Show {
            id: 7,
            full: true,
            episodes_at: 5,
            ..Show::default()
        }));
        meta.ask_streamed(&[streamed(7), streamed(42)]);
        assert!(meta.full_asked.borrow().contains(&42));
        assert!(!meta.full_asked.borrow().contains(&7));
    }

    #[test]
    fn retry_asks_again_for_a_hand_added_lookup_that_failed() {
        let torrent = build_library(std::iter::once(FileEntry {
            path: PathBuf::from("bt/[G] Other - 03.mkv"),
            size: 1,
            modified: 0,
        }));
        let mut meta = Meta::default();
        meta.lookup_extra(&torrent.series[0]);
        assert_eq!(meta.asked.len(), 1);
        meta.apply(Event::Failed {
            token: 1,
            offline: false,
        });
        meta.retry(&library());
        assert!(meta.asked.contains("other#1"));
        meta.apply(Event::Matched(vec![(
            "other#1".into(),
            Some(show(1, "Other")),
        )]));
        meta.retry(&library());
        assert!(!meta.asked.contains("other#1"));
    }

    #[test]
    fn opening_a_series_asks_for_each_matched_season() {
        let library = library();
        let mut meta = Meta::default();
        meta.lookup(&library);
        meta.apply(Event::Matched(vec![
            ("show#1".into(), Some(show(1, "Show"))),
            ("show#2".into(), None),
        ]));
        meta.open_series(&library.series[0]);
        assert!(meta.full_asked.borrow().contains(&1));
        assert_eq!(meta.full_asked.borrow().len(), 1);
        assert!(meta.owns_key(&library.series[0], "show#2"));
        assert!(!meta.owns_key(&library.series[0], "other#1"));
    }

    #[test]
    fn a_show_that_could_not_load_is_missing_until_it_arrives_or_a_retry() {
        let library = library();
        let mut meta = Meta::default();
        assert!(meta.apply(Event::Missing(vec![-5, 7])));
        assert!(!meta.apply(Event::Missing(vec![-5])));
        assert!(meta.missing(-5));
        let mut full = (*show(7, "Seven")).clone();
        full.full = true;
        meta.apply(Event::Updated(Arc::new(full)));
        assert!(!meta.missing(7));
        meta.retry(&library);
        assert!(!meta.missing(-5));
    }

    #[test]
    fn offline_leaves_the_asks_with_the_service() {
        let library = library();
        let mut meta = Meta::default();
        meta.lookup(&library);
        meta.full(9);
        assert!(!meta.apply(Event::Offline));
        assert_eq!(meta.asked.len(), 2);
        assert!(meta.full_asked.borrow().contains(&9));
        meta.retry(&library);
        assert!(meta.full_asked.borrow().is_empty());
    }

    #[test]
    fn the_art_cache_drops_the_oldest_picture_past_its_budget() {
        let mut art = ArtCache::default();
        let big = |n: u8| Picture {
            width: 2048,
            height: 2048,
            pixels: vec![n; 2048 * 2048 * 3],
            alpha: false,
        };
        let key = |n: u8| (format!("u{n}"), ArtKind::Banner);
        for n in 0..3 {
            assert!(art.arrived(key(n), Some(big(n)), false));
        }
        let long_ago = Instant::now() - ART_IN_VIEW * 3;
        for (n, (_, _, used)) in art.images.values_mut().enumerate() {
            *used = long_ago + Duration::from_millis(n as u64);
        }
        art.images.get_mut(&key(0)).unwrap().2 = long_ago - Duration::from_secs(1);
        for n in 3..10 {
            assert!(art.arrived(key(n), Some(big(n)), false));
        }
        assert!(art.bytes <= ART_BUDGET);
        assert!(!art.images.contains_key(&key(0)));
        assert!(art.images.contains_key(&key(9)));
    }

    #[test]
    fn pictures_on_screen_are_kept_past_the_budget() {
        let mut art = ArtCache::default();
        for n in 0..10u8 {
            let picture = Picture {
                width: 2048,
                height: 2048,
                pixels: vec![n; 2048 * 2048 * 3],
                alpha: false,
            };
            art.arrived((format!("u{n}"), ArtKind::Banner), Some(picture), false);
        }
        assert_eq!(art.images.len(), 10);
    }

    #[test]
    fn art_lost_to_the_network_is_asked_again_and_missing_art_is_not() {
        let meta = Meta::default();
        let lost = ("https://x/lost.jpg".to_string(), ArtKind::Cover);
        let gone = ("https://x/gone.jpg".to_string(), ArtKind::Cover);
        assert!(!meta.art.borrow_mut().arrived(lost.clone(), None, false));
        assert!(!meta.art.borrow_mut().arrived(gone.clone(), None, true));
        meta.image(&lost.0, lost.1);
        meta.image(&gone.0, gone.1);
        assert!(meta.art.borrow().wanted.is_empty());
        *meta.art.borrow_mut().failed.get_mut(&lost).unwrap() =
            (Instant::now() - ART_AGAIN * 2, false);
        meta.image(&lost.0, lost.1);
        meta.image(&gone.0, gone.1);
        assert!(meta.art.borrow().wanted.contains(&lost));
        assert!(!meta.art.borrow().wanted.contains(&gone));
    }

    #[test]
    fn a_thin_copy_of_a_show_does_not_wipe_what_is_known() {
        let mut meta = Meta::default();
        meta.keep(Arc::new(Show {
            id: 3,
            description: "Long story.".into(),
            score: Some(77),
            fetched_at: 5,
            ..Show::default()
        }));
        meta.keep(Arc::new(Show {
            id: 3,
            romaji: "Sequel".into(),
            fetched_at: 9,
            ..Show::default()
        }));
        assert_eq!(meta.by_id(3).unwrap().score, Some(77));
        assert_eq!(meta.by_id(3).unwrap().description, "Long story.");
    }

    #[test]
    fn a_show_known_in_full_is_not_asked_for_again_when_its_episodes_failed() {
        let mut meta = Meta::default();
        meta.apply(Event::Updated(Arc::new(Show {
            id: 5,
            full: true,
            episodes_at: 0,
            ..Show::default()
        })));
        meta.full(5);
        assert!(!meta.full_asked.borrow().contains(&5));
        meta.full(6);
        assert!(meta.full_asked.borrow().contains(&6));
    }

    #[test]
    fn episode_titles_arriving_after_a_newer_refresh_are_kept() {
        let mut meta = Meta::default();
        let episodes = Show {
            id: 7,
            full: true,
            fetched_at: 20,
            episodes_at: 21,
            episode_info: [(1, mio_anilist::EpisodeInfo::default())].into(),
            ..Show::default()
        };
        assert!(meta.apply(Event::Updated(Arc::new(Show {
            fetched_at: 30,
            episodes_at: 0,
            episode_info: Default::default(),
            ..episodes.clone()
        }))));
        assert!(meta.apply(Event::Updated(Arc::new(episodes.clone()))));
        let mut titled = episodes.clone();
        titled.jikan_tried = 22;
        titled.episode_info.entry(1).or_default().title = "Arrival".into();
        assert!(meta.apply(Event::Updated(Arc::new(titled))));
        let shown = meta.by_id(7).unwrap();
        assert_eq!(shown.fetched_at, 30);
        assert_eq!(shown.episode(1).unwrap().title, "Arrival");
        assert!(meta.apply(Event::Updated(Arc::new(Show {
            fetched_at: 40,
            episodes_at: 0,
            jikan_tried: 0,
            episode_info: Default::default(),
            ..episodes
        }))));
        assert_eq!(meta.by_id(7).unwrap().episode(1).unwrap().title, "Arrival");
    }

    fn link_click() -> Library {
        let dir = "D:/anime/Link Click S01+OVA 1080p BDRip 10 bits DD+ x265-EMBER";
        build_library(
            [
                "S01E01-Emma [014B80C6].mkv",
                "S01E05-Hidden Secrets [0A1B2C3D].mkv",
                "S01E5.5 [OVA]-Marrying by Contesting [E4123DA3].mkv",
                "S01E06-Gifts [1A2B3C4D].mkv",
            ]
            .into_iter()
            .map(|n| FileEntry {
                path: PathBuf::from(format!("{dir}/{n}")),
                size: 1,
                modified: 0,
            }),
        )
    }

    fn side_story(id: i64, titles: &[&str]) -> mio_anilist::Related {
        mio_anilist::Related {
            relation: "SIDE_STORY".into(),
            show: Show {
                id,
                romaji: titles[0].into(),
                synonyms: titles[1..].iter().map(|t| t.to_string()).collect(),
                format: "ONA".into(),
                episodes: Some(1),
                full: true,
                ..Show::default()
            },
        }
    }

    #[test]
    fn a_special_takes_the_related_entry_it_fits_once_all_are_known() {
        let library = link_click();
        let series = &library.series[0];
        let half = series
            .episodes
            .iter()
            .find(|e| matches!(e.parsed.kind, Kind::Special(_)))
            .unwrap();
        let mut meta = Meta::default();
        meta.lookup(&library);
        let mut main = Show::clone(&show(1, "Link Click"));
        main.episodes = Some(11);
        meta.apply(Event::Matched(vec![(
            "link click#1".into(),
            Some(Arc::new(main.clone())),
        )]));
        assert_eq!(meta.episode_key(series, half), None);
        let fitting = side_story(
            136145,
            &[
                "LINK CLICK Episode 5.5",
                "LINK CLICK: Marrying by Contesting",
            ],
        );
        let other = side_story(138260, &["LINK CLICK Special"]);
        main.full = true;
        main.related = vec![fitting.clone(), other.clone()];
        meta.apply(Event::Updated(Arc::new(main)));
        meta.apply(Event::Updated(Arc::new(fitting.show)));
        assert_eq!(meta.episode_key(series, half), None);
        meta.apply(Event::Updated(Arc::new(other.show)));
        let al = mio_core::media::MediaKey::al;
        assert_eq!(meta.episode_key(series, half), Some(al(136145, 1)));
        assert_eq!(meta.episode(series, half).unwrap().0.id, 136145);
        let split = meta.split(&library);
        assert_eq!(split.series.len(), 2);
        assert_eq!(meta.local_series(&split, 136145), Some(1));
        let regular: Vec<_> = split.series[0]
            .episodes
            .iter()
            .map(|e| meta.episode_key(&split.series[0], e))
            .collect();
        assert_eq!(regular, [Some(al(1, 1)), Some(al(1, 5)), Some(al(1, 6))]);
    }

    #[test]
    fn a_special_that_fits_no_related_entry_stays_with_the_show_unsynced() {
        let library = link_click();
        let series = &library.series[0];
        let mut meta = Meta::default();
        meta.lookup(&library);
        let mut main = Show::clone(&show(1, "Link Click"));
        main.full = true;
        main.related = vec![side_story(138260, &["LINK CLICK Special"])];
        let other = main.related[0].show.clone();
        meta.apply(Event::Matched(vec![(
            "link click#1".into(),
            Some(Arc::new(main)),
        )]));
        meta.apply(Event::Updated(Arc::new(other)));
        let half = series
            .episodes
            .iter()
            .find(|e| matches!(e.parsed.kind, Kind::Special(_)))
            .unwrap();
        assert_eq!(meta.episode_key(series, half), None);
        assert_eq!(meta.episode(series, half).unwrap().0.id, 1);
        assert_eq!(meta.split(&library).series.len(), 1);
    }

    fn movies() -> Library {
        build_library(
            [
                "[MTBB] Kizumonogatari - 01 [1AA860BA].mkv",
                "[MTBB] Kizumonogatari - 02 [6370AE37].mkv",
                "[MTBB] Kizumonogatari - 03 [F4F480CC].mkv",
            ]
            .into_iter()
            .map(|n| FileEntry {
                path: PathBuf::from(format!("D:/Monogatari/02 - Kizumonogatari/{n}")),
                size: 1,
                modified: 0,
            }),
        )
    }

    fn split_movies(meta: &mut Meta, library: &Library) {
        meta.lookup(library);
        meta.apply(Event::Parts {
            parts: vec![("kizumonogatari#1".into(), vec![(2, 2), (3, 3)])],
            shows: vec![show(2, "Kizumonogatari II"), show(3, "Kizumonogatari III")],
        });
        meta.apply(Event::Matched(vec![(
            "kizumonogatari#1".into(),
            Some(show(1, "Kizumonogatari I")),
        )]));
    }

    #[test]
    fn files_past_the_end_of_their_entry_take_the_entries_it_was_split_into() {
        let library = movies();
        let series = &library.series[0];
        let mut meta = Meta::default();
        split_movies(&mut meta, &library);
        let found: Vec<_> = series
            .episodes
            .iter()
            .map(|e| {
                let (show, info) = meta.episode(series, e).unwrap();
                let key = meta.episode_key(series, e).unwrap();
                (show.id, info.unwrap().title.clone(), key)
            })
            .collect();
        let al = mio_core::media::MediaKey::al;
        assert_eq!(
            found,
            [
                (1, "Kizumonogatari I one".to_string(), al(1, 1)),
                (2, "Kizumonogatari II one".to_string(), al(2, 1)),
                (3, "Kizumonogatari III one".to_string(), al(3, 1)),
            ]
        );
        assert_eq!(meta.series(series).unwrap().id, 1);
        assert_eq!(meta.local_series(&library, 3), Some(0));
        assert_eq!(
            meta.torrent_file_key("[MTBB] Kizumonogatari - 03 [F4F480CC].mkv"),
            Some((al(3, 1), 3))
        );
    }

    #[test]
    fn a_split_series_becomes_one_series_per_entry() {
        let library = movies();
        let mut meta = Meta::default();
        split_movies(&mut meta, &library);
        let split = meta.split(&library);
        let shows: Vec<_> = split
            .series
            .iter()
            .map(|s| (meta.series(s).unwrap().id, s.episodes.len()))
            .collect();
        assert_eq!(shows, [(1, 1), (2, 1), (3, 1)]);
        let al = mio_core::media::MediaKey::al;
        let keys: Vec<_> = split
            .series
            .iter()
            .map(|s| meta.episode_key(s, &s.episodes[0]).unwrap())
            .collect();
        assert_eq!(keys, [al(1, 1), al(2, 1), al(3, 1)]);
        assert_eq!(meta.local_series(&split, 1), Some(0));
        assert_eq!(meta.local_series(&split, 3), Some(2));
        assert!(meta.owns_key(&split.series[2], "kizumonogatari#1"));
    }

    #[test]
    fn a_fixed_match_merges_the_split_back() {
        let library = movies();
        let mut meta = Meta::default();
        split_movies(&mut meta, &library);
        let split = meta.split(&library);
        meta.keep(show(9, "Other"));
        meta.set_override(&split.series[1], Choice::Show(9));
        let merged = meta.split(&library);
        assert_eq!(merged, library);
        assert_eq!(meta.series(&merged.series[0]).unwrap().id, 9);
    }

    #[test]
    fn a_fixed_match_ignores_the_split() {
        let library = movies();
        let series = &library.series[0];
        let mut meta = Meta::default();
        split_movies(&mut meta, &library);
        meta.keep(show(9, "Other"));
        meta.set_override(series, Choice::Show(9));
        let keys: Vec<_> = series
            .episodes
            .iter()
            .map(|e| meta.episode_key(series, e).unwrap())
            .collect();
        let al = mio_core::media::MediaKey::al;
        assert_eq!(keys, [al(9, 1), al(9, 2), al(9, 3)]);
        assert_eq!(meta.episode(series, &series.episodes[1]).unwrap().0.id, 9);
    }

    #[test]
    fn a_new_match_without_parts_drops_the_split() {
        let library = movies();
        let series = &library.series[0];
        let mut meta = Meta::default();
        split_movies(&mut meta, &library);
        assert!(meta.apply(Event::Parts {
            parts: vec![("kizumonogatari#1".into(), Vec::new())],
            shows: Vec::new(),
        }));
        assert_eq!(
            meta.episode_key(series, &series.episodes[2]),
            Some(mio_core::media::MediaKey::al(1, 3))
        );
    }
}
