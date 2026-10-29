use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ListenerMode,
    ListenerOptions, ManagedTorrent, Session, SessionOptions, TorrentStateLive,
    set_stream_lookahead,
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
            upload_bps: None,
            bind_interface: None,
            dht: true,
            disable_trackers: false,
            listen: None,
            initial_peers: Vec::new(),
        }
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
    tasks: Vec<JoinHandle<()>>,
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
        let file = opened
            .files
            .get(file_index)
            .context("no such file in the torrent")?;
        let file_abs_offset = opened.offsets[file_index];
        let (file_len, file_name) = (file.size, file.path.clone());
        let piece_len = opened.piece_len;

        let window = WindowConfig {
            budget_bytes: self.cfg.budget_bytes,
            keep_behind_bytes: self.cfg.keep_behind_bytes,
            piece_len,
        };
        set_stream_lookahead(window.lookahead_bytes(1));

        let playhead = Playhead::new(file_abs_offset, file_len);
        let stats = Arc::new(ManagerStats::default());
        let manager = tokio::spawn(manage(
            opened.store.clone(),
            opened.torrent.clone(),
            playhead.clone(),
            window,
            opened.allocated.clone(),
            stats.clone(),
        ));

        let source = Arc::new(Source {
            torrent: opened.torrent.clone(),
            file_id: file_index,
            file_len,
            file_abs_offset,
            content_type: http::content_type(&file_name),
            playhead: playhead.clone(),
        });
        let (addr, server) = http::serve(source).await?;

        Ok(Stream {
            url: format!("http://{addr}/"),
            file_index,
            file_name,
            file_len,
            file_abs_offset,
            piece_len,
            store: opened.store.clone(),
            torrent: opened.torrent.clone(),
            stats,
            playhead,
            tasks: vec![manager, server],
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

async fn manage(
    store: Arc<RamStore>,
    torrent: Arc<ManagedTorrent>,
    playhead: Arc<Playhead>,
    window: WindowConfig,
    allocated: Arc<Notify>,
    stats: Arc<ManagerStats>,
) {
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut streams = 1;
    loop {
        tokio::select! {
            () = allocated.notified() => {}
            _ = tick.tick() => {}
        }
        let readers = playhead.reader_count().max(1);
        if readers != streams {
            streams = readers;
            set_stream_lookahead(window.lookahead_bytes(streams));
        }
        if store.used_bytes() <= window.budget_bytes {
            continue;
        }
        let Some(live) = torrent.live() else { continue };
        let evictor = Evictor {
            store: store.clone(),
            live,
            stats: stats.clone(),
        };
        let heads: Vec<u32> = playhead
            .heads()
            .iter()
            .map(|offset| (offset / window.piece_len) as u32)
            .collect();
        let order = eviction_order(
            &store.stored_pieces(),
            &heads,
            window.keep_behind_pieces(),
            window.ahead_pieces(streams),
        );
        for piece in order {
            if store.used_bytes() <= window.budget_bytes {
                break;
            }
            evictor.evict(piece);
        }
    }
}
