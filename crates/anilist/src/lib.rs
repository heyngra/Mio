pub mod api;
pub mod art;
pub mod jikan;
pub mod matching;
pub mod model;
pub mod pace;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mio_store::Store;
use serde::{Deserialize, Serialize};

pub use api::{Airing, Filter};
pub use art::{ArtKind, Picture};
pub use matching::{Query, match_key, queries};
pub use model::{Character, EpisodeInfo, Related, Show, relation_label};

use api::{Http, is_offline};
use jikan::Jikan;
use pace::Priority;

const WEEK_TTL: i64 = 6 * 3600;
const OFFLINE_BACKOFF: Duration = Duration::from_secs(45);
const NOT_FOUND_TTL: i64 = 3 * 86_400;
const FINISHED_TTL: i64 = 30 * 86_400;
const AIRING_TTL: i64 = 86_400;
const SEARCH_CHUNK: usize = 6;
const ART_THREADS: usize = 6;
const RETRY_LATER: Duration = Duration::from_secs(5 * 60);
const RETRY_FLOOR: Duration = Duration::from_secs(1);
const BROWSE_RETRY: Duration = Duration::from_secs(8);
const BROWSE_TRIES: u32 = 20;
const ART_TRIES: u32 = 4;
const ART_RETRY: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub enum Event {
    Matched(Vec<(String, Option<Arc<Show>>)>),
    Updated(Arc<Show>),
    Art {
        url: String,
        kind: ArtKind,
        picture: Option<Picture>,
    },
    Offline,
    Browsed {
        token: u64,
        page: u32,
        shows: Vec<Arc<Show>>,
        more: bool,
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
}

type Deliver = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Default)]
struct Gate(Mutex<Option<Instant>>);

impl Gate {
    fn offline(&self) -> bool {
        self.0
            .lock()
            .map(|until| until.is_some_and(|u| Instant::now() < u))
            .unwrap_or(false)
    }

    fn fail(&self) {
        if let Ok(mut until) = self.0.lock() {
            *until = Some(Instant::now() + OFFLINE_BACKOFF);
        }
    }
}

pub struct Service {
    lookups: Sender<Vec<Query>>,
    asks: Sender<Ask>,
    art: Arc<ArtQueue>,
    cancelled: Arc<Mutex<HashSet<u64>>>,
}

impl Drop for Service {
    fn drop(&mut self) {
        self.art.close();
    }
}

impl Service {
    pub fn start(store: Arc<dyn Store>, deliver: impl Fn(Event) + Send + Sync + 'static) -> Self {
        let deliver: Deliver = Arc::new(deliver);
        let gate = Arc::new(Gate::default());
        let (lookups, lookup_rx) = channel::<Vec<Query>>();
        let cancelled = Arc::new(Mutex::new(HashSet::new()));
        {
            let (store, deliver, gate) = (store.clone(), deliver.clone(), gate.clone());
            spawn("anilist", move || {
                let mut worker = Worker::new(store, deliver, gate);
                let mut owed: Vec<(Instant, Vec<Query>)> = Vec::new();
                loop {
                    let next = owed.iter().map(|(at, _)| *at).min();
                    let received = match next {
                        Some(at) => match lookup_rx
                            .recv_timeout(at.saturating_duration_since(Instant::now()))
                        {
                            Ok(batch) => Some(batch),
                            Err(RecvTimeoutError::Timeout) => None,
                            Err(RecvTimeoutError::Disconnected) => break,
                        },
                        None => match lookup_rx.recv() {
                            Ok(batch) => Some(batch),
                            Err(_) => break,
                        },
                    };
                    let mut batch = received.unwrap_or_default();
                    while let Ok(more) = lookup_rx.try_recv() {
                        batch.extend(more);
                    }
                    let time = Instant::now();
                    let (due, waiting): (Vec<_>, Vec<_>) =
                        owed.into_iter().partition(|(at, _)| *at <= time);
                    owed = waiting;
                    batch.extend(due.into_iter().flat_map(|(_, queries)| queries));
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
        let (asks, ask_rx) = channel::<Ask>();
        {
            let (store, deliver, gate, cancelled) = (
                store.clone(),
                deliver.clone(),
                gate.clone(),
                cancelled.clone(),
            );
            spawn("anilist-ask", move || {
                let mut worker = Worker::new(store, deliver, gate);
                let mut owed: Vec<(Instant, Ask)> = Vec::new();
                let mut browse_tries = 0;
                loop {
                    let next = owed.iter().map(|(at, _)| *at).min();
                    let first = match next {
                        Some(at) => match ask_rx
                            .recv_timeout(at.saturating_duration_since(Instant::now()))
                        {
                            Ok(ask) => Some(ask),
                            Err(RecvTimeoutError::Timeout) => None,
                            Err(RecvTimeoutError::Disconnected) => break,
                        },
                        None => match ask_rx.recv() {
                            Ok(ask) => Some(ask),
                            Err(_) => break,
                        },
                    };
                    let mut fresh: Vec<Ask> = first.into_iter().collect();
                    fresh.extend(ask_rx.try_iter());
                    let time = Instant::now();
                    if fresh.iter().any(|a| matches!(a, Ask::Browse { .. })) {
                        browse_tries = 0;
                        owed.retain(|(_, ask)| !matches!(ask, Ask::Browse { .. }));
                    }
                    drop_cancelled(
                        &mut owed,
                        &cancelled.lock().unwrap_or_else(PoisonError::into_inner),
                    );
                    let (due, waiting): (Vec<_>, Vec<_>) =
                        owed.into_iter().partition(|(at, _)| *at <= time);
                    owed = waiting;
                    let mut asks: Vec<Ask> = due.into_iter().map(|(_, ask)| ask).collect();
                    asks.extend(fresh);
                    for ask in latest(asks) {
                        worker.ask(ask.clone());
                        let at = worker.later.take();
                        if kept(&ask) {
                            if let Some(at) = at {
                                owed.push((at.max(time + RETRY_FLOOR), ask));
                            }
                        } else if worker.failed && browse_tries < BROWSE_TRIES {
                            browse_tries += 1;
                            let at =
                                at.map_or(time + BROWSE_RETRY, |at| at.min(time + BROWSE_RETRY));
                            owed.push((at.max(time + RETRY_FLOOR), ask));
                        } else if !worker.failed {
                            browse_tries = 0;
                        }
                    }
                }
            });
        }
        let art = Arc::new(ArtQueue::default());
        for n in 0..ART_THREADS {
            let (store, deliver, gate, art) =
                (store.clone(), deliver.clone(), gate.clone(), art.clone());
            spawn(&format!("anilist-art-{n}"), move || {
                art_worker(&*store, &deliver, &gate, &art)
            });
        }
        Self {
            lookups,
            asks,
            art,
            cancelled,
        }
    }

    pub fn ask(&self, ask: Ask) {
        let _ = self.asks.send(ask);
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

    pub fn art(&self, url: String, kind: ArtKind) {
        self.art.ask(url, kind);
    }
}

fn latest(asks: Vec<Ask>) -> Vec<Ask> {
    let mut out: Vec<Ask> = Vec::new();
    for ask in asks.into_iter().rev() {
        let seen = out.iter().any(|o| match (o, &ask) {
            (Ask::Browse { .. }, Ask::Browse { .. })
            | (Ask::Schedule { .. }, Ask::Schedule { .. }) => true,
            (Ask::Shelves { key: a, .. }, Ask::Shelves { key: b, .. }) => a == b,
            (Ask::Show(a), Ask::Show(b)) => a == b,
            _ => false,
        });
        if !seen {
            out.push(ask);
        }
    }
    out.sort_by_key(|a| match a {
        Ask::Show(_) => 0,
        Ask::Browse { .. } => 1,
        Ask::Schedule { .. } => 2,
        Ask::Shelves { .. } => 3,
    });
    out
}

fn kept(ask: &Ask) -> bool {
    !matches!(ask, Ask::Browse { .. })
}

fn page_token(ask: &Ask) -> Option<u64> {
    match ask {
        Ask::Browse { token, .. } | Ask::Schedule { token, .. } => Some(*token),
        Ask::Show(_) | Ask::Shelves { .. } => None,
    }
}

const CANCELLED_KEPT: usize = 64;

fn remember_cancelled(cancelled: &mut HashSet<u64>, token: u64) {
    cancelled.insert(token);
    while cancelled.len() > CANCELLED_KEPT {
        let Some(oldest) = cancelled.iter().min().copied() else {
            break;
        };
        cancelled.remove(&oldest);
    }
}

fn drop_cancelled(owed: &mut Vec<(Instant, Ask)>, cancelled: &HashSet<u64>) {
    owed.retain(|(_, ask)| !page_token(ask).is_some_and(|token| cancelled.contains(&token)));
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        eprintln!("mio: cannot start the {name} thread: {e}");
    }
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn hash(text: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[derive(Serialize, Deserialize)]
struct Found {
    id: Option<i64>,
    at: i64,
    #[serde(default)]
    fallback: bool,
}

fn found_blob(key: &str) -> String {
    format!("al-q-{:016x}", hash(key))
}

fn show_blob(id: i64) -> String {
    format!("al-s-{id}")
}

#[derive(Serialize, Deserialize)]
struct Week {
    at: i64,
    airings: Vec<Airing>,
}

const SHELVES_TTL: i64 = 3 * 3600;
const SHELF_LEN: u32 = 20;

#[derive(Serialize, Deserialize)]
struct Shelves {
    at: i64,
    filters: Vec<Filter>,
    lists: Vec<Vec<Show>>,
}

fn shelves_blob(key: &str) -> String {
    format!("al-h-{key}")
}

fn week_blob(from: i64) -> String {
    format!("al-w-{from}")
}

fn art_blob(url: &str, kind: ArtKind) -> String {
    format!("al-a{}-{:016x}", kind as u8, hash(url))
}

fn load<T: for<'de> Deserialize<'de>>(store: &dyn Store, name: &str) -> Option<T> {
    let bytes = store.blob(name).ok().flatten()?;
    serde_json::from_slice(&bytes).ok()
}

fn save<T: Serialize>(store: &dyn Store, name: &str, value: &T) {
    if let Ok(bytes) = serde_json::to_vec(value)
        && let Err(e) = store.set_blob(name, &bytes)
    {
        eprintln!("mio: cannot cache {name}: {e:#}");
    }
}

fn stale(show: &Show, now: i64) -> bool {
    show.fallback
        || !show.full
        || now - show.fetched_at
            > if show.airing() {
                AIRING_TTL
            } else {
                FINISHED_TTL
            }
}

fn episodes_stale(show: &Show, now: i64) -> bool {
    show.episodes_at == 0
        || now - show.episodes_at
            > if show.airing() {
                AIRING_TTL
            } else {
                FINISHED_TTL
            }
}

struct Worker {
    store: Arc<dyn Store>,
    deliver: Deliver,
    gate: Arc<Gate>,
    http: Http,
    jikan: Jikan,
    fallback: bool,
    later: Option<Instant>,
    failed: bool,
}

enum Stop {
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
    fn new(store: Arc<dyn Store>, deliver: Deliver, gate: Arc<Gate>) -> Self {
        Self {
            store,
            deliver,
            gate,
            http: Http::new(),
            jikan: Jikan::default(),
            fallback: false,
            later: None,
            failed: false,
        }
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
        let at = api::limited_until(error).unwrap_or_else(|| Instant::now() + RETRY_LATER);
        self.later_at(Some(at));
    }

    fn resolve(&mut self, queries: Vec<Query>) {
        self.fallback = false;
        self.later = None;
        let now = now();
        let mut cached = Vec::new();
        let mut search = Vec::new();
        let mut refresh: BTreeMap<i64, Vec<String>> = BTreeMap::new();
        let mut known: Vec<Arc<Show>> = Vec::new();
        for query in queries {
            match load::<Found>(&*self.store, &found_blob(&query.key)) {
                Some(Found {
                    id: Some(id),
                    fallback,
                    ..
                }) => match load::<Show>(&*self.store, &show_blob(id)) {
                    Some(show) => {
                        if fallback {
                            search.push(query.clone());
                        } else if stale(&show, now) {
                            refresh.entry(id).or_default().push(query.key.clone());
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
                }) if now - at < NOT_FOUND_TTL => cached.push((query.key, None)),
                _ => search.push(query),
            }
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
            (self.deliver)(Event::Offline);
            return;
        }
        self.set_priority(if search.is_empty() {
            Priority::Background
        } else {
            Priority::Visible
        });
        match self.fetch(search, refresh, known, now) {
            Ok(()) => {}
            Err(Stop::Offline) => {
                self.later = None;
                self.gate.fail();
                (self.deliver)(Event::Offline);
            }
            Err(Stop::Failed(e)) => {
                eprintln!("mio: AniList lookup failed: {e:#}");
                self.later_after_failure(&e);
            }
        }
    }

    fn fetch(
        &mut self,
        search: Vec<Query>,
        mut refresh: BTreeMap<i64, Vec<String>>,
        known: Vec<Arc<Show>>,
        now: i64,
    ) -> Result<(), Stop> {
        let mut misses = Vec::new();
        let mut by_jikan = false;
        for chunk in search.chunks(SEARCH_CHUNK) {
            self.fallback = false;
            let picks = self.search(chunk)?;
            by_jikan |= self.fallback;
            for (query, id) in chunk.iter().zip(picks) {
                match id {
                    Some(id) => refresh.entry(id).or_default().push(query.key.clone()),
                    None => misses.push(query.key.clone()),
                }
            }
        }
        for key in &misses {
            save(
                &*self.store,
                &found_blob(key),
                &Found {
                    id: None,
                    at: now,
                    fallback: by_jikan,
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
        for chunk in ids.chunks(50) {
            let mut matched = Vec::new();
            for mut show in self.details(chunk, now)? {
                if let Some(old) = load::<Show>(&*self.store, &show_blob(show.id)) {
                    for (number, info) in old.episode_info {
                        show.episode_info.insert(number, info);
                    }
                    show.episodes_at = old.episodes_at;
                    show.mappings = old.mappings;
                }
                save(&*self.store, &show_blob(show.id), &show);
                let show = Arc::new(show);
                for key in refresh.get(&show.id).into_iter().flatten() {
                    save(
                        &*self.store,
                        &found_blob(key),
                        &Found {
                            id: Some(show.id),
                            at: now,
                            fallback: by_jikan,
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
        for show in fresh.into_iter().chain(known) {
            if !episodes_stale(&show, now) || !done.insert(show.id) {
                continue;
            }
            let show =
                load::<Show>(&*self.store, &show_blob(show.id)).unwrap_or_else(|| (*show).clone());
            let show = self.with_episodes(show, now)?;
            (self.deliver)(Event::Updated(Arc::new(show)));
        }
        Ok(())
    }

    fn with_episodes(&mut self, mut show: Show, now: i64) -> Result<Show, Stop> {
        match api::episodes(&mut self.http, show.id) {
            Ok((episodes, mappings)) => {
                if !mappings.is_empty() {
                    show.mappings = mappings;
                }
                for (number, info) in episodes {
                    let old = show.episode_info.remove(&number).unwrap_or_default();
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
                            ..info
                        },
                    );
                }
                show.episodes_at = now;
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
        self.fallback = false;
        self.later = None;
        self.failed = false;
        self.set_priority(if matches!(ask, Ask::Show(_)) {
            Priority::Page
        } else {
            Priority::Visible
        });
        let now = now();
        let token = match &ask {
            Ask::Browse { token, .. }
            | Ask::Schedule { token, .. }
            | Ask::Shelves { token, .. } => Some(*token),
            Ask::Show(_) => None,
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
        if let Ask::Show(id) = &ask
            && let Some(show) = load::<Show>(&*self.store, &show_blob(*id))
        {
            let done = !stale(&show, now) && !episodes_stale(&show, now);
            (self.deliver)(Event::Updated(Arc::new(show)));
            if done {
                return;
            }
        }
        let result = if self.gate.offline() {
            Err(Stop::Offline)
        } else {
            self.answer(ask, now)
        };
        if let Err(stop) = result {
            match stop {
                Stop::Offline => {
                    self.later = None;
                    self.gate.fail();
                    (self.deliver)(Event::Offline);
                }
                Stop::Failed(e) => {
                    eprintln!("mio: AniList: {e:#}");
                    self.later_after_failure(&e);
                }
            }
            match (token, cached_week) {
                (Some(token), Some(week)) => (self.deliver)(Event::Schedule {
                    token,
                    airings: week.airings,
                    done: true,
                    stale: true,
                }),
                (Some(_), None) if have_shelves => {}
                (Some(token), None) => {
                    self.failed = true;
                    (self.deliver)(Event::Failed { token });
                }
                (None, _) => {}
            }
        }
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
                (self.deliver)(Event::Browsed {
                    token,
                    page,
                    shows: shows.into_iter().map(Arc::new).collect(),
                    more,
                });
            }
            Ask::Schedule { token, from, to } => {
                let mut airings = Vec::new();
                for page in 1..=10 {
                    let (more_airings, more) = self.either(
                        |w| api::schedule_page(&mut w.http, from, to, page, now),
                        |w| w.jikan.schedule_page(from, to, page, now),
                    )?;
                    airings.extend(more_airings);
                    let done = !more || page == 10;
                    (self.deliver)(Event::Schedule {
                        token,
                        airings: airings.clone(),
                        done,
                        stale: false,
                    });
                    if done {
                        break;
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
                    |w| api::browse_many(&mut w.http, &filters, SHELF_LEN, now),
                    |w| w.jikan.browse_many(&filters, SHELF_LEN, now),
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
            Ask::Show(id) => {
                let Some(mut show) = self.details(&[id], now)?.pop() else {
                    return Ok(());
                };
                if let Some(old) = load::<Show>(&*self.store, &show_blob(id)) {
                    show.episode_info = old.episode_info;
                    show.episodes_at = old.episodes_at;
                    show.mappings = old.mappings;
                }
                save(&*self.store, &show_blob(id), &show);
                (self.deliver)(Event::Updated(Arc::new(show.clone())));
                if episodes_stale(&show, now) {
                    let show = self.with_episodes(show, now)?;
                    (self.deliver)(Event::Updated(Arc::new(show)));
                }
            }
        }
        Ok(())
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
        if jikan::anilist_resting() {
            match jikan(self) {
                Ok(value) => {
                    self.fallback = true;
                    self.later_at(jikan::anilist_rest_until());
                    Ok(value)
                }
                Err(j) => {
                    eprintln!("mio: Jikan refused ({j:#}), asking AniList");
                    match anilist(self) {
                        Ok(value) => {
                            jikan::anilist_back();
                            Ok(value)
                        }
                        Err(a) => {
                            self.later_at(jikan::anilist_rest_until());
                            Err(worse(a, j))
                        }
                    }
                }
            }
        } else {
            match anilist(self) {
                Ok(value) => Ok(value),
                Err(a) => {
                    eprintln!("mio: AniList refused ({a:#}), asking Jikan");
                    jikan::anilist_refused(api::limited_until(&a));
                    self.later_at(jikan::anilist_rest_until());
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
                None => api::mal_id(&mut self.http, id)?,
            };
            let Some(mal) = mal else { continue };
            for mut show in self.jikan.details(&[mal], now)? {
                show.id = id;
                shows.push(show);
            }
        }
        Ok(shows)
    }

    fn sequels(&mut self, ids: &[i64]) -> Result<BTreeMap<i64, i64>, Stop> {
        let (anilist_ids, mal_ids): (Vec<i64>, Vec<i64>) = ids.iter().partition(|id| **id > 0);
        let mut next = api::sequels(&mut self.http, &anilist_ids)?;
        let mal_ids: Vec<i64> = mal_ids.iter().map(|id| -id).collect();
        if !mal_ids.is_empty() {
            for (id, sequel) in self.jikan.sequels(&mal_ids)? {
                next.insert(-id, -sequel);
            }
        }
        Ok(next)
    }

    fn search(&mut self, chunk: &[Query]) -> Result<Vec<Option<i64>>, Stop> {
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
                match next.get(id) {
                    Some(sequel) => {
                        *id = *sequel;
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
        Ok(picks)
    }
}

enum ArtTry {
    Done(Option<Picture>),
    Again(Duration),
}

struct ArtJob {
    url: String,
    kind: ArtKind,
    tries: u32,
}

#[derive(Default)]
struct ArtQueue {
    state: Mutex<ArtState>,
    ready: Condvar,
}

#[derive(Default)]
struct ArtState {
    asked: VecDeque<ArtJob>,
    owed: Vec<(Instant, ArtJob)>,
    closed: bool,
}

impl ArtQueue {
    fn lock(&self) -> MutexGuard<'_, ArtState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ask(&self, url: String, kind: ArtKind) {
        self.lock().asked.push_back(ArtJob {
            url,
            kind,
            tries: 0,
        });
        self.ready.notify_one();
    }

    fn again(&self, job: ArtJob, at: Instant) {
        self.lock().owed.push((at, job));
        self.ready.notify_all();
    }

    fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_all();
    }

    fn next(&self) -> Option<ArtJob> {
        let mut state = self.lock();
        loop {
            let time = Instant::now();
            let owed = std::mem::take(&mut state.owed);
            for (at, job) in owed {
                if at <= time {
                    state.asked.push_back(job);
                } else {
                    state.owed.push((at, job));
                }
            }
            if let Some(job) = state.asked.pop_front() {
                return Some(job);
            }
            if state.closed {
                return None;
            }
            let until_due = state
                .owed
                .iter()
                .map(|(at, _)| at.saturating_duration_since(time))
                .min();
            state = match until_due {
                Some(wait) => {
                    self.ready
                        .wait_timeout(state, wait)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self
                    .ready
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }
}

fn art_worker(store: &dyn Store, deliver: &Deliver, gate: &Gate, queue: &ArtQueue) {
    let mut http = Http::new();
    while let Some(job) = queue.next() {
        match fetch_art(store, &mut http, gate, &job.url, job.kind) {
            ArtTry::Done(picture) => deliver(Event::Art {
                url: job.url,
                kind: job.kind,
                picture,
            }),
            ArtTry::Again(wait) if job.tries + 1 < ART_TRIES => {
                let at = Instant::now() + wait.max(RETRY_FLOOR);
                queue.again(
                    ArtJob {
                        tries: job.tries + 1,
                        ..job
                    },
                    at,
                );
            }
            ArtTry::Again(_) => deliver(Event::Art {
                url: job.url,
                kind: job.kind,
                picture: None,
            }),
        }
    }
}

fn fetch_art(store: &dyn Store, http: &mut Http, gate: &Gate, url: &str, kind: ArtKind) -> ArtTry {
    let name = art_blob(url, kind);
    if let Some(bytes) = store.blob(&name).ok().flatten()
        && let Ok((picture, _)) = art::decode(&bytes, kind)
    {
        return ArtTry::Done(Some(picture));
    }
    if gate.offline() {
        return ArtTry::Done(None);
    }
    match http.image(url) {
        Ok(Some(bytes)) => match art::decode(&bytes, kind) {
            Ok((picture, cached)) => {
                if let Err(e) = store.set_blob(&name, &cached) {
                    eprintln!("mio: cannot cache artwork: {e:#}");
                }
                ArtTry::Done(Some(picture))
            }
            Err(e) => {
                eprintln!("mio: {url}: {e:#}");
                ArtTry::Done(None)
            }
        },
        Ok(None) => ArtTry::Done(None),
        Err(e) if is_offline(&e) => {
            gate.fail();
            ArtTry::Done(None)
        }
        Err(e) => {
            let wait = api::limited_until(&e).map_or(ART_RETRY, |until| {
                until.saturating_duration_since(Instant::now())
            });
            eprintln!("mio: {url}: {e:#}");
            ArtTry::Again(wait)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use mio_store::SqliteStore;

    use super::*;

    fn query(key: &str) -> Query {
        Query {
            key: key.into(),
            title: "Show".into(),
            season: 1,
            year: None,
            files: 12,
            max_episode: Some(12),
            signals: true,
        }
    }

    fn worker(store: Arc<dyn Store>) -> (Worker, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let gate = Arc::new(Gate::default());
        gate.fail();
        let deliver: Deliver = Arc::new(move |e| {
            let _ = tx.lock().unwrap().send(e);
        });
        (Worker::new(store, deliver, gate), rx)
    }

    #[test]
    fn offline_lookups_answer_from_the_cache_and_say_the_rest_must_wait() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        let show = Show {
            id: 7,
            romaji: "Show".into(),
            fetched_at: now(),
            episodes_at: now(),
            ..Show::default()
        };
        save(&*store, &show_blob(7), &show);
        save(
            &*store,
            &found_blob("show#1"),
            &Found {
                id: Some(7),
                at: now(),
                fallback: false,
            },
        );
        save(
            &*store,
            &found_blob("nothing#1"),
            &Found {
                id: None,
                at: now(),
                fallback: false,
            },
        );
        let (mut worker, events) = worker(store);
        worker.resolve(vec![query("show#1"), query("nothing#1"), query("new#1")]);
        match events.try_recv().unwrap() {
            Event::Matched(list) => {
                assert_eq!(list.len(), 2);
                assert_eq!(list[0].0, "show#1");
                assert_eq!(list[0].1.as_ref().unwrap().id, 7);
                assert_eq!(list[1], ("nothing#1".to_string(), None));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(events.try_recv().unwrap(), Event::Offline));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn a_fully_cached_library_needs_no_network() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        let show = Show {
            id: 7,
            fetched_at: now(),
            episodes_at: now(),
            full: true,
            ..Show::default()
        };
        save(&*store, &show_blob(7), &show);
        save(
            &*store,
            &found_blob("show#1"),
            &Found {
                id: Some(7),
                at: now(),
                fallback: false,
            },
        );
        let (mut worker, events) = worker(store);
        worker.resolve(vec![query("show#1")]);
        assert!(matches!(events.try_recv().unwrap(), Event::Matched(_)));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn only_the_newest_page_and_schedule_are_answered() {
        let browse = |token| Ask::Browse {
            token,
            filter: Filter::default(),
            page: 1,
        };
        let week = |token| Ask::Schedule {
            token,
            from: 0,
            to: 1,
        };
        let asks = vec![
            browse(1),
            week(2),
            Ask::Show(5),
            browse(3),
            Ask::Show(5),
            week(4),
            Ask::Show(6),
        ];
        assert_eq!(
            latest(asks),
            vec![Ask::Show(6), Ask::Show(5), browse(3), week(4)]
        );
    }

    #[test]
    fn a_page_whose_screen_was_left_is_not_asked_again() {
        let browse = |token| Ask::Browse {
            token,
            filter: Filter::default(),
            page: 1,
        };
        let week = |token| Ask::Schedule {
            token,
            from: 0,
            to: 1,
        };
        let now = Instant::now();
        let mut owed = vec![
            (now, browse(3)),
            (now, browse(4)),
            (now, week(6)),
            (now, Ask::Show(5)),
        ];
        drop_cancelled(&mut owed, &HashSet::from([3, 6]));
        let left: Vec<Ask> = owed.into_iter().map(|(_, ask)| ask).collect();
        assert_eq!(left, vec![browse(4), Ask::Show(5)]);
    }

    #[test]
    fn the_cancelled_tokens_do_not_grow_past_64() {
        let mut cancelled = HashSet::new();
        for token in 1..=200 {
            remember_cancelled(&mut cancelled, token);
        }
        assert_eq!(cancelled.len(), 64);
        assert!(cancelled.contains(&200) && cancelled.contains(&137));
        assert!(!cancelled.contains(&136));
    }

    #[test]
    fn offline_schedules_come_from_the_cache() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        let airing = Airing {
            episode: 3,
            at: 100,
            show: Show::default(),
        };
        save(
            &*store,
            &week_blob(50),
            &Week {
                at: 0,
                airings: vec![airing.clone()],
            },
        );
        let (mut worker, events) = worker(store);
        worker.ask(Ask::Schedule {
            token: 9,
            from: 50,
            to: 60,
        });
        assert!(matches!(events.try_recv().unwrap(), Event::Offline));
        match events.try_recv().unwrap() {
            Event::Schedule {
                token,
                airings,
                stale,
                ..
            } => {
                assert_eq!((token, stale), (9, true));
                assert_eq!(airings, vec![airing]);
            }
            other => panic!("{other:?}"),
        }
        worker.ask(Ask::Browse {
            token: 10,
            filter: Filter::default(),
            page: 1,
        });
        assert!(matches!(events.try_recv().unwrap(), Event::Offline));
        assert!(matches!(
            events.try_recv().unwrap(),
            Event::Failed { token: 10 }
        ));
    }

    #[test]
    fn a_refusal_of_one_source_asks_the_other() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        let (mut worker, _events) = worker(store);
        let refused = |_: &mut Worker| -> anyhow::Result<i32> { Err(anyhow::anyhow!("HTTP 503")) };
        let offline = |_: &mut Worker| -> anyhow::Result<i32> {
            Err(anyhow::anyhow!("no route").context(api::Offline))
        };
        assert!(matches!(worker.either(refused, |_| Ok(2)), Ok(2)));
        assert!(jikan::anilist_resting());
        assert!(matches!(worker.either(|_| Ok(1), |_| Ok(2)), Ok(2)));
        assert!(matches!(worker.either(|_| Ok(1), refused), Ok(1)));
        assert!(!jikan::anilist_resting());
        assert!(matches!(
            worker.either(offline, offline),
            Err(Stop::Offline)
        ));
        assert!(matches!(
            worker.either(refused, offline),
            Err(Stop::Failed(_))
        ));
        jikan::anilist_back();
    }

    #[test]
    fn a_match_made_while_anilist_was_away_is_checked_again() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        let show = Show {
            id: -7,
            full: true,
            fetched_at: now(),
            episodes_at: now(),
            ..Show::default()
        };
        save(&*store, &show_blob(-7), &show);
        save(
            &*store,
            &found_blob("show#1"),
            &Found {
                id: Some(-7),
                at: now(),
                fallback: true,
            },
        );
        let (mut worker, events) = worker(store);
        worker.resolve(vec![query("show#1")]);
        match events.try_recv().unwrap() {
            Event::Matched(list) => assert_eq!(list[0].1.as_ref().unwrap().id, -7),
            other => panic!("{other:?}"),
        }
        assert!(matches!(events.try_recv().unwrap(), Event::Offline));
    }

    #[test]
    fn a_miss_made_while_anilist_was_away_is_not_kept() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        save(
            &*store,
            &found_blob("new#1"),
            &Found {
                id: None,
                at: now(),
                fallback: true,
            },
        );
        let (mut worker, events) = worker(store);
        worker.resolve(vec![query("new#1")]);
        assert!(matches!(events.try_recv().unwrap(), Event::Offline));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn a_show_from_jikan_is_stale_at_once() {
        let now = now();
        let show = Show {
            id: 7,
            full: true,
            fetched_at: now,
            episodes_at: now,
            fallback: true,
            ..Show::default()
        };
        assert!(stale(&show, now));
        assert!(!stale(
            &Show {
                fallback: false,
                ..show
            },
            now
        ));
    }

    #[test]
    fn offline_art_comes_from_the_cache_only() {
        let store = SqliteStore::open_in_memory().unwrap();
        let gate = Gate::default();
        gate.fail();
        let mut http = Http::new();
        assert!(matches!(
            fetch_art(&store, &mut http, &gate, "https://x/a.jpg", ArtKind::Cover),
            ArtTry::Done(None)
        ));
        let image = image::RgbImage::from_pixel(4, 6, image::Rgb([1, 2, 3]));
        let mut png = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        store
            .set_blob(&art_blob("https://x/a.jpg", ArtKind::Cover), &png)
            .unwrap();
        let ArtTry::Done(Some(picture)) =
            fetch_art(&store, &mut http, &gate, "https://x/a.jpg", ArtKind::Cover)
        else {
            panic!("the cached picture");
        };
        assert_eq!((picture.width, picture.height), (4, 6));
    }
}
