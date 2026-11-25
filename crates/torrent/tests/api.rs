use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use mio_torrent::stats::{MAP_AHEAD, MAP_PLAYHEAD};
use mio_torrent::{Config, Engine, Link, State};

mod common;
use common::*;

fn wait<T>(rx: &mpsc::Receiver<T>) -> T {
    rx.recv_timeout(Duration::from_secs(60)).expect("no answer")
}

fn read_range(url: &str, start: u64, len: u64) {
    let (addr, path) = url.trim_start_matches("http://").split_once('/').unwrap();
    let mut unauthenticated = TcpStream::connect(addr).unwrap();
    unauthenticated
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    unauthenticated
        .write_all(b"HEAD / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut rejected = String::new();
    unauthenticated.read_to_string(&mut rejected).unwrap();
    assert!(rejected.starts_with("HTTP/1.1 404"));
    let mut sock = TcpStream::connect(addr).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    write!(
        sock,
        "GET /{path} HTTP/1.1\r\nHost: x\r\nRange: bytes={start}-{}\r\nConnection: close\r\n\r\n",
        start + len - 1
    )
    .unwrap();
    let mut all = Vec::new();
    sock.read_to_end(&mut all).unwrap();
    let body = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    assert_eq!(all.len() - body, len as usize);
    for (i, b) in all[body..].iter().enumerate() {
        assert_eq!(
            *b,
            byte_at(start + i as u64),
            "wrong byte at {}",
            start + i as u64
        );
    }
}

#[test]
fn the_sync_api_opens_streams_pauses_and_reports_stats() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let fixture = rt.block_on(Fixture::new("api")).unwrap();
    let engine = Engine::start(Config {
        budget_bytes: BUDGET,
        keep_behind_bytes: KEEP_BEHIND,
        dht: false,
        disable_trackers: true,
        listen: Some((Ipv4Addr::LOCALHOST, 0).into()),
        initial_peers: vec![fixture.seeder_addr],
        ..Config::default()
    });
    assert_eq!(engine.stats().state, State::Stopped);

    let (tx, rx) = mpsc::channel();
    engine.open(Link::File(fixture.torrent_bytes.clone()), move |m| {
        tx.send(m).unwrap()
    });
    let meta = wait(&rx).expect("metadata");
    assert_eq!(meta.total_size, FILE_LEN);
    assert_eq!(meta.files.len(), 1);
    assert_eq!(meta.files[0].path, "episode.mkv");
    assert_eq!(meta.videos().count(), 1);
    assert!(!engine.is_open());

    let (tx, rx) = mpsc::channel();
    engine.stream(0, move |u| tx.send(u).unwrap());
    let url = wait(&rx).expect("url");
    assert!(engine.is_open());

    let reader = {
        let url = url.clone();
        std::thread::spawn(move || read_range(&url, 0, BUDGET + 8 * MIB))
    };
    let (mut best_down, mut peak_ram, mut saw_map) = (0, 0, false);
    let end = Instant::now() + Duration::from_secs(120);
    while !reader.is_finished() && Instant::now() < end {
        engine.set_playback_time(10.0, 100.0);
        let s = engine.stats_buckets(60);
        best_down = best_down.max(s.down_bps);
        peak_ram = peak_ram.max(s.ram_used);
        assert_eq!(s.ram_budget, BUDGET);
        if s.pieces.len() == 60 {
            saw_map |= s.pieces.contains(&MAP_PLAYHEAD) && s.pieces.contains(&MAP_AHEAD);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    reader.join().unwrap();
    assert!(best_down > 0, "the download speed never showed");
    assert!(
        saw_map,
        "the piece map never showed a playhead with data ahead"
    );
    assert!(
        peak_ram <= BUDGET + 8 * u64::from(PIECE_LEN),
        "RAM {peak_ram} over the budget"
    );
    let s = engine.stats();
    assert!(s.peers >= 1);
    assert!(
        s.session_down >= FILE_LEN / 2,
        "session total {}",
        s.session_down
    );
    assert_eq!(s.pieces.len(), 120);

    engine.pause();
    assert_eq!(engine.stats().state, State::Paused);
    engine.resume();
    assert_ne!(engine.stats().state, State::Paused);
    let url2 = url.clone();
    std::thread::spawn(move || read_range(&url2, 2 * MIB, MIB))
        .join()
        .unwrap();

    let before = engine.stats().session_down;
    engine.stop();
    assert_eq!(engine.stats().state, State::Stopped);
    assert!(engine.stats().session_down >= before.min(1));
    assert!(!engine.is_open());
}

fn quiet_core_config(fixture: &Fixture) -> Config {
    Config {
        budget_bytes: BUDGET,
        keep_behind_bytes: KEEP_BEHIND,
        dht: false,
        disable_trackers: true,
        listen: Some((Ipv4Addr::LOCALHOST, 0).into()),
        initial_peers: vec![fixture.seeder_addr],
        ..Config::default()
    }
}

fn session_torrents(core: &mio_torrent::engine::Core) -> usize {
    core.session.with_torrents(|torrents| torrents.count())
}

#[test]
fn opening_a_torrent_that_is_already_in_the_session_shares_it_and_the_last_holder_removes_it() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let fixture = Fixture::new("shared-open").await.unwrap();
        let core = mio_torrent::engine::Core::new(quiet_core_config(&fixture))
            .await
            .unwrap();
        let add = || librqbit::AddTorrent::from_bytes(fixture.torrent_bytes.clone());
        let (a, b) = tokio::join!(core.open(add), core.open(add));
        let (a, b) = (a.expect("first open"), b.expect("second open"));
        assert!(
            std::sync::Arc::ptr_eq(&a, &b),
            "both opens must share one torrent and one RAM store"
        );
        assert_eq!(session_torrents(&core), 1);
        let c = core.open(add).await.expect("third open");
        assert!(std::sync::Arc::ptr_eq(&a, &c));
        drop((a, b, c));
        let again = core
            .open(add)
            .await
            .expect("open after the last holder let go");
        assert_eq!(again.files.len(), 1);
        drop(again);
        let end = Instant::now() + Duration::from_secs(10);
        while session_torrents(&core) > 0 && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            session_torrents(&core),
            0,
            "the last holder letting go removes the torrent"
        );
    });
}
