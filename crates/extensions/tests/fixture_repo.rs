mod common;
#[path = "../../torrent/tests/common/mod.rs"]
mod seeder;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::Duration;

use common::{Reply, Server};
use mio_anilist::Show;
use mio_extensions::runtime::Config;
use mio_extensions::{
    Extensions, HostState, Options, Prefs, SearchOutcome, SearchRequest, SourceInfo, Status,
    build_query,
};
use mio_store::{MemoryStore, Store};
use serde_json::{Value, json};

const INDEX: &str = include_str!("fixtures/repo/index.json");
const ABSTRACT: &str = include_str!("fixtures/repo/sources/abstract.js");
const SEARCH_SOURCE: &str = include_str!("fixtures/repo/sources/search.js");
const HAYASE: &str = include_str!("fixtures/repo/sources/hayase.js");
const BROKEN: &str = include_str!("fixtures/repo/sources/broken.js");

fn serve(seeded_hash: &str, peer: std::net::SocketAddr) -> Server {
    let server = Server::start();
    let base = server.url("");
    let index = INDEX.replace("{{BASE}}", &base);
    server.route("/repo/index.json", move |_| Reply::ok(index.clone()));
    server.text("/repo/sources/abstract.js", ABSTRACT);
    server.text("/repo/sources/search.js", SEARCH_SOURCE);
    server.text("/repo/sources/hayase.js", HAYASE);
    server.text("/repo/sources/broken.js", BROKEN);

    let seeded = seeded_hash.to_string();
    let magnet = format!("magnet:?xt=urn:btih:{seeded}&dn=Test+Show+05&x.pe={peer}");
    server.route("/api/search", move |request| {
        let row = |name: &str, hash: &str, magnet: &str, seeders: u32, trusted: bool| {
            json!({ "name": name, "hash": hash, "magnet": magnet, "seeders": seeders, "leechers": 2, "size": 48 << 20,
                    "date": "2024-10-05T12:00:00.000Z", "trusted": trusted })
        };
        let fake = |c: char| c.to_string().repeat(40);
        let rows = vec![
            row("[Fixture] Test Show - 05 (1080p) [AVC]", &seeded, &magnet, 40, true),
            row("[Fixture] Test Show - 05 (720p)", &fake('a'), &format!("magnet:?xt=urn:btih:{}", fake('a')), 90, false),
            row("[Fixture] Test Show - 05 (1080p HEVC 10-bit)", &fake('b'), &format!("magnet:?xt=urn:btih:{}", fake('b')), 40, true),
            row("[Fixture] Test Show - 06 (1080p)", &fake('c'), &format!("magnet:?xt=urn:btih:{}", fake('c')), 99, true),
            row("[Fixture] Test Show - 01-12 Batch (1080p)", &fake('d'), &format!("magnet:?xt=urn:btih:{}", fake('d')), 7, true),
        ];
        let _ = request;
        Reply::ok(Value::Array(rows).to_string())
    });
    server
}

fn show() -> Show {
    serde_json::from_value(json!({
        "id": 1000, "romaji": "Test Show", "format": "TV", "status": "FINISHED", "episodes": 12, "year": 2024, "full": true,
        "mappings": { "anidb_id": 77, "thetvdb_id": 88 },
        "episode_info": { "5": { "anidb_eid": 7705, "tvdb_eid": 8805, "season_number": 1, "absolute_number": 5 } }
    }))
    .unwrap()
}

fn wait<T: Send + 'static>(start: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (tx, rx) = channel();
    start(Box::new(move |v| drop(tx.send(v))));
    rx.recv_timeout(Duration::from_secs(60))
        .expect("the callback runs")
}

fn load(ext: &Extensions, link: &str) -> Vec<SourceInfo> {
    let link = link.to_string();
    wait(|done| ext.add_repository(&link, done)).expect("the repository loads")
}

fn confirm(ext: &Extensions, sources: &[SourceInfo]) {
    for source in sources {
        ext.confirm_hosts(&source.id);
        for host in source.hosts.iter().filter(|h| h.local) {
            ext.allow_host(&source.id, &host.host);
        }
    }
}

fn ask(ext: &Extensions, request: SearchRequest) -> SearchOutcome {
    wait(|done| ext.search(request, done))
}

fn request(episode: u32, batch: bool) -> SearchRequest {
    SearchRequest {
        query: Some(build_query(&show(), Some(episode), "1080")),
        movie: false,
        batch,
        prefs: Prefs {
            resolution: "1080".into(),
            seed_floor: 5,
        },
    }
}

fn options() -> Options {
    Options {
        runtime: Config {
            slice_limit: Duration::from_secs(5),
            ..Config::default()
        },
        ..Options::default()
    }
}

#[test]
fn a_repository_loads_and_a_query_gives_a_ranked_answer() {
    let hash = "0123456789abcdef0123456789abcdef01234567".to_string();
    let server = serve(&hash, std::net::SocketAddr::from(([127, 0, 0, 1], 1)));
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let ext = Extensions::start(store.clone(), options());

    let sources = load(&ext, &server.url("/repo/index.json"));
    let by_id = |id: &str| {
        sources
            .iter()
            .find(|s| s.id == id)
            .unwrap_or_else(|| panic!("no source {id}"))
    };
    assert_eq!(sources.len(), 4);
    assert_eq!(by_id("fixture-search").status, Status::Ready);
    assert_eq!(by_id("fixture-hayase").status, Status::Ready);
    assert_eq!(by_id("fixture-broken").status, Status::Ready);
    assert_eq!(by_id("fixture-nzb").status, Status::Unsupported);
    assert_eq!(by_id("fixture-search").values["api"], server.url("/api"));
    assert_eq!(by_id("fixture-search").values["trusted"], false);
    assert!(
        by_id("fixture-search")
            .settings
            .iter()
            .any(|s| s.key == "token" && s.secret)
    );
    assert_eq!(by_id("fixture-hayase").values["api"], server.url("/api"));
    assert_eq!(ext.repositories(), [server.url("/repo/index.json")]);

    let search = by_id("fixture-search");
    assert!(!search.hosts_confirmed);
    assert!(search.hosts_pending());
    assert!(
        search
            .hosts
            .iter()
            .any(|h| h.host == "127.0.0.1" && h.local && h.state == HostState::Proposed),
        "{:?}",
        search.hosts
    );
    let unconfirmed = ask(&ext, request(5, false));
    assert!(unconfirmed.releases.is_empty() && unconfirmed.failures.is_empty());
    confirm(&ext, &sources);
    let search = ext
        .sources()
        .into_iter()
        .find(|s| s.id == "fixture-search")
        .unwrap();
    assert!(search.hosts_confirmed && !search.hosts_pending());

    assert!(wait(|done| ext.validate("fixture-search", done)).unwrap());
    assert!(wait(|done| ext.validate("fixture-hayase", done)).unwrap());
    assert!(!wait(|done| ext.validate("fixture-broken", done)).unwrap());

    let outcome = ask(&ext, request(5, false));
    assert_eq!(outcome.failures.len(), 1, "{:?}", outcome.failures);
    assert_eq!(outcome.failures[0].name, "Fixture Broken");
    assert!(
        outcome.failures[0].message.contains("the site is down"),
        "{:?}",
        outcome.failures
    );
    assert_eq!(outcome.answered, ["fixture-search", "fixture-hayase"]);

    let titles: Vec<&str> = outcome.releases.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(outcome.releases.len(), 3, "{titles:?}");
    let top = &outcome.releases[0];
    assert_eq!(top.hash, hash);
    assert_eq!(top.sources, ["fixture-hayase", "fixture-search"]);
    assert_eq!(top.seeders, 50);
    assert_eq!(top.resolution, Some(1080));
    assert_eq!(top.group.as_deref(), Some("Fixture"));
    assert!(top.best, "the top 1080p result with enough seeders is Best");
    assert_eq!(top.size, 48 << 20);
    assert_eq!(outcome.releases[1].resolution, Some(1080));
    assert!(outcome.releases[1].hard_to_decode, "HEVC 10-bit is flagged");
    assert_eq!(outcome.releases[1].tags, ["10-bit", "HEVC"]);
    assert_eq!(outcome.releases[2].resolution, Some(720));
    assert_eq!(outcome.releases.iter().filter(|r| r.best).count(), 1);
    assert!(
        top.link.starts_with("magnet:?xt=urn:btih:") && top.link.contains("x.pe=127.0.0.1"),
        "{}",
        top.link
    );

    let before = server.hit_count("/api/search");
    let again = ask(&ext, request(5, false));
    assert_eq!(server.hit_count("/api/search"), before);
    assert_eq!(again.releases.len(), 3);

    let with_batch = ask(&ext, request(5, true));
    let batch = with_batch
        .releases
        .iter()
        .find(|r| r.title.contains("Batch"))
        .expect("the batch result");
    assert_eq!(batch.kind.as_deref(), Some("batch"));

    ext.set_enabled("fixture-hayase", false);
    let without = ask(&ext, request(5, false));
    assert_eq!(without.answered, ["fixture-search"]);
    assert_eq!(without.releases[0].seeders, 40);
    ext.set_enabled("fixture-hayase", true);

    let hits = server.hit_count("/api/search");
    ext.set_settings(
        "fixture-search",
        BTreeMap::from([
            ("token".to_string(), json!("s3cret")),
            ("trusted".to_string(), json!(true)),
        ]),
    );
    let trusted = ask(&ext, request(5, false));
    assert!(server.hit_count("/api/search") > hits);
    let search_only: Vec<_> = trusted
        .releases
        .iter()
        .filter(|r| r.sources == ["fixture-search"])
        .collect();
    assert_eq!(
        search_only.len(),
        1,
        "the untrusted 720p row is filtered out by this.settings.trusted"
    );
    assert_eq!(
        Extensions::start(store.clone(), options())
            .repositories()
            .len(),
        1
    );

    ext.set_settings(
        "fixture-search",
        BTreeMap::from([
            ("token".to_string(), json!("s3cret")),
            ("trusted".to_string(), json!(false)),
        ]),
    );
    let saved = store
        .setting("ext.settings.fixture-search")
        .unwrap()
        .unwrap();
    assert!(
        saved.contains("s3cret") && !saved.contains("trusted"),
        "{saved}"
    );

    let again = Extensions::start(store.clone(), options());
    let restored = wait(|done| again.restore(done, |_| {}));
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].1, Ok(4));
    assert_eq!(
        again
            .sources()
            .iter()
            .filter(|s| s.status == Status::Ready)
            .count(),
        3
    );
    assert_eq!(
        again
            .sources()
            .iter()
            .find(|s| s.id == "fixture-search")
            .unwrap()
            .values["token"],
        "s3cret"
    );
    again.remove_repository(&server.url("/repo/index.json"));
    assert_eq!(store.setting("ext.settings.fixture-search").unwrap(), None);
    assert_eq!(store.setting("ext.hosts.fixture-search").unwrap(), None);
}

#[test]
fn a_pick_opens_finds_its_file_and_plays_under_the_episode_key() {
    use mio_core::batch::{BatchFile, Wanted, pick_episode};
    use mio_core::media::MediaKey;
    use mio_extensions::choose;
    use mio_store::AliasStore;
    use mio_store::WatchRecord;
    use mio_torrent::{Config as TorrentConfig, Engine, Link};

    let rt = tokio::runtime::Runtime::new().unwrap();
    let fixture = rt
        .block_on(seeder::Fixture::sized("m4-play", seeder::MIB))
        .unwrap();
    let hash = librqbit::torrent_from_bytes(&fixture.torrent_bytes)
        .unwrap()
        .info_hash
        .as_string();
    let server = serve(&hash, fixture.seeder_addr);
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let ext = Extensions::start(store.clone(), options());
    let sources = load(&ext, &server.url("/repo/index.json"));
    confirm(&ext, &sources);

    let first = ask(&ext, request(5, false)).releases;
    let warn = |r: &mio_extensions::Release| r.hard_to_decode;
    let picked = choose(&first, None, warn).expect("a release");
    assert_eq!(first[picked].hash, hash);
    assert!(first[picked].best);

    let group = first[picked].group.clone().unwrap();
    let again = ask(&ext, request(6, false)).releases;
    let next = choose(
        &again,
        Some((group.as_str(), first[picked].resolution)),
        warn,
    )
    .expect("a release");
    assert!(again[next].title.contains("06"), "{}", again[next].title);
    assert!(!again[next].hard_to_decode);
    let stutter = ask(&ext, request(5, false)).releases;
    let only_stutter: Vec<_> = stutter.into_iter().filter(|r| r.hard_to_decode).collect();
    let last_resort = choose(&only_stutter, None, warn).expect("a release that may stutter");
    assert!(only_stutter[last_resort].seeders > 0);

    let engine = Engine::start(TorrentConfig {
        budget_bytes: seeder::BUDGET,
        keep_behind_bytes: seeder::KEEP_BEHIND,
        dht: false,
        disable_trackers: true,
        listen: Some((std::net::Ipv4Addr::LOCALHOST, 0).into()),
        initial_peers: vec![fixture.seeder_addr],
        ..TorrentConfig::default()
    });
    let link = Link::from_release(&first[picked].link, &first[picked].hash).expect("a link");
    let (tx, rx) = channel();
    engine.open(link, move |m| drop(tx.send(m)));
    let meta = rx
        .recv_timeout(Duration::from_secs(60))
        .unwrap()
        .expect("metadata");
    let files: Vec<BatchFile> = meta
        .files
        .iter()
        .map(|f| BatchFile {
            index: f.index,
            path: f.path.clone(),
            size: f.size,
        })
        .collect();
    let wanted = Wanted {
        episode: 5,
        absolute: Some(5),
        season: Some(1),
        episode_count: Some(12),
        movie: false,
    };
    let file = pick_episode(&files, wanted).expect("the episode's file");
    assert_eq!(files[file].path, "episode.mkv");
    let batch: Vec<BatchFile> = (1..=12)
        .map(|n| BatchFile {
            index: n - 1,
            path: format!("Test Show/[Fixture] Test Show - {n:02} (1080p).mkv"),
            size: 1,
        })
        .collect();
    assert_eq!(pick_episode(&batch, wanted), Some(4));
    assert_eq!(
        pick_episode(
            &batch,
            Wanted {
                episode: 13,
                absolute: None,
                ..wanted
            }
        ),
        None
    );

    let (tx, rx) = channel();
    engine.stream(file, move |u| drop(tx.send(u)));
    let url = rx
        .recv_timeout(Duration::from_secs(60))
        .unwrap()
        .expect("a stream URL");
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    engine.stop();

    let episode = MediaKey::al(1000, 5);
    let file_key = MediaKey::torrent(&meta.info_hash, file);
    let aliased = AliasStore::new(store.clone());
    assert!(aliased.set_aliases([(file_key.clone(), episode.clone())]));
    let record = |key: &MediaKey| WatchRecord {
        key: key.clone(),
        title: "Test Show".into(),
        position: 600.0,
        duration: 1400.0,
        updated_at: 1,
    };
    aliased.save_watch(&record(&file_key)).unwrap();
    assert_eq!(
        store
            .watch(&episode)
            .unwrap()
            .expect("saved under al:")
            .position,
        600.0
    );
    assert!(
        store.watch(&file_key).unwrap().is_none(),
        "nothing is kept under bt:"
    );
    assert_eq!(aliased.watch(&file_key).unwrap().unwrap().position, 600.0);
    assert_eq!(aliased.watch(&episode).unwrap().unwrap().position, 600.0);
}

#[test]
fn a_batch_streams_the_file_of_the_episode() {
    use mio_core::batch::{BatchFile, Wanted, pick_episode};
    use mio_torrent::{Config as TorrentConfig, Engine, Link};
    use std::io::{Read, Write};

    let rt = tokio::runtime::Runtime::new().unwrap();
    let fixture = rt.block_on(seeder::Fixture::batch("m4-batch", 5)).unwrap();
    let hash = librqbit::torrent_from_bytes(&fixture.torrent_bytes)
        .unwrap()
        .info_hash
        .as_string();
    let engine = Engine::start(TorrentConfig {
        budget_bytes: seeder::BUDGET,
        keep_behind_bytes: seeder::KEEP_BEHIND,
        dht: false,
        disable_trackers: true,
        listen: Some((std::net::Ipv4Addr::LOCALHOST, 0).into()),
        initial_peers: vec![fixture.seeder_addr],
        ..TorrentConfig::default()
    });
    let (tx, rx) = channel();
    engine.open(
        Link::Magnet(format!(
            "magnet:?xt=urn:btih:{hash}&x.pe={}",
            fixture.seeder_addr
        )),
        move |m| drop(tx.send(m)),
    );
    let meta = rx
        .recv_timeout(Duration::from_secs(60))
        .unwrap()
        .expect("metadata");
    assert_eq!(meta.videos().count(), 5);
    let files: Vec<BatchFile> = meta
        .files
        .iter()
        .map(|f| BatchFile {
            index: f.index,
            path: f.path.clone(),
            size: f.size,
        })
        .collect();
    let wanted = Wanted {
        episode: 3,
        absolute: None,
        season: Some(1),
        episode_count: Some(5),
        movie: false,
    };
    let file = pick_episode(&files, wanted).expect("episode 3 is in the batch");
    let picked = files.iter().find(|f| f.index == file).unwrap();
    assert!(picked.path.contains("Test Show - 03"), "{}", picked.path);

    let (tx, rx) = channel();
    engine.stream(file, move |u| drop(tx.send(u)));
    let url = rx
        .recv_timeout(Duration::from_secs(60))
        .unwrap()
        .expect("a stream URL");
    let rest = url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').unwrap();
    let mut socket = std::net::TcpStream::connect(host).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    write!(
        socket,
        "GET /{path} HTTP/1.1\r\nHost: {host}\r\nRange: bytes=0-15\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut reply = Vec::new();
    let split = loop {
        let mut chunk = [0u8; 4096];
        let n = socket.read(&mut chunk).unwrap();
        assert!(
            n > 0,
            "the stream closed early: {}",
            String::from_utf8_lossy(&reply)
        );
        reply.extend_from_slice(&chunk[..n]);
        if let Some(split) = reply.windows(4).position(|w| w == b"\r\n\r\n")
            && reply.len() >= split + 4 + 16
        {
            break split;
        }
    };
    let head = String::from_utf8_lossy(&reply[..split]).to_lowercase();
    assert!(head.starts_with("http/1.1 206"), "{head}");
    assert!(head.contains(&format!("/{}", 5 * seeder::MIB)), "{head}");
    let body = &reply[split + 4..];
    let expected: Vec<u8> = (0..16).map(seeder::byte_at).collect();
    assert_eq!(&body[..16], expected.as_slice());
    engine.stop();
}
