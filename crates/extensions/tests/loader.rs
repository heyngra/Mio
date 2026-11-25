mod common;

use std::sync::Arc;

use common::Server;
use mio_extensions::http::Http;
use mio_extensions::loader::{Hosts, Loader};
use mio_store::{MemoryStore, Store};

fn hosts(base: &str) -> Hosts {
    Hosts {
        raw_github: format!("{base}/raw"),
        jsdelivr: format!("{base}/jsd"),
        unpkg: format!("{base}/unpkg"),
        esm: format!("{base}/esm"),
    }
}

fn loader(store: &Arc<dyn Store>, base: &str) -> Loader {
    Loader {
        http: Http::default(),
        hosts: hosts(base),
        store: store.clone(),
    }
}

fn store() -> Arc<dyn Store> {
    Arc::new(MemoryStore::new())
}

fn repository(server: &Server, version: &str) {
    let base = server.url("");
    server.text(
        "/raw/u/r/HEAD/repo/index.json",
        &format!(
            r#"[{{"main":"gh:u/r/repo/a"}},{{"main":"npm:shirupkg"}},{{"main":"{base}/plain"}}]"#
        ),
    );
    server.text(
        "/raw/u/r/HEAD/repo/a/index.json",
        &format!(r#"[{{"id":"a","name":"A","version":"{version}","main":"sources/a","update":"gh:u/r/repo/a","type":"torrent",
            "settings":[{{"type":"toggle","key":"t","label":"T"}}]}}]"#),
    );
    server.text(
        "/raw/u/r/HEAD/repo/a/sources/a.js",
        &format!("import dep from './dep.js'; import cdn from '{base}/cdn/lib.js'; export default {{ v: '{version}', dep, cdn }}"),
    );
    server.text(
        "/raw/u/r/HEAD/repo/a/sources/dep.js",
        "export default 'dep'",
    );
    server.text("/cdn/lib.js", "export default 'cdn'");

    server.text(
        "/unpkg/shirupkg/index.json",
        r#"[{"id":"n","name":"N","version":"2.0.0","main":"main.js","update":"npm:shirupkg","type":"torrent"}]"#,
    );
    server.text(
        "/unpkg/shirupkg/main.js",
        "export default { from: 'unpkg' }",
    );

    server.text(
        "/plain/index.json",
        &format!(r#"[{{"id":"h","name":"H","version":"1","type":"torrent","code":["{base}/plain/dead.js","{base}/plain/h.js"],
            "update":"{base}/plain/index.json","options":{{"q":{{"type":"string","description":"d","default":"1080"}}}}}},
            {{"id":"z","name":"Z","version":"1","type":"nzb","code":"{base}/plain/z.js","update":"{base}/plain/index.json"}}]"#),
    );
    server.text("/plain/h.js", "export default { from: 'plain' }");
}

#[test]
fn both_manifest_formats_and_all_three_main_forms_load() {
    let server = Server::start();
    repository(&server, "1.0.0");
    let store = store();
    let loader = loader(&store, &server.url(""));

    let sources = loader.sources("gh:u/r/repo").unwrap();
    let ids: Vec<&str> = sources.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["a", "n", "h", "z"]);
    assert!(!sources[3].supported());
    assert_eq!(sources[0].settings.len(), 1);
    assert_eq!(sources[2].settings[0].key, "q");

    let a = loader.bundle(&sources[0]).unwrap();
    assert!(
        a.entry.ends_with("/raw/u/r/HEAD/repo/a/sources/a.js"),
        "{}",
        a.entry
    );
    assert_eq!(a.modules.len(), 3);
    assert!(
        a.modules
            .keys()
            .any(|u| u.ends_with("/repo/a/sources/dep.js"))
    );
    assert!(a.modules.keys().any(|u| u.ends_with("/cdn/lib.js")));
    let n = loader.bundle(&sources[1]).unwrap();
    assert!(n.entry.contains("/unpkg/shirupkg/main.js"), "{}", n.entry);
    assert_eq!(server.hit_count("/jsd/npm/shirupkg/main.js"), 1);
    let h = loader.bundle(&sources[2]).unwrap();
    assert!(h.entry.ends_with("/plain/h.js"));
    assert_eq!(server.hit_count("/plain/dead.js"), 1);
}

#[test]
fn code_reaches_the_local_network_only_on_the_repository_host() {
    let server = Server::start();
    let base = server.url("");
    let other = base.replace("127.0.0.1", "localhost");
    server.text(
        "/p/index.json",
        &format!(r#"[{{"id":"x","name":"X","version":"1","code":"{base}/p/main.js","update":"{base}/p/index.json"}}]"#),
    );
    server.text(
        "/p/main.js",
        &format!(
            "import a from '{base}/p/a.js'; import b from '{other}/p/b.js'; export default [a, b]"
        ),
    );
    server.text("/p/a.js", "export default 1");
    server.text("/p/b.js", "export default 2");
    let store = store();
    let loader = loader(&store, &base);
    let sources = loader.sources(&format!("{base}/p/index.json")).unwrap();
    let bundle = loader.bundle(&sources[0]).unwrap();
    assert_eq!(bundle.modules.len(), 2);
    assert_eq!(server.hit_count("/p/a.js"), 1);
    assert_eq!(server.hit_count("/p/b.js"), 0);
}

#[test]
fn an_import_without_an_extension_is_found_as_a_file_or_a_folder() {
    let server = Server::start();
    let base = server.url("");
    server.text(
        "/p/index.json",
        &format!(r#"[{{"id":"x","name":"X","version":"1","code":"{base}/p/main.js","update":"{base}/p/index.json"}}]"#),
    );
    server.text(
        "/p/main.js",
        "import a from './lib'; import b from './pkg'; export default [a, b]",
    );
    server.text("/p/lib.js", "export default 1");
    server.text("/p/pkg/index.js", "export default 2");
    let store = store();
    let loader = loader(&store, &base);
    let sources = loader.sources(&format!("{base}/p/index.json")).unwrap();
    let bundle = loader.bundle(&sources[0]).unwrap();
    assert_eq!(bundle.modules.len(), 3);
    assert!(bundle.alias.values().any(|u| u.ends_with("/p/lib.js")));
    assert!(
        bundle
            .alias
            .values()
            .any(|u| u.ends_with("/p/pkg/index.js"))
    );
}

#[test]
fn cached_code_runs_offline_and_a_version_change_fetches_again() {
    let server = Server::start();
    repository(&server, "1.0.0");
    let store = store();
    let base = server.url("");
    let online = loader(&store, &base);
    let sources = online.sources("gh:u/r/repo").unwrap();
    let first = online.bundle(&sources[0]).unwrap();
    assert_eq!(server.hit_count("/raw/u/r/HEAD/repo/a/sources/a.js"), 1);

    let again = online.bundle(&sources[0]).unwrap();
    assert_eq!(server.hit_count("/raw/u/r/HEAD/repo/a/sources/a.js"), 1);
    assert_eq!(again.entry, first.entry);

    let nothing = Server::start();
    let offline = loader(&store, &nothing.url(""));
    let cached = offline.sources("gh:u/r/repo").unwrap();
    assert_eq!(
        cached.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        ["a", "n", "h", "z"]
    );
    let code = offline.bundle(&cached[0]).unwrap();
    assert_eq!(code.modules.len(), 3);
    assert!(code.modules.values().any(|c| c.contains("v: '1.0.0'")));

    repository(&server, "1.1.0");
    let updated = online.sources("gh:u/r/repo").unwrap();
    assert_eq!(updated[0].version, "1.1.0");
    let fresh = online.bundle(&updated[0]).unwrap();
    assert_eq!(server.hit_count("/raw/u/r/HEAD/repo/a/sources/a.js"), 2);
    assert!(fresh.modules.values().any(|c| c.contains("v: '1.1.0'")));

    let mut newer = updated[0].clone();
    newer.version = "9.9.9".into();
    let kept = offline.bundle(&newer).unwrap();
    assert_eq!(kept.version, "1.1.0");
}

#[test]
fn a_repository_that_cannot_be_reached_and_was_never_cached_is_an_error() {
    let store = store();
    let nothing = Server::start();
    let offline = loader(&store, &nothing.url(""));
    let err = offline.sources("gh:u/r/nothing").unwrap_err().to_string();
    assert!(err.contains("could not fetch"), "{err}");
}

#[test]
fn aggregate_manifest_limits_fail_before_installation() {
    let server = Server::start();
    let loader = loader(&store(), &server.url(""));
    let pointers: Vec<_> = (0..24)
        .map(|i| {
            let child = format!("/linked-{i}.json");
            server.text(
                &child,
                &serde_json::json!({"id": format!("l{i}"), "name": "L", "version": "1"})
                    .to_string(),
            );
            serde_json::json!({"main": child})
        })
        .collect();
    server.text(
        "/index.json",
        &serde_json::json!(pointers[..23]).to_string(),
    );
    let link = server.url("/index.json");
    assert_eq!(loader.sources_fresh(&link).unwrap().len(), 23);
    server.text("/index.json", &serde_json::json!(pointers).to_string());
    assert!(
        loader
            .sources_fresh(&link)
            .unwrap_err()
            .to_string()
            .contains("linked indexes")
    );
    assert_eq!(loader.sources_cached(&link).unwrap().len(), 23);

    let sources: Vec<_> = (0..65)
        .map(|i| serde_json::json!({"id": format!("s{i}"), "name":"S", "version":"1"}))
        .collect();
    server.text("/index.json", &serde_json::json!(sources[..64]).to_string());
    assert_eq!(loader.sources_fresh(&link).unwrap().len(), 64);
    server.text("/index.json", &serde_json::json!(sources).to_string());
    assert!(
        loader
            .sources_fresh(&link)
            .unwrap_err()
            .to_string()
            .contains("64 sources")
    );
    assert_eq!(loader.sources_cached(&link).unwrap().len(), 64);
}
