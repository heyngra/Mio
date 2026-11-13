use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use mio_torrent::{Config, Engine, Link, Meta, Prebuffered};

mod common;
use common::*;

const SHARE: u64 = 4 * MIB;
const PIECE: u64 = PIECE_LEN as u64;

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

fn open(engine: &Engine, fixture: &Fixture) -> Meta {
    let (tx, rx) = mpsc::channel();
    engine.open(Link::File(fixture.torrent_bytes.clone()), move |m| {
        tx.send(m).unwrap()
    });
    wait(&rx).expect("metadata")
}

fn stream(engine: &Engine, file: usize) -> String {
    let (tx, rx) = mpsc::channel();
    engine.stream(file, move |u| tx.send(u).unwrap());
    wait(&rx).expect("url")
}

fn prebuffer(engine: &Engine, fixture: &Fixture, file: usize) -> Prebuffered {
    let (tx, rx) = mpsc::channel();
    engine.prebuffer(
        Link::File(fixture.torrent_bytes.clone()),
        move |_| Some(file),
        move |r| tx.send(r).unwrap(),
    );
    wait(&rx).expect("prebuffer")
}

fn until(what: &str, mut check: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !check() {
        assert!(Instant::now() < end, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn request(url: &str, range: &str) -> (TcpStream, String) {
    let rest = url.trim_start_matches("http://");
    let (addr, path) = rest.split_once('/').unwrap();
    let mut sock = TcpStream::connect(addr).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    write!(
        sock,
        "GET /{path} HTTP/1.1\r\nHost: x\r\nRange: bytes={range}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        assert_eq!(sock.read(&mut byte).unwrap(), 1, "closed in the head");
        head.push(byte[0]);
    }
    (sock, String::from_utf8(head).unwrap())
}

fn expect_bytes(sock: &mut TcpStream, start: u64, len: u64) {
    let mut buf = vec![0u8; len as usize];
    sock.read_exact(&mut buf).unwrap();
    for (i, b) in buf.iter().enumerate() {
        assert_eq!(
            *b,
            byte_at(start + i as u64),
            "wrong byte at {}",
            start + i as u64
        );
    }
}

fn hold_reader(url: &str, start: u64) -> TcpStream {
    let (mut sock, head) = request(url, &format!("{start}-"));
    assert!(head.starts_with("HTTP/1.1 206"), "{head}");
    expect_bytes(&mut sock, start, 64 * 1024);
    sock
}

#[test]
fn the_ram_route_serves_only_what_is_held_and_asks_the_swarm_for_nothing() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let fixture = rt.block_on(Fixture::new("ram-route")).unwrap();
    let engine = engine(vec![fixture.seeder_addr]);
    open(&engine, &fixture);
    let url = stream(&engine, 0);

    {
        let (mut sock, head) = request(&url, &format!("0-{}", 3 * MIB - 1));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        expect_bytes(&mut sock, 0, 3 * MIB);
    }
    until("the pieces settle", || {
        let before = engine.held_pieces();
        std::thread::sleep(Duration::from_millis(400));
        before == engine.held_pieces()
    });
    let held_before = engine.held_pieces();
    let fetched_before = engine.stats().session_down;
    let ram_url = engine
        .thumbnail_url()
        .expect("a thumbnail address while a file streams");
    assert!(
        ram_url.starts_with(&url) && ram_url.ends_with("/ram"),
        "{ram_url}"
    );

    assert!(
        (0..12).all(|p| held_before.contains(&p)),
        "the first 3 MiB are not held: {held_before:?}"
    );
    let (mut sock, head) = request(&ram_url, "1000-70999");
    assert!(head.starts_with("HTTP/1.1 206"), "{head}");
    expect_bytes(&mut sock, 1000, 70_000);
    drop(sock);

    for range in [
        "30000000-30100000",
        "30000000-",
        &format!("0-{}", FILE_LEN - 1),
    ] {
        let (_, head) = request(&ram_url, range);
        assert!(head.starts_with("HTTP/1.1 416"), "{range}: {head}");
    }
    let (mut sock, head) = request(&ram_url, "0-");
    assert!(
        head.starts_with("HTTP/1.1 206") && head.contains("Content-Range: bytes 0-"),
        "{head}"
    );
    expect_bytes(&mut sock, 0, 64 * 1024);
    drop(sock);

    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(engine.held_pieces(), held_before);
    assert_eq!(engine.stats().session_down, fetched_before);
    engine.stop();
}

#[test]
fn two_streams_of_a_batch_each_stay_within_their_own_lookahead() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let episode = 20 * MIB;
    let fixture = rt
        .block_on(Fixture::with_files(
            "two-lookaheads",
            &[
                ("Show/[Fixture] Show - 01 (1080p).mkv", episode),
                ("Show/[Fixture] Show - 02 (1080p).mkv", episode),
            ],
        ))
        .unwrap();
    let engine = engine(vec![fixture.seeder_addr]);
    open(&engine, &fixture);
    let url = stream(&engine, 0);
    let _reader = hold_reader(&url, 10 * MIB);
    let held = prebuffer(&engine, &fixture, 1);
    assert_eq!(held.file, 1);
    let target = SHARE - 2 * PIECE;
    until("the pre-buffer fills", || {
        engine.prebuffer_stats().is_some_and(|s| s.held >= target)
    });
    until("the playing window fills", || {
        let first = 10 * MIB / PIECE;
        engine
            .held_pieces()
            .iter()
            .filter(|p| (u64::from(**p)) >= first)
            .count()
            >= 20
    });
    until("the pieces settle", || {
        let before = engine.held_pieces();
        std::thread::sleep(Duration::from_millis(300));
        before == engine.held_pieces()
    });

    let next_start = episode / PIECE;
    let pieces = engine.held_pieces();
    let (playing, next): (Vec<u64>, Vec<u64>) = pieces
        .iter()
        .map(|p| u64::from(*p))
        .partition(|p| *p < next_start);
    let next_last = next.iter().max().copied().unwrap() - next_start;
    assert!(next.iter().min().copied().unwrap() >= next_start);
    assert!(
        (next_last + 1) * PIECE <= SHARE,
        "the pre-buffer reaches {} bytes",
        (next_last + 1) * PIECE
    );
    let window = BUDGET - SHARE;
    let ahead = (window - (KEEP_BEHIND + 2 * PIECE)).max(2 * PIECE);
    let head = engine.reader_heads().into_iter().max().unwrap() / PIECE;
    let last = playing.iter().max().copied().unwrap();
    assert!(
        (last - head + 1) * PIECE <= ahead + 4 * PIECE,
        "the playing stream reaches {} bytes ahead of its reader, its window is {ahead}",
        (last - head + 1) * PIECE
    );
    assert!(
        (last - head + 1) * PIECE > SHARE,
        "the playing stream's lookahead is larger than the pre-buffer's"
    );
    assert!(
        engine.ram_total() <= BUDGET + 4 * PIECE,
        "{} bytes in RAM",
        engine.ram_total()
    );
    engine.stop();
}

#[test]
fn the_prebuffer_stays_in_its_share_and_the_total_in_the_budget() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let [playing, next]: [Fixture; 2] =
        sized_all(&rt, &[("playing", SMALL_LEN), ("next", SMALL_LEN)])
            .try_into()
            .ok()
            .unwrap();
    let engine = engine(vec![playing.seeder_addr, next.seeder_addr]);
    open(&engine, &playing);
    let url = stream(&engine, 0);

    let held = prebuffer(&engine, &next, 0);
    assert_eq!(held.meta.total_size, SMALL_LEN);
    let stats = engine.prebuffer_stats().expect("a pre-buffer");
    assert!(!stats.same_torrent);
    assert_eq!(stats.target, SHARE);

    let reader = {
        let url = url.clone();
        std::thread::spawn(move || {
            let (mut sock, head) = request(&url, &format!("0-{}", SMALL_LEN - 1));
            assert!(head.starts_with("HTTP/1.1 206"), "{head}");
            let mut left = SMALL_LEN;
            let mut buf = vec![0u8; 256 * 1024];
            while left > 0 {
                let want = (left as usize).min(buf.len());
                let n = sock.read(&mut buf[..want]).unwrap();
                assert!(n > 0, "closed early");
                left -= n as u64;
            }
        })
    };
    let (mut peak_total, mut peak_next, mut filled) = (0, 0, false);
    let end = Instant::now() + Duration::from_secs(120);
    while !reader.is_finished() && Instant::now() < end {
        engine.set_playback_time(10.0, 100.0);
        peak_total = peak_total.max(engine.ram_total());
        if let Some(s) = engine.prebuffer_stats() {
            peak_next = peak_next.max(s.ram);
            filled |= s.held >= SHARE - 2 * PIECE;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    reader.join().unwrap();
    assert!(filled, "the pre-buffer never filled");
    assert!(
        peak_next <= SHARE,
        "the pre-buffer held {peak_next} bytes, its share is {SHARE}"
    );
    assert!(
        peak_total <= BUDGET + 4 * PIECE,
        "{peak_total} bytes in RAM, the budget is {BUDGET}"
    );
    engine.stop();
    assert!(
        engine.prebuffer_stats().is_none(),
        "stopping drops the pre-buffer"
    );
}

#[test]
fn a_prebuffered_torrent_that_plays_starts_from_ram_and_replaces_the_open_one() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let [first, second]: [Fixture; 2] =
        sized_all(&rt, &[("first", SMALL_LEN), ("second", SMALL_LEN)])
            .try_into()
            .ok()
            .unwrap();
    let engine = engine(vec![first.seeder_addr, second.seeder_addr]);
    open(&engine, &first);
    let _url = stream(&engine, 0);
    prebuffer(&engine, &second, 0);
    until("the pre-buffer fills", || {
        engine
            .prebuffer_stats()
            .is_some_and(|s| s.held >= SHARE - 2 * PIECE)
    });

    let started = Instant::now();
    let meta = open(&engine, &second);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "opening took {:?}",
        started.elapsed()
    );
    let hash = librqbit::torrent_from_bytes(&second.torrent_bytes)
        .unwrap()
        .info_hash
        .as_string();
    assert_eq!(meta.info_hash, hash);
    let url = stream(&engine, 0);
    assert!(
        engine.prebuffer_stats().is_none(),
        "it is the open torrent now"
    );
    assert!(engine.is_open());

    let pieces = engine.held_pieces();
    assert!(
        (0..12).all(|p| pieces.contains(&p)),
        "the first pieces are not in RAM: {pieces:?}"
    );
    let started = Instant::now();
    let (mut sock, head) = request(&url, "0-1048575");
    assert!(head.starts_with("HTTP/1.1 206"), "{head}");
    expect_bytes(&mut sock, 0, MIB);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the first megabyte took {:?}",
        started.elapsed()
    );
    engine.stop();
}

#[test]
fn a_small_file_of_the_open_torrent_is_read_whole_into_memory() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let fixture = rt
        .block_on(Fixture::with_files(
            "subtitle",
            &[
                ("Show/Show - 01.mkv", 8 * MIB),
                ("Show/Subs/Show - 01.eng.ass", 300_000),
            ],
        ))
        .unwrap();
    let engine = engine(vec![fixture.seeder_addr]);
    let meta = open(&engine, &fixture);
    let sub = meta
        .files
        .iter()
        .find(|f| f.path.ends_with(".ass"))
        .expect("the subtitle is listed")
        .clone();
    let video = meta
        .files
        .iter()
        .find(|f| f.path.ends_with(".mkv"))
        .unwrap()
        .index;
    let read = |hash: &str, file: usize, max: u64| {
        let (tx, rx) = mpsc::channel();
        engine.read_file(hash, file, max, move |r| tx.send(r).unwrap());
        wait(&rx)
    };
    assert!(read(&meta.info_hash, sub.index, MIB).is_err());
    let _url = stream(&engine, video);

    let bytes = read(&meta.info_hash, sub.index, MIB).expect("the subtitle comes whole");
    assert_eq!(bytes.len() as u64, sub.size);
    assert!(
        bytes
            .iter()
            .enumerate()
            .all(|(i, b)| *b == byte_at(i as u64)),
        "wrong bytes"
    );
    assert!(
        read(&meta.info_hash, sub.index, 1000)
            .unwrap_err()
            .contains("more than")
    );
    assert!(read(&"0".repeat(40), sub.index, MIB).is_err());
    assert!(read(&meta.info_hash, 99, MIB).is_err());
    engine.stop();
}
