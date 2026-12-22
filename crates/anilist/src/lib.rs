mod airdates;
pub mod aniskip;
mod api;
mod art;
mod art_queue;
mod cache;
mod episodes;
pub mod format;
mod gate;
mod http;
mod jikan;
pub mod matching;
mod model;
pub mod pace;
mod pages;
mod scheduler;
mod session_cache;
pub mod specials;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use mio_store::{Store, load_json as load, save_json as save};
use mio_util::hash::fnv64;
use mio_util::time::unix_now as now;
use serde::{Deserialize, Serialize};

pub use api::{Airing, Filter};
pub use art::{ArtKind, Picture};
pub use cache::SHELF_LEN;
pub use http::{anilist_blocked_for, anilist_limited, pace_anilist};
pub use matching::{Query, match_key, queries};
pub use model::{
    Character, EpisodeInfo, Related, Show, TitleLanguage, relation_label, set_title_language,
    title_language,
};

use art_queue::*;
use cache::*;
use gate::*;
use http::{Http, is_offline};
use jikan::Jikan;
use pace::Priority;
use pages::Pages;
use scheduler::*;
use session_cache::SessionCache;

const WEEK_TTL: i64 = 6 * 3600;

pub fn art_cached(store: &dyn Store, url: &str, kind: ArtKind) -> bool {
    !url.is_empty() && matches!(store.blob(&art_blob(url, kind)), Ok(Some(_)))
}
const OFFLINE_FIRST: Duration = Duration::from_secs(3);
const OFFLINE_BACKOFF: Duration = Duration::from_secs(45);
const PAGE_RETRY: Duration = Duration::from_secs(15);
const NOT_FOUND_TTL: i64 = 3 * 86_400;
const FINISHED_TTL: i64 = 30 * 86_400;
const AIRING_TTL: i64 = 86_400;
const SEARCH_CHUNK: usize = 6;
const ART_THREADS: usize = 6;
const DECODE_THREADS: usize = 2;
const RETRY_LATER: Duration = Duration::from_secs(5 * 60);
const RETRY_FLOOR: Duration = Duration::from_secs(1);
const BROWSE_RETRY: Duration = Duration::from_secs(8);
const BROWSE_TRIES: u32 = 20;
const ART_TRIES: u32 = 4;
const ART_RETRY: Duration = Duration::from_secs(10);
const ART_BURST: Duration = if cfg!(test) {
    Duration::from_millis(40)
} else {
    Duration::from_millis(250)
};
const AIRED_GRACE: i64 = 15 * 60;
const EPISODES_GRACE: i64 = 3 * 3600;
const TITLES_RETRY: i64 = 3600;
const FILLERS_AGAIN: i64 = 7 * 24 * 3600;
const COALESCE: Duration = Duration::from_millis(30);
const DETAILS_CHUNK: usize = 50;
const EPISODE_THREADS: usize = 4;
const TRIM_EVERY: u32 = 256;
const TRIM_DELAY: Duration = Duration::from_secs(90);
const CACHE_LIMITS: [(&str, u64); 7] = [
    ("al-a", 48 << 20),
    ("al-s", 16 << 20),
    ("al-w", 4 << 20),
    ("al-q", 2 << 20),
    ("al-b", 4 << 20),
    ("al-r", 2 << 20),
    ("al-h", 4 << 20),
];

pub fn clear_cache(store: &dyn Store) -> anyhow::Result<()> {
    let mut result = store.flush();
    for (prefix, _) in CACHE_LIMITS {
        if let Err(error) = store.trim_blobs(prefix, 0) {
            result = Err(error);
        }
    }
    result
}

#[derive(Debug)]
pub enum Event {
    Matched(Vec<(String, Option<Arc<Show>>)>),
    Parts {
        parts: Vec<(String, Vec<(u32, i64)>)>,
        shows: Vec<Arc<Show>>,
    },
    Updated(Arc<Show>),
    Art {
        url: String,
        kind: ArtKind,
        picture: Option<Picture>,
        missing: bool,
    },
    Offline,
    Browsed {
        token: u64,
        page: u32,
        shows: Vec<Arc<Show>>,
        more: bool,
        stale: bool,
    },
    Schedule {
        token: u64,
        airings: Vec<Airing>,
        done: bool,
        stale: bool,
    },
    Shelves {
        token: u64,
        lists: Vec<Vec<Arc<Show>>>,
        fresh: bool,
    },
    Failed {
        token: u64,
        offline: bool,
    },
    Missing(Vec<i64>),
    Recommended {
        id: i64,
        shows: Vec<Arc<Show>>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    Browse {
        token: u64,
        filter: Filter,
        page: u32,
    },
    Schedule {
        token: u64,
        from: i64,
        to: i64,
    },
    Show(i64),
    Shelves {
        token: u64,
        key: String,
        filters: Vec<Filter>,
    },
    Details(i64),
    Recommended(i64),
}

type Deliver = Arc<dyn Fn(Event) + Send + Sync>;
type Pick = (i64, Vec<(u32, i64)>);

pub struct Service {
    cache: Arc<SessionCache>,
    lookups: Sender<Vec<Query>>,
    asks: Sender<Option<Ask>>,
    searches: Sender<Option<Ask>>,
    pages: Sender<Option<i64>>,
    art: Arc<ArtQueue>,
    cancelled: Arc<Mutex<HashSet<u64>>>,
    gate: Arc<Gate>,
    browsed: Arc<Pages>,
    deliver: Deliver,
}

impl Drop for Service {
    fn drop(&mut self) {
        self.art.close();
    }
}

impl Service {
    pub fn start(store: Arc<dyn Store>, deliver: impl Fn(Event) + Send + Sync + 'static) -> Self {
        Self::with_cache(store, true, deliver)
    }

    pub fn start_fresh(
        store: Arc<dyn Store>,
        deliver: impl Fn(Event) + Send + Sync + 'static,
    ) -> Self {
        Self::with_cache(store, false, deliver)
    }

    pub fn retire_cache(self) {
        self.cache.retire();
    }

    fn with_cache(
        store: Arc<dyn Store>,
        read_shared: bool,
        deliver: impl Fn(Event) + Send + Sync + 'static,
    ) -> Self {
        let cache = Arc::new(SessionCache::new(store, read_shared));
        let store: Arc<dyn Store> = cache.clone();
        let deliver: Deliver = Arc::new(deliver);
        let gate = Arc::new(Gate::default());
        let browsed = Arc::new(Pages::default());
        let agent = http::agent();
        let (lookups, lookup_rx) = channel::<Vec<Query>>();
        let (pages, page_rx) = channel::<Option<i64>>();
        let cancelled = Arc::new(Mutex::new(HashSet::new()));
        let (refine, refine_rx) = channel::<airdates::Job>();
        {
            let jikan = Jikan::new(agent.clone(), gate.clone());
            let (deliver, cancelled) = (deliver.clone(), cancelled.clone());
            spawn("jikan-airdates", move || {
                airdates::run(refine_rx, jikan, deliver, cancelled)
            });
        }
        {
            let (store, deliver, gate, browsed, agent, refine) = (
                store.clone(),
                deliver.clone(),
                gate.clone(),
                browsed.clone(),
                agent.clone(),
                refine.clone(),
            );
            spawn("anilist-page", move || {
                let mut worker = Worker::new(store, deliver, gate.clone(), browsed, agent, refine);
                let mut owed: Vec<(Instant, i64)> = Vec::new();
                let mut generation = gate.generation();
                while let Ok(first) = wait_for(&page_rx, &owed) {
                    let mut ids: Vec<i64> = first.flatten().into_iter().collect();
                    ids.extend(page_rx.try_iter().flatten());
                    ids.reverse();
                    let time = Instant::now();
                    wake_owed(&mut owed, &gate, &mut generation, time);
                    ids.extend(take_due(&mut owed, time));
                    let mut seen = HashSet::new();
                    ids.retain(|id| seen.insert(*id));
                    if ids.is_empty() {
                        continue;
                    }
                    owed.retain(|(_, id)| !ids.contains(id));
                    worker.shows(&ids, Priority::Page);
                    if let Some(at) = worker.later.take() {
                        owed.extend(ids.iter().map(|id| (at.max(time + RETRY_FLOOR), *id)));
                    }
                }
            });
        }
        {
            let (store, deliver, gate, browsed, agent, refine) = (
                store.clone(),
                deliver.clone(),
                gate.clone(),
                browsed.clone(),
                agent.clone(),
                refine.clone(),
            );
            spawn("anilist", move || {
                let mut worker = Worker::new(store, deliver, gate.clone(), browsed, agent, refine);
                let mut owed: Vec<(Instant, Vec<Query>)> = Vec::new();
                let mut generation = gate.generation();
                while let Ok(received) = wait_for(&lookup_rx, &owed) {
                    let mut batch = received.unwrap_or_default();
                    while let Ok(more) = lookup_rx.try_recv() {
                        batch.extend(more);
                    }
                    let time = Instant::now();
                    wake_owed(&mut owed, &gate, &mut generation, time);
                    batch.extend(take_due(&mut owed, time).into_iter().flatten());
                    let mut seen = HashSet::new();
                    batch.retain(|q| seen.insert(q.key.clone()));
                    if batch.is_empty() {
                        continue;
                    }
                    worker.resolve(batch.clone());
                    if let Some(at) = worker.later.take() {
                        owed.push((at.max(time + RETRY_FLOOR), batch));
                    }
                }
            });
        }
        let (asks, ask_rx) = channel::<Option<Ask>>();
        let (searches, search_rx) = channel::<Option<Ask>>();
        for (name, rx) in [("anilist-ask", ask_rx), ("anilist-search", search_rx)] {
            let (store, deliver, gate, cancelled, browsed, agent, refine) = (
                store.clone(),
                deliver.clone(),
                gate.clone(),
                cancelled.clone(),
                browsed.clone(),
                agent.clone(),
                refine.clone(),
            );
            spawn(name, move || {
                let worker = Worker::new(store, deliver, gate.clone(), browsed, agent, refine);
                ask_loop(rx, worker, &gate, &cancelled)
            });
        }
        let art = Arc::new(ArtQueue::default());
        let saved = Arc::new(AtomicU32::new(0));
        let agent = http::art_agent();
        for n in 0..ART_THREADS {
            let (store, deliver, gate, art, saved, agent) = (
                store.clone(),
                deliver.clone(),
                gate.clone(),
                art.clone(),
                saved.clone(),
                agent.clone(),
            );
            spawn(&format!("anilist-art-{n}"), move || {
                art_worker(&*store, &deliver, &gate, &art, &saved, agent)
            });
        }
        if read_shared {
            spawn("anilist-trim", move || {
                std::thread::sleep(TRIM_DELAY);
                trim_cache(&*store)
            });
        }
        Self {
            cache,
            lookups,
            asks,
            searches,
            pages,
            art,
            cancelled,
            gate,
            browsed,
            deliver,
        }
    }

    pub fn ask(&self, ask: Ask) {
        match ask {
            Ask::Show(id) => {
                let _ = self.pages.send(Some(id));
            }
            Ask::Browse {
                token,
                ref filter,
                page,
            } => match self.browsed.peek(filter, page, now()) {
                Some(hit) => (self.deliver)(Event::Browsed {
                    token,
                    page,
                    shows: hit.shows,
                    more: hit.more,
                    stale: false,
                }),
                None => {
                    let _ = self.searches.send(Some(ask));
                }
            },
            ask => {
                let _ = self.asks.send(Some(ask));
            }
        }
    }

    pub fn network_changed(&self) {
        self.gate.clear();
        let _ = self.lookups.send(Vec::new());
        let _ = self.asks.send(None);
        let _ = self.searches.send(None);
        let _ = self.pages.send(None);
    }

    pub fn cancel_retries(&self, token: u64) {
        remember_cancelled(
            &mut self
                .cancelled
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            token,
        );
    }

    pub fn resolve(&self, queries: Vec<Query>) {
        if !queries.is_empty() {
            let _ = self.lookups.send(queries);
        }
    }

    pub fn browse_cached(&self, filter: &Filter, page: u32) -> bool {
        self.browsed.peek(filter, page, now()).is_some()
    }

    pub fn art(&self, url: String, kind: ArtKind) {
        self.art.ask(url, kind);
    }
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        eprintln!("mio: cannot start the {name} thread: {e}");
    }
}

struct Worker {
    store: Arc<dyn Store>,
    deliver: Deliver,
    gate: Arc<Gate>,
    http: Http,
    jikan: Jikan,
    browsed: Arc<Pages>,
    refine: Sender<airdates::Job>,
    fallback: bool,
    later: Option<Instant>,
    failed: bool,
    generation: u64,
}

enum Stop {
    Gated,
    Offline,
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for Stop {
    fn from(e: anyhow::Error) -> Self {
        if is_offline(&e) {
            Stop::Offline
        } else {
            Stop::Failed(e)
        }
    }
}

impl Worker {
    fn new(
        store: Arc<dyn Store>,
        deliver: Deliver,
        gate: Arc<Gate>,
        browsed: Arc<Pages>,
        agent: mio_http::ureq::Agent,
        refine: Sender<airdates::Job>,
    ) -> Self {
        let jikan = Jikan::new(agent.clone(), gate.clone());
        Self {
            store,
            deliver,
            gate,
            http: Http::new(agent),
            jikan,
            browsed,
            refine,
            fallback: false,
            later: None,
            failed: false,
            generation: 0,
        }
    }

    fn begin(&mut self) {
        self.fallback = false;
        self.later = None;
        self.failed = false;
        self.generation = self.gate.generation();
    }

    fn set_priority(&mut self, priority: Priority) {
        self.http.priority = priority;
        self.jikan.priority = priority;
    }

    fn later_at(&mut self, at: Option<Instant>) {
        if let Some(at) = at {
            self.later = Some(self.later.map_or(at, |later| later.min(at)));
        }
    }

    fn later_after_failure(&mut self, error: &anyhow::Error) {
        let soon = http::is_transient(error) || self.http.priority == Priority::Page;
        let wait = if soon { PAGE_RETRY } else { RETRY_LATER };
        let at = http::limited_until(error).unwrap_or_else(|| Instant::now() + wait);
        self.later_at(Some(at));
    }

    fn resolve(&mut self, queries: Vec<Query>) {
        self.begin();
        let now = now();
        let mut cached = Vec::new();
        let mut search = Vec::new();
        let mut refresh: BTreeMap<i64, Vec<String>> = BTreeMap::new();
        let mut known: Vec<Arc<Show>> = Vec::new();
        let mut parts: HashMap<String, Vec<(u32, i64)>> = HashMap::new();
        let mut part_shows: Vec<Arc<Show>> = Vec::new();
        for query in queries {
            let found = load::<Found>(&*self.store, &found_blob(&query.key))
                .or_else(|| borrow_found(&*self.store, &query.key));
            match found {
                Some(Found {
                    id: Some(id),
                    fallback,
                    parts: found_parts,
                    matcher,
                    ..
                }) => match load::<Show>(&*self.store, &show_blob(id)) {
                    Some(show) => {
                        if fallback || (matcher < MATCHER && overflows(&query, &show)) {
                            search.push(query.clone());
                        } else {
                            if stale(&show, now) {
                                refresh.entry(id).or_default().push(query.key.clone());
                            }
                            for &(_, part) in &found_parts {
                                match load::<Show>(&*self.store, &show_blob(part)) {
                                    Some(part_show) => {
                                        if stale(&part_show, now) {
                                            refresh.entry(part).or_default();
                                        }
                                        let part_show = Arc::new(part_show);
                                        known.push(part_show.clone());
                                        part_shows.push(part_show);
                                    }
                                    None => {
                                        refresh.entry(part).or_default();
                                    }
                                }
                            }
                            if !found_parts.is_empty() {
                                parts.insert(query.key.clone(), found_parts);
                            }
                        }
                        let show = Arc::new(show);
                        known.push(show.clone());
                        cached.push((query.key, Some(show)));
                    }
                    None if fallback => search.push(query),
                    None => refresh.entry(id).or_default().push(query.key),
                },
                Some(Found {
                    id: None,
                    at,
                    fallback: false,
                    ..
                }) if now - at < NOT_FOUND_TTL => cached.push((query.key, None)),
                _ => search.push(query),
            }
        }
        if !parts.is_empty() {
            (self.deliver)(Event::Parts {
                parts: parts.iter().map(|(k, p)| (k.clone(), p.clone())).collect(),
                shows: part_shows,
            });
        }
        if !cached.is_empty() {
            (self.deliver)(Event::Matched(cached));
        }
        let needs_network = !search.is_empty()
            || !refresh.is_empty()
            || known.iter().any(|s| episodes_stale(s, now));
        if !needs_network {
            return;
        }
        if self.gate.offline() {
            self.stopped(Stop::Gated, "AniList lookup");
            return;
        }
        self.set_priority(if search.is_empty() {
            Priority::Background
        } else {
            Priority::Visible
        });
        match self.fetch(search, refresh, parts, known, now) {
            Ok(()) => self.gate.ok(),
            Err(stop) => self.stopped(stop, "AniList lookup failed"),
        }
    }

    fn fetch(
        &mut self,
        search: Vec<Query>,
        mut refresh: BTreeMap<i64, Vec<String>>,
        mut parts: HashMap<String, Vec<(u32, i64)>>,
        known: Vec<Arc<Show>>,
        now: i64,
    ) -> Result<(), Stop> {
        let mut misses = Vec::new();
        let mut by_jikan = false;
        for chunk in search.chunks(SEARCH_CHUNK) {
            self.fallback = false;
            let picks = self.search(chunk)?;
            by_jikan |= self.fallback;
            let mut told = Vec::new();
            for (query, pick) in chunk.iter().zip(picks) {
                match pick {
                    Some((id, found_parts)) => {
                        refresh.entry(id).or_default().push(query.key.clone());
                        for &(_, part) in &found_parts {
                            refresh.entry(part).or_default();
                        }
                        told.push((query.key.clone(), found_parts.clone()));
                        parts.insert(query.key.clone(), found_parts);
                    }
                    None => misses.push(query.key.clone()),
                }
            }
            if !told.is_empty() {
                (self.deliver)(Event::Parts {
                    parts: told,
                    shows: Vec::new(),
                });
            }
        }
        let mut shared: Vec<String> = misses.clone();
        for key in &misses {
            save(
                &*self.store,
                &found_blob(key),
                &Found {
                    id: None,
                    at: now,
                    fallback: by_jikan,
                    ..Found::default()
                },
            );
        }
        if !misses.is_empty() {
            (self.deliver)(Event::Matched(
                misses.into_iter().map(|k| (k, None)).collect(),
            ));
        }

        let ids: Vec<i64> = refresh.keys().copied().collect();
        let mut fresh: Vec<Arc<Show>> = Vec::new();
        for chunk in ids.chunks(DETAILS_CHUNK) {
            let mut matched = Vec::new();
            for show in self.details(chunk, now)? {
                let show = Arc::new(self.keep_details(show));
                let keys = refresh.get(&show.id).map_or(&[][..], Vec::as_slice);
                if keys.is_empty() {
                    (self.deliver)(Event::Updated(show.clone()));
                }
                for key in keys {
                    shared.push(key.clone());
                    save(
                        &*self.store,
                        &found_blob(key),
                        &Found {
                            id: Some(show.id),
                            at: now,
                            fallback: by_jikan,
                            parts: parts.get(key).cloned().unwrap_or_default(),
                            matcher: MATCHER,
                        },
                    );
                    matched.push((key.clone(), Some(show.clone())));
                }
                fresh.push(show);
            }
            if !matched.is_empty() {
                (self.deliver)(Event::Matched(matched));
            }
        }

        let mut done = HashSet::new();
        let stale_episodes: Vec<Show> = fresh
            .into_iter()
            .chain(known)
            .filter(|show| episodes_stale(show, now) && done.insert(show.id))
            .map(|show| {
                load::<Show>(&*self.store, &show_blob(show.id)).unwrap_or_else(|| (*show).clone())
            })
            .collect();
        let result = self.many_episodes(stale_episodes, now, HashMap::new());
        share_found(&*self.store, &shared);
        result
    }

    fn many_episodes(
        &mut self,
        shows: Vec<Show>,
        now: i64,
        mut ready: HashMap<i64, anyhow::Result<episodes::Episodes>>,
    ) -> Result<(), Stop> {
        let mut rest = Vec::new();
        let mut merged = Vec::new();
        for show in shows {
            match ready.remove(&show.id) {
                Some(answer) => {
                    let show = self.merge_episodes(show, answer, now)?;
                    (self.deliver)(Event::Updated(Arc::new(show.clone())));
                    merged.push(show);
                }
                None if episodes_due(&show, now) => rest.push(show),
                None => merged.push(show),
            }
        }
        for group in rest.chunks(EPISODE_THREADS) {
            let answers: Vec<anyhow::Result<episodes::Episodes>> = std::thread::scope(|scope| {
                let asked: Vec<_> = group
                    .iter()
                    .map(|show| {
                        let mut http = self.http.clone();
                        let (id, count) = (show.id, show.known_episodes());
                        scope.spawn(move || episodes::episodes(&mut http, id, count))
                    })
                    .collect();
                asked.into_iter().map(joined).collect()
            });
            for (show, answer) in group.iter().cloned().zip(answers) {
                let show = self.merge_episodes(show, answer, now)?;
                (self.deliver)(Event::Updated(Arc::new(show.clone())));
                merged.push(show);
            }
        }
        for show in merged {
            if let Some(mal) = show.mal_id().filter(|_| jikan_owed(&show, now)) {
                let answer = self
                    .jikan
                    .episode_details(mal, cache::jikan_from_page(&show));
                self.take_jikan_details(show, answer, now);
            }
        }
        Ok(())
    }

    fn take_jikan_details(
        &mut self,
        mut show: Show,
        answer: anyhow::Result<BTreeMap<u32, jikan::Mark>>,
        now: i64,
    ) -> Show {
        show.jikan_tried = now;
        match answer {
            Ok(marks) => {
                let count = show.known_episodes();
                cache::fill_marks(&mut show.episode_info, &marks, count);
                fill_jikan_text(&mut show.episode_info, marks, count);
                show.jikan_details_checked = true;
                show.fillers_at = now;
                (self.deliver)(Event::Updated(Arc::new(show.clone())));
            }
            Err(e) => eprintln!(
                "mio: no Jikan episode details for AniList {}: {e:#}",
                show.id
            ),
        }
        save(&*self.store, &show_blob(show.id), &show);
        show
    }

    fn merge_episodes(
        &mut self,
        mut show: Show,
        answer: anyhow::Result<episodes::Episodes>,
        now: i64,
    ) -> Result<Show, Stop> {
        match answer {
            Ok(mut found) => {
                if found.drop_compilation(show.episodes) {
                    show.episode_info.remove(&(found.list.len() as u32 + 1));
                }
                if !found.mappings.is_empty() {
                    show.mappings = found.mappings;
                }
                if !found.fanart.is_empty() {
                    show.fanart = found.fanart;
                }
                let mut prior_synopses = Vec::new();
                for (number, info) in found.list {
                    let old = show.episode_info.remove(&number).unwrap_or_default();
                    if info.synopsis.is_empty() && !old.synopsis.is_empty() {
                        prior_synopses.push((number, old.synopsis));
                    }
                    show.episode_info.insert(
                        number,
                        EpisodeInfo {
                            title: if info.title.is_empty() {
                                old.title
                            } else {
                                info.title
                            },
                            image: if info.image.is_empty() {
                                old.image
                            } else {
                                info.image
                            },
                            filler: old.filler,
                            recap: old.recap,
                            ..info
                        },
                    );
                }
                let count = show.known_episodes();
                fill_from_kitsu(&mut show.episode_info, found.kitsu, count);
                for (number, synopsis) in prior_synopses {
                    if let Some(info) = show.episode_info.get_mut(&number)
                        && info.synopsis.is_empty()
                    {
                        info.synopsis = synopsis;
                    }
                }
                show.episodes_at = now;
                show.kitsu_checked = true;
                show.stills_checked = true;
                show.fanart_checked = true;
                show.jikan_details_checked = false;
            }
            Err(e) if is_offline(&e) => return Err(Stop::Offline),
            Err(e) => {
                eprintln!("mio: no episode details for AniList {}: {e:#}", show.id);
                self.later_after_failure(&e);
            }
        }
        save(&*self.store, &show_blob(show.id), &show);
        Ok(show)
    }

    fn ask(&mut self, ask: Ask) {
        self.begin();
        self.set_priority(Priority::Visible);
        let now = now();
        let token = match &ask {
            Ask::Browse { token, .. }
            | Ask::Schedule { token, .. }
            | Ask::Shelves { token, .. } => Some(*token),
            Ask::Show(_) | Ask::Details(_) | Ask::Recommended(_) => None,
        };
        let mut have_shelves = false;
        if let Ask::Shelves {
            token,
            key,
            filters,
        } = &ask
            && let Some(cached) = load::<Shelves>(&*self.store, &shelves_blob(key))
            && cached.filters == *filters
        {
            let fresh = now - cached.at < SHELVES_TTL;
            (self.deliver)(Event::Shelves {
                token: *token,
                lists: cached
                    .lists
                    .into_iter()
                    .map(|l| l.into_iter().map(Arc::new).collect())
                    .collect(),
                fresh,
            });
            if fresh {
                return;
            }
            have_shelves = true;
        }
        if let Ask::Recommended(id) = ask {
            self.recommended(id, now);
            return;
        }
        let cached_page = match &ask {
            Ask::Browse { filter, page, .. } => self
                .browsed
                .get(&*self.store, filter, *page)
                .map(|hit| (*page, hit)),
            _ => None,
        };
        if let (Some(token), Some((page, hit))) = (token, &cached_page)
            && (hit.fresh(now) || (self.gate.anilist_resting() && hit.recent(now)))
        {
            (self.deliver)(Event::Browsed {
                token,
                page: *page,
                shows: hit.shows.clone(),
                more: hit.more,
                stale: !hit.fresh(now),
            });
            return;
        }
        let cached_week = match &ask {
            Ask::Schedule { from, .. } => load::<Week>(&*self.store, &week_blob(*from)),
            _ => None,
        };
        if let (Ask::Schedule { token, .. }, Some(week)) = (&ask, &cached_week)
            && now - week.at < WEEK_TTL
        {
            (self.deliver)(Event::Schedule {
                token: *token,
                airings: week.airings.clone(),
                done: true,
                stale: false,
            });
            return;
        }
        let result = if self.gate.offline() {
            Err(Stop::Gated)
        } else {
            self.answer(ask, now)
        };
        if result.is_ok() {
            self.gate.ok();
        }
        if let Err(stop) = result {
            let offline = matches!(stop, Stop::Gated | Stop::Offline);
            self.stopped(stop, "AniList");
            match (token, cached_week, cached_page) {
                (Some(token), Some(week), _) => (self.deliver)(Event::Schedule {
                    token,
                    airings: week.airings,
                    done: true,
                    stale: true,
                }),
                (Some(token), None, Some((page, hit))) => (self.deliver)(Event::Browsed {
                    token,
                    page,
                    shows: hit.shows,
                    more: hit.more,
                    stale: true,
                }),
                (Some(token), None, None) => {
                    self.failed = !have_shelves;
                    (self.deliver)(Event::Failed { token, offline });
                }
                (None, ..) => {}
            }
        }
    }

    fn stopped(&mut self, stop: Stop, what: &str) {
        match stop {
            Stop::Gated => {
                self.later = Some(self.gate.reopens().unwrap_or_else(Instant::now));
                (self.deliver)(Event::Offline);
            }
            Stop::Offline => {
                let first = self.gate.fail(self.generation);
                self.later = Some(self.gate.reopens().unwrap_or_else(Instant::now));
                if first.is_some() {
                    (self.deliver)(Event::Offline);
                }
            }
            Stop::Failed(e) => {
                eprintln!("mio: {what}: {e:#}");
                self.later_after_failure(&e);
            }
        }
    }

    fn keep_details(&self, mut show: Show) -> Show {
        if let Some(old) = load::<Show>(&*self.store, &show_blob(show.id)) {
            carry_over(&mut show, old);
        }
        save(&*self.store, &show_blob(show.id), &show);
        show
    }

    fn shows(&mut self, ids: &[i64], priority: Priority) {
        self.begin();
        self.set_priority(priority);
        let now = now();
        let mut details = Vec::new();
        let mut episodes = Vec::new();
        for &id in ids {
            match load::<Show>(&*self.store, &show_blob(id)) {
                Some(show) => {
                    if stale(&show, now) {
                        details.push(id);
                    } else if episodes_stale(&show, now) {
                        episodes.push(show.clone());
                    }
                    (self.deliver)(Event::Updated(Arc::new(show)));
                }
                None => details.push(id),
            }
        }
        if details.is_empty() && episodes.is_empty() {
            return;
        }
        let result = if self.gate.offline() {
            Err(Stop::Gated)
        } else {
            self.refresh_shows(&details, episodes, ids, now)
        };
        match result {
            Ok(()) => self.gate.ok(),
            Err(stop) => self.stopped(stop, "AniList show"),
        }
    }

    fn refresh_shows(
        &mut self,
        ids: &[i64],
        mut episodes: Vec<Show>,
        order: &[i64],
        now: i64,
    ) -> Result<(), Stop> {
        let early: Vec<(i64, Option<u32>)> = if self.http.priority == Priority::Page {
            let mut early: Vec<(i64, Option<u32>)> = episodes
                .iter()
                .filter(|show| episodes_due(show, now))
                .map(|show| (show.id, show.known_episodes()))
                .collect();
            early.extend(ids.iter().filter_map(|&id| {
                match load::<Show>(&*self.store, &show_blob(id)) {
                    Some(show) if !episodes_due(&show, now) => None,
                    show => Some((id, show.and_then(|s| s.known_episodes()))),
                }
            }));
            early.truncate(EPISODE_THREADS);
            early
        } else {
            Vec::new()
        };
        let http = self.http.clone();
        let mut got = HashSet::new();
        let ready = std::thread::scope(|scope| {
            let asked: Vec<_> = early
                .iter()
                .map(|&(id, count)| {
                    let mut http = http.clone();
                    (
                        id,
                        scope.spawn(move || episodes::episodes(&mut http, id, count)),
                    )
                })
                .collect();
            let mut outcome = Ok(());
            for chunk in ids.chunks(DETAILS_CHUNK) {
                match self.details(chunk, now) {
                    Ok(shows) => {
                        for show in shows {
                            let show = self.keep_details(show);
                            got.insert(show.id);
                            if episodes_stale(&show, now) {
                                episodes.push(show.clone());
                            }
                            (self.deliver)(Event::Updated(Arc::new(show)));
                        }
                    }
                    Err(stop) => {
                        outcome = Err(stop);
                        break;
                    }
                }
            }
            let ready: HashMap<i64, anyhow::Result<episodes::Episodes>> = asked
                .into_iter()
                .map(|(id, handle)| (id, joined(handle)))
                .collect();
            outcome.map(|()| ready)
        });
        let answered = ready.is_ok();
        let missing: Vec<i64> = ids
            .iter()
            .copied()
            .filter(|id| !got.contains(id) && (answered || *id < 0))
            .collect();
        if !missing.is_empty() {
            (self.deliver)(Event::Missing(missing));
        }
        let ready = ready?;
        episodes.sort_by_key(|show| order.iter().position(|id| *id == show.id));
        self.many_episodes(episodes, now, ready)
    }

    fn answer(&mut self, ask: Ask, now: i64) -> Result<(), Stop> {
        match ask {
            Ask::Browse {
                token,
                filter,
                page,
            } => {
                let (shows, more) = self.either(
                    |w| api::browse(&mut w.http, &filter, page, now),
                    |w| w.jikan.browse(&filter, page, 24, now),
                )?;
                let shows: Vec<Arc<Show>> = shows.into_iter().map(Arc::new).collect();
                self.browsed.put(
                    &*self.store,
                    &filter,
                    page,
                    &shows,
                    more,
                    now,
                    self.fallback,
                );
                (self.deliver)(Event::Browsed {
                    token,
                    page,
                    shows,
                    more,
                    stale: false,
                });
            }
            Ask::Schedule { token, from, to } => {
                let mut airings = Vec::new();
                let mut by_jikan = false;
                for page in 1..=10 {
                    self.fallback = false;
                    let (more_airings, more) = self.either(
                        |w| api::schedule_page(&mut w.http, from, to, page, now),
                        |w| w.jikan.schedule_page(from, to, page, now),
                    )?;
                    by_jikan |= self.fallback;
                    airings.extend(more_airings);
                    let last = !more || page == 10;
                    (self.deliver)(Event::Schedule {
                        token,
                        airings: airings.clone(),
                        done: last && !by_jikan,
                        stale: false,
                    });
                    if last {
                        break;
                    }
                }
                self.fallback = by_jikan;
                if by_jikan {
                    let job = airdates::Job {
                        token,
                        airings: airings.clone(),
                    };
                    if self.refine.send(job).is_err() {
                        (self.deliver)(Event::Schedule {
                            token,
                            airings: airings.clone(),
                            done: true,
                            stale: false,
                        });
                    }
                }
                if !self.fallback {
                    save(&*self.store, &week_blob(from), &Week { at: now, airings });
                }
            }
            Ask::Shelves {
                token,
                key,
                filters,
            } => {
                let lists = self.either(
                    |w| api::browse_many(&mut w.http, &filters, shelf_len, now),
                    |w| w.jikan.browse_many(&filters, shelf_len, now),
                )?;
                (self.deliver)(Event::Shelves {
                    token,
                    lists: lists
                        .iter()
                        .map(|l| l.iter().cloned().map(Arc::new).collect())
                        .collect(),
                    fresh: true,
                });
                if !self.fallback {
                    save(
                        &*self.store,
                        &shelves_blob(&key),
                        &Shelves {
                            at: now,
                            filters,
                            lists,
                        },
                    );
                }
            }
            Ask::Show(id) | Ask::Details(id) => {
                self.refresh_shows(&[id], Vec::new(), &[id], now)?
            }
            Ask::Recommended(_) => {}
        }
        Ok(())
    }

    fn recommended(&mut self, id: i64, now: i64) {
        let cached = load::<Recommended>(&*self.store, &recommended_blob(id));
        if let Some(found) = &cached {
            (self.deliver)(Event::Recommended {
                id,
                shows: found.shows.iter().cloned().map(Arc::new).collect(),
            });
            if now - found.at < RECOMMENDED_TTL {
                return;
            }
        }
        if id <= 0 {
            return;
        }
        if self.gate.offline() {
            self.stopped(Stop::Gated, "AniList recommendations");
            return;
        }
        match api::recommended(&mut self.http, id, now) {
            Ok(shows) => {
                self.gate.ok();
                (self.deliver)(Event::Recommended {
                    id,
                    shows: shows.iter().cloned().map(Arc::new).collect(),
                });
                save(
                    &*self.store,
                    &recommended_blob(id),
                    &Recommended { at: now, shows },
                );
            }
            Err(e) => self.stopped(e.into(), "AniList recommendations"),
        }
    }

    fn either<T>(
        &mut self,
        anilist: impl FnOnce(&mut Self) -> anyhow::Result<T>,
        jikan: impl FnOnce(&mut Self) -> anyhow::Result<T>,
    ) -> Result<T, Stop> {
        let worse = |a: anyhow::Error, j: anyhow::Error| {
            if is_offline(&a) && is_offline(&j) {
                Stop::Offline
            } else {
                Stop::Failed(anyhow::anyhow!("AniList: {a:#}; Jikan: {j:#}"))
            }
        };
        let page = self.http.priority == Priority::Page;
        if self.gate.anilist_resting() && !page {
            match jikan(self) {
                Ok(value) => {
                    self.fallback = true;
                    self.later_at(self.gate.anilist_rest_until());
                    Ok(value)
                }
                Err(j) => {
                    eprintln!("mio: Jikan refused ({j:#}), asking AniList");
                    match anilist(self) {
                        Ok(value) => {
                            self.gate.anilist_back();
                            Ok(value)
                        }
                        Err(a) => {
                            self.later_at(self.gate.anilist_rest_until());
                            Err(worse(a, j))
                        }
                    }
                }
            }
        } else {
            match anilist(self) {
                Ok(value) => Ok(value),
                Err(a) if is_offline(&a) => Err(Stop::Offline),
                Err(a) => {
                    eprintln!("mio: AniList refused ({a:#}), asking Jikan");
                    self.gate.anilist_refused(http::limited_until(&a));
                    if page {
                        let soon =
                            http::limited_until(&a).unwrap_or_else(|| Instant::now() + PAGE_RETRY);
                        self.later_at(Some(soon));
                    } else {
                        self.later_at(self.gate.anilist_rest_until());
                    }
                    match jikan(self) {
                        Ok(value) => {
                            self.fallback = true;
                            Ok(value)
                        }
                        Err(j) => Err(worse(a, j)),
                    }
                }
            }
        }
    }

    fn details(&mut self, ids: &[i64], now: i64) -> Result<Vec<Show>, Stop> {
        let (anilist_ids, mal_ids): (Vec<i64>, Vec<i64>) = ids.iter().partition(|id| **id > 0);
        let mal_ids: Vec<i64> = mal_ids.iter().map(|id| -id).collect();
        let mut shows = Vec::new();
        if !anilist_ids.is_empty() {
            self.fallback = false;
            let mut found = self.either(
                |w| api::details(&mut w.http, &anilist_ids, now),
                |w| w.jikan_for_anilist(&anilist_ids, now),
            )?;
            for show in &mut found {
                show.fallback = self.fallback;
            }
            shows.extend(found);
        }
        if !mal_ids.is_empty() {
            self.fallback = false;
            let mut found = self.either(
                |w| api::details_mal(&mut w.http, &mal_ids, now),
                |w| w.jikan.details(&mal_ids, now),
            )?;
            for show in &mut found {
                show.fallback = self.fallback;
            }
            let missing: Vec<i64> = mal_ids
                .iter()
                .copied()
                .filter(|mal| found.iter().all(|s| s.id != -mal))
                .collect();
            if !self.fallback && !missing.is_empty() {
                match self.jikan.details(&missing, now) {
                    Ok(extra) => found.extend(extra.into_iter().map(|mut show| {
                        show.fallback = true;
                        show
                    })),
                    Err(e) => eprintln!("metadata: Jikan details failed: {e:#}"),
                }
            }
            shows.extend(found);
        }
        Ok(shows)
    }

    fn jikan_for_anilist(&mut self, ids: &[i64], now: i64) -> anyhow::Result<Vec<Show>> {
        let mut shows = Vec::new();
        for &id in ids {
            let old = load::<Show>(&*self.store, &show_blob(id));
            if old.as_ref().is_some_and(|s| s.full) {
                continue;
            }
            let mal = match old.and_then(|s| s.id_mal) {
                Some(mal) => Some(mal),
                None => episodes::mal_id(&mut self.http, id)?,
            };
            let Some(mal) = mal else { continue };
            for mut show in self.jikan.details(&[mal], now)? {
                show.id = id;
                shows.push(show);
            }
        }
        Ok(shows)
    }

    fn sequels(&mut self, ids: &[i64]) -> Result<BTreeMap<i64, Vec<matching::Candidate>>, Stop> {
        let (anilist_ids, mal_ids): (Vec<i64>, Vec<i64>) = ids.iter().partition(|id| **id > 0);
        let mut next = api::sequels(&mut self.http, &anilist_ids)?;
        let mal_ids: Vec<i64> = mal_ids.iter().map(|id| -id).collect();
        if !mal_ids.is_empty() {
            for (id, sequel) in self.jikan.sequels(&mal_ids)? {
                next.insert(
                    -id,
                    vec![matching::Candidate {
                        id: -sequel,
                        ..matching::Candidate::default()
                    }],
                );
            }
        }
        Ok(next)
    }

    fn search(&mut self, chunk: &[Query]) -> Result<Vec<Option<Pick>>, Stop> {
        let mut titles = Vec::new();
        let mut slots = Vec::new();
        for query in chunk {
            let first = titles.len();
            titles.push(query.title.clone());
            if query.season > 1 {
                titles.push(format!("{} season {}", query.title, query.season));
            }
            slots.push(first..titles.len());
        }
        let results = self.either(
            |w| api::search(&mut w.http, &titles),
            |w| w.jikan.search(&titles),
        )?;
        let mut known: HashMap<i64, matching::Candidate> = HashMap::new();
        let mut picks = Vec::new();
        let mut walks: HashMap<usize, (i64, u32)> = HashMap::new();
        for (i, (query, slot)) in chunk.iter().zip(slots).enumerate() {
            let mut candidates: Vec<matching::Candidate> = Vec::new();
            for c in slot.flat_map(|s| results[s].iter()) {
                if !candidates.iter().any(|x| x.id == c.id) {
                    candidates.push(c.clone());
                }
            }
            let best = matching::best(query, &candidates);
            let pick = best.map(|(index, _)| candidates[index].id);
            if let Some((_, score)) = best
                && query.season > 1
                && !score.season_named
                && let Some(id) = pick
            {
                walks.insert(i, (id, query.season - 1));
            }
            known.extend(candidates.into_iter().map(|c| (c.id, c)));
            picks.push(pick);
        }
        while walks.values().any(|(_, steps)| *steps > 0) {
            let ids: Vec<i64> = walks
                .values()
                .filter(|(_, s)| *s > 0)
                .map(|(id, _)| *id)
                .collect();
            let next = self.sequels(&ids)?;
            let mut moved = false;
            for (id, steps) in walks.values_mut() {
                if *steps == 0 {
                    continue;
                }
                let season = next
                    .get(id)
                    .into_iter()
                    .flatten()
                    .find(|c| c.format.is_empty() || matching::episodic(&c.format));
                match season {
                    Some(sequel) => {
                        *id = sequel.id;
                        known.entry(sequel.id).or_insert_with(|| sequel.clone());
                        *steps -= 1;
                        moved = true;
                    }
                    None => *steps = 0,
                }
            }
            if !moved {
                break;
            }
        }
        for (i, (id, _)) in walks {
            picks[i] = Some(id);
        }
        let parts = self.overflow(chunk, &picks, &known)?;
        Ok(picks
            .into_iter()
            .zip(parts)
            .map(|(pick, parts)| pick.map(|id| (id, parts)))
            .collect())
    }

    fn overflow(
        &mut self,
        chunk: &[Query],
        picks: &[Option<i64>],
        known: &HashMap<i64, matching::Candidate>,
    ) -> Result<Vec<Vec<(u32, i64)>>, Stop> {
        let mut walks: Vec<Option<matching::Walk>> = chunk
            .iter()
            .zip(picks)
            .map(|(query, pick)| {
                let pick = known.get(&(*pick)?).filter(|c| c.id > 0)?;
                matching::Walk::start(query, pick)
            })
            .collect();
        loop {
            let mut ids: Vec<i64> = walks
                .iter()
                .flatten()
                .filter(|w| w.open())
                .map(|w| w.at)
                .collect();
            if ids.is_empty() {
                break;
            }
            ids.sort_unstable();
            ids.dedup();
            let next = api::sequels(&mut self.http, &ids)?;
            for (query, walk) in chunk.iter().zip(&mut walks) {
                if let Some(walk) = walk.as_mut().filter(|w| w.open()) {
                    let at = walk.at;
                    walk.step(query, next.get(&at).into_iter().flatten());
                }
            }
        }
        Ok(walks
            .into_iter()
            .map(|w| w.map(|w| w.parts).unwrap_or_default())
            .collect())
    }
}
