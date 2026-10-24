use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ListenerMode, ListenerOptions, ManagedTorrent,
    Session, SessionOptions, set_stream_lookahead,
};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::http::{self, Source};
use crate::policy::{WindowConfig, eviction_order};
use crate::ram::{RamStorageFactory, RamStore};

#[derive(Debug, Clone)]
pub struct Config {
    pub budget_bytes: u64,
    pub keep_behind_bytes: u64,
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
            dht: true,
            disable_trackers: false,
            listen: None,
            initial_peers: Vec::new(),
        }
    }
}

pub fn default_budget_bytes() -> u64 {
    const RESERVE: u64 = 512 << 20;
    const FALLBACK: u64 = 1 << 30;
    let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") else { return FALLBACK };
    meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemAvailable:"))
        .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
        .map_or(FALLBACK, |kib| (kib * 1024).saturating_sub(RESERVE).max(128 << 20))
}

#[derive(Default)]
pub struct ManagerStats {
    pub evictions: AtomicU64,
    pub evicted_bytes: AtomicU64,
}

pub struct Engine {
    pub session: Arc<Session>,
    cfg: Config,
}

pub struct Stream {
    pub url: String,
    pub file_name: String,
    pub file_len: u64,
    pub piece_len: u64,
    pub store: Arc<RamStore>,
    pub torrent: Arc<ManagedTorrent>,
    pub stats: Arc<ManagerStats>,
    pub playhead: Arc<AtomicU64>,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

impl Engine {
    pub async fn new(cfg: Config) -> Result<Self> {
        let opts = SessionOptions {
            persistence: None,
            fastresume: false,
            dht: cfg.dht.then(|| DhtSessionConfig { persistence: None, ..Default::default() }),
            disable_trackers: cfg.disable_trackers,
            disable_local_service_discovery: true,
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

    pub async fn start(&self, add: AddTorrent<'_>) -> Result<Stream> {
        let factory = RamStorageFactory::new();
        let response = self
            .session
            .add_torrent(
                add,
                Some(AddTorrentOptions {
                    storage_factory: Some(factory.boxed_factory()),
                    only_files_regex: Some(r"(?i)\.(mkv|mp4|m4v|webm|avi)$".into()),
                    initial_peers: (!self.cfg.initial_peers.is_empty()).then(|| self.cfg.initial_peers.clone()),
                    ..Default::default()
                }),
            )
            .await?;
        let torrent = match response {
            AddTorrentResponse::Added(_, h) | AddTorrentResponse::AlreadyManaged(_, h) => h,
            AddTorrentResponse::ListOnly(_) => bail!("unexpected list-only response"),
        };
        torrent.wait_until_initialized().await?;

        let (file_id, file_len, file_abs_offset, file_name, piece_len) = torrent.with_metadata(|m| {
            m.file_infos
                .iter()
                .enumerate()
                .filter(|(_, f)| http::content_type(&f.relative_filename.to_string_lossy()) != "application/octet-stream")
                .max_by_key(|(_, f)| f.len)
                .map(|(i, f)| {
                    (
                        i,
                        f.len,
                        f.offset_in_torrent,
                        f.relative_filename.to_string_lossy().into_owned(),
                        u64::from(m.lengths().default_piece_length()),
                    )
                })
        })?
        .context("the torrent contains no video file")?;

        let store = factory.store().context("storage was not created")?;
        torrent.live().context("torrent is not live")?.clear_background_queue()?;

        let window = WindowConfig {
            budget_bytes: self.cfg.budget_bytes,
            keep_behind_bytes: self.cfg.keep_behind_bytes,
            piece_len,
        };
        set_stream_lookahead(window.lookahead_bytes());

        let playhead = Arc::new(AtomicU64::new(file_abs_offset));
        let stats = Arc::new(ManagerStats::default());
        let manager = tokio::spawn(manage(
            store.clone(),
            torrent.clone(),
            playhead.clone(),
            window,
            factory.allocated(),
            stats.clone(),
        ));

        let source = Arc::new(Source {
            torrent: torrent.clone(),
            file_id,
            file_len,
            file_abs_offset,
            content_type: http::content_type(&file_name),
            playhead: playhead.clone(),
        });
        let (addr, server) = http::serve(source).await?;

        Ok(Stream {
            url: format!("http://{addr}/"),
            file_name,
            file_len,
            piece_len,
            store,
            torrent,
            stats,
            playhead,
            tasks: vec![manager, server],
        })
    }
}

async fn manage(
    store: Arc<RamStore>,
    torrent: Arc<ManagedTorrent>,
    playhead: Arc<AtomicU64>,
    window: WindowConfig,
    allocated: Arc<Notify>,
    stats: Arc<ManagerStats>,
) {
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            () = allocated.notified() => {}
            _ = tick.tick() => {}
        }
        if store.used_bytes() <= window.budget_bytes {
            continue;
        }
        let Some(live) = torrent.live() else { continue };
        let head = (playhead.load(Ordering::Relaxed) / window.piece_len) as u32;
        let order = eviction_order(&store.stored_pieces(), head, window.keep_behind_pieces(), window.ahead_pieces());
        for piece in order {
            if store.used_bytes() <= window.budget_bytes {
                break;
            }
            if live.evict_piece(piece).unwrap_or(false) {
                let freed = store.drop_piece(piece);
                stats.evictions.fetch_add(1, Ordering::Relaxed);
                stats.evicted_bytes.fetch_add(freed, Ordering::Relaxed);
            }
        }
    }
}
