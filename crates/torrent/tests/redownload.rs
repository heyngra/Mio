use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use mio_torrent::{Config, Engine, Link};

mod common;
use common::*;

const SHARE: u64 = 4 * MIB;
const EPISODE: u64 = 20 * MIB;
const QUIET: Duration = Duration::from_secs(12);

fn wait<T>(rx: &mpsc::Receiver<T>) -> T {
    rx.recv_timeout(Duration::from_secs(60)).expect("no answer")
}

fn engine(peers: Vec<SocketAddr>) -> Engine {
    Engine::start(Config {
        budget_bytes: BUDGET,
        keep_behind_bytes: KEEP_BEHIND,
        prebuffer_bytes: SHARE,
        dht: false,
        disable_trackers: true,
        listen: Some((Ipv4Addr::LOCALHOST, 0).into()),
        initial_peers: peers,
        ..Config::default()
    })
}

fn batch(rt: &tokio::runtime::Runtime, name: &str) -> Fixture {
    rt.block_on(Fixture::with_files(
        name,
        &[
            ("Show/[Fixture] Show - 01 (1080p).mkv", EPISODE),
            ("Show/[Fixture] Show - 02 (1080p).mkv", EPISODE),
        ],
    ))
    .unwrap()
}

fn playing(rt: &tokio::runtime::Runtime, name: &str) -> (Fixture, Engine, String) {
    let fixture = batch(rt, name);
    let engine = engine(vec![fixture.seeder_addr]);
    let (tx, rx) = mpsc::channel();
    engine.open(Link::File(fixture.torrent_bytes.clone()), move |m| {
        tx.send(m).unwrap()
    });
    wait(&rx).expect("metadata");
    let (tx, rx) = mpsc::channel();
    engine.stream(0, move |u| tx.send(u).unwrap());
    let url = wait(&rx).expect("url");
    (fixture, engine, url)
}

fn prebuffer(engine: &Engine, fixture: &Fixture, file: usize) {
    let (tx, rx) = mpsc::channel();
    engine.prebuffer(
        Link::File(fixture.torrent_bytes.clone()),
        move |_| Some(file),
        move |r| tx.send(r).unwrap(),
    );
    wait(&rx).expect("prebuffer");
    let end = Instant::now() + Duration::from_secs(60);
    while !engine
        .prebuffer_stats()
        .is_some_and(|s| s.held >= SHARE - 2 * PIECE_LEN as u64)
    {
        assert!(Instant::now() < end, "the pre-buffer never filled");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn read(url: &str, len: u64) -> TcpStream {
    let rest = url.trim_start_matches("http://");
    let (addr, path) = rest.split_once('/').unwrap();
    let mut sock = TcpStream::connect(addr).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    write!(
        sock,
        "GET /{path} HTTP/1.1\r\nHost: x\r\nRange: bytes=0-\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        assert_eq!(sock.read(&mut byte).unwrap(), 1, "closed in the head");
        head.push(byte[0]);
    }
    let mut buf = vec![0u8; len as usize];
    sock.read_exact(&mut buf).unwrap();
    sock
}

fn settle(engine: &Engine) {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let before = engine.stats().session_down;
        std::thread::sleep(Duration::from_millis(500));
        if engine.stats().session_down == before {
            return;
        }
        assert!(Instant::now() < end, "still downloading after a minute");
    }
}

fn assert_quiet(engine: &Engine, what: &str) {
    settle(engine);
    let before = engine.stats().session_down;
    std::thread::sleep(QUIET);
    let after = engine.stats().session_down;
    assert_eq!(
        after - before,
        0,
        "{what}: {} bytes downloaded again while nothing moved",
        after - before
    );
}

#[test]
fn a_paused_player_behind_its_read_ahead_downloads_nothing_more() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (fixture, engine, url) = playing(&rt, "paused-read-ahead");
    let _reader = read(&url, 10 * MIB);
    engine.set_playback_time(10.0, 100.0);
    prebuffer(&engine, &fixture, 1);
    assert_quiet(&engine, "paused with the next episode warm");
    assert!(
        engine.ram_total() <= BUDGET + 4 * PIECE_LEN as u64,
        "{} bytes in RAM",
        engine.ram_total()
    );
    engine.stop();
}

#[test]
fn a_finished_episode_with_the_next_one_warm_downloads_nothing_more() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (fixture, engine, url) = playing(&rt, "finished");
    engine.set_keep_behind(12 * MIB);
    let reader = read(&url, EPISODE);
    engine.set_playback_time(100.0, 100.0);
    prebuffer(&engine, &fixture, 1);
    drop(reader);
    assert_quiet(&engine, "finished");
    let total = engine.stats().session_down;
    assert!(
        total <= 2 * EPISODE,
        "{total} bytes for a {} byte torrent",
        2 * EPISODE
    );
    engine.stop();
}

#[test]
fn pausing_keeps_the_session_total() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (_fixture, engine, url) = playing(&rt, "pause-total");
    let _reader = read(&url, 4 * MIB);
    settle(&engine);
    let before = engine.stats().session_down;
    assert!(before >= 4 * MIB, "{before}");
    for _ in 0..2 {
        engine.pause();
        let end = Instant::now() + Duration::from_secs(10);
        while engine.stats().peers > 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(300));
        assert!(engine.stats().session_down >= before, "pausing lost bytes");
        engine.resume();
        std::thread::sleep(Duration::from_millis(500));
        assert!(engine.stats().session_down >= before, "resuming lost bytes");
    }
    engine.stop();
    assert!(engine.stats().session_down >= before, "stopping lost bytes");
}
