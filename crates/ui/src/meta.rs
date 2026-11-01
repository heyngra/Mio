use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use mio_anilist::matching::{self, Candidate};
use mio_anilist::{
    ArtKind, Ask, EpisodeInfo, Event, Picture, Query, Service, Show, match_key, queries,
};
use mio_core::library::{Episode, Library, Series, series_key};
use mio_core::parse::{Kind, parse_filename};
use mio_store::WatchRecord;
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

const ART_BUDGET: usize = 64 << 20;
const PREQUEL_STEPS: usize = 8;

#[derive(Default)]
pub struct Meta {
    service: Option<Service>,
    matches: HashMap<String, Option<i64>>,
    shows: HashMap<i64, Arc<Show>>,
    seasons: HashMap<String, Vec<(u32, String)>>,
    extra: HashMap<String, Vec<(u32, String)>>,
    extra_queries: HashMap<String, Query>,
    queries: HashMap<String, Query>,
    asked: HashSet<String>,
    art: RefCell<ArtCache>,
    tokens: Cell<u64>,
    full_asked: RefCell<HashSet<i64>>,
}

#[derive(Default)]
struct ArtCache {
    images: HashMap<(String, ArtKind), (Image, usize, u64)>,
    bytes: usize,
    clock: u64,
    wanted: HashSet<(String, ArtKind)>,
    failed: HashSet<(String, ArtKind)>,
}

impl Meta {
    pub fn new(service: Service) -> Self {
        Self {
            service: Some(service),
            ..Self::default()
        }
    }

    pub fn lookup(&mut self, library: &Library) {
        self.seasons.clear();
        let mut wanted = Vec::new();
        for series in &library.series {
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
        if let Some(service) = &self.service {
            service.resolve(wanted);
        }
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
        if let Some(service) = &self.service {
            service.resolve(wanted);
        }
    }

    pub fn retry(&mut self, library: &Library) {
        self.asked.clear();
        self.art.borrow_mut().failed.clear();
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

    pub fn apply(&mut self, event: Event) -> bool {
        match event {
            Event::Matched(list) => {
                for (key, show) in list {
                    self.asked.remove(&key);
                    let id = show.map(|show| {
                        let id = show.id;
                        self.keep(show);
                        id
                    });
                    self.matches.insert(key, id);
                }
                true
            }
            Event::Updated(show) => {
                if show.full {
                    self.full_asked.borrow_mut().remove(&show.id);
                }
                self.keep(show);
                true
            }
            Event::Art { url, kind, picture } => {
                self.art.borrow_mut().arrived((url, kind), picture)
            }
            Event::Offline => {
                self.asked.clear();
                self.full_asked.borrow_mut().clear();
                false
            }
            Event::Browsed { .. }
            | Event::Schedule { .. }
            | Event::Shelves { .. }
            | Event::Failed { .. } => false,
        }
    }

    pub fn keep(&mut self, show: Arc<Show>) {
        let keep_old = self
            .shows
            .get(&show.id)
            .is_some_and(|old| old.full && !show.full);
        if !keep_old {
            self.shows.insert(show.id, show);
        }
    }

    pub fn by_id(&self, id: i64) -> Option<&Show> {
        self.shows.get(&id).map(|s| &**s)
    }

    pub fn full(&self, id: i64) -> Option<&Show> {
        let show = self.by_id(id);
        if show.is_none_or(|s| !s.full || s.episodes_at == 0)
            && self.full_asked.borrow_mut().insert(id)
        {
            self.ask(Ask::Show(id));
        }
        show
    }

    pub fn ask_full_again(&self, id: i64) {
        self.full_asked.borrow_mut().remove(&id);
        self.full(id);
    }

    pub fn local_series(&self, library: &Library, id: i64) -> Option<usize> {
        library.series.iter().position(|series| {
            self.seasons.get(&series.key).is_some_and(|keys| {
                keys.iter()
                    .any(|(_, key)| self.matches.get(key) == Some(&Some(id)))
            })
        })
    }

    pub fn episode_key(
        &self,
        series: &Series,
        episode: &Episode,
    ) -> Option<mio_core::media::MediaKey> {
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
        self.by_key(&series.key)
    }

    pub fn season_entry(&self, series: &Series, season: u32) -> Option<&Show> {
        self.season_show(&series.key, season)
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
        let show = self.file_show(file_name)?;
        let number = parse_filename(file_name).episode?;
        Some((
            mio_core::media::MediaKey::al(show.id, number.number),
            show.id,
        ))
    }

    pub fn episode(
        &self,
        series: &Series,
        episode: &Episode,
    ) -> Option<(&Show, Option<&EpisodeInfo>)> {
        let season = episode.parsed.season.unwrap_or(1).max(1);
        let show = self.season_show(&series.key, season)?;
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
        art.clock += 1;
        let clock = art.clock;
        let key = (url.to_string(), kind);
        if let Some((image, _, used)) = art.images.get_mut(&key) {
            *used = clock;
            return image.clone();
        }
        if !art.failed.contains(&key)
            && art.wanted.insert(key)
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
    }
}

impl ArtCache {
    fn arrived(&mut self, key: (String, ArtKind), picture: Option<Picture>) -> bool {
        self.wanted.remove(&key);
        let Some(picture) = picture else {
            self.failed.insert(key);
            return false;
        };
        let size = picture.rgb.len();
        let buffer = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(
            &picture.rgb,
            picture.width,
            picture.height,
        );
        self.clock += 1;
        if let Some((_, old, _)) = self
            .images
            .insert(key, (Image::from_rgb8(buffer), size, self.clock))
        {
            self.bytes -= old;
        }
        self.bytes += size;
        while self.bytes > ART_BUDGET && self.images.len() > 1 {
            let Some(oldest) = self
                .images
                .iter()
                .min_by_key(|(_, (_, _, used))| *used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some((_, size, _)) = self.images.remove(&oldest) {
                self.bytes -= size;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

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
        }));
        let mut meta = Meta::default();
        meta.lookup_extra(&torrent.series[0]);
        assert_eq!(meta.asked.len(), 1);
        meta.apply(Event::Failed { token: 1 });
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
    fn offline_lets_the_lookups_be_asked_again() {
        let library = library();
        let mut meta = Meta::default();
        meta.lookup(&library);
        assert!(!meta.apply(Event::Offline));
        assert!(meta.asked.is_empty());
        meta.lookup(&library);
        assert_eq!(meta.asked.len(), 2);
    }

    #[test]
    fn the_art_cache_drops_the_oldest_picture_past_its_budget() {
        let mut art = ArtCache::default();
        let big = |n: u8| Picture {
            width: 2048,
            height: 2048,
            rgb: vec![n; 2048 * 2048 * 3],
        };
        for n in 0..6 {
            assert!(art.arrived((format!("u{n}"), ArtKind::Banner), Some(big(n))));
        }
        assert!(art.bytes <= ART_BUDGET);
        assert!(
            !art.images
                .contains_key(&("u0".to_string(), ArtKind::Banner))
        );
        assert!(
            art.images
                .contains_key(&("u5".to_string(), ArtKind::Banner))
        );
        let gone = ("gone".to_string(), ArtKind::Cover);
        assert!(!art.arrived(gone.clone(), None));
        assert!(art.failed.contains(&gone));
    }
}
