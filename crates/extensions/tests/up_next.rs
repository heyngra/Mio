mod common;
#[path = "../../torrent/tests/common/mod.rs"]
mod seeder;

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use common::{Reply, Server};
use mio_anilist::Show;
use mio_core::batch::{BatchFile, Wanted, pick_episode};
use mio_core::upnext::{Step, next_step};
use mio_extensions::runtime::Config;
use mio_extensions::{
    Extensions, Options, Prefs, SearchOutcome, SearchRequest, build_query, pick_release,
};
use mio_store::{SqliteStore, Store};
use mio_torrent::{Config as TorrentConfig, Engine, Link, Meta, PREBUFFER_BYTES};
use seeder::{Fixture, MIB, PIECE_LEN};
use serde_json::{Value, json};

const INDEX: &str = include_str!("fixtures/repo/index.json");
const ABSTRACT: &str = include_str!("fixtures/repo/sources/abstract.js");
const NYAALIKE: &str = include_str!("fixtures/repo/sources/nyaalike.js");
const HAYASE: &str = include_str!("fixtures/repo/sources/hayase.js");
const BROKEN: &str = include_str!("fixtures/repo/sources/broken.js");

const DURATION: f64 = 1440.0;
const BUDGET: u64 = 64 * MIB;
const PIECE: u64 = PIECE_LEN as u64;

fn serve(torrents: &[(String, SocketAddr)]) -> Server {
    let server = Server::start();
    let base = server.url("");
    let index = INDEX.replace("{{BASE}}", &base);
    server.route("/repo/index.json", move |_| Reply::ok(index.clone()));
    server.text("/repo/sources/abstract.js", ABSTRACT);
    server.text("/repo/sources/nyaalike.js", NYAALIKE);
    server.text("/repo/sources/hayase.js", HAYASE);
    server.text("/repo/sources/broken.js", BROKEN);
    let torrents = torrents.to_vec();
    server.route("/api/search", move |_| {
        let row = |name: String, hash: &str, magnet: String, seeders: u32, trusted: bool| {
            json!({ "name": name, "hash": hash, "magnet": magnet, "seeders": seeders, "leechers": 2, "size": 48 << 20,
                    "date": "2024-10-05T12:00:00.000Z", "trusted": trusted })
        };
        let mut rows = Vec::new();
        for (i, (hash, peer)) in torrents.iter().enumerate() {
            let n = i + 1;
            let fake = char::from(b'a' + i as u8).to_string().repeat(40);
            rows.push(row(
                format!("[Fixture] Test Show - {n:02} (1080p) [AVC]"),
                hash,
                format!("magnet:?xt=urn:btih:{hash}&dn=Test+Show+{n:02}&x.pe={peer}"),
                40,
                true,
            ));
            rows.push(row(format!("[Fixture] Test Show - {n:02} (720p)"), &fake, format!("magnet:?xt=urn:btih:{fake}"), 90, false));
        }
        Reply::ok(Value::Array(rows).to_string())
    });
    server
}

fn show() -> Show {
    serde_json::from_value(json!({
        "id": 1000, "romaji": "Test Show", "format": "TV", "status": "FINISHED", "episodes": 12, "year": 2024, "full": true,
        "mappings": { "anidb_id": 77, "thetvdb_id": 88 },
        "episode_info": {
            "1": { "anidb_eid": 7701, "tvdb_eid": 8801, "season_number": 1, "absolute_number": 1 },
            "2": { "anidb_eid": 7702, "tvdb_eid": 8802, "season_number": 1, "absolute_number": 2 },
            "3": { "anidb_eid": 7703, "tvdb_eid": 8803, "season_number": 1, "absolute_number": 3 }
        }
    }))
    .unwrap()
}

fn wait<T: Send + 'static>(start: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (tx, rx) = channel();
    start(Box::new(move |v| drop(tx.send(v))));
    rx.recv_timeout(Duration::from_secs(60))
        .expect("the callback runs")
}

fn search(ext: &Extensions, episode: u32) -> (SearchOutcome, Wanted) {
    let query = build_query(&show(), Some(episode), "1080");
    let wanted = Wanted {
        episode,
        absolute: query.absolute_episode.filter(|a| *a != episode),
        season: query.season,
        episode_count: query.episode_count,
        movie: false,
    };
    let request = SearchRequest {
        query: Some(query),
        movie: false,
        batch: true,
        prefs: Prefs {
            resolution: "1080".into(),
            seed_floor: 5,
        },
    };
    (wait(|done| ext.search(request, move |o| done(o))), wanted)
}

fn files_of(meta: &Meta) -> Vec<BatchFile> {
    meta.files
        .iter()
        .map(|f| BatchFile {
            index: f.index,
            path: f.path.clone(),
            size: f.size,
        })
        .collect()
}

fn until(what: &str, mut check: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !check() {
        assert!(Instant::now() < end, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn get(url: &str, range: &str) -> (TcpStream, String) {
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

fn expect_bytes(sock: &mut TcpStream, len: u64) {
    let mut buf = vec![0u8; len as usize];
    sock.read_exact(&mut buf).unwrap();
    for (i, b) in buf.iter().enumerate() {
        assert_eq!(*b, seeder::byte_at(i as u64), "wrong byte at {i}");
    }
}

#[test]
fn three_episodes_from_three_torrents_play_in_a_row_with_the_next_one_already_in_ram() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let fixtures: Vec<Fixture> = (1..=3)
        .map(|n| rt.block_on(Fixture::new(&format!("up-next-{n}"))).unwrap())
        .collect();
    let torrents: Vec<(String, SocketAddr)> = fixtures
        .iter()
        .map(|f| {
            (
                librqbit::torrent_from_bytes(&f.torrent_bytes)
                    .unwrap()
                    .info_hash
                    .as_string(),
                f.seeder_addr,
            )
        })
        .collect();
    let server = serve(&torrents);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
    let ext = Extensions::start(
        store,
        Options {
            runtime: Config {
                slice_limit: Duration::from_secs(5),
                ..Config::default()
            },
            ..Options::default()
        },
    );
    let link = server.url("/repo/index.json");
    wait(|done| ext.add_repository(&link, move |r| done(r))).expect("the repository loads");

    let share = PREBUFFER_BYTES.min(BUDGET / 2);
    assert_eq!(share, 20 * MIB);
    let engine = Engine::start(TorrentConfig {
        budget_bytes: BUDGET,
        keep_behind_bytes: seeder::KEEP_BEHIND,
        prebuffer_bytes: PREBUFFER_BYTES,
        dht: false,
        disable_trackers: true,
        listen: Some((Ipv4Addr::LOCALHOST, 0).into()),
        initial_peers: fixtures.iter().map(|f| f.seeder_addr).collect(),
        ..TorrentConfig::default()
    });

    let warn = |r: &mio_extensions::Release| r.hard_to_decode;
    let release_for = |episode: u32| {
        let (outcome, wanted) = search(&ext, episode);
        let picked = pick_release(&outcome.releases, Some(("Fixture", Some(1080))), warn)
            .expect("a release");
        assert_eq!(picked.resolution, Some(1080), "{}", picked.title);
        (
            Link::from_release(&picked.link, &picked.hash).expect("a link"),
            wanted,
        )
    };
    let (mut link, mut wanted) = release_for(1);
    let (tx, rx) = channel();
    engine.open(link.clone(), move |m| drop(tx.send(m)));
    let meta = rx
        .recv_timeout(Duration::from_secs(60))
        .unwrap()
        .expect("metadata");
    let file = pick_episode(&files_of(&meta), wanted).expect("episode 1's file");
    let (tx, rx) = channel();
    engine.stream(file, move |u| drop(tx.send(u)));
    let mut url = rx
        .recv_timeout(Duration::from_secs(60))
        .unwrap()
        .expect("a stream URL");
    assert_eq!(meta.info_hash, torrents[0].0);

    for episode in 1..=3u32 {
        let (mut sock, head) = get(&url, &format!("0-{}", MIB - 1));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        expect_bytes(&mut sock, MIB);
        drop(sock);
        if episode == 3 {
            break;
        }

        assert_eq!(
            next_step(true, false, false, 0.8 * DURATION - 1.0, DURATION, &[]),
            Step::Wait(1.0)
        );
        assert_eq!(
            next_step(true, false, false, 0.8 * DURATION, DURATION, &[]),
            Step::Search
        );
        let (next_link, next_wanted) = release_for(episode + 1);
        assert_eq!(
            next_link.info_hash().as_deref(),
            Some(torrents[episode as usize].0.as_str())
        );
        assert_eq!(
            next_step(true, true, false, DURATION - 91.0, DURATION, &[]),
            Step::Wait(1.0)
        );
        assert_eq!(
            next_step(true, true, false, DURATION - 90.0, DURATION, &[]),
            Step::Prebuffer
        );
        engine.set_playback_time(DURATION - 90.0, DURATION);
        let (tx, rx) = channel();
        engine.prebuffer(
            next_link.clone(),
            move |meta| pick_episode(&files_of(meta), next_wanted),
            move |r| drop(tx.send(r)),
        );
        let held = rx
            .recv_timeout(Duration::from_secs(60))
            .unwrap()
            .expect("the pre-buffer starts");
        assert_eq!(held.meta.info_hash, torrents[episode as usize].0);
        until("the first 20 MB of the next episode are in RAM", || {
            engine
                .prebuffer_stats()
                .is_some_and(|s| s.file == held.file && s.held >= share - 2 * PIECE)
        });
        let stats = engine.prebuffer_stats().unwrap();
        assert_eq!(stats.target, share);
        assert!(!stats.same_torrent);
        assert!(
            engine.ram_total() <= BUDGET,
            "{} of {BUDGET}",
            engine.ram_total()
        );
        assert_eq!(
            next_step(true, true, true, DURATION - 80.0, DURATION, &[]),
            Step::Done
        );

        let switched = Instant::now();
        let (tx, rx) = channel();
        engine.open(next_link.clone(), move |m| drop(tx.send(m)));
        let meta = rx
            .recv_timeout(Duration::from_secs(60))
            .unwrap()
            .expect("metadata");
        assert!(
            switched.elapsed() < Duration::from_secs(2),
            "opening took {:?}",
            switched.elapsed()
        );
        let file = pick_episode(&files_of(&meta), next_wanted).expect("the next episode's file");
        assert_eq!(file, held.file);
        let (tx, rx) = channel();
        engine.stream(file, move |u| drop(tx.send(u)));
        url = rx
            .recv_timeout(Duration::from_secs(60))
            .unwrap()
            .expect("a stream URL");
        assert!(
            engine.prebuffer_stats().is_none(),
            "the pre-buffer is the open torrent now"
        );

        let ram = engine.thumbnail_url().expect("the RAM route");
        let held_bytes = share - 2 * PIECE;
        let (mut sock, head) = get(&ram, &format!("0-{}", held_bytes - 1));
        assert!(
            head.starts_with("HTTP/1.1 206"),
            "episode {}: {head}",
            episode + 1
        );
        expect_bytes(&mut sock, held_bytes);
        drop(sock);
        let frame = Instant::now();
        let (mut sock, head) = get(&url, &format!("0-{}", MIB - 1));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        expect_bytes(&mut sock, MIB);
        assert!(
            frame.elapsed() < Duration::from_secs(1),
            "the first frame took {:?}",
            frame.elapsed()
        );
        assert!(
            switched.elapsed() < Duration::from_secs(5),
            "the switch took {:?}",
            switched.elapsed()
        );
        (link, wanted) = (next_link, next_wanted);
    }
    let _ = (link, wanted);
    engine.stop();
    assert_eq!(engine.ram_total(), 0);
}
