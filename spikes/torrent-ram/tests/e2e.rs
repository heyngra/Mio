use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use librqbit::spawn_utils::BlockingSpawner;
use librqbit::{
    AddTorrent, AddTorrentOptions, CreateTorrentOptions, ListenerOptions, Session, SessionOptions,
    create_torrent,
};
use spike_torrent_ram::engine::{Config, Engine, Stream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};

const MIB: u64 = 1 << 20;
const FILE_LEN: u64 = 48 * MIB;
const PIECE_LEN: u32 = 256 * 1024;
const BUDGET: u64 = 16 * MIB;
const KEEP_BEHIND: u64 = 4 * MIB;
const BLOCK: u32 = 16 * 1024;

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn byte_at(i: u64) -> u8 {
    let x = i.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (x >> 56) as u8 ^ (i >> 12) as u8
}

struct Fixture {
    dir: PathBuf,
    _seeder: Arc<Session>,
    seeder_addr: SocketAddr,
    torrent_bytes: Vec<u8>,
}

impl Fixture {
    async fn new(name: &str) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("animeos-spike-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let data: Vec<u8> = (0..FILE_LEN).map(byte_at).collect();
        std::fs::write(dir.join("episode.mkv"), data)?;
        let torrent = create_torrent(
            &dir,
            CreateTorrentOptions {
                piece_length: Some(PIECE_LEN),
                ..Default::default()
            },
            &BlockingSpawner::new(1),
        )
        .await?;
        let torrent_bytes = torrent.as_bytes()?.to_vec();

        let seeder = Session::new_with_opts(
            dir.clone(),
            SessionOptions {
                dht: None,
                persistence: None,
                disable_trackers: true,
                disable_local_service_discovery: true,
                listen: Some(ListenerOptions {
                    listen_addr: (Ipv4Addr::LOCALHOST, 0).into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await?;
        timeout(
            Duration::from_secs(60),
            seeder
                .add_torrent(
                    AddTorrent::from_bytes(torrent_bytes.clone()),
                    Some(AddTorrentOptions {
                        output_folder: Some(path_str(&dir)?),
                        overwrite: true,
                        ..Default::default()
                    }),
                )
                .await?
                .into_handle()
                .context("no handle")?
                .wait_until_completed(),
        )
        .await
        .context("seeder did not finish checking the file")??;
        let seeder_addr = seeder.listen_addr().context("seeder is not listening")?;
        Ok(Self {
            dir,
            _seeder: seeder,
            seeder_addr,
            torrent_bytes,
        })
    }

    async fn start(&self, listen: bool) -> Result<(Engine, Stream)> {
        let engine = Engine::new(Config {
            budget_bytes: BUDGET,
            keep_behind_bytes: KEEP_BEHIND,
            dht: false,
            disable_trackers: true,
            listen: listen.then(|| (Ipv4Addr::LOCALHOST, 0).into()),
            initial_peers: vec![self.seeder_addr],
        })
        .await?;
        let stream = timeout(
            Duration::from_secs(30),
            engine.start(AddTorrent::from_bytes(self.torrent_bytes.clone())),
        )
        .await
        .context("starting the stream timed out")??;
        assert_eq!(stream.file_len, FILE_LEN);
        Ok((engine, stream))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn path_str(path: &Path) -> Result<String> {
    Ok(path.to_str().context("utf8 path")?.to_owned())
}

fn http_addr(stream: &Stream) -> String {
    stream
        .url
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_owned()
}

async fn open_range(addr: &str, start: u64, end: Option<u64>) -> Result<TcpStream> {
    let mut sock = TcpStream::connect(addr).await?;
    let range = match end {
        Some(end) => format!("bytes={start}-{end}"),
        None => format!("bytes={start}-"),
    };
    sock.write_all(
        format!("GET / HTTP/1.1\r\nHost: x\r\nRange: {range}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )
    .await?;
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        ensure!(sock.read(&mut byte).await? == 1, "closed in head");
        head.push(byte[0]);
    }
    let head = String::from_utf8(head)?;
    ensure!(
        head.starts_with("HTTP/1.1 206"),
        "unexpected response: {head}"
    );
    Ok(sock)
}

async fn verify_range(addr: &str, start: u64, len: u64) -> Result<()> {
    let mut sock = open_range(addr, start, Some(start + len - 1)).await?;
    let mut pos = start;
    let mut buf = vec![0u8; 256 * 1024];
    while pos < start + len {
        let n = sock.read(&mut buf).await?;
        ensure!(
            n > 0,
            "stream ended early at {pos} (wanted {})",
            start + len
        );
        for (i, b) in buf[..n].iter().enumerate() {
            ensure!(
                *b == byte_at(pos + i as u64),
                "wrong byte at offset {}",
                pos + i as u64
            );
        }
        pos += n as u64;
    }
    Ok(())
}

async fn read_some(sock: &mut TcpStream, len: usize) -> Result<()> {
    let mut buf = vec![0u8; len];
    sock.read_exact(&mut buf).await?;
    Ok(())
}

fn piece_of(offset: u64) -> u32 {
    (offset / u64::from(PIECE_LEN)) as u32
}

struct RawPeer {
    sock: TcpStream,
}

impl RawPeer {
    async fn connect(addr: SocketAddr, info_hash: [u8; 20]) -> Result<Self> {
        let mut sock = TcpStream::connect(addr).await?;
        let mut handshake = Vec::with_capacity(68);
        handshake.push(19);
        handshake.extend_from_slice(b"BitTorrent protocol");
        handshake.extend_from_slice(&[0u8; 8]);
        handshake.extend_from_slice(&info_hash);
        handshake.extend_from_slice(b"-RAW-0000-test-peer!");
        sock.write_all(&handshake).await?;
        let mut reply = [0u8; 68];
        timeout(Duration::from_secs(10), sock.read_exact(&mut reply))
            .await
            .context("no handshake reply")??;
        ensure!(
            &reply[28..48] == &info_hash,
            "handshake for a different torrent"
        );
        Ok(Self { sock })
    }

    async fn send(&mut self, id: u8, payload: &[u8]) -> Result<()> {
        let mut msg = Vec::with_capacity(5 + payload.len());
        msg.extend_from_slice(&(payload.len() as u32 + 1).to_be_bytes());
        msg.push(id);
        msg.extend_from_slice(payload);
        self.sock.write_all(&msg).await?;
        Ok(())
    }

    async fn request(&mut self, piece: u32) -> Result<()> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&piece.to_be_bytes());
        payload.extend_from_slice(&0u32.to_be_bytes());
        payload.extend_from_slice(&BLOCK.to_be_bytes());
        self.send(6, &payload).await
    }

    async fn next_message(&mut self, deadline: Duration) -> Result<Option<(u8, Vec<u8>)>> {
        let mut len = [0u8; 4];
        timeout(deadline, self.sock.read_exact(&mut len))
            .await
            .context("timed out waiting for a message")?
            .context("connection closed")?;
        let len = u32::from_be_bytes(len) as usize;
        if len == 0 {
            return Ok(None);
        }
        let mut body = vec![0u8; len];
        timeout(deadline, self.sock.read_exact(&mut body))
            .await
            .context("timed out inside a message")?
            .context("connection closed")?;
        Ok(Some((body[0], body[1..].to_vec())))
    }

    async fn expect_piece(&mut self, piece: u32) -> Result<()> {
        let end = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let left = end.saturating_duration_since(tokio::time::Instant::now());
            ensure!(!left.is_zero(), "no piece message for {piece}");
            let Some((id, payload)) = self.next_message(left).await? else {
                continue;
            };
            if id != 7 {
                continue;
            }
            let index = u32::from_be_bytes(payload[0..4].try_into()?);
            let begin = u32::from_be_bytes(payload[4..8].try_into()?);
            if index != piece {
                bail!("received data for piece {index}, which was not expected (wanted {piece})");
            }
            ensure!(
                begin == 0 && payload.len() == 8 + BLOCK as usize,
                "unexpected block layout"
            );
            let base = u64::from(piece) * u64::from(PIECE_LEN);
            for (i, b) in payload[8..].iter().enumerate() {
                ensure!(
                    *b == byte_at(base + i as u64),
                    "wrong byte in piece {piece} at {i}"
                );
            }
            return Ok(());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn streams_through_a_small_ram_window_with_seeks() -> Result<()> {
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new("sequential").await?;
    let (_engine, stream) = fixture.start(false).await?;
    let addr = http_addr(&stream);
    let slack = 8 * u64::from(PIECE_LEN);

    timeout(Duration::from_secs(120), verify_range(&addr, 0, FILE_LEN))
        .await
        .context("sequential read timed out")??;
    let evicted = stream.stats.evictions.load(Ordering::Relaxed);
    println!(
        "sequential: peak RAM {} MiB (budget {} MiB), evicted {} pieces",
        stream.store.peak_bytes() >> 20,
        BUDGET >> 20,
        evicted
    );
    assert!(
        evicted > 0,
        "nothing was evicted although the file is 3x the budget"
    );
    assert!(
        stream.store.peak_bytes() <= BUDGET + slack,
        "peak {} exceeded budget",
        stream.store.peak_bytes()
    );

    let before = stream.store.allocations();
    timeout(Duration::from_secs(60), verify_range(&addr, MIB, 2 * MIB))
        .await
        .context("seek-back timed out")??;
    assert!(
        stream.store.allocations() > before,
        "evicted data was served without re-downloading"
    );

    timeout(
        Duration::from_secs(60),
        verify_range(&addr, 20 * MIB, 8 * MIB),
    )
    .await
    .context("seek-forward timed out")??;

    sleep(Duration::from_millis(600)).await;
    println!(
        "final: used {} MiB, peak {} MiB, evicted {} pieces",
        stream.store.used_bytes() >> 20,
        stream.store.peak_bytes() >> 20,
        stream.stats.evictions.load(Ordering::Relaxed)
    );
    assert!(
        stream.store.used_bytes() <= BUDGET,
        "still over budget after settling"
    );
    assert!(
        stream.store.peak_bytes() <= BUDGET + slack,
        "peak {} exceeded budget",
        stream.store.peak_bytes()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peers_requesting_evicted_pieces_stay_connected() -> Result<()> {
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new("evicted-requests").await?;
    let (engine, stream) = fixture.start(true).await?;
    let addr = http_addr(&stream);
    timeout(Duration::from_secs(120), verify_range(&addr, 0, FILE_LEN))
        .await
        .context("sequential read timed out")??;
    sleep(Duration::from_millis(600)).await;

    let total = (FILE_LEN / u64::from(PIECE_LEN)) as u32;
    let stored = stream.store.stored_pieces();
    let evicted = (0..total)
        .find(|p| !stored.contains(p))
        .context("no piece was evicted")?;
    let (keep_a, keep_b) = (stored[stored.len() - 1], stored[stored.len() - 2]);

    let listen = engine
        .session
        .listen_addr()
        .context("the RAM client is not listening")?;
    let mut peer = RawPeer::connect(listen, stream.torrent.info_hash().0).await?;
    peer.send(2, &[]).await?;

    peer.request(evicted).await?;
    peer.request(keep_a).await?;
    peer.expect_piece(keep_a)
        .await
        .context("connection did not survive a request for an evicted piece")?;

    let evictor = stream.evictor()?;
    let fired = Arc::new(AtomicBool::new(false));
    let hook_fired = fired.clone();
    stream.store.set_read_hook(Some(Arc::new(move |piece| {
        if piece == keep_b && !hook_fired.swap(true, Ordering::SeqCst) {
            evictor.evict(keep_b);
        }
    })));
    let misses = stream.store.read_misses();
    peer.request(keep_b).await?;
    peer.request(keep_a).await?;
    peer.expect_piece(keep_a)
        .await
        .context("connection did not survive an eviction during the upload read")?;
    stream.store.set_read_hook(None);
    assert!(fired.load(Ordering::SeqCst), "the eviction hook never ran");
    assert!(
        stream.store.read_misses() > misses,
        "the upload read never hit the evicted piece"
    );
    assert!(!stream.store.has_piece(keep_b));

    peer.send(0, &[]).await?;
    peer.request(keep_a).await?;
    peer.expect_piece(keep_a).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_read_racing_an_eviction_waits_for_the_piece() -> Result<()> {
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new("read-race").await?;
    let (_engine, stream) = fixture.start(false).await?;
    let addr = http_addr(&stream);
    timeout(Duration::from_secs(120), verify_range(&addr, 0, FILE_LEN))
        .await
        .context("sequential read timed out")??;
    sleep(Duration::from_millis(600)).await;

    let stored = stream.store.stored_pieces();
    let target = stored[stored.len() / 2];
    let evictor = stream.evictor()?;
    let fired = Arc::new(AtomicBool::new(false));
    let hook_fired = fired.clone();
    stream.store.set_read_hook(Some(Arc::new(move |piece| {
        if piece == target && !hook_fired.swap(true, Ordering::SeqCst) {
            evictor.evict(target);
        }
    })));
    let misses = stream.store.read_misses();
    let offset = u64::from(target) * u64::from(PIECE_LEN);
    timeout(
        Duration::from_secs(60),
        verify_range(&addr, offset, 2 * MIB),
    )
    .await
    .context("read racing an eviction never finished")?
    .context("read racing an eviction failed")?;
    stream.store.set_read_hook(None);
    assert!(fired.load(Ordering::SeqCst), "the eviction hook never ran");
    assert!(
        stream.store.read_misses() > misses,
        "the read never hit the evicted piece"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reads_survive_repeated_evictions_during_reads() -> Result<()> {
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new("repeated-races").await?;
    let (_engine, stream) = fixture.start(false).await?;
    let addr = http_addr(&stream);

    let evictor = stream.evictor()?;
    let reads = Arc::new(AtomicUsize::new(0));
    let evictions = Arc::new(AtomicUsize::new(0));
    let (hook_reads, hook_evictions) = (reads.clone(), evictions.clone());
    stream.store.set_read_hook(Some(Arc::new(move |piece| {
        if hook_reads.fetch_add(1, Ordering::SeqCst) % 3 == 0
            && hook_evictions.load(Ordering::SeqCst) < 40
            && evictor.evict(piece)
        {
            hook_evictions.fetch_add(1, Ordering::SeqCst);
        }
    })));
    let misses = stream.store.read_misses();
    timeout(
        Duration::from_secs(120),
        verify_range(&addr, 5 * MIB, 6 * MIB),
    )
    .await
    .context("reads under repeated eviction never finished")?
    .context("reads under repeated eviction failed")?;
    stream.store.set_read_hook(None);
    assert!(
        evictions.load(Ordering::SeqCst) >= 10,
        "the hook evicted only {} pieces",
        evictions.load(Ordering::SeqCst)
    );
    assert!(
        stream.store.read_misses() > misses,
        "no read ever raced an eviction"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_active_reader_keeps_its_window() -> Result<()> {
    let _serial = SERIAL.lock().await;
    let fixture = Fixture::new("two-readers").await?;
    let (_engine, stream) = fixture.start(false).await?;
    let addr = http_addr(&stream);

    let mut first = open_range(&addr, MIB, None).await?;
    read_some(&mut first, 256 * 1024).await?;
    let mut second = open_range(&addr, 31 * MIB, None).await?;
    read_some(&mut second, 256 * 1024).await?;

    let end = tokio::time::Instant::now() + Duration::from_secs(10);
    while stream.playhead.reader_count() < 2 {
        ensure!(
            tokio::time::Instant::now() < end,
            "both readers were never registered"
        );
        sleep(Duration::from_millis(50)).await;
    }
    sleep(Duration::from_secs(3)).await;

    let offsets = stream.playhead.reader_offsets();
    assert_eq!(offsets.len(), 2);
    assert!(
        offsets[0] < 20 * MIB && offsets[1] > 20 * MIB,
        "unexpected reader positions {offsets:?}"
    );
    for offset in offsets {
        let piece = piece_of(offset);
        assert!(
            stream.store.has_piece(piece),
            "the window of the reader at {offset} lost its current piece"
        );
        assert!(
            stream.store.has_piece(piece + 1),
            "the window of the reader at {offset} lost the piece after it"
        );
    }
    assert!(
        stream.store.used_bytes() <= BUDGET + 8 * u64::from(PIECE_LEN),
        "over budget: {}",
        stream.store.used_bytes()
    );

    drop(first);
    drop(second);
    let end = tokio::time::Instant::now() + Duration::from_secs(10);
    while stream.playhead.reader_count() > 0 {
        ensure!(
            tokio::time::Instant::now() < end,
            "closed readers were never forgotten"
        );
        sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}
