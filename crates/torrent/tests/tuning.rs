use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use mio_torrent::{Config, Engine, Link};

mod common;
use common::*;

fn wait<T>(rx: &mpsc::Receiver<T>) -> T {
    rx.recv_timeout(Duration::from_secs(60)).expect("no answer")
}

fn until(what: &str, mut check: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !check() {
        assert!(Instant::now() < end, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn start(fixture: &Fixture) -> Engine {
    Engine::start(Config {
        budget_bytes: BUDGET,
        keep_behind_bytes: KEEP_BEHIND,
        upload_bps: None,
        dht: false,
        disable_trackers: true,
        listen: Some((Ipv4Addr::LOCALHOST, 0).into()),
        initial_peers: vec![fixture.seeder_addr],
        ..Config::default()
    })
}

fn play(engine: &Engine, fixture: &Fixture) -> String {
    let (tx, rx) = mpsc::channel();
    engine.open(Link::File(fixture.torrent_bytes.clone()), move |m| {
        tx.send(m).unwrap()
    });
    wait(&rx).expect("metadata");
    let (tx, rx) = mpsc::channel();
    engine.stream(0, move |u| tx.send(u).unwrap());
    wait(&rx).expect("url")
}

fn read_start(url: &str, len: u64) {
    let rest = url.trim_start_matches("http://");
    let (addr, path) = rest.split_once('/').unwrap();
    let mut sock = TcpStream::connect(addr).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    write!(
        sock,
        "GET /{path} HTTP/1.1\r\nHost: x\r\nRange: bytes=0-{}\r\nConnection: close\r\n\r\n",
        len - 1
    )
    .unwrap();
    let mut all = Vec::new();
    sock.read_to_end(&mut all).unwrap();
    assert!(all.len() as u64 >= len);
}

#[test]
fn every_setting_reaches_the_running_engine() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let fixture = rt.block_on(Fixture::sized("tuning", SMALL_LEN)).unwrap();
    let engine = start(&fixture);

    let at_start = engine.applied();
    assert_eq!(
        (at_start.budget_bytes, at_start.keep_behind_bytes),
        (BUDGET, KEEP_BEHIND)
    );
    assert_eq!((at_start.upload_on, at_start.upload_bps), (false, None));

    engine.set_budget(32 * MIB);
    engine.set_keep_behind(8 * MIB);
    engine.set_upload(true, Some(300_000));
    let set = engine.applied();
    assert_eq!(
        (set.budget_bytes, set.keep_behind_bytes),
        (32 * MIB, 8 * MIB)
    );
    until("the limit reaches the session", || {
        engine.applied().upload_bps == Some(300_000)
    });
    assert!(
        !engine.applied().upload_on,
        "no torrent is open, so nothing is uploaded"
    );
    assert_eq!(engine.stats().ram_budget, 32 * MIB);

    play(&engine, &fixture);
    until("uploading starts with the torrent", || {
        engine.applied().upload_on
    });
    assert_eq!(engine.applied().upload_bps, Some(300_000));

    engine.set_upload(false, Some(300_000));
    until("uploading is switched off", || !engine.applied().upload_on);
    engine.set_upload(true, None);
    until("uploading is back without a limit", || {
        let a = engine.applied();
        a.upload_on && a.upload_bps.is_none()
    });

    engine.stop();
    until("uploading stops with the torrent", || {
        !engine.applied().upload_on
    });
}

#[test]
fn a_smaller_window_is_in_force_for_the_stream_that_is_playing() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let fixture = rt
        .block_on(Fixture::sized("tuning-window", SMALL_LEN))
        .unwrap();
    let engine = start(&fixture);
    let url = play(&engine, &fixture);
    read_start(&url, 12 * MIB);
    until("the window fills", || engine.ram_total() > 8 * MIB);
    engine.set_budget(8 * MIB);
    until("the window shrinks to the new budget", || {
        engine.ram_total() <= 8 * MIB + 2 * PIECE_LEN as u64
    });
}
