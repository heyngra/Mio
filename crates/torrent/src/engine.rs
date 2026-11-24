use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use anyhow::{Context, Result, bail};
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, FileStream, ListenerMode,
    ListenerOptions, Lookahead, ManagedTorrent, Resolver, Session, SessionOptions,
    TorrentStateLive,
};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use crate::http::{self, Source};
use crate::playhead::Playhead;
use crate::policy::{WindowConfig, eviction_order, requested_pieces};
use crate::ram::{RamStorageFactory, RamStore};

const RESERVE: u64 = 512 << 20;
const PLAYBACK: u64 = 256 << 20;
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
        .map_or(FALLBACK, |kib| {
            (kib * 1024).saturating_sub(RESERVE + PLAYBACK)
        })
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
    pub dns_interface: Option<&'static str>,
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
            dns_interface: None,
            dht: true,
            disable_trackers: false,
            listen: None,
            initial_peers: Vec::new(),
        }
    }
}

pub struct Limits {
    pub store_bytes: AtomicU64,
    pub window_bytes: AtomicU64,
    pub warm_ahead_bytes: AtomicU64,
    pub keep_behind_bytes: AtomicU64,
    changed: Notify,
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
            changed: Notify::new(),
        })
    }

    pub fn reset(&self, budget: u64) {
        self.set(budget, budget, 0);
    }

    pub fn set(&self, store: u64, window: u64, warm_ahead: u64) {
        self.store_bytes.store(store, Ordering::Relaxed);
        self.window_bytes.store(window, Ordering::Relaxed);
        self.warm_ahead_bytes.store(warm_ahead, Ordering::Relaxed);
        self.changed.notify_one();
    }

    pub fn set_keep_behind(&self, bytes: u64) {
        self.keep_behind_bytes.store(bytes, Ordering::Relaxed);
        self.changed.notify_one();
    }
}

#[derive(Default)]
pub struct ManagerStats {
    pub evictions: AtomicU64,
}

pub struct Core {
    pub session: Arc<Session>,
    cfg: Config,
    registry: Arc<Registry>,
}

type TorrentId = usize;

#[derive(Clone)]
enum Slot {
    Opening,
    Open(Weak<Opened>),
    Failed,
}

struct Registry {
    session: Weak<Session>,
    rt: tokio::runtime::Handle,
    slots: Mutex<HashMap<TorrentId, watch::Sender<Slot>>>,
}

impl Registry {
    fn begin(&self, id: TorrentId) {
        self.slots
            .lock()
            .unwrap()
            .insert(id, watch::Sender::new(Slot::Opening));
    }

    fn set(&self, id: TorrentId, slot: Slot) {
        if let Some(sender) = self.slots.lock().unwrap().get(&id) {
            sender.send_replace(slot);
        }
    }

    async fn wait_open(&self, id: TorrentId) -> Option<Arc<Opened>> {
        let mut rx = self.slots.lock().unwrap().get(&id)?.subscribe();
        let slot = rx
            .wait_for(|s| !matches!(s, Slot::Opening))
            .await
            .ok()?
            .clone();
        match slot {
            Slot::Open(weak) => weak.upgrade(),
            _ => None,
        }
    }

    fn remove(&self, id: TorrentId) {
        if let Some(sender) = self.slots.lock().unwrap().remove(&id) {
            sender.send_replace(Slot::Failed);
        }
        if let Some(session) = self.session.upgrade() {
            self.rt.spawn(async move {
                let _ = session.delete(id.into(), false).await;
            });
        }
    }
}

struct Adding<'a> {
    registry: &'a Registry,
    id: TorrentId,
    done: bool,
}

impl Drop for Adding<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.registry.remove(self.id);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMeta {
    pub index: usize,
    pub path: String,
    pub size: u64,
}

impl FileMeta {
    pub fn is_video(&self) -> bool {
        mio_core::library::is_video_file(std::path::Path::new(&self.path))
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
    id: TorrentId,
    registry: Arc<Registry>,
}

impl Opened {
    pub fn file_offset(&self, file: usize) -> Option<u64> {
        self.offsets.get(file).copied()
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.registry.remove(self.id);
    }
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
    _opened: Arc<Opened>,
}

pub struct Warm {
    pub file_index: usize,
    pub file_len: u64,
    pub file_abs_offset: u64,
    pub target: u64,
    pub reach: u64,
    pub store: Arc<RamStore>,
    pub same_torrent: bool,
    _stream: FileStream,
    task: Option<JoinHandle<()>>,
}

impl Warm {
    pub fn held(&self) -> u64 {
        self.store.cached_run(self.file_abs_offset, self.file_len)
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
        self.store.drop_piece(piece);
        self.stats.evictions.fetch_add(1, Ordering::Relaxed);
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

fn magnet_peers(add: &AddTorrent<'_>) -> Vec<SocketAddr> {
    let AddTorrent::Url(url) = add else {
        return Vec::new();
    };
    let Some(query) = url.strip_prefix("magnet:?") else {
        return Vec::new();
    };
    query
        .split('&')
        .filter_map(|pair| pair.strip_prefix("x.pe="))
        .filter_map(|peer| peer.replace("%3A", ":").replace("%3a", ":").parse().ok())
        .collect()
}

fn tunnel_resolver(iface: &'static str) -> Resolver {
    Arc::new(
        move |host: String| -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>>> + Send>> {
            Box::pin(async move {
                let lookup = move || mio_http::tunnel::resolve(iface, &host);
                Ok(tokio::task::spawn_blocking(lookup).await??)
            })
        },
    )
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
            resolver: cfg.dns_interface.map(tunnel_resolver),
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
        let unused_output: PathBuf = std::env::temp_dir().join("mio-unused");
        let session = Session::new_with_opts(unused_output, opts).await?;
        let registry = Arc::new(Registry {
            session: Arc::downgrade(&session),
            rt: tokio::runtime::Handle::current(),
            slots: Mutex::new(HashMap::new()),
        });
        Ok(Self {
            session,
            cfg,
            registry,
        })
    }

    pub fn set_upload(&self, enabled: bool, bps: Option<u32>) {
        let limits = &self.session.ratelimits;
        limits.set_upload_bps(bps.and_then(NonZeroU32::new));
        limits.set_upload_enabled(enabled);
    }

    pub fn upload(&self) -> (bool, Option<u32>) {
        let limits = &self.session.ratelimits;
        (
            limits.upload_enabled(),
            limits.get_upload_bps().map(NonZeroU32::get),
        )
    }

    pub async fn open(&self, add: impl Fn() -> AddTorrent<'static>) -> Result<Arc<Opened>> {
        for _ in 0..3 {
            let factory = RamStorageFactory::new();
            let options = AddTorrentOptions {
                storage_factory: Some(factory.boxed_factory()),
                only_files_regex: Some(r"(?i)\.(mkv|mp4|m4v|webm|avi)$".into()),
                ..Default::default()
            };
            let add = add();
            let peers: Vec<SocketAddr> = self
                .cfg
                .initial_peers
                .iter()
                .copied()
                .chain(magnet_peers(&add))
                .collect();
            let options = AddTorrentOptions {
                initial_peers: (!peers.is_empty()).then_some(peers),
                ..options
            };
            match self.session.add_torrent(add, Some(options)).await? {
                AddTorrentResponse::Added(id, torrent) => {
                    return self.adopt(id, torrent, &factory).await;
                }
                AddTorrentResponse::AlreadyManaged(id, _) => {
                    if let Some(opened) = self.registry.wait_open(id).await {
                        return Ok(opened);
                    }
                    self.registry.remove(id);
                    let _ = self.session.delete(id.into(), false).await;
                }
                AddTorrentResponse::ListOnly(_) => bail!("unexpected list-only response"),
            }
        }
        bail!("the torrent is still leaving the session")
    }

    async fn adopt(
        &self,
        id: TorrentId,
        torrent: Arc<ManagedTorrent>,
        factory: &RamStorageFactory,
    ) -> Result<Arc<Opened>> {
        self.registry.begin(id);
        let mut adding = Adding {
            registry: &self.registry,
            id,
            done: false,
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
        let opened = Arc::new(Opened {
            info_hash: torrent.info_hash().as_string(),
            name: torrent.name().unwrap_or_default(),
            torrent,
            store,
            total_size,
            piece_len,
            files,
            offsets,
            allocated: factory.allocated(),
            id,
            registry: self.registry.clone(),
        });
        self.registry.set(id, Slot::Open(Arc::downgrade(&opened)));
        adding.done = true;
        Ok(opened)
    }

    pub async fn start(&self, add: impl Fn() -> AddTorrent<'static>) -> Result<Stream> {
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

    pub async fn stream(&self, opened: &Arc<Opened>, file_index: usize) -> Result<Stream> {
        self.stream_with(
            opened,
            file_index,
            Limits::with_keep_behind(self.cfg.budget_bytes, self.cfg.keep_behind_bytes),
        )
        .await
    }

    pub async fn stream_with(
        &self,
        opened: &Arc<Opened>,
        file_index: usize,
        limits: Arc<Limits>,
    ) -> Result<Stream> {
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
            _opened: opened.clone(),
        })
    }

    pub async fn warm(
        &self,
        opened: &Opened,
        file_index: usize,
        target: u64,
        same_torrent: bool,
    ) -> Result<Warm> {
        let file = opened
            .files
            .get(file_index)
            .context("no such file in the torrent")?;
        let (file_len, file_abs_offset, piece_len) =
            (file.size, opened.offsets[file_index], opened.piece_len);
        let window = WindowConfig {
            budget_bytes: target,
            keep_behind_bytes: 0,
            piece_len,
        };
        let reach = window.lookahead_bytes(1);
        let lookahead: Lookahead = Arc::new(AtomicU64::new(reach));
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
            reach,
            store: opened.store.clone(),
            same_torrent,
            _stream: stream,
            task,
        })
    }

    pub async fn pause(&self, opened: &Opened) -> Result<()> {
        self.session.pause(&opened.torrent).await
    }

    pub async fn resume(&self, opened: &Opened) -> Result<()> {
        self.session.unpause(&opened.torrent).await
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
    let Manage {
        store,
        torrent,
        playhead,
        piece_len,
        limits,
        lookahead,
        allocated,
        stats,
    } = m;
    let mut first = true;
    loop {
        if !first {
            tokio::select! {
                () = allocated.notified() => {}
                () = playhead.changed() => {}
                () = limits.changed.notified() => {}
            }
        }
        first = false;
        let window = WindowConfig {
            budget_bytes: limits.window_bytes.load(Ordering::Relaxed),
            keep_behind_bytes: limits.keep_behind_bytes.load(Ordering::Relaxed),
            piece_len,
        };
        let streams = playhead.reader_count().max(1);
        let reach = window.lookahead_bytes(streams);
        lookahead.store(reach, Ordering::Relaxed);
        if store.used_bytes() <= limits.store_bytes.load(Ordering::Relaxed) {
            continue;
        }
        let Some(live) = torrent.live() else { continue };
        let evictor = Evictor {
            store: store.clone(),
            live,
            stats: stats.clone(),
        };
        let protected = playhead.protected();
        let mut heads: Vec<u32> = playhead
            .heads()
            .into_iter()
            .chain(protected.iter().map(|&(offset, _)| offset))
            .map(|offset| (offset / piece_len) as u32)
            .collect();
        heads.sort_unstable();
        heads.dedup();
        let warm_ahead = limits
            .warm_ahead_bytes
            .load(Ordering::Relaxed)
            .div_ceil(piece_len) as u32;
        let windows: Vec<(u64, u64)> = playhead
            .request_heads()
            .into_iter()
            .map(|head| (head, reach))
            .chain(protected)
            .collect();
        let requested = requested_pieces(&windows, piece_len);
        let mut order = eviction_order(
            &store.stored_pieces(),
            &heads,
            window.keep_behind_pieces(),
            window.ahead_pieces(streams).max(warm_ahead),
        );
        order.retain(|piece| !requested.iter().any(|r| r.contains(piece)));
        for piece in order {
            if store.used_bytes() <= limits.store_bytes.load(Ordering::Relaxed) {
                break;
            }
            evictor.evict(piece);
        }
    }
}

#[cfg(test)]
mod video_tests {
    use super::*;

    #[test]
    fn transport_streams_are_video() {
        let file = |path: &str| FileMeta {
            index: 0,
            path: path.into(),
            size: 1,
        };
        assert!(file("Show/01.m2ts").is_video());
        assert!(file("Show/01.TS").is_video());
        assert!(file("Show/01.mkv").is_video());
        assert!(!file("Show/01.srt").is_video());
    }
}

#[cfg(test)]
mod resolver_tests {
    use super::*;
    use librqbit::resolver::{pin_bootstrap, pin_udp_trackers};

    fn fake() -> Resolver {
        Arc::new(
            |host: String| -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>>> + Send>> {
                Box::pin(async move {
                    match host.as_str() {
                        "tracker.example.org" => Ok(vec!["203.0.113.5".parse()?]),
                        "dht.example.org" => {
                            Ok(vec!["198.51.100.1".parse()?, "2001:db8::1".parse()?])
                        }
                        _ => bail!("no such host"),
                    }
                })
            },
        )
    }

    fn urls(list: &[&str]) -> Vec<url::Url> {
        list.iter().map(|u| url::Url::parse(u).unwrap()).collect()
    }

    fn shown(list: Vec<url::Url>) -> Vec<String> {
        list.into_iter().map(String::from).collect()
    }

    #[tokio::test]
    async fn udp_trackers_are_pinned_to_tunnel_resolved_ips_and_unresolved_ones_dropped() {
        let pinned = pin_udp_trackers(
            &fake(),
            urls(&[
                "udp://tracker.example.org:1337/announce",
                "udp://gone.example.org:80/announce",
                "https://tracker.example.org/announce",
                "udp://203.0.113.8:6969/announce",
            ]),
        )
        .await;
        assert_eq!(
            shown(pinned),
            [
                "udp://203.0.113.5:1337/announce",
                "https://tracker.example.org/announce",
                "udp://203.0.113.8:6969/announce",
            ]
        );
    }

    #[tokio::test]
    async fn dht_bootstrap_hosts_become_ip_addresses() {
        let pinned = pin_bootstrap(
            &fake(),
            vec![
                "dht.example.org:6881".into(),
                "gone.example.org:6881".into(),
            ],
        )
        .await;
        assert_eq!(pinned, ["198.51.100.1:6881", "[2001:db8::1]:6881"]);
    }

    #[tokio::test]
    async fn without_the_tunnel_names_resolve_to_nothing_instead_of_the_plain_dns() {
        let resolver = tunnel_resolver("mio-test-absent");
        let defaults = librqbit::dht::DHT_BOOTSTRAP
            .iter()
            .map(|a| a.to_string())
            .chain(["203.0.113.9:25401".to_owned()])
            .collect();
        assert_eq!(
            pin_bootstrap(&resolver, defaults).await,
            ["203.0.113.9:25401"]
        );
        let pinned = pin_udp_trackers(
            &resolver,
            urls(&[
                "udp://tracker.opentrackr.org:1337/announce",
                "udp://203.0.113.8:6969/announce",
            ]),
        )
        .await;
        assert_eq!(shown(pinned), ["udp://203.0.113.8:6969/announce"]);
    }
}
