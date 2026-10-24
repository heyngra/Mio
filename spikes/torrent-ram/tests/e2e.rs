use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use librqbit::spawn_utils::BlockingSpawner;
use librqbit::{AddTorrent, AddTorrentOptions, CreateTorrentOptions, ListenerOptions, Session, SessionOptions, create_torrent};
use spike_torrent_ram::engine::{Config, Engine};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

const MIB: u64 = 1 << 20;
const FILE_LEN: u64 = 48 * MIB;
const PIECE_LEN: u32 = 256 * 1024;
const BUDGET: u64 = 16 * MIB;
const KEEP_BEHIND: u64 = 4 * MIB;

fn byte_at(i: u64) -> u8 {
    let x = i.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (x >> 56) as u8 ^ (i >> 12) as u8
}

fn write_test_file(path: &Path) -> Result<()> {
    let data: Vec<u8> = (0..FILE_LEN).map(byte_at).collect();
    std::fs::write(path, data)?;
    Ok(())
}

async fn verify_range(addr: &str, start: u64, len: u64) -> Result<()> {
    let mut sock = TcpStream::connect(addr).await?;
    let req = format!("GET / HTTP/1.1\r\nHost: x\r\nRange: bytes={}-{}\r\nConnection: close\r\n\r\n", start, start + len - 1);
    sock.write_all(req.as_bytes()).await?;

    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        ensure!(sock.read(&mut byte).await? == 1, "closed in head");
        head.push(byte[0]);
    }
    let head = String::from_utf8(head)?;
    ensure!(head.starts_with("HTTP/1.1 206"), "unexpected response: {head}");
    ensure!(head.contains(&format!("Content-Length: {len}")), "bad length: {head}");

    let mut pos = start;
    let mut buf = vec![0u8; 256 * 1024];
    while pos < start + len {
        let n = sock.read(&mut buf).await?;
        ensure!(n > 0, "stream ended early at {pos} (wanted {})", start + len);
        for (i, b) in buf[..n].iter().enumerate() {
            ensure!(*b == byte_at(pos + i as u64), "wrong byte at offset {}", pos + i as u64);
        }
        pos += n as u64;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn streams_through_a_small_ram_window_with_seeks() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("animeos-spike-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let result = run(&dir).await;
    let _ = std::fs::remove_dir_all(&dir);
    result
}

async fn run(dir: &Path) -> Result<()> {
    write_test_file(&dir.join("episode.mkv"))?;
    let torrent = create_torrent(
        dir,
        CreateTorrentOptions { piece_length: Some(PIECE_LEN), ..Default::default() },
        &BlockingSpawner::new(1),
    )
    .await?;
    let torrent_bytes = torrent.as_bytes()?;

    let seeder = Session::new_with_opts(
        dir.into(),
        SessionOptions {
            dht: None,
            persistence: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            listen: Some(ListenerOptions { listen_addr: (Ipv4Addr::LOCALHOST, 0).into(), ..Default::default() }),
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
                    output_folder: Some(dir.to_str().context("utf8 path")?.to_owned()),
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

    let engine = Engine::new(Config {
        budget_bytes: BUDGET,
        keep_behind_bytes: KEEP_BEHIND,
        dht: false,
        disable_trackers: true,
        listen: None,
        initial_peers: vec![seeder_addr],
    })
    .await?;
    let stream = timeout(Duration::from_secs(30), engine.start(AddTorrent::from_bytes(torrent_bytes)))
        .await
        .context("starting the stream timed out")??;
    assert_eq!(stream.file_len, FILE_LEN);
    let addr = stream.url.trim_start_matches("http://").trim_end_matches('/').to_owned();
    let slack = 8 * PIECE_LEN as u64;

    timeout(Duration::from_secs(120), verify_range(&addr, 0, FILE_LEN)).await.context("sequential read timed out")??;
    let evicted = stream.stats.evictions.load(Ordering::Relaxed);
    println!(
        "sequential: peak RAM {} MiB (budget {} MiB), evicted {} pieces",
        stream.store.peak_bytes() >> 20,
        BUDGET >> 20,
        evicted
    );
    assert!(evicted > 0, "nothing was evicted although the file is 3x the budget");
    assert!(stream.store.peak_bytes() <= BUDGET + slack, "peak {} exceeded budget", stream.store.peak_bytes());

    let before = stream.store.allocations();
    timeout(Duration::from_secs(60), verify_range(&addr, MIB, 2 * MIB)).await.context("seek-back timed out")??;
    assert!(stream.store.allocations() > before, "evicted data was served without re-downloading");

    timeout(Duration::from_secs(60), verify_range(&addr, 20 * MIB, 8 * MIB)).await.context("seek-forward timed out")??;

    tokio::time::sleep(Duration::from_millis(600)).await;
    println!(
        "final: used {} MiB, peak {} MiB, evicted {} pieces",
        stream.store.used_bytes() >> 20,
        stream.store.peak_bytes() >> 20,
        stream.stats.evictions.load(Ordering::Relaxed)
    );
    assert!(stream.store.used_bytes() <= BUDGET, "still over budget after settling");
    assert!(stream.store.peak_bytes() <= BUDGET + slack, "peak {} exceeded budget", stream.store.peak_bytes());
    Ok(())
}
