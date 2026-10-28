pub mod api;
pub mod art;
pub mod matching;
pub mod model;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use animeos_store::Store;
use serde::{Deserialize, Serialize};

pub use art::{ArtKind, Picture};
pub use matching::{Query, match_key, queries};
pub use model::{EpisodeInfo, Show};

use api::{Http, is_offline};

const OFFLINE_BACKOFF: Duration = Duration::from_secs(45);
const NOT_FOUND_TTL: i64 = 3 * 86_400;
const FINISHED_TTL: i64 = 30 * 86_400;
const AIRING_TTL: i64 = 86_400;
const SEARCH_CHUNK: usize = 6;
const ART_THREADS: usize = 2;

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
    art: Sender<(String, ArtKind)>,
}

impl Service {
    pub fn start(store: Arc<dyn Store>, deliver: impl Fn(Event) + Send + Sync + 'static) -> Self {
        let deliver: Deliver = Arc::new(deliver);
        let gate = Arc::new(Gate::default());
        let (lookups, lookup_rx) = channel::<Vec<Query>>();
        {
            let (store, deliver, gate) = (store.clone(), deliver.clone(), gate.clone());
            spawn("anilist", move || {
                let mut worker = Worker {
                    store,
                    deliver,
                    gate,
                    http: Http::new(),
                };
                while let Ok(mut batch) = lookup_rx.recv() {
                    while let Ok(more) = lookup_rx.try_recv() {
                        batch.extend(more);
                    }
                    let mut seen = HashSet::new();
                    batch.retain(|q| seen.insert(q.key.clone()));
                    worker.resolve(batch);
                }
            });
        }
        let (art, art_rx) = channel::<(String, ArtKind)>();
        let art_rx = Arc::new(Mutex::new(art_rx));
        for n in 0..ART_THREADS {
            let (store, deliver, gate, art_rx) = (store.clone(), deliver.clone(), gate.clone(), art_rx.clone());
            spawn(&format!("anilist-art-{n}"), move || art_worker(&*store, &deliver, &gate, &art_rx));
        }
        Self { lookups, art }
    }

    pub fn resolve(&self, queries: Vec<Query>) {
        if !queries.is_empty() {
            let _ = self.lookups.send(queries);
        }
    }

    pub fn art(&self, url: String, kind: ArtKind) {
        let _ = self.art.send((url, kind));
    }
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        eprintln!("animeos: cannot start the {name} thread: {e}");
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
}

fn found_blob(key: &str) -> String {
    format!("al-q-{:016x}", hash(key))
}

fn show_blob(id: i64) -> String {
    format!("al-s-{id}")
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
        eprintln!("animeos: cannot cache {name}: {e:#}");
    }
}

fn stale(show: &Show, now: i64) -> bool {
    now - show.fetched_at > if show.airing() { AIRING_TTL } else { FINISHED_TTL }
}

fn episodes_stale(show: &Show, now: i64) -> bool {
    show.episodes_at == 0 || now - show.episodes_at > if show.airing() { AIRING_TTL } else { FINISHED_TTL }
}

struct Worker {
    store: Arc<dyn Store>,
    deliver: Deliver,
    gate: Arc<Gate>,
    http: Http,
}

enum Stop {
    Offline,
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for Stop {
    fn from(e: anyhow::Error) -> Self {
        if is_offline(&e) { Stop::Offline } else { Stop::Failed(e) }
    }
}

impl Worker {
    fn resolve(&mut self, queries: Vec<Query>) {
        let now = now();
        let mut cached = Vec::new();
        let mut search = Vec::new();
        let mut refresh: BTreeMap<i64, Vec<String>> = BTreeMap::new();
        let mut known: Vec<Arc<Show>> = Vec::new();
        for query in queries {
            match load::<Found>(&*self.store, &found_blob(&query.key)) {
                Some(Found { id: Some(id), .. }) => match load::<Show>(&*self.store, &show_blob(id)) {
                    Some(show) => {
                        if stale(&show, now) {
                            refresh.entry(id).or_default().push(query.key.clone());
                        }
                        let show = Arc::new(show);
                        known.push(show.clone());
                        cached.push((query.key, Some(show)));
                    }
                    None => refresh.entry(id).or_default().push(query.key),
                },
                Some(Found { id: None, at }) if now - at < NOT_FOUND_TTL => cached.push((query.key, None)),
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
        match self.fetch(search, refresh, known, now) {
            Ok(()) => {}
            Err(Stop::Offline) => {
                self.gate.fail();
                (self.deliver)(Event::Offline);
            }
            Err(Stop::Failed(e)) => eprintln!("animeos: AniList lookup failed: {e:#}"),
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
        for chunk in search.chunks(SEARCH_CHUNK) {
            for (query, id) in chunk.iter().zip(self.search(chunk)?) {
                match id {
                    Some(id) => refresh.entry(id).or_default().push(query.key.clone()),
                    None => misses.push(query.key.clone()),
                }
            }
        }
        for key in &misses {
            save(&*self.store, &found_blob(key), &Found { id: None, at: now });
        }
        if !misses.is_empty() {
            (self.deliver)(Event::Matched(misses.into_iter().map(|k| (k, None)).collect()));
        }

        let ids: Vec<i64> = refresh.keys().copied().collect();
        let mut fresh: Vec<Arc<Show>> = Vec::new();
        for chunk in ids.chunks(50) {
            let mut matched = Vec::new();
            for mut show in api::details(&mut self.http, chunk, now)? {
                if let Some(old) = load::<Show>(&*self.store, &show_blob(show.id)) {
                    for (number, info) in old.episode_info {
                        show.episode_info.insert(number, info);
                    }
                    show.episodes_at = old.episodes_at;
                }
                save(&*self.store, &show_blob(show.id), &show);
                let show = Arc::new(show);
                for key in refresh.get(&show.id).into_iter().flatten() {
                    save(&*self.store, &found_blob(key), &Found { id: Some(show.id), at: now });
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
            let mut show = load::<Show>(&*self.store, &show_blob(show.id)).unwrap_or_else(|| (*show).clone());
            match api::episodes(&mut self.http, show.id) {
                Ok(episodes) => {
                    for (number, info) in episodes {
                        let old = show.episode_info.remove(&number).unwrap_or_default();
                        show.episode_info.insert(
                            number,
                            EpisodeInfo {
                                title: if info.title.is_empty() { old.title } else { info.title },
                                image: if info.image.is_empty() { old.image } else { info.image },
                                ..info
                            },
                        );
                    }
                }
                Err(e) if is_offline(&e) => return Err(Stop::Offline),
                Err(e) => eprintln!("animeos: no episode details for AniList {}: {e:#}", show.id),
            }
            show.episodes_at = now;
            save(&*self.store, &show_blob(show.id), &show);
            (self.deliver)(Event::Updated(Arc::new(show)));
        }
        Ok(())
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
        let results = api::search(&mut self.http, &titles)?;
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
            let ids: Vec<i64> = walks.values().filter(|(_, s)| *s > 0).map(|(id, _)| *id).collect();
            let next = api::sequels(&mut self.http, &ids)?;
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

fn art_worker(store: &dyn Store, deliver: &Deliver, gate: &Gate, jobs: &Mutex<Receiver<(String, ArtKind)>>) {
    let mut http = Http::new();
    loop {
        let job = jobs.lock().ok().and_then(|rx| rx.recv().ok());
        let Some((url, kind)) = job else { return };
        let picture = fetch_art(store, &mut http, gate, &url, kind);
        deliver(Event::Art { url, kind, picture });
    }
}

fn fetch_art(store: &dyn Store, http: &mut Http, gate: &Gate, url: &str, kind: ArtKind) -> Option<Picture> {
    let name = art_blob(url, kind);
    if let Some(bytes) = store.blob(&name).ok().flatten()
        && let Ok((picture, _)) = art::decode(&bytes, kind)
    {
        return Some(picture);
    }
    if gate.offline() {
        return None;
    }
    match http.image(url) {
        Ok(Some(bytes)) => match art::decode(&bytes, kind) {
            Ok((picture, cached)) => {
                if let Err(e) = store.set_blob(&name, &cached) {
                    eprintln!("animeos: cannot cache artwork: {e:#}");
                }
                Some(picture)
            }
            Err(e) => {
                eprintln!("animeos: {url}: {e:#}");
                None
            }
        },
        Ok(None) => None,
        Err(e) => {
            if is_offline(&e) {
                gate.fail();
            } else {
                eprintln!("animeos: {e:#}");
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use animeos_store::SqliteStore;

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
        let worker = Worker {
            store,
            deliver: Arc::new(move |e| {
                let _ = tx.lock().unwrap().send(e);
            }),
            gate,
            http: Http::new(),
        };
        (worker, rx)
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
        save(&*store, &found_blob("show#1"), &Found { id: Some(7), at: now() });
        save(&*store, &found_blob("nothing#1"), &Found { id: None, at: now() });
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
            ..Show::default()
        };
        save(&*store, &show_blob(7), &show);
        save(&*store, &found_blob("show#1"), &Found { id: Some(7), at: now() });
        let (mut worker, events) = worker(store);
        worker.resolve(vec![query("show#1")]);
        assert!(matches!(events.try_recv().unwrap(), Event::Matched(_)));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn offline_art_comes_from_the_cache_only() {
        let store = SqliteStore::open_in_memory().unwrap();
        let gate = Gate::default();
        gate.fail();
        let mut http = Http::new();
        assert_eq!(fetch_art(&store, &mut http, &gate, "https://x/a.jpg", ArtKind::Cover), None);
        let image = image::RgbImage::from_pixel(4, 6, image::Rgb([1, 2, 3]));
        let mut png = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        store.set_blob(&art_blob("https://x/a.jpg", ArtKind::Cover), &png).unwrap();
        let picture = fetch_art(&store, &mut http, &gate, "https://x/a.jpg", ArtKind::Cover).unwrap();
        assert_eq!((picture.width, picture.height), (4, 6));
    }
}
