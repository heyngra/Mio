use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, FileStream, ListenerMode,
    ListenerOptions, Lookahead, ManagedTorrent, Session, SessionOptions, TorrentStateLive,
};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::http::{self, Source};
use crate::playhead::Playhead;
use crate::policy::{WindowConfig, eviction_order};
use crate::ram::{RamStorageFactory, RamStore};

const RESERVE: u64 = 512 << 20;
const FALLBACK: u64 = 1 << 30;
const MPV_CACHE_MAX: u64 = 150 << 20;
const MPV_CACHE_MIN: u64 = 16 << 20;
pub const PREBUFFER_BYTES: u64 = 20 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub torrent_bytes: u64,
    pub mpv_bytes: u64,
}

impl Budget {
    pub fn split(available: u64) -> Self {
        let available = available.max(128 << 20);
        let mpv_bytes = (available / 4).clamp(MPV_CACHE_MIN, MPV_CACHE_MAX);
        Self {
            torrent_bytes: available - mpv_bytes,
            mpv_bytes,
        }
    }

    pub fn detect() -> Self {
        Self::split(available_bytes())
    }
}

fn available_bytes() -> u64 {
    let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") else {
        return FALLBACK;
    };
    meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemAvailable:"))
        .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
        .map_or(FALLBACK, |kib| (kib * 1024).saturating_sub(RESERVE))
}

pub fn default_budget_bytes() -> u64 {
    Budget::detect().torrent_bytes
}

#[derive(Debug, Clone)]
pub struct Config {
    pub budget_bytes: u64,
    pub keep_behind_bytes: u64,
    pub prebuffer_bytes: u64,
    pub upload_bps: Option<u32>,
    pub bind_interface: Option<String>,
    pub dht: bool,
    pub disable_trackers: bool,
    pub listen: Option<SocketAddr>,
    pub initial_peers: Vec<SocketAddr>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            budget_bytes: default_budget_bytes(),
            keep_behind_bytes: 64 << 20,
            prebuffer_bytes: PREBUFFER_BYTES,
            upload_bps: None,
            bind_interface: None,
            dht: true,
            disable_trackers: false,
            listen: None,
            initial_peers: Vec::new(),
        }
    }
}

impl Config {
    pub fn prebuffer_share(&self) -> u64 {
        self.prebuffer_bytes.min(self.budget_bytes / 2)
    }
}

pub struct Limits {
    pub store_bytes: AtomicU64,
    pub window_bytes: AtomicU64,
    pub warm_ahead_bytes: AtomicU64,
    pub keep_behind_bytes: AtomicU64,
}

impl Limits {
    pub fn new(budget: u64) -> Arc<Self> {
        Self::with_keep_behind(budget, 0)
    }

    pub fn with_keep_behind(budget: u64, keep_behind: u64) -> Arc<Self> {
        Arc::new(Self {
            store_bytes: AtomicU64::new(budget),
            window_bytes: AtomicU64::new(budget),
            warm_ahead_bytes: AtomicU64::new(0),
            keep_behind_bytes: AtomicU64::new(keep_behind),
        })
    }

    pub fn reset(&self, budget: u64) {
        self.store_bytes.store(budget, Ordering::Relaxed);
        self.window_bytes.store(budget, Ordering::Relaxed);
        self.warm_ahead_bytes.store(0, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct ManagerStats {
    pub evictions: AtomicU64,
    pub evicted_bytes: AtomicU64,
}

pub struct Core {
    pub session: Arc<Session>,
    cfg: Config,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMeta {
    pub index: usize,
    pub path: String,
    pub size: u64,
}

impl FileMeta {
    pub fn is_video(&self) -> bool {
        http::content_type(&self.path) != "application/octet-stream"
    }
}

pub struct Opened {
    pub torrent: Arc<ManagedTorrent>,
    pub store: Arc<RamStore>,
    pub name: String,
    pub info_hash: String,
    pub total_size: u64,
    pub piece_len: u64,
    pub files: Vec<FileMeta>,
    offsets: Vec<u64>,
    allocated: Arc<Notify>,
}

pub struct Stream {
    pub url: String,
    pub file_index: usize,
    pub file_name: String,
    pub file_len: u64,
    pub file_abs_offset: u64,
    pub piece_len: u64,
    pub store: Arc<RamStore>,
    pub torrent: Arc<ManagedTorrent>,
    pub stats: Arc<ManagerStats>,
    pub playhead: Arc<Playhead>,
    pub lookahead: Lookahead,
    pub ram_url: String,
    tasks: Vec<JoinHandle<()>>,
}

pub struct Warm {
    pub file_index: usize,
    pub file_len: u64,
    pub file_abs_offset: u64,
    pub target: u64,
    pub store: Arc<RamStore>,
    pub same_torrent: bool,
    stream: FileStream,
    task: Option<JoinHandle<()>>,
}

impl Warm {
    pub fn held(&self) -> u64 {
        self.store.cached_run(self.file_abs_offset, self.file_len)
    }

    pub fn lookahead(&self) -> u64 {
        self.stream.lookahead()
    }
}

impl Drop for Warm {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

#[derive(Clone)]
pub struct Evictor {
    store: Arc<RamStore>,
    live: Arc<TorrentStateLive>,
    stats: Arc<ManagerStats>,
}

impl Evictor {
    pub fn evict(&self, piece: u32) -> bool {
        if !self.live.evict_piece(piece).unwrap_or(false) {
            return false;
        }
        let freed = self.store.drop_piece(piece);
        self.stats.evictions.fetch_add(1, Ordering::Relaxed);
        self.stats.evicted_bytes.fetch_add(freed, Ordering::Relaxed);
        true
    }
}

impl Stream {
    pub fn evictor(&self) -> Result<Evictor> {
        Ok(Evictor {
            store: self.store.clone(),
            live: self.torrent.live().context("torrent is not live")?,
            stats: self.stats.clone(),
        })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

impl Core {
    pub async fn new(cfg: Config) -> Result<Self> {
        let opts = SessionOptions {
            persistence: None,
            fastresume: false,
            dht: cfg.dht.then(|| DhtSessionConfig {
                persistence: None,
                ..Default::default()
            }),
            disable_trackers: cfg.disable_trackers,
            disable_local_service_discovery: true,
            bind_device_name: cfg.bind_interface.clone(),
            ratelimits: LimitsConfig {
                upload_bps: cfg.upload_bps.and_then(NonZeroU32::new),
                download_bps: None,
            },
            listen: cfg.listen.map(|listen_addr| ListenerOptions {
                mode: ListenerMode::TcpOnly,
                listen_addr,
                ..Default::default()
            }),
            ..Default::default()
        };
        let unused_output: PathBuf = std::env::temp_dir().join("animeos-unused");
        let session = Session::new_with_opts(unused_output, opts).await?;
        Ok(Self { session, cfg })
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    pub fn set_upload(&self, enabled: bool, bps: Option<u32>) {
        let limits = &self.session.ratelimits;
        limits.set_upload_bps(bps.and_then(NonZeroU32::new));
        limits.set_upload_enabled(enabled);
    }

    pub fn upload(&self) -> (bool, Option<u32>) {
        let limits = &self.session.ratelimits;
        (limits.upload_enabled(), limits.get_upload_bps().map(NonZeroU32::get))
    }

    pub async fn open(&self, add: AddTorrent<'_>) -> Result<Opened> {
        let factory = RamStorageFactory::new();
        let response = self
            .session
            .add_torrent(
                add,
                Some(AddTorrentOptions {
                    storage_factory: Some(factory.boxed_factory()),
                    only_files_regex: Some(r"(?i)\.(mkv|mp4|m4v|webm|avi)$".into()),
                    initial_peers: (!self.cfg.initial_peers.is_empty())
                        .then(|| self.cfg.initial_peers.clone()),
                    ..Default::default()
                }),
            )
            .await?;
        let torrent = match response {
            AddTorrentResponse::Added(_, h) | AddTorrentResponse::AlreadyManaged(_, h) => h,
            AddTorrentResponse::ListOnly(_) => bail!("unexpected list-only response"),
        };
        torrent.wait_until_initialized().await?;

        let (_, files, offsets, total_size, piece_len) = torrent.with_metadata(|m| {
            let files: Vec<FileMeta> = m
                .file_infos
                .iter()
                .enumerate()
                .map(|(index, f)| FileMeta {
                    index,
                    path: f.relative_filename.to_string_lossy().replace('\\', "/"),
                    size: f.len,
                })
                .collect();
            let offsets = m.file_infos.iter().map(|f| f.offset_in_torrent).collect();
            let total = files.iter().map(|f| f.size).sum();
            (
                String::new(),
                files,
                offsets,
                total,
                u64::from(m.lengths().default_piece_length()),
            )
        })?;
        let store = factory.store().context("storage was not created")?;
        torrent
            .live()
            .context("torrent is not live")?
            .clear_background_queue()?;
        Ok(Opened {
            info_hash: torrent.info_hash().as_string(),
            name: torrent.name().unwrap_or_default(),
            torrent,
            store,
            total_size,
            piece_len,
            files,
            offsets,
            allocated: factory.allocated(),
        })
    }

    pub async fn start(&self, add: AddTorrent<'_>) -> Result<Stream> {
        let opened = self.open(add).await?;
        let index = opened
            .files
            .iter()
            .filter(|f| f.is_video())
            .max_by_key(|f| f.size)
            .map(|f| f.index)
            .context("the torrent contains no video file")?;
        self.stream(&opened, index).await
    }

    pub async fn stream(&self, opened: &Opened, file_index: usize) -> Result<Stream> {
        self.stream_with(opened, file_index, Limits::with_keep_behind(self.cfg.budget_bytes, self.cfg.keep_behind_bytes))
            .await
    }

    pub async fn stream_with(&self, opened: &Opened, file_index: usize, limits: Arc<Limits>) -> Result<Stream> {
        let file = opened
            .files
            .get(file_index)
            .context("no such file in the torrent")?;
        let file_abs_offset = opened.offsets[file_index];
        let (file_len, file_name) = (file.size, file.path.clone());
        let piece_len = opened.piece_len;

        let first = WindowConfig {
            budget_bytes: limits.window_bytes.load(Ordering::Relaxed),
            keep_behind_bytes: limits.keep_behind_bytes.load(Ordering::Relaxed),
            piece_len,
        };
        let lookahead: Lookahead = Arc::new(AtomicU64::new(first.lookahead_bytes(1)));
        let playhead = Playhead::new(file_abs_offset, file_len);
        let stats = Arc::new(ManagerStats::default());
        let manager = tokio::spawn(manage(Manage {
            store: opened.store.clone(),
            torrent: opened.torrent.clone(),
            playhead: playhead.clone(),
            piece_len,
            limits,
            lookahead: lookahead.clone(),
            allocated: opened.allocated.clone(),
            stats: stats.clone(),
        }));

        let source = Arc::new(Source {
            torrent: opened.torrent.clone(),
            store: opened.store.clone(),
            file_id: file_index,
            file_len,
            file_abs_offset,
            content_type: http::content_type(&file_name),
            playhead: playhead.clone(),
            lookahead: lookahead.clone(),
        });
        let (addr, server) = http::serve(source).await?;

        Ok(Stream {
            url: format!("http://{addr}/"),
            ram_url: format!("http://{addr}/{}", http::RAM_PATH),
            file_index,
            file_name,
            file_len,
            file_abs_offset,
            piece_len,
            store: opened.store.clone(),
            torrent: opened.torrent.clone(),
            stats,
            playhead,
            lookahead,
            tasks: vec![manager, server],
        })
    }

    pub async fn warm(&self, opened: &Opened, file_index: usize, target: u64, same_torrent: bool) -> Result<Warm> {
        let file = opened
            .files
            .get(file_index)
            .context("no such file in the torrent")?;
        let (file_len, file_abs_offset, piece_len) = (file.size, opened.offsets[file_index], opened.piece_len);
        let window = WindowConfig { budget_bytes: target, keep_behind_bytes: 0, piece_len };
        let lookahead: Lookahead = Arc::new(AtomicU64::new(window.lookahead_bytes(1)));
        let stream = opened
            .torrent
            .clone()
            .stream_with_lookahead(file_index, lookahead.clone())
            .await?;
        let task = (!same_torrent).then(|| {
            tokio::spawn(manage(Manage {
                store: opened.store.clone(),
                torrent: opened.torrent.clone(),
                playhead: Playhead::new(file_abs_offset, file_len),
                piece_len,
                limits: Limits::new(target),
                lookahead,
                allocated: opened.allocated.clone(),
                stats: Arc::new(ManagerStats::default()),
            }))
        });
        Ok(Warm {
            file_index,
            file_len,
            file_abs_offset,
            target,
            store: opened.store.clone(),
            same_torrent,
            stream,
            task,
        })
    }

    pub async fn pause(&self, opened: &Opened) -> Result<()> {
        self.session.pause(&opened.torrent).await
    }

    pub async fn resume(&self, opened: &Opened) -> Result<()> {
        self.session.unpause(&opened.torrent).await
    }

    pub async fn remove(&self, opened: &Opened) {
        let _ = self
            .session
            .delete(opened.torrent.id().into(), false)
            .await;
    }
}

struct Manage {
    store: Arc<RamStore>,
    torrent: Arc<ManagedTorrent>,
    playhead: Arc<Playhead>,
    piece_len: u64,
    limits: Arc<Limits>,
    lookahead: Lookahead,
    allocated: Arc<Notify>,
    stats: Arc<ManagerStats>,
}

async fn manage(m: Manage) {
    let Manage { store, torrent, playhead, piece_len, limits, lookahead, allocated, stats } = m;
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            () = allocated.notified() => {}
            _ = tick.tick() => {}
        }
        let window = WindowConfig {
            budget_bytes: limits.window_bytes.load(Ordering::Relaxed),
            keep_behind_bytes: limits.keep_behind_bytes.load(Ordering::Relaxed),
            piece_len,
        };
        let streams = playhead.reader_count().max(1);
        lookahead.store(window.lookahead_bytes(streams), Ordering::Relaxed);
        if store.used_bytes() <= limits.store_bytes.load(Ordering::Relaxed) {
            continue;
        }
        let Some(live) = torrent.live() else { continue };
        let evictor = Evictor {
            store: store.clone(),
            live,
            stats: stats.clone(),
        };
        let mut heads: Vec<u32> = playhead
            .heads()
            .iter()
            .chain(playhead.protected().iter())
            .map(|offset| (offset / piece_len) as u32)
            .collect();
        heads.sort_unstable();
        heads.dedup();
        let warm_ahead = limits.warm_ahead_bytes.load(Ordering::Relaxed).div_ceil(piece_len) as u32;
        let order = eviction_order(
            &store.stored_pieces(),
            &heads,
            window.keep_behind_pieces(),
            window.ahead_pieces(streams).max(warm_ahead),
        );
        for piece in order {
            if store.used_bytes() <= limits.store_bytes.load(Ordering::Relaxed) {
                break;
            }
            evictor.evict(piece);
        }
    }
}
