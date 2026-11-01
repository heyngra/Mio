mod common;

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Reply, Server};
use mio_extensions::runtime::Config;
use mio_extensions::{Extensions, Options, SourceInfo, Status, UpdateReport};
use mio_store::{SqliteStore, Store};
use serde_json::{Value, json};

const INDEX: &str = include_str!("fixtures/repo/index.json");
const ABSTRACT: &str = include_str!("fixtures/repo/sources/abstract.js");
const NYAALIKE: &str = include_str!("fixtures/repo/sources/nyaalike.js");
const HAYASE: &str = include_str!("fixtures/repo/sources/hayase.js");
const BROKEN: &str = include_str!("fixtures/repo/sources/broken.js");

type Index = Arc<Mutex<Option<String>>>;

fn serve(index: &Index) -> Server {
    let server = Server::start();
    let base = server.url("");
    let text = INDEX.replace("{{BASE}}", &base);
    *index.lock().unwrap() = Some(text);
    let shared = index.clone();
    server.route("/repo/index.json", move |_| {
        match shared.lock().unwrap().clone() {
            Some(text) => Reply::ok(text),
            None => Reply::status(503),
        }
    });
    server.text("/repo/sources/abstract.js", ABSTRACT);
    server.text("/repo/sources/nyaalike.js", NYAALIKE);
    server.text("/repo/sources/hayase.js", HAYASE);
    server.text("/repo/sources/broken.js", BROKEN);
    server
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

fn wait<T: Send + 'static>(start: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (tx, rx) = channel();
    start(Box::new(move |v| drop(tx.send(v))));
    rx.recv_timeout(Duration::from_secs(60))
        .expect("the callback runs")
}

fn source<'a>(sources: &'a [SourceInfo], id: &str) -> &'a SourceInfo {
    sources
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("no source {id}"))
}

fn index_with_extra_source(base: &str) -> String {
    let mut list: Value = serde_json::from_str(&INDEX.replace("{{BASE}}", base)).unwrap();
    let mut extra = list
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "fixture-nyaa")
        .unwrap()
        .clone();
    extra["id"] = json!("fixture-nyaa-2");
    extra["name"] = json!("Fixture Nyaa 2");
    list.as_array_mut().unwrap().push(extra);
    list.to_string()
}

fn index_with_version(base: &str, id: &str, version: &str) -> String {
    let mut list: Value = serde_json::from_str(&INDEX.replace("{{BASE}}", base)).unwrap();
    for entry in list.as_array_mut().unwrap() {
        if entry["id"] == id {
            entry["version"] = json!(version);
        }
    }
    list.to_string()
}

#[test]
fn a_repository_is_named_and_counts_its_sources() {
    let index: Index = Arc::default();
    let server = serve(&index);
    let ext = Extensions::start(
        Arc::new(SqliteStore::open_in_memory().unwrap()) as Arc<dyn Store>,
        options(),
    );
    let link = server.url("/repo/index.json");
    let added = wait(|done| ext.add_repository(&link, move |r| done(r))).unwrap();

    let info = ext.repository_info();
    assert_eq!(info.len(), 1);
    assert_eq!(info[0].link, link);
    assert_eq!(info[0].name, "repo");
    assert_eq!(info[0].address, format!("{}/repo", server.addr));
    assert_eq!(info[0].sources, 4);
    assert_eq!(added.len(), 4);
    assert!(added.iter().all(|s| s.repository == link));
    assert_eq!(
        source(&added, "fixture-hayase").media.as_deref(),
        Some("sub")
    );
    assert_eq!(source(&added, "fixture-hayase").languages, ["US"]);
    assert_eq!(source(&added, "fixture-nyaa").media, None);
}

#[test]
fn checking_finds_nothing_when_the_versions_match() {
    let index: Index = Arc::default();
    let server = serve(&index);
    let ext = Extensions::start(
        Arc::new(SqliteStore::open_in_memory().unwrap()) as Arc<dyn Store>,
        options(),
    );
    wait(|done| ext.add_repository(&server.url("/repo/index.json"), move |r| done(r))).unwrap();

    let report = wait(|done| ext.check_updates(move |r| done(r)));
    assert_eq!(
        report,
        UpdateReport {
            added: 0,
            updated: 0,
            removed: 0,
            failed: vec![]
        }
    );
    assert_eq!(source(&ext.sources(), "fixture-nyaa").version, "1.0.0");
}

#[test]
fn checking_reloads_the_source_whose_version_changed() {
    let index: Index = Arc::default();
    let server = serve(&index);
    let ext = Extensions::start(
        Arc::new(SqliteStore::open_in_memory().unwrap()) as Arc<dyn Store>,
        options(),
    );
    wait(|done| ext.add_repository(&server.url("/repo/index.json"), move |r| done(r))).unwrap();

    *index.lock().unwrap() = Some(index_with_version(&server.url(""), "fixture-nyaa", "1.0.1"));
    let report = wait(|done| ext.check_updates(move |r| done(r)));
    assert_eq!(
        report,
        UpdateReport {
            added: 0,
            updated: 1,
            removed: 0,
            failed: vec![]
        }
    );
    let sources = ext.sources();
    assert_eq!(source(&sources, "fixture-nyaa").version, "1.0.1");
    assert_eq!(source(&sources, "fixture-nyaa").status, Status::Ready);
    assert_eq!(sources.len(), 4);
}

#[test]
fn checking_adds_the_sources_a_repository_gained() {
    let index: Index = Arc::default();
    let server = serve(&index);
    let ext = Extensions::start(
        Arc::new(SqliteStore::open_in_memory().unwrap()) as Arc<dyn Store>,
        options(),
    );
    wait(|done| ext.add_repository(&server.url("/repo/index.json"), move |r| done(r))).unwrap();
    assert_eq!(ext.sources().len(), 4);

    *index.lock().unwrap() = Some(index_with_extra_source(&server.url("")));
    let report = wait(|done| ext.check_updates(move |r| done(r)));
    assert_eq!(
        report,
        UpdateReport {
            added: 1,
            updated: 0,
            removed: 0,
            failed: vec![]
        }
    );
    let sources = ext.sources();
    assert_eq!(sources.len(), 5);
    assert_eq!(source(&sources, "fixture-nyaa-2").status, Status::Ready);
    assert_eq!(source(&sources, "fixture-nyaa").version, "1.0.0");
}

#[test]
fn a_repository_that_cannot_be_reached_is_reported_and_keeps_its_sources() {
    let index: Index = Arc::default();
    let server = serve(&index);
    let ext = Extensions::start(
        Arc::new(SqliteStore::open_in_memory().unwrap()) as Arc<dyn Store>,
        options(),
    );
    let link = server.url("/repo/index.json");
    wait(|done| ext.add_repository(&link, move |r| done(r))).unwrap();

    *index.lock().unwrap() = None;
    let report = wait(|done| ext.check_updates(move |r| done(r)));
    assert_eq!(
        report,
        UpdateReport {
            added: 0,
            updated: 0,
            removed: 0,
            failed: vec![link.clone()]
        }
    );
    assert_eq!(ext.repositories(), [link]);
    let sources = ext.sources();
    assert_eq!(sources.len(), 4);
    assert_eq!(source(&sources, "fixture-nyaa").version, "1.0.0");
    assert_eq!(source(&sources, "fixture-nyaa").status, Status::Ready);
}

#[test]
fn offline_restore_uses_the_cached_index_and_code() {
    let index: Index = Arc::default();
    let server = serve(&index);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
    let link = server.url("/repo/index.json");
    let first = Extensions::start(store.clone(), options());
    wait(|done| first.add_repository(&link, move |r| done(r))).unwrap();

    *index.lock().unwrap() = None;
    let again = Extensions::start(store, options());
    let restored = wait(|done| again.restore(move |r| done(r), |_| {}));
    assert_eq!(restored, vec![(link.clone(), Ok(4))]);
    let info = again.repository_info();
    assert_eq!((info[0].name.as_str(), info[0].sources), ("repo", 4));
    assert_eq!(
        again
            .sources()
            .iter()
            .filter(|s| s.status == Status::Ready)
            .count(),
        3
    );
}

fn index_without(base: &str, id: &str) -> String {
    let mut list: Value = serde_json::from_str(&INDEX.replace("{{BASE}}", base)).unwrap();
    list.as_array_mut().unwrap().retain(|e| e["id"] != id);
    list.to_string()
}

#[test]
fn checking_takes_out_the_sources_a_repository_dropped() {
    let index: Index = Arc::default();
    let server = serve(&index);
    let ext = Extensions::start(
        Arc::new(SqliteStore::open_in_memory().unwrap()) as Arc<dyn Store>,
        options(),
    );
    wait(|done| ext.add_repository(&server.url("/repo/index.json"), move |r| done(r))).unwrap();

    *index.lock().unwrap() = Some(index_without(&server.url(""), "fixture-hayase"));
    let report = wait(|done| ext.check_updates(move |r| done(r)));
    assert_eq!(
        report,
        UpdateReport {
            added: 0,
            updated: 0,
            removed: 1,
            failed: vec![]
        }
    );
    let sources = ext.sources();
    assert_eq!(sources.len(), 3);
    assert!(sources.iter().all(|s| s.id != "fixture-hayase"));
    assert_eq!(ext.repository_info()[0].sources, 3);
}

#[test]
fn restore_shows_the_stored_sources_before_asking_the_repository() {
    let index: Index = Arc::default();
    let server = serve(&index);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
    let link = server.url("/repo/index.json");
    let first = Extensions::start(store.clone(), options());
    wait(|done| first.add_repository(&link, move |r| done(r))).unwrap();

    *index.lock().unwrap() = Some(index_without(&server.url(""), "fixture-hayase"));
    let hits = server.hit_count("/repo/index.json");
    let again = Extensions::start(store, options());
    let (cached_tx, cached_rx) = channel();
    let (done_tx, done_rx) = channel();
    let probe = again.clone();
    let counter = Arc::new(server);
    let seen = counter.clone();
    again.restore(
        move |r| {
            let ready = probe
                .sources()
                .iter()
                .filter(|s| s.status == Status::Ready)
                .count();
            drop(cached_tx.send((r, seen.hit_count("/repo/index.json"), ready)));
        },
        move |r| drop(done_tx.send(r)),
    );
    let (restored, asked, ready) = cached_rx.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!(restored, vec![(link.clone(), Ok(4))]);
    assert_eq!(asked, hits, "the first pass reads the store only");
    assert_eq!(ready, 3);

    let report = done_rx.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!(
        report,
        UpdateReport {
            added: 0,
            updated: 0,
            removed: 1,
            failed: vec![]
        }
    );
    assert!(again.sources().iter().all(|s| s.id != "fixture-hayase"));
    assert!(counter.hit_count("/repo/index.json") > hits);
}
