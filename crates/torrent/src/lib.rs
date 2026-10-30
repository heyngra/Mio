pub mod engine;
pub mod http;
pub mod playhead;
pub mod policy;
pub mod ram;
pub mod stats;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use librqbit::AddTorrent;
use tokio::runtime::Runtime;
use tokio::sync::OnceCell;
use tokio::task::JoinHandle;

pub use engine::{Budget, Config, FileMeta, default_budget_bytes};
pub use stats::{State, Stats};

use engine::{Core, Opened, Stream};

pub const METADATA_TIMEOUT: Duration = Duration::from_secs(60);
pub const DEFAULT_BUCKETS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Magnet(String),
    File(Vec<u8>),
    Hash(String),
    Url(String),
}

impl Link {
    pub fn parse(text: &str) -> Option<Link> {
        let text = text.trim();
        if text.len() >= 8 && text[..8].eq_ignore_ascii_case("magnet:?") {
            return magnet_hash(text).map(|_| Link::Magnet(text.to_owned()));
        }
        let hex = text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit());
        hex.then(|| Link::Hash(text.to_ascii_lowercase()))
    }

    pub fn from_release(link: &str, hash: &str) -> Option<Link> {
        let link = link.trim();
        if link.len() >= 8 && link[..8].eq_ignore_ascii_case("magnet:?") {
            return Link::parse(link);
        }
        if link.starts_with("http://") || link.starts_with("https://") {
            return Some(Link::Url(link.to_owned()));
        }
        Link::parse(hash).or_else(|| Link::parse(link))
    }

    pub fn info_hash(&self) -> Option<String> {
        match self {
            Link::Magnet(m) => magnet_hash(m),
            Link::Hash(h) => Some(h.clone()),
            Link::Url(_) => None,
            Link::File(bytes) => librqbit::torrent_from_bytes(bytes)
                .ok()
                .map(|t| t.info_hash.as_string()),
        }
    }

    fn add(&self) -> AddTorrent<'static> {
        match self {
            Link::Magnet(m) => AddTorrent::from_url(m.clone()),
            Link::Hash(h) => AddTorrent::from_url(format!("magnet:?xt=urn:btih:{h}")),
            Link::Url(u) => AddTorrent::from_url(u.clone()),
            Link::File(bytes) => AddTorrent::from_bytes(bytes.clone()),
        }
    }
}

fn magnet_hash(magnet: &str) -> Option<String> {
    let query = magnet.split_once('?')?.1;
    let value = query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == "xt" && v.len() > 9 && v[..9].eq_ignore_ascii_case("urn:btih:")).then(|| &v[9..])
    })?;
    match value.len() {
        40 if value.bytes().all(|b| b.is_ascii_hexdigit()) => Some(value.to_ascii_lowercase()),
        32 => base32_to_hex(value),
        _ => None,
    }
}

fn base32_to_hex(s: &str) -> Option<String> {
    let mut bits = 0u32;
    let mut have = 0;
    let mut out = String::new();
    for c in s.bytes() {
        let v = match c.to_ascii_uppercase() {
            b'A'..=b'Z' => c.to_ascii_uppercase() - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        bits = (bits << 5) | u32::from(v);
        have += 5;
        if have >= 8 {
            have -= 8;
            out.push_str(&format!("{:02x}", (bits >> have) & 0xff));
            bits &= (1 << have) - 1;
        }
    }
    (out.len() == 40).then_some(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meta {
    pub info_hash: String,
    pub name: String,
    pub total_size: u64,
    pub files: Vec<FileMeta>,
}

impl Meta {
    pub fn videos(&self) -> impl Iterator<Item = &FileMeta> {
        self.files.iter().filter(|f| f.is_video())
    }
}

struct Active {
    opened: Arc<Opened>,
    stream: Option<Stream>,
    paused: bool,
}

struct Pending {
    id: u64,
    opened: Arc<Opened>,
}

#[derive(Default)]
struct Inner {
    current: Option<Active>,
    pending: Option<Pending>,
    open_task: Option<JoinHandle<()>>,
    next_id: u64,
    base_down: u64,
    base_up: u64,
}

struct Shared {
    rt: Runtime,
    core: OnceCell<Arc<Core>>,
    cfg: Config,
    inner: Mutex<Inner>,
}

impl Shared {
    async fn core(&self) -> Result<Arc<Core>> {
        self.core
            .get_or_try_init(|| async { Ok::<_, anyhow::Error>(Arc::new(Core::new(self.cfg.clone()).await?)) })
            .await
            .cloned()
    }
}

#[derive(Clone)]
pub struct Engine {
    shared: Arc<Shared>,
}

pub struct OpenHandle {
    shared: Arc<Shared>,
    id: u64,
}

impl OpenHandle {
    pub fn cancel(&self) {
        self.shared.cancel_open(self.id);
    }
}

impl Shared {
    fn cancel_open(self: &Arc<Self>, id: u64) {
        let (task, pending) = {
            let mut guard = self.inner.lock().unwrap();
            let inner = &mut *guard;
            let latest = inner.next_id == id;
            let task = if latest { inner.open_task.take() } else { None };
            let pending = inner.pending.take_if(|p| p.id == id);
            (task, pending)
        };
        if let Some(task) = task {
            task.abort();
        }
        if let Some(p) = pending {
            self.release(p.opened);
        }
    }

    fn release(self: &Arc<Self>, opened: Arc<Opened>) {
        let shared = self.clone();
        self.rt.spawn(async move {
            let same = shared
                .inner
                .lock()
                .unwrap()
                .current
                .as_ref()
                .is_some_and(|c| Arc::ptr_eq(&c.opened, &opened));
            if same {
                return;
            }
            if let Ok(core) = shared.core().await {
                core.remove(&opened).await;
            }
        });
    }
}

impl Engine {
    pub fn start(cfg: Config) -> Engine {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("torrent")
            .enable_all()
            .build()
            .expect("tokio runtime");
        let shared = Arc::new(Shared {
            rt,
            core: OnceCell::new(),
            cfg,
            inner: Mutex::new(Inner::default()),
        });
        let warm = shared.clone();
        shared.rt.spawn(async move {
            let _ = warm.core().await;
        });
        Engine { shared }
    }

    pub fn budget_bytes(&self) -> u64 {
        self.shared.cfg.budget_bytes
    }

    pub fn open(
        &self,
        link: Link,
        done: impl FnOnce(Result<Meta, String>) + Send + 'static,
    ) -> OpenHandle {
        self.open_within(link, METADATA_TIMEOUT, done)
    }

    fn open_within(
        &self,
        link: Link,
        limit: Duration,
        done: impl FnOnce(Result<Meta, String>) + Send + 'static,
    ) -> OpenHandle {
        let shared = self.shared.clone();
        let (id, previous) = {
            let mut inner = shared.inner.lock().unwrap();
            inner.next_id += 1;
            (
                inner.next_id,
                (inner.open_task.take(), inner.pending.take()),
            )
        };
        if let Some(task) = previous.0 {
            task.abort();
        }
        if let Some(p) = previous.1 {
            shared.release(p.opened);
        }
        let task_shared = shared.clone();
        let task = shared.rt.spawn(async move {
            let result = resolve(&task_shared, &link, id, limit).await;
            done(result.map_err(|e| format!("{e:#}")));
        });
        shared.inner.lock().unwrap().open_task = Some(task);
        OpenHandle { shared, id }
    }

    pub fn stream(
        &self,
        file_index: usize,
        done: impl FnOnce(Result<String, String>) + Send + 'static,
    ) {
        let shared = self.shared.clone();
        self.shared.rt.spawn(async move {
            done(
                start_stream(&shared, file_index)
                    .await
                    .map_err(|e| format!("{e:#}")),
            );
        });
    }

    pub fn set_playback_time(&self, position: f64, duration: f64) {
        let inner = self.shared.inner.lock().unwrap();
        if let Some(stream) = inner.current.as_ref().and_then(|c| c.stream.as_ref()) {
            stream.playhead.set_playback_time(position, duration);
        }
    }

    pub fn pause(&self) {
        self.set_paused(true);
    }

    pub fn resume(&self) {
        self.set_paused(false);
    }

    fn set_paused(&self, paused: bool) {
        let shared = self.shared.clone();
        let opened = {
            let mut inner = shared.inner.lock().unwrap();
            let Some(current) = inner.current.as_mut() else {
                return;
            };
            if current.paused == paused {
                return;
            }
            current.paused = paused;
            current.opened.clone()
        };
        self.shared.rt.spawn(async move {
            let Ok(core) = shared.core().await else { return };
            let _ = if paused {
                core.pause(&opened).await
            } else {
                core.resume(&opened).await
            };
        });
    }

    pub fn stop(&self) {
        let shared = self.shared.clone();
        let previous = shared.close_current();
        if let Some(opened) = previous {
            shared.release(opened);
        }
    }

    pub fn is_open(&self) -> bool {
        self.shared.inner.lock().unwrap().current.is_some()
    }

    pub fn stats(&self) -> Stats {
        self.stats_buckets(DEFAULT_BUCKETS)
    }

    pub fn stats_buckets(&self, buckets: usize) -> Stats {
        let inner = self.shared.inner.lock().unwrap();
        let mut stats = Stats {
            ram_budget: self.shared.cfg.budget_bytes,
            session_down: inner.base_down,
            session_up: inner.base_up,
            ..Stats::default()
        };
        let Some(current) = inner.current.as_ref() else {
            return stats;
        };
        let torrent = &current.opened.torrent;
        let live = torrent.stats();
        let (mut peers, mut fetched, mut uploaded) = (0, 0, 0);
        if let Some(l) = &live.live {
            stats.down_bps = l.download_speed.as_bytes();
            stats.up_bps = l.upload_speed.as_bytes();
            peers = l.snapshot.peer_stats.live;
            fetched = l.snapshot.fetched_bytes;
            uploaded = l.snapshot.uploaded_bytes;
        }
        stats.peers = peers;
        stats.seeds = torrent.live().map_or(0, |l| l.live_seeds());
        stats.session_down += fetched;
        stats.session_up += uploaded;
        stats.ram_used = current.opened.store.used_bytes();
        stats.state = if current.paused {
            State::Paused
        } else if peers == 0 && stats.ram_used == 0 {
            State::Connecting
        } else {
            State::Downloading
        };
        if let Some(stream) = &current.stream {
            let store = &stream.store;
            let piece_len = stream.piece_len;
            let first = (stream.file_abs_offset / piece_len) as u32;
            let last = ((stream.file_abs_offset + stream.file_len.saturating_sub(1)) / piece_len) as u32;
            let head_offset = stream
                .playhead
                .heads()
                .first()
                .copied()
                .unwrap_or(stream.file_abs_offset);
            let head = (head_offset / piece_len) as u32;
            stats.pieces = stats::piece_map(|p| store.has_piece(p), first, last, head, buckets);
            stats.buffered_ahead =
                stats::contiguous_ahead(|p| store.has_piece(p), head, last, piece_len);
            if stats.state == State::Downloading
                && stream.playhead.reader_count() > 0
                && stats.buffered_ahead < 2 * piece_len
            {
                stats.state = State::Buffering;
            }
        }
        stats
    }
}

impl Shared {
    fn close_current(&self) -> Option<Arc<Opened>> {
        let mut inner = self.inner.lock().unwrap();
        let current = inner.current.take()?;
        if let Some(l) = current.opened.torrent.stats().live {
            inner.base_down += l.snapshot.fetched_bytes;
            inner.base_up += l.snapshot.uploaded_bytes;
        }
        Some(current.opened)
    }
}

async fn resolve(shared: &Arc<Shared>, link: &Link, id: u64, limit: Duration) -> Result<Meta> {
    let core = shared.core().await?;
    if let Some(hash) = link.info_hash() {
        let current = {
            let inner = shared.inner.lock().unwrap();
            inner
                .current
                .as_ref()
                .filter(|c| c.opened.info_hash == hash)
                .map(|c| c.opened.clone())
        };
        if let Some(opened) = current {
            return Ok(publish(shared, id, opened));
        }
    }
    let opened = tokio::time::timeout(limit, core.open(link.add()))
        .await
        .map_err(|_| anyhow!("no metadata within {limit:?}"))??;
    Ok(publish(shared, id, Arc::new(opened)))
}

fn publish(shared: &Arc<Shared>, id: u64, opened: Arc<Opened>) -> Meta {
    let meta = Meta {
        info_hash: opened.info_hash.clone(),
        name: opened.name.clone(),
        total_size: opened.total_size,
        files: opened.files.clone(),
    };
    let stale = {
        let mut inner = shared.inner.lock().unwrap();
        if inner.next_id == id {
            inner.pending = Some(Pending { id, opened });
            None
        } else {
            Some(opened)
        }
    };
    if let Some(opened) = stale {
        shared.release(opened);
    }
    meta
}

async fn start_stream(shared: &Arc<Shared>, file_index: usize) -> Result<String> {
    let core = shared.core().await?;
    let (opened, replaced) = {
        let mut inner = shared.inner.lock().unwrap();
        match inner.pending.take() {
            Some(p) => {
                let same = inner
                    .current
                    .as_ref()
                    .is_some_and(|c| Arc::ptr_eq(&c.opened, &p.opened));
                (p.opened, (!same).then_some(()))
            }
            None => (
                inner
                    .current
                    .as_ref()
                    .map(|c| c.opened.clone())
                    .context("no torrent is open")?,
                None,
            ),
        }
    };
    let old = if replaced.is_some() {
        shared.close_current()
    } else {
        let mut inner = shared.inner.lock().unwrap();
        if let Some(c) = inner.current.as_mut() {
            c.stream = None;
        }
        None
    };
    if let Some(old) = old {
        core.remove(&old).await;
    }
    let stream = core.stream(&opened, file_index).await?;
    let url = stream.url.clone();
    shared.inner.lock().unwrap().current = Some(Active {
        opened,
        stream: Some(stream),
        paused: false,
    });
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_magnets_and_hashes() {
        let hash = "dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c";
        let magnet = format!("magnet:?xt=urn:btih:{hash}&dn=Big+Buck+Bunny");
        assert_eq!(Link::parse(&magnet), Some(Link::Magnet(magnet.clone())));
        assert_eq!(Link::parse(&format!("  {hash}\n")), Some(Link::Hash(hash.into())));
        assert_eq!(Link::Magnet(magnet).info_hash().as_deref(), Some(hash));
        assert_eq!(Link::parse("https://example.com/a.torrent"), None);
        assert_eq!(
            Link::from_release("https://example.com/a.torrent", hash),
            Some(Link::Url("https://example.com/a.torrent".into()))
        );
        assert_eq!(Link::from_release("", hash), Some(Link::Hash(hash.into())));
        assert_eq!(Link::from_release("not a link", ""), None);
        assert_eq!(Link::parse("magnet:?dn=nothing"), None);
        assert_eq!(Link::parse(""), None);
    }

    #[test]
    fn a_magnet_without_metadata_gives_up_at_the_time_limit() {
        let engine = Engine::start(Config {
            dht: false,
            ..Config::default()
        });
        let hash = "dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c";
        let link = Link::parse(&format!("magnet:?xt=urn:btih:{hash}&tr=http%3A%2F%2F127.0.0.1%3A9%2Fannounce")).unwrap();
        let limit = Duration::from_millis(400);
        let started = std::time::Instant::now();
        let (tx, rx) = std::sync::mpsc::channel();
        let _open = engine.open_within(link, limit, move |result| {
            let _ = tx.send(result);
        });
        let result = rx.recv_timeout(Duration::from_secs(30)).expect("the open gives up");
        assert!(result.is_err_and(|e| e.contains("no metadata")));
        assert!(started.elapsed() >= limit);
    }

    #[test]
    fn base32_hashes_become_hex() {
        let bytes: Vec<u8> = (0u8..20).collect();
        let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
        let mut s = String::new();
        let (mut bits, mut have) = (0u32, 0);
        for b in &bytes {
            bits = (bits << 8) | u32::from(*b);
            have += 8;
            while have >= 5 {
                have -= 5;
                s.push(alphabet[((bits >> have) & 31) as usize] as char);
            }
            bits &= (1 << have) - 1;
        }
        let want: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(base32_to_hex(&s).as_deref(), Some(want.as_str()));
        assert_eq!(
            Link::parse(&format!("magnet:?xt=urn:btih:{s}")).and_then(|l| l.info_hash()),
            Some(want)
        );
    }
}
