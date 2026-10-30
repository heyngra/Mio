mod common;
#[path = "../../torrent/tests/common/mod.rs"]
mod seeder;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::Duration;

use animeos_anilist::Show;
use animeos_extensions::runtime::Config;
use animeos_extensions::{Extensions, Options, Prefs, SearchOutcome, SearchRequest, SourceInfo, Status, build_query};
use animeos_store::{SqliteStore, Store};
use common::{Reply, Server};
use serde_json::{Value, json};

const INDEX: &str = include_str!("fixtures/repo/index.json");
const ABSTRACT: &str = include_str!("fixtures/repo/sources/abstract.js");
const NYAALIKE: &str = include_str!("fixtures/repo/sources/nyaalike.js");
const HAYASE: &str = include_str!("fixtures/repo/sources/hayase.js");
const BROKEN: &str = include_str!("fixtures/repo/sources/broken.js");

fn serve(seeded_hash: &str, peer: std::net::SocketAddr) -> Server {
    let server = Server::start();
    let base = server.url("");
    let index = INDEX.replace("{{BASE}}", &base);
    server.route("/repo/index.json", move |_| Reply::ok(index.clone()));
    server.text("/repo/sources/abstract.js", ABSTRACT);
    server.text("/repo/sources/nyaalike.js", NYAALIKE);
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
    rx.recv_timeout(Duration::from_secs(60)).expect("the callback runs")
}

fn load(ext: &Extensions, link: &str) -> Vec<SourceInfo> {
    let link = link.to_string();
    wait(|done| ext.add_repository(&link, move |r| done(r))).expect("the repository loads")
}

fn ask(ext: &Extensions, request: SearchRequest) -> SearchOutcome {
    wait(|done| ext.search(request, move |o| done(o)))
}

fn request(episode: u32, batch: bool) -> SearchRequest {
    SearchRequest {
        query: Some(build_query(&show(), Some(episode), "1080")),
        movie: false,
        batch,
        prefs: Prefs { resolution: "1080".into(), seed_floor: 5 },
    }
}

fn options() -> Options {
    Options { runtime: Config { slice_limit: Duration::from_secs(5), ..Config::default() }, ..Options::default() }
}

#[test]
fn a_repository_loads_and_a_query_gives_a_ranked_answer() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let fixture = rt.block_on(seeder::Fixture::new("ext-fixture")).unwrap();
    let hash = librqbit::torrent_from_bytes(&fixture.torrent_bytes).unwrap().info_hash.as_string();
    let server = serve(&hash, fixture.seeder_addr);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
    let ext = Extensions::start(store.clone(), options());

    let sources = load(&ext, &server.url("/repo/index.json"));
    let by_id = |id: &str| sources.iter().find(|s| s.id == id).unwrap_or_else(|| panic!("no source {id}"));
    assert_eq!(sources.len(), 4);
    assert_eq!(by_id("fixture-nyaa").status, Status::Ready);
    assert_eq!(by_id("fixture-hayase").status, Status::Ready);
    assert_eq!(by_id("fixture-broken").status, Status::Ready);
    assert_eq!(by_id("fixture-nzb").status, Status::Unsupported);
    assert_eq!(by_id("fixture-nyaa").values["api"], server.url("/api"));
    assert_eq!(by_id("fixture-nyaa").values["trusted"], false);
    assert!(by_id("fixture-nyaa").settings.iter().any(|s| s.key == "token" && s.secret));
    assert_eq!(by_id("fixture-hayase").values["api"], server.url("/api"));
    assert_eq!(ext.repositories(), [server.url("/repo/index.json")]);

    assert!(wait(|done| ext.validate("fixture-nyaa", move |r| done(r))).unwrap());
    assert!(wait(|done| ext.validate("fixture-hayase", move |r| done(r))).unwrap());
    assert!(!wait(|done| ext.validate("fixture-broken", move |r| done(r))).unwrap());

    let outcome = ask(&ext, request(5, false));
    assert_eq!(outcome.failures.len(), 1, "{:?}", outcome.failures);
    assert_eq!(outcome.failures[0].name, "Fixture Broken");
    assert!(outcome.failures[0].message.contains("the site is down"), "{:?}", outcome.failures);
    assert_eq!(outcome.answered, ["fixture-nyaa", "fixture-hayase"]);

    let titles: Vec<&str> = outcome.releases.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(outcome.releases.len(), 3, "{titles:?}");
    let top = &outcome.releases[0];
    assert_eq!(top.hash, hash);
    assert_eq!(top.sources, ["fixture-hayase", "fixture-nyaa"]);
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
    assert!(top.link.starts_with("magnet:?xt=urn:btih:") && top.link.contains("x.pe=127.0.0.1"), "{}", top.link);

    let before = server.hit_count("/api/search");
    let again = ask(&ext, request(5, false));
    assert_eq!(server.hit_count("/api/search"), before);
    assert_eq!(again.releases.len(), 3);

    let with_batch = ask(&ext, request(5, true));
    let batch = with_batch.releases.iter().find(|r| r.title.contains("Batch")).expect("the batch result");
    assert_eq!(batch.kind.as_deref(), Some("batch"));

    ext.set_enabled("fixture-hayase", false);
    let without = ask(&ext, request(5, false));
    assert_eq!(without.answered, ["fixture-nyaa"]);
    assert_eq!(without.releases[0].seeders, 40);
    ext.set_enabled("fixture-hayase", true);

    let hits = server.hit_count("/api/search");
    ext.set_settings("fixture-nyaa", BTreeMap::from([("token".to_string(), json!("s3cret")), ("trusted".to_string(), json!(true))]));
    let trusted = ask(&ext, request(5, false));
    assert!(server.hit_count("/api/search") > hits);
    let nyaa_only: Vec<_> = trusted.releases.iter().filter(|r| r.sources == ["fixture-nyaa"]).collect();
    assert_eq!(nyaa_only.len(), 1, "the untrusted 720p row is filtered out by this.settings.trusted");
    assert_eq!(Extensions::start(store.clone(), options()).repositories().len(), 1);

    let again = Extensions::start(store, options());
    let restored = wait(|done| again.restore(move |r| done(r), |_| {}));
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].1, Ok(4));
    assert_eq!(again.sources().iter().filter(|s| s.status == Status::Ready).count(), 3);
    assert_eq!(again.sources().iter().find(|s| s.id == "fixture-nyaa").unwrap().values["token"], "s3cret");
}
