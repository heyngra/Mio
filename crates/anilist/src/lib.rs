pub mod api;
pub mod art;
pub mod jikan;
pub mod matching;
pub mod model;
pub mod pace;
pub mod pages;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mio_store::Store;
use serde::{Deserialize, Serialize};

pub use api::{Airing, Filter, anilist_limited, pace_anilist};
pub use art::{ArtKind, Picture};
pub use matching::{Query, match_key, queries};
pub use model::{
    Character, EpisodeInfo, Related, Show, relation_label, romaji_titles, set_romaji_titles,
};

use api::{Http, is_offline};
use jikan::Jikan;
use pace::Priority;
use pages::Pages;

const WEEK_TTL: i64 = 6 * 3600;
const OFFLINE_FIRST: Duration = Duration::from_secs(3);
const OFFLINE_BACKOFF: Duration = Duration::from_secs(45);
const PAGE_RETRY: Duration = Duration::from_secs(15);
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
const ART_BURST: Duration = Duration::from_millis(250);
const AIRED_GRACE: i64 = 15 * 60;
const EPISODES_GRACE: i64 = 3 * 3600;
const COALESCE: Duration = Duration::from_millis(30);
const DETAILS_CHUNK: usize = 50;
const EPISODE_THREADS: usize = 4;
const TRIM_EVERY: u32 = 256;
const TRIM_DELAY: Duration = Duration::from_secs(90);
const CACHE_LIMITS: [(&str, u64); 5] = [
    ("al-a", 48 << 20),
    ("al-s", 16 << 20),
    ("al-w", 4 << 20),
    ("al-q", 2 << 20),
    ("al-b", 4 << 20),
];

#[derive(Debug)]
pub enum Event {
    Matched(Vec<(String, Option<Arc<Show>>)>),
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
}

type Deliver = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Default)]
struct Gate(Mutex<GateState>);

#[derive(Default)]
struct GateState {
    until: Option<Instant>,
    generation: u64,
    streak: u32,
}

impl Gate {
    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn generation(&self) -> u64 {
        self.lock().generation
    }

    fn offline(&self) -> bool {
        self.reopens().is_some()
    }

    fn reopens(&self) -> Option<Instant> {
        self.lock().until.filter(|u| Instant::now() < *u)
    }

    fn fail(&self, generation: u64) -> Option<bool> {
        let mut state = self.lock();
        if state.generation != generation {
            return None;
        }
        let now = Instant::now();
        if state.until.is_some_and(|u| now < u) {
            return Some(false);
        }
        let pause = OFFLINE_FIRST
            .saturating_mul(1 << state.streak.min(8))
            .min(OFFLINE_BACKOFF);
        state.until = Some(now + pause);
        state.streak = state.streak.saturating_add(1);
        Some(true)
    }

    fn ok(&self) {
        self.lock().streak = 0;
    }

    fn clear(&self) {
        let mut state = self.lock();
        state.until = None;
        state.streak = 0;
        state.generation += 1;
    }
}

pub struct Service {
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
        let deliver: Deliver = Arc::new(deliver);
        let gate = Arc::new(Gate::default());
        let browsed = Arc::new(Pages::default());
        let (lookups, lookup_rx) = channel::<Vec<Query>>();
        let (pages, page_rx) = channel::<Option<i64>>();
        {
            let (store, deliver, gate, browsed) = (
                store.clone(),
                deliver.clone(),
                gate.clone(),
                browsed.clone(),
            );
            spawn("anilist-page", move || {
                let mut worker = Worker::new(store, deliver, gate.clone(), browsed);
                let mut owed: Vec<(Instant, i64)> = Vec::new();
                let mut generation = gate.generation();
                loop {
                    let next = owed.iter().map(|(at, _)| *at).min();
                    let first = match next {
                        Some(at) => match page_rx
                            .recv_timeout(at.saturating_duration_since(Instant::now()))
                        {
                            Ok(id) => id,
                            Err(RecvTimeoutError::Timeout) => None,
                            Err(RecvTimeoutError::Disconnected) => break,
                        },
                        None => match page_rx.recv() {
                            Ok(id) => id,
                            Err(_) => break,
                        },
                    };
                    let mut ids: Vec<i64> = first.into_iter().collect();
                    ids.extend(page_rx.try_iter().flatten());
                    ids.reverse();
                    let time = Instant::now();
                    wake_owed(&mut owed, &gate, &mut generation, time);
                    let (due, waiting): (Vec<_>, Vec<_>) =
                        owed.into_iter().partition(|(at, _)| *at <= time);
                    owed = waiting;
                    ids.extend(due.into_iter().map(|(_, id)| id));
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
        let cancelled = Arc::new(Mutex::new(HashSet::new()));
        {
            let (store, deliver, gate, browsed) = (
                store.clone(),
                deliver.clone(),
                gate.clone(),
                browsed.clone(),
            );
            spawn("anilist", move || {
                let mut worker = Worker::new(store, deliver, gate.clone(), browsed);
                let mut owed: Vec<(Instant, Vec<Query>)> = Vec::new();
                let mut generation = gate.generation();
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
                    wake_owed(&mut owed, &gate, &mut generation, time);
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
        let (asks, ask_rx) = channel::<Option<Ask>>();
        let (searches, search_rx) = channel::<Option<Ask>>();
        for (name, rx) in [("anilist-ask", ask_rx), ("anilist-search", search_rx)] {
            let (store, deliver, gate, cancelled, browsed) = (
                store.clone(),
                deliver.clone(),
                gate.clone(),
                cancelled.clone(),
                browsed.clone(),
            );
            spawn(name, move || {
                let worker = Worker::new(store, deliver, gate.clone(), browsed);
                ask_loop(rx, worker, &gate, &cancelled)
            });
        }
        let art = Arc::new(ArtQueue::default());
        let saved = Arc::new(AtomicU32::new(0));
        for n in 0..ART_THREADS {
            let (store, deliver, gate, art, saved) = (
                store.clone(),
                deliver.clone(),
                gate.clone(),
                art.clone(),
                saved.clone(),
            );
            spawn(&format!("anilist-art-{n}"), move || {
                art_worker(&*store, &deliver, &gate, &art, &saved)
            });
        }
        spawn("anilist-trim", move || {
            std::thread::sleep(TRIM_DELAY);
            trim_cache(&*store)
        });
        Self {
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

fn ask_loop(
    rx: Receiver<Option<Ask>>,
    mut worker: Worker,
    gate: &Gate,
    cancelled: &Mutex<HashSet<u64>>,
) {
    let mut owed: Vec<(Instant, Ask)> = Vec::new();
    let mut browse_tries = 0;
    let mut generation = gate.generation();
    loop {
        let next = owed.iter().map(|(at, _)| *at).min();
        let first = match next {
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(ask) => ask,
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(ask) => ask,
                Err(_) => break,
            },
        };
        if matches!(first, Some(Ask::Details(_))) {
            std::thread::sleep(COALESCE);
        }
        let mut fresh: Vec<Ask> = first.into_iter().collect();
        fresh.extend(rx.try_iter().flatten());
        let time = Instant::now();
        wake_owed(&mut owed, gate, &mut generation, time);
        if fresh.iter().any(|a| matches!(a, Ask::Browse { .. })) {
            browse_tries = 0;
            owed.retain(|(_, ask)| !matches!(ask, Ask::Browse { .. }));
        }
        drop_cancelled(
            &mut owed,
            &cancelled.lock().unwrap_or_else(PoisonError::into_inner),
        );
        let (due, waiting): (Vec<_>, Vec<_>) = owed.into_iter().partition(|(at, _)| *at <= time);
        owed = waiting;
        let mut asks: Vec<Ask> = due.into_iter().map(|(_, ask)| ask).collect();
        asks.extend(fresh);
        let (shows, asks): (Vec<Ask>, Vec<Ask>) = latest(asks)
            .into_iter()
            .partition(|a| matches!(a, Ask::Show(_) | Ask::Details(_)));
        let opened = shows.iter().any(|a| matches!(a, Ask::Show(_)));
        if opened {
            worker.shows(&show_ids(&shows), Priority::Page);
            owe(&mut owed, &mut worker, &shows, time + RETRY_FLOOR);
        }
        for ask in asks {
            worker.ask(ask.clone());
            let at = worker.later.take();
            if kept(&ask) {
                if let Some(at) = at {
                    owed.push((at.max(time + RETRY_FLOOR), ask));
                }
            } else if worker.failed && browse_tries < BROWSE_TRIES {
                browse_tries += 1;
                let at = at.map_or(time + BROWSE_RETRY, |at| at.min(time + BROWSE_RETRY));
                owed.push((at.max(time + RETRY_FLOOR), ask));
            } else if !worker.failed {
                browse_tries = 0;
            }
        }
        if !opened && !shows.is_empty() {
            worker.shows(&show_ids(&shows), Priority::Visible);
            owe(&mut owed, &mut worker, &shows, time + RETRY_FLOOR);
        }
    }
}

fn latest(asks: Vec<Ask>) -> Vec<Ask> {
    let mut out: Vec<Ask> = Vec::new();
    for ask in asks.into_iter().rev() {
        let seen = out.iter().any(|o| match (o, &ask) {
            (Ask::Browse { .. }, Ask::Browse { .. })
            | (Ask::Schedule { .. }, Ask::Schedule { .. }) => true,
            (Ask::Shelves { key: a, .. }, Ask::Shelves { key: b, .. }) => a == b,
            (Ask::Show(a) | Ask::Details(a), Ask::Show(b) | Ask::Details(b)) => a == b,
            _ => false,
        });
        if !seen {
            out.push(ask);
        } else if let Ask::Show(id) = ask
            && let Some(slot) = out.iter_mut().find(|o| **o == Ask::Details(id))
        {
            *slot = Ask::Show(id);
        }
    }
    out.sort_by_key(|a| match a {
        Ask::Show(_) => 0,
        Ask::Browse { .. } => 1,
        Ask::Schedule { .. } => 2,
        Ask::Shelves { .. } => 3,
        Ask::Details(_) => 4,
    });
    out
}

fn show_ids(asks: &[Ask]) -> Vec<i64> {
    asks.iter()
        .filter_map(|a| match a {
            Ask::Show(id) | Ask::Details(id) => Some(*id),
            _ => None,
        })
        .collect()
}

fn owe(owed: &mut Vec<(Instant, Ask)>, worker: &mut Worker, asks: &[Ask], floor: Instant) {
    if let Some(at) = worker.later.take() {
        owed.extend(asks.iter().map(|ask| (at.max(floor), ask.clone())));
    }
}

fn joined(
    handle: std::thread::ScopedJoinHandle<'_, anyhow::Result<api::Episodes>>,
) -> anyhow::Result<api::Episodes> {
    handle
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("the episode lookup crashed")))
}

fn wake_owed<T>(owed: &mut [(Instant, T)], gate: &Gate, generation: &mut u64, time: Instant) {
    let now_generation = gate.generation();
    if now_generation != *generation {
        *generation = now_generation;
        for (at, _) in owed.iter_mut() {
            *at = (*at).min(time);
        }
    }
}

fn trim_cache(store: &dyn Store) {
    for (prefix, limit) in CACHE_LIMITS {
        match store.trim_blobs(prefix, limit) {
            Ok(0) => {}
            Ok(freed) => eprintln!("mio: dropped {} KB of old {prefix} cache", freed >> 10),
            Err(e) => eprintln!("mio: cannot trim the {prefix} cache: {e:#}"),
        }
    }
}

fn kept(ask: &Ask) -> bool {
    !matches!(ask, Ask::Browse { .. })
}

fn page_token(ask: &Ask) -> Option<u64> {
    match ask {
        Ask::Browse { token, .. } | Ask::Schedule { token, .. } => Some(*token),
        Ask::Show(_) | Ask::Details(_) | Ask::Shelves { .. } => None,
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

fn ttl(show: &Show) -> i64 {
    let base = if show.airing() {
        AIRING_TTL
    } else {
        FINISHED_TTL
    };
    base + base / 4 * (show.id.unsigned_abs() % 97) as i64 / 96
}

fn aired_since(show: &Show, at: i64, grace: i64, now: i64) -> bool {
    show.next_airing
        .is_some_and(|next| now >= next + grace && at < next + grace)
}

fn stale(show: &Show, now: i64) -> bool {
    show.fallback
        || !show.full
        || now - show.fetched_at > ttl(show)
        || aired_since(show, show.fetched_at, AIRED_GRACE, now)
}

fn episodes_stale(show: &Show, now: i64) -> bool {
    show.episodes_at == 0
        || now - show.episodes_at > ttl(show)
        || (!show.kitsu_checked && !api::lacking(&show.episode_info).is_empty())
        || aired_since(show, show.episodes_at, EPISODES_GRACE, now)
}

fn fill_from_kitsu(episodes: &mut BTreeMap<u32, EpisodeInfo>, kitsu: BTreeMap<u32, EpisodeInfo>) {
    let owners: HashMap<String, u32> = kitsu
        .iter()
        .filter(|(_, k)| !k.synopsis.is_empty())
        .map(|(n, k)| (api::synopsis_key(&k.synopsis), *n))
        .collect();
    for (number, found) in kitsu {
        let Some(info) = episodes.get_mut(&number) else {
            continue;
        };
        if info.image.is_empty() {
            info.image = found.image;
        }
        let borrowed = owners
            .get(&api::synopsis_key(&info.synopsis))
            .is_some_and(|owner| *owner != number);
        if !found.synopsis.is_empty() && (info.synopsis.is_empty() || borrowed) {
            info.synopsis = found.synopsis;
        }
    }
}

fn carry_over(show: &mut Show, old: Show) {
    if show.banner.is_empty() {
        show.banner = old.banner;
    }
    if show.cover.is_empty() {
        show.cover = old.cover;
    }
    for (number, info) in old.episode_info {
        show.episode_info.insert(number, info);
    }
    show.episodes_at = old.episodes_at;
    show.kitsu_checked = old.kitsu_checked;
    if show.mappings.is_empty() {
        show.mappings = old.mappings;
    }
}

struct Worker {
    store: Arc<dyn Store>,
    deliver: Deliver,
    gate: Arc<Gate>,
    http: Http,
    jikan: Jikan,
    browsed: Arc<Pages>,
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
    fn new(store: Arc<dyn Store>, deliver: Deliver, gate: Arc<Gate>, browsed: Arc<Pages>) -> Self {
        Self {
            store,
            deliver,
            gate,
            http: Http::new(),
            jikan: Jikan::default(),
            browsed,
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
        let soon = api::is_transient(error) || self.http.priority == Priority::Page;
        let wait = if soon { PAGE_RETRY } else { RETRY_LATER };
        let at = api::limited_until(error).unwrap_or_else(|| Instant::now() + wait);
        self.later_at(Some(at));
    }

    fn resolve(&mut self, queries: Vec<Query>) {
        self.begin();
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
            self.stopped(Stop::Gated, "AniList lookup");
            return;
        }
        self.set_priority(if search.is_empty() {
            Priority::Background
        } else {
            Priority::Visible
        });
        match self.fetch(search, refresh, known, now) {
            Ok(()) => self.gate.ok(),
            Err(stop) => self.stopped(stop, "AniList lookup failed"),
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
        for chunk in ids.chunks(DETAILS_CHUNK) {
            let mut matched = Vec::new();
            for show in self.details(chunk, now)? {
                let show = Arc::new(self.keep_details(show));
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
        let stale_episodes: Vec<Show> = fresh
            .into_iter()
            .chain(known)
            .filter(|show| episodes_stale(show, now) && done.insert(show.id))
            .map(|show| {
                load::<Show>(&*self.store, &show_blob(show.id)).unwrap_or_else(|| (*show).clone())
            })
            .collect();
        self.many_episodes(stale_episodes, now, HashMap::new())
    }

    fn many_episodes(
        &mut self,
        shows: Vec<Show>,
        now: i64,
        mut ready: HashMap<i64, anyhow::Result<api::Episodes>>,
    ) -> Result<(), Stop> {
        let mut rest = Vec::new();
        for show in shows {
            match ready.remove(&show.id) {
                Some(answer) => {
                    let show = self.merge_episodes(show, answer, now)?;
                    (self.deliver)(Event::Updated(Arc::new(show)));
                }
                None => rest.push(show),
            }
        }
        for group in rest.chunks(EPISODE_THREADS) {
            let answers: Vec<anyhow::Result<api::Episodes>> = std::thread::scope(|scope| {
                let asked: Vec<_> = group
                    .iter()
                    .map(|show| {
                        let mut http = self.http.clone();
                        let id = show.id;
                        scope.spawn(move || api::episodes(&mut http, id))
                    })
                    .collect();
                asked.into_iter().map(joined).collect()
            });
            for (show, answer) in group.iter().cloned().zip(answers) {
                let show = self.merge_episodes(show, answer, now)?;
                (self.deliver)(Event::Updated(Arc::new(show)));
            }
        }
        Ok(())
    }

    fn merge_episodes(
        &mut self,
        mut show: Show,
        answer: anyhow::Result<api::Episodes>,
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
                for (number, info) in found.list {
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
                fill_from_kitsu(&mut show.episode_info, found.kitsu);
                show.episodes_at = now;
                show.kitsu_checked = true;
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
            Ask::Show(_) | Ask::Details(_) => None,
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
        let cached_page = match &ask {
            Ask::Browse { filter, page, .. } => self
                .browsed
                .get(&*self.store, filter, *page)
                .map(|hit| (*page, hit)),
            _ => None,
        };
        if let (Some(token), Some((page, hit))) = (token, &cached_page)
            && (hit.fresh(now) || (jikan::anilist_resting() && hit.recent(now)))
        {
            (self.deliver)(Event::Browsed {
                token,
                page: *page,
                shows: hit.shows.clone(),
                more: hit.more,
                stale: false,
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
                    (self.deliver)(Event::Failed { token });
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
        let early: Vec<i64> = if self.http.priority == Priority::Page {
            let mut early: Vec<i64> = episodes.iter().map(|show| show.id).collect();
            early.extend(ids.iter().copied().filter(|id| {
                load::<Show>(&*self.store, &show_blob(*id)).is_none_or(|s| episodes_stale(&s, now))
            }));
            early.truncate(EPISODE_THREADS);
            early
        } else {
            Vec::new()
        };
        let http = self.http.clone();
        let ready = std::thread::scope(|scope| {
            let asked: Vec<_> = early
                .iter()
                .map(|&id| {
                    let mut http = http.clone();
                    (id, scope.spawn(move || api::episodes(&mut http, id)))
                })
                .collect();
            let mut outcome = Ok(());
            for chunk in ids.chunks(DETAILS_CHUNK) {
                match self.details(chunk, now) {
                    Ok(shows) => {
                        for show in shows {
                            let show = self.keep_details(show);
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
            let ready: HashMap<i64, anyhow::Result<api::Episodes>> = asked
                .into_iter()
                .map(|(id, handle)| (id, joined(handle)))
                .collect();
            outcome.map(|()| ready)
        })?;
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
            Ask::Show(id) | Ask::Details(id) => {
                self.refresh_shows(&[id], Vec::new(), &[id], now)?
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
        let page = self.http.priority == Priority::Page;
        if jikan::anilist_resting() && !page {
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
                Err(a) if is_offline(&a) => Err(Stop::Offline),
                Err(a) => {
                    eprintln!("mio: AniList refused ({a:#}), asking Jikan");
                    jikan::anilist_refused(api::limited_until(&a));
                    if page {
                        let soon =
                            api::limited_until(&a).unwrap_or_else(|| Instant::now() + PAGE_RETRY);
                        self.later_at(Some(soon));
                    } else {
                        self.later_at(jikan::anilist_rest_until());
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
    Got(Picture),
    Missing,
    Wait(Instant),
    Again(Duration),
}

struct ArtJob {
    url: String,
    kind: ArtKind,
    tries: u32,
    asked: Instant,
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

impl ArtState {
    fn newest_first(&mut self) -> Option<ArtJob> {
        let newest = self.asked.iter().map(|job| job.asked).max()?;
        let index = self
            .asked
            .iter()
            .position(|job| job.asked + ART_BURST >= newest)?;
        self.asked.remove(index)
    }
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
            asked: Instant::now(),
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
            if let Some(job) = state.newest_first() {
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

fn art_worker(
    store: &dyn Store,
    deliver: &Deliver,
    gate: &Gate,
    queue: &ArtQueue,
    saved: &AtomicU32,
) {
    let mut http = Http::new();
    while let Some(job) = queue.next() {
        let (picture, missing) =
            match fetch_art(store, &mut http, gate, deliver, &job.url, job.kind) {
                ArtTry::Got(picture) => (Some(picture), false),
                ArtTry::Missing => (None, true),
                ArtTry::Wait(at) => {
                    queue.again(job, at.max(Instant::now() + ART_BURST));
                    continue;
                }
                ArtTry::Again(wait) if job.tries + 1 < ART_TRIES => {
                    let at = Instant::now() + wait.max(RETRY_FLOOR);
                    queue.again(
                        ArtJob {
                            tries: job.tries + 1,
                            ..job
                        },
                        at,
                    );
                    continue;
                }
                ArtTry::Again(_) => (None, false),
            };
        if picture.is_some() && saved.fetch_add(1, Ordering::Relaxed) % TRIM_EVERY == TRIM_EVERY - 1
        {
            trim_cache(store);
        }
        deliver(Event::Art {
            url: job.url,
            kind: job.kind,
            picture,
            missing,
        });
    }
}

fn fetch_art(
    store: &dyn Store,
    http: &mut Http,
    gate: &Gate,
    deliver: &Deliver,
    url: &str,
    kind: ArtKind,
) -> ArtTry {
    let name = art_blob(url, kind);
    if let Some(bytes) = store.blob(&name).ok().flatten()
        && let Ok((picture, _)) = art::decode(&bytes, kind)
    {
        return ArtTry::Got(picture);
    }
    if let Some(at) = gate.reopens() {
        return ArtTry::Wait(at);
    }
    let generation = gate.generation();
    match http.image(url) {
        Ok(Some(bytes)) => match art::decode(&bytes, kind) {
            Ok((picture, cached)) => {
                gate.ok();
                if let Err(e) = store.set_blob(&name, &cached) {
                    eprintln!("mio: cannot cache artwork: {e:#}");
                }
                ArtTry::Got(picture)
            }
            Err(e) => {
                eprintln!("mio: {url}: {e:#}");
                ArtTry::Missing
            }
        },
        Ok(None) => ArtTry::Missing,
        Err(e) if is_offline(&e) => {
            if gate.fail(generation) == Some(true) {
                deliver(Event::Offline);
            }
            ArtTry::Wait(gate.reopens().unwrap_or_else(Instant::now))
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
        gate.fail(0);
        let deliver: Deliver = Arc::new(move |e| {
            let _ = tx.lock().unwrap().send(e);
        });
        (Worker::new(store, deliver, gate, Arc::default()), rx)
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
    fn kitsu_fills_gaps_and_replaces_descriptions_of_other_episodes() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        let (mut worker, _events) = worker(store);
        let info = |image: &str, synopsis: &str| EpisodeInfo {
            title: "Part".into(),
            image: image.into(),
            synopsis: synopsis.into(),
            ..EpisodeInfo::default()
        };
        let mut found = api::Episodes::default();
        found.list = BTreeMap::from([
            (1, info("https://tvdb/1", "Yotsugi watches Tsukihi.")),
            (2, info("", "")),
            (3, info("https://tvdb/3", "Nadeko doesn't go to school.")),
            (4, info("https://tvdb/4", "Shinobu meets her first minion.")),
        ]);
        found.kitsu = BTreeMap::from([
            (
                1,
                info("https://kitsu/1", "Yotsugi keeps an eye on Tsukihi."),
            ),
            (2, info("https://kitsu/2", "Nadeko doesn`t go to school!")),
            (3, info("https://kitsu/3", "Koyomi visits the hospital.")),
            (4, info("", "Koyomi goes to Heaven.")),
            (5, info("https://kitsu/5", "Not an episode here.")),
        ]);
        let show = Show {
            id: 7,
            ..Show::default()
        };
        let Ok(show) = worker.merge_episodes(show, Ok(found), now()) else {
            panic!("the merge stopped");
        };
        let episode = |n| show.episode(n).unwrap();
        assert_eq!(episode(1).image, "https://tvdb/1");
        assert_eq!(episode(1).synopsis, "Yotsugi watches Tsukihi.");
        assert_eq!(episode(2).image, "https://kitsu/2");
        assert_eq!(episode(2).synopsis, "Nadeko doesn`t go to school!");
        assert_eq!(episode(3).image, "https://tvdb/3");
        assert_eq!(episode(3).synopsis, "Koyomi visits the hospital.");
        assert_eq!(episode(4).synopsis, "Shinobu meets her first minion.");
        assert!(show.episode(5).is_none());
        assert!(show.kitsu_checked);
        assert!(!episodes_stale(&show, now()));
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
        assert!(matches!(
            worker.either(offline, |_| -> anyhow::Result<i32> {
                panic!("offline is not a refusal")
            }),
            Err(Stop::Offline)
        ));
        assert!(!jikan::anilist_resting());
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
        gate.fail(0);
        let mut http = Http::new();
        let deliver: Deliver = Arc::new(|_| panic!("nothing to tell while offline"));
        assert!(matches!(
            fetch_art(
                &store,
                &mut http,
                &gate,
                &deliver,
                "https://x/a.jpg",
                ArtKind::Cover
            ),
            ArtTry::Wait(_)
        ));
        let image = image::RgbImage::from_pixel(4, 6, image::Rgb([1, 2, 3]));
        let mut png = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        store
            .set_blob(&art_blob("https://x/a.jpg", ArtKind::Cover), &png)
            .unwrap();
        let ArtTry::Got(picture) = fetch_art(
            &store,
            &mut http,
            &gate,
            &deliver,
            "https://x/a.jpg",
            ArtKind::Cover,
        ) else {
            panic!("the cached picture");
        };
        assert_eq!((picture.width, picture.height), (4, 6));
    }

    #[test]
    fn an_opened_show_outranks_the_same_show_wanted_in_the_background() {
        let browse = Ask::Browse {
            token: 1,
            filter: Filter::default(),
            page: 1,
        };
        let asks = vec![
            Ask::Details(3),
            Ask::Show(4),
            Ask::Details(4),
            browse.clone(),
        ];
        assert_eq!(latest(asks), vec![Ask::Show(4), browse, Ask::Details(3)]);
        assert_eq!(
            latest(vec![Ask::Show(4), Ask::Details(4)]),
            vec![Ask::Show(4)]
        );
        assert_eq!(show_ids(&[Ask::Show(4), Ask::Details(3)]), vec![4, 3]);
    }

    #[test]
    fn known_shows_answer_from_the_cache_and_only_stale_ones_go_out() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        let fresh = Show {
            id: 7,
            full: true,
            fetched_at: now(),
            episodes_at: now(),
            ..Show::default()
        };
        save(&*store, &show_blob(7), &fresh);
        let (mut worker, events) = worker(store.clone());
        worker.shows(&[7], Priority::Page);
        assert!(matches!(events.try_recv().unwrap(), Event::Updated(s) if s.id == 7));
        assert!(events.try_recv().is_err());
        save(
            &*store,
            &show_blob(8),
            &Show {
                id: 8,
                fetched_at: 1,
                ..fresh.clone()
            },
        );
        worker.shows(&[7, 8, 9], Priority::Visible);
        let updated: Vec<i64> = std::iter::from_fn(|| events.try_recv().ok())
            .map(|e| match e {
                Event::Updated(s) => s.id,
                Event::Offline => 0,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(updated, vec![7, 8, 0]);
    }

    #[test]
    fn cached_shelves_that_cannot_be_refreshed_still_report_the_failure() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        save(
            &*store,
            &shelves_blob("home"),
            &Shelves {
                at: 0,
                filters: vec![Filter::default()],
                lists: vec![vec![Show::default()]],
            },
        );
        let (mut worker, events) = worker(store);
        worker.ask(Ask::Shelves {
            token: 4,
            key: "home".into(),
            filters: vec![Filter::default()],
        });
        assert!(matches!(
            events.try_recv().unwrap(),
            Event::Shelves { fresh: false, .. }
        ));
        assert!(matches!(events.try_recv().unwrap(), Event::Offline));
        assert!(matches!(
            events.try_recv().unwrap(),
            Event::Failed { token: 4 }
        ));
        assert!(!worker.failed);
    }

    #[test]
    fn a_show_is_stale_once_its_next_episode_has_aired() {
        let now = 1_000_000;
        let show = Show {
            id: 7,
            full: true,
            status: "RELEASING".into(),
            fetched_at: now - 3600,
            episodes_at: now - 3600,
            next_airing: Some(now - 1800),
            ..Show::default()
        };
        assert!(stale(&show, now));
        assert!(!episodes_stale(&show, now));
        assert!(episodes_stale(&show, now + EPISODES_GRACE));
        let refreshed = Show {
            fetched_at: now,
            ..show.clone()
        };
        assert!(!stale(&refreshed, now + 60));
        let later = Show {
            next_airing: Some(now + 3600),
            ..show
        };
        assert!(!stale(&later, now));
    }

    #[test]
    fn refreshes_spread_over_a_quarter_of_the_lifetime() {
        let airing = |id| Show {
            id,
            status: "RELEASING".into(),
            ..Show::default()
        };
        let spread: HashSet<i64> = (1..200).map(|id| ttl(&airing(id))).collect();
        assert!(spread.len() > 50);
        assert!(
            spread
                .iter()
                .all(|t| (AIRING_TTL..=AIRING_TTL * 5 / 4).contains(t))
        );
    }

    #[test]
    fn the_newest_screen_of_art_loads_first() {
        let queue = ArtQueue::default();
        queue.ask("old-1".into(), ArtKind::Cover);
        queue.ask("old-2".into(), ArtKind::Cover);
        std::thread::sleep(ART_BURST * 2);
        queue.ask("new-1".into(), ArtKind::Cover);
        queue.ask("new-2".into(), ArtKind::Cover);
        let order: Vec<String> = (0..4).map(|_| queue.next().unwrap().url).collect();
        assert_eq!(order, ["new-1", "new-2", "old-1", "old-2"]);
    }

    #[test]
    fn going_offline_is_told_once() {
        let gate = Gate::default();
        assert_eq!(gate.fail(0), Some(true));
        assert_eq!(gate.fail(0), Some(false));
        assert!(gate.offline());
        gate.clear();
        assert!(!gate.offline());
        assert_eq!(gate.fail(1), Some(true));
    }

    #[test]
    fn work_put_off_while_offline_runs_once_the_network_is_back() {
        let gate = Gate::default();
        let mut generation = gate.generation();
        let time = Instant::now();
        let later = time + OFFLINE_BACKOFF;
        let mut owed = vec![(later, 1), (later, 2)];
        wake_owed(&mut owed, &gate, &mut generation, time);
        assert!(owed.iter().all(|(at, _)| *at == later));
        gate.clear();
        wake_owed(&mut owed, &gate, &mut generation, time);
        assert!(owed.iter().all(|(at, _)| *at == time));
    }

    #[test]
    fn an_opened_show_is_answered_on_the_page_thread() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        let cached = Show {
            id: 9,
            full: true,
            fetched_at: now(),
            episodes_at: now(),
            ..Show::default()
        };
        save(&*store, &show_blob(9), &cached);
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let service = Service::start(store, move |e| {
            let _ = tx.lock().unwrap().send(e);
        });
        let _ = service.pages.send(Some(9));
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(got, Event::Updated(show) if show.id == 9));
    }

    #[test]
    fn a_cached_page_needs_no_network_and_an_expired_one_stands_in_while_offline() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        let (mut worker, events) = worker(store.clone());
        let filter = Filter {
            search: "frieren".into(),
            ..Filter::default()
        };
        let found = vec![Arc::new(Show {
            id: 7,
            ..Show::default()
        })];
        let browse = |token| Ask::Browse {
            token,
            filter: filter.clone(),
            page: 1,
        };
        worker
            .browsed
            .put(&*store, &filter, 1, &found, true, now(), false);
        worker.ask(browse(1));
        match events.try_recv().unwrap() {
            Event::Browsed {
                token: 1,
                stale: false,
                shows,
                more: true,
                ..
            } => assert_eq!(shows[0].id, 7),
            other => panic!("{other:?}"),
        }
        assert!(events.try_recv().is_err());
        worker
            .browsed
            .put(&*store, &filter, 1, &found, true, now() - 3 * 86_400, false);
        worker.ask(browse(2));
        assert!(matches!(events.try_recv().unwrap(), Event::Offline));
        assert!(matches!(
            events.try_recv().unwrap(),
            Event::Browsed {
                token: 2,
                stale: true,
                ..
            }
        ));
        assert!(events.try_recv().is_err());
        assert!(!worker.failed);
    }

    #[test]
    fn a_page_still_in_memory_is_answered_without_waiting_in_the_queue() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let service = Service::start(store.clone(), move |e| {
            let _ = tx.lock().unwrap().send(e);
        });
        let filter = Filter {
            search: "frieren".into(),
            ..Filter::default()
        };
        assert!(!service.browse_cached(&filter, 1));
        service
            .browsed
            .put(&*store, &filter, 1, &[], false, now(), false);
        assert!(service.browse_cached(&filter, 1));
        service.ask(Ask::Browse {
            token: 5,
            filter,
            page: 1,
        });
        assert!(matches!(
            rx.try_recv().unwrap(),
            Event::Browsed { token: 5, .. }
        ));
    }

    #[test]
    fn a_failure_from_before_the_network_came_back_keeps_the_gate_open() {
        let gate = Gate::default();
        let started = gate.generation();
        gate.clear();
        assert_eq!(gate.fail(started), None);
        assert!(!gate.offline());
    }

    #[test]
    fn the_offline_pause_starts_short_and_grows() {
        let gate = Gate::default();
        let pause = |gate: &Gate| {
            gate.lock().until = None;
            gate.fail(gate.generation());
            gate.reopens()
                .unwrap()
                .saturating_duration_since(Instant::now())
        };
        let first = pause(&gate);
        assert!(first <= OFFLINE_FIRST && first > OFFLINE_FIRST / 2);
        assert!(pause(&gate) > OFFLINE_FIRST);
        for _ in 0..10 {
            pause(&gate);
        }
        assert!(pause(&gate) <= OFFLINE_BACKOFF);
        gate.ok();
        assert!(pause(&gate) <= OFFLINE_FIRST);
    }

    #[test]
    fn a_show_asked_while_offline_is_kept_until_the_gate_reopens() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        let (mut worker, rx) = worker(store);
        let reopens = worker.gate.reopens().unwrap();
        worker.shows(&[42], Priority::Page);
        assert_eq!(worker.later, Some(reopens));
        assert!(matches!(rx.try_recv(), Ok(Event::Offline)));
        assert!(
            worker.gate.reopens().unwrap() <= reopens,
            "asking must not push the pause out"
        );
    }
}
