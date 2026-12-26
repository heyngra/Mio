mod common;

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Reply, Server};
use mio_extensions::runtime::Config;
use mio_extensions::{Extensions, Options, SourceInfo, Status, UpdateReport};
use mio_store::{MemoryStore, Store};
use serde_json::{Value, json};

const INDEX: &str = include_str!("fixtures/repo/index.json");
const ABSTRACT: &str = include_str!("fixtures/repo/sources/abstract.js");
const SEARCH_SOURCE: &str = include_str!("fixtures/repo/sources/search.js");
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
    server.text("/repo/sources/search.js", SEARCH_SOURCE);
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
        .find(|e| e["id"] == "fixture-search")
        .unwrap()
        .clone();
    extra["id"] = json!("fixture-search-2");
    extra["name"] = json!("Fixture Search 2");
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
    let ext = Extensions::start(Arc::new(MemoryStore::new()) as Arc<dyn Store>, options());
    let link = server.url("/repo/index.json");
    let added = wait(|done| ext.add_repository(&link, done)).unwrap();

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
    assert_eq!(source(&added, "fixture-search").media, None);
}

#[test]
fn checking_finds_nothing_when_the_versions_match() {
    let index: Index = Arc::default();
    let server = serve(&index);
    let ext = Extensions::start(Arc::new(MemoryStore::new()) as Arc<dyn Store>, options());
    wait(|done| ext.add_repository(&server.url("/repo/index.json"), done)).unwrap();

    let report = wait(|done| ext.check_updates(done));
    assert_eq!(
        report,
        UpdateReport {
            added: 0,
            updated: 0,
            removed: 0,
            failed: vec![],
            source_failures: vec![]
        }
    );
    assert_eq!(source(&ext.sources(), "fixture-search").version, "1.0.0");
}

#[test]
fn checking_reloads_the_source_whose_version_changed() {
    let index: Index = Arc::default();
    let server = serve(&index);
    let ext = Extensions::start(Arc::new(MemoryStore::new()) as Arc<dyn Store>, options());
    wait(|done| ext.add_repository(&server.url("/repo/index.json"), done)).unwrap();

    *index.lock().unwrap() = Some(index_with_version(
        &server.url(""),
        "fixture-search",
        "1.0.1",
    ));
    let report = wait(|done| ext.check_updates(done));
    assert_eq!(
        report,
        UpdateReport {
            added: 0,
            updated: 1,
            removed: 0,
            failed: vec![],
            source_failures: vec![]
        }
    );
    let sources = ext.sources();
    assert_eq!(source(&sources, "fixture-search").version, "1.0.1");
    assert_eq!(source(&sources, "fixture-search").status, Status::Ready);
    assert_eq!(sources.len(), 4);
}

#[test]
fn checking_adds_the_sources_a_repository_gained() {
    let index: Index = Arc::default();
    let server = serve(&index);
    let ext = Extensions::start(Arc::new(MemoryStore::new()) as Arc<dyn Store>, options());
    wait(|done| ext.add_repository(&server.url("/repo/index.json"), done)).unwrap();
    assert_eq!(ext.sources().len(), 4);

    *index.lock().unwrap() = Some(index_with_extra_source(&server.url("")));
    let report = wait(|done| ext.check_updates(done));
    assert_eq!(
        report,
        UpdateReport {
            added: 1,
            updated: 0,
            removed: 0,
            failed: vec![],
            source_failures: vec![]
        }
    );
    let sources = ext.sources();
    assert_eq!(sources.len(), 5);
    assert_eq!(source(&sources, "fixture-search-2").status, Status::Ready);
    assert_eq!(source(&sources, "fixture-search").version, "1.0.0");
}

#[test]
fn a_repository_that_cannot_be_reached_is_reported_and_keeps_its_sources() {
    let index: Index = Arc::default();
    let server = serve(&index);
    let ext = Extensions::start(Arc::new(MemoryStore::new()) as Arc<dyn Store>, options());
    let link = server.url("/repo/index.json");
    wait(|done| ext.add_repository(&link, done)).unwrap();

    *index.lock().unwrap() = None;
    let report = wait(|done| ext.check_updates(done));
    assert_eq!((report.added, report.updated, report.removed), (0, 0, 0));
    assert!(report.source_failures.is_empty());
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].link, link);
    assert!(report.failed[0].message.contains("could not fetch"));
    assert_eq!(ext.repositories(), [link]);
    let sources = ext.sources();
    assert_eq!(sources.len(), 4);
    assert_eq!(source(&sources, "fixture-search").version, "1.0.0");
    assert_eq!(source(&sources, "fixture-search").status, Status::Ready);
}

#[test]
fn offline_restore_uses_the_cached_index_and_code() {
    let index: Index = Arc::default();
    let server = serve(&index);
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let link = server.url("/repo/index.json");
    let first = Extensions::start(store.clone(), options());
    wait(|done| first.add_repository(&link, done)).unwrap();

    *index.lock().unwrap() = None;
    let again = Extensions::start(store, options());
    let restored = wait(|done| again.restore(done, |_| {}));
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
    let ext = Extensions::start(Arc::new(MemoryStore::new()) as Arc<dyn Store>, options());
    wait(|done| ext.add_repository(&server.url("/repo/index.json"), done)).unwrap();

    *index.lock().unwrap() = Some(index_without(&server.url(""), "fixture-hayase"));
    let report = wait(|done| ext.check_updates(done));
    assert_eq!(
        report,
        UpdateReport {
            added: 0,
            updated: 0,
            removed: 1,
            failed: vec![],
            source_failures: vec![]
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
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let link = server.url("/repo/index.json");
    let first = Extensions::start(store.clone(), options());
    wait(|done| first.add_repository(&link, done)).unwrap();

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
            failed: vec![],
            source_failures: vec![]
        }
    );
    assert!(again.sources().iter().all(|s| s.id != "fixture-hayase"));
    assert!(counter.hit_count("/repo/index.json") > hits);
}

fn sample_source(id: &str, version: &str, main: &str) -> Value {
    json!({
        "id": id,
        "name": id,
        "version": version,
        "main": main,
        "settings": [{"type":"text", "key":"title", "default": version}]
    })
}

#[test]
fn an_unavailable_linked_index_keeps_its_sources_settings_and_host_approval() {
    let server = Server::start();
    let link = server.url("/index.json");
    server.text(
        "/index.json",
        r#"[{"main":"/first.json"},{"main":"/second.json"}]"#,
    );
    server.text(
        "/first.json",
        &sample_source("first", "1", "/good.js").to_string(),
    );
    server.text(
        "/second.json",
        &sample_source("second", "1", "/good.js").to_string(),
    );
    server.text("/good.js", "export default { validate(){ return true } }");
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let ext = Extensions::start(store.clone(), options());
    wait(|done| ext.add_repository(&link, done)).unwrap();
    ext.set_enabled("second", false);
    ext.set_settings("second", [("title".into(), json!("my title"))].into());
    ext.allow_host("second", "fixture.test");

    server.route("/second.json", |_| Reply::status(503));
    let report = wait(|done| ext.check_updates(done));
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].link, link);
    assert_eq!(report.removed, 0);
    let sources = ext.sources();
    let old = source(&sources, "second");
    assert!(!old.enabled);
    assert_eq!(old.values["title"], "my title");
    assert!(old.hosts_confirmed);

    let restored = Extensions::start(store, options());
    let _ = wait(|done| restored.restore(done, |_| {}));
    assert_eq!(source(&restored.sources(), "second").version, "1");
}

#[test]
fn a_failed_replacement_keeps_the_installed_bundle_and_settings_across_restart() {
    let server = Server::start();
    let link = server.url("/index.json");
    server.text(
        "/index.json",
        &sample_source("working", "1", "/good.js").to_string(),
    );
    server.text("/good.js", "export default { validate(){ return true } }");
    server.text("/bad.js", "throw new Error('replacement failed');");
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let ext = Extensions::start(store.clone(), options());
    wait(|done| ext.add_repository(&link, done)).unwrap();

    for path in ["/missing.js", "/bad.js"] {
        server.text(
            "/index.json",
            &sample_source("working", "2", path).to_string(),
        );
        let report = wait(|done| ext.check_updates(done));
        assert_eq!(report.updated, 0);
        assert_eq!(report.source_failures.len(), 1);
        assert_eq!(report.source_failures[0].source, "working");
        let sources = ext.sources();
        let installed = source(&sources, "working");
        assert_eq!(installed.version, "1");
        assert_eq!(installed.status, Status::Ready);
        assert_eq!(installed.values["title"], "1");
        assert!(wait(|done| ext.validate("working", done)).unwrap());
    }

    server.route("/good.js", |_| Reply::status(404));
    let restored = Extensions::start(store, options());
    let _ = wait(|done| restored.restore(done, |_| {}));
    let sources = restored.sources();
    assert_eq!(source(&sources, "working").version, "1");
    assert!(wait(|done| restored.validate("working", done)).unwrap());
}

#[test]
fn source_downloads_use_a_bounded_number_of_workers() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let server = Server::start();
    let active = Arc::new(AtomicUsize::new(0));
    let maximum = Arc::new(AtomicUsize::new(0));
    let peak = maximum.clone();
    server.route("/source.js", move |_| {
        peak.fetch_max(active.fetch_add(1, Ordering::AcqRel) + 1, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(50));
        active.fetch_sub(1, Ordering::AcqRel);
        Reply::ok("export default { validate(){ return true } }")
    });
    let configs: Vec<_> = (0..9)
        .map(|i| sample_source(&format!("source-{i}"), "1", "/source.js"))
        .collect();
    server.text("/index.json", &json!(configs).to_string());
    let ext = Extensions::start(Arc::new(MemoryStore::new()), options());
    let result = wait(|done| ext.add_repository(&server.url("/index.json"), done)).unwrap();
    assert!(result.iter().all(|s| s.status == Status::Ready));
    assert_eq!(server.hit_count("/source.js"), 9);
    assert!(maximum.load(Ordering::Relaxed) <= 4);
}
