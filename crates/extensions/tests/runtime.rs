mod common;

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Reply, Server};
use mio_extensions::hosts::{HostEntry, HostList, Policies};
use mio_extensions::http::Guards;
use mio_extensions::runtime::{Config, Handle, Job, ModuleStore, Modules};

const KEYS: [&str; 16] = [
    "a", "ab", "an", "bad", "c", "e", "f", "good", "hang", "hog", "m", "p", "spin", "t", "w", "x",
];

fn spawn(config: Config, modules: Modules) -> Handle {
    let policies = Arc::new(Policies::default());
    let list = HostList {
        confirmed: true,
        allowed: vec![HostEntry {
            host: "127.0.0.1".into(),
            local: true,
        }],
    };
    for key in KEYS {
        policies.set(key, &list, vec![]);
    }
    Handle::spawn(config, modules, Arc::new(Guards::new(policies)))
}

fn modules(code: &[(&str, &str)]) -> Modules {
    let store = ModuleStore {
        code: code
            .iter()
            .map(|(u, c)| (u.to_string(), c.to_string()))
            .collect(),
        alias: Default::default(),
    };
    Arc::new(Mutex::new(store))
}

fn run(h: &Handle, key: &str, job: Job, timeout: Duration) -> Result<String, String> {
    let (tx, rx) = channel();
    h.run(key, job, timeout, Box::new(move |r| drop(tx.send(r))));
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the callback runs")
}

fn load(h: &Handle, key: &str, url: &str) -> Result<String, String> {
    run(
        h,
        key,
        Job::Load {
            entry: url.into(),
            settings: "{}".into(),
        },
        Duration::from_secs(10),
    )
}

fn search(h: &Handle, key: &str, method: &str, query: &str) -> Result<String, String> {
    run(
        h,
        key,
        Job::Search {
            method: method.into(),
            query: query.into(),
        },
        Duration::from_secs(5),
    )
}

fn fast() -> Config {
    Config {
        slice_limit: Duration::from_millis(400),
        ..Config::default()
    }
}

const GOOD: &str = "export default { async single(q) { return [{ title: 'T ' + q.episode, hash: 'ab' }] }, batch: async () => [], async validate() { return true } }";

#[test]
fn a_module_answers_a_query() {
    let h = spawn(fast(), modules(&[("https://m.test/good.js", GOOD)]));
    load(&h, "good", "https://m.test/good.js").unwrap();
    let out = search(&h, "good", "single", r#"{"episode":7}"#).unwrap();
    assert_eq!(out, r#"[{"title":"T 7","hash":"ab"}]"#);
    assert_eq!(
        run(&h, "good", Job::Validate, Duration::from_secs(5)).unwrap(),
        "true"
    );
}

#[test]
fn a_loop_that_never_ends_is_interrupted_and_the_next_call_works() {
    let bad = "export default { async single() { while (true) {} }, async batch() { return [] } }";
    let h = spawn(
        fast(),
        modules(&[
            ("https://m.test/bad.js", bad),
            ("https://m.test/good.js", GOOD),
        ]),
    );
    load(&h, "bad", "https://m.test/bad.js").unwrap();
    load(&h, "good", "https://m.test/good.js").unwrap();
    let started = std::time::Instant::now();
    let err = search(&h, "bad", "single", "{}").unwrap_err();
    assert!(err.contains("too long"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        search(&h, "good", "single", r#"{"episode":1}"#).unwrap(),
        r#"[{"title":"T 1","hash":"ab"}]"#
    );
    assert_eq!(search(&h, "bad", "batch", "{}").unwrap(), "[]");
}

#[test]
fn a_module_that_allocates_too_much_fails_cleanly() {
    let hog = "export default { async single() { const a = []; for (;;) a.push(new Array(1e6).fill(1)) }, async batch() { return [{ title: 'ok' }] } }";
    let h = spawn(
        fast(),
        modules(&[
            ("https://m.test/hog.js", hog),
            ("https://m.test/good.js", GOOD),
        ]),
    );
    load(&h, "hog", "https://m.test/hog.js").unwrap();
    load(&h, "good", "https://m.test/good.js").unwrap();
    let err = search(&h, "hog", "single", "{}").unwrap_err();
    assert!(err.to_lowercase().contains("memory"), "{err}");
    assert_eq!(
        search(&h, "hog", "batch", "{}").unwrap(),
        r#"[{"title":"ok"}]"#
    );
    assert_eq!(
        search(&h, "good", "single", r#"{"episode":2}"#).unwrap(),
        r#"[{"title":"T 2","hash":"ab"}]"#
    );
}

#[test]
fn a_call_that_never_settles_times_out() {
    let hang = "export default { single: () => new Promise(() => {}) }";
    let h = spawn(fast(), modules(&[("https://m.test/hang.js", hang)]));
    load(&h, "hang", "https://m.test/hang.js").unwrap();
    let err = run(
        &h,
        "hang",
        Job::Search {
            method: "single".into(),
            query: "{}".into(),
        },
        Duration::from_millis(300),
    )
    .unwrap_err();
    assert!(err.contains("did not answer"), "{err}");
}

#[test]
fn errors_thrown_by_a_source_are_reported() {
    let h = spawn(
        fast(),
        modules(&[(
            "https://m.test/e.js",
            "export default { async single() { throw new Error('site is down') } }",
        )]),
    );
    load(&h, "e", "https://m.test/e.js").unwrap();
    assert_eq!(search(&h, "e", "single", "{}").unwrap_err(), "site is down");
    assert!(
        search(&h, "e", "movie", "{}")
            .unwrap_err()
            .contains("no 'movie'")
    );
}

#[test]
fn the_sandbox_has_no_host_access() {
    let probe = "export default { async single() { return [typeof require, typeof process, typeof Deno, typeof std, typeof os, typeof XMLHttpRequest].join() } }";
    let h = spawn(fast(), modules(&[("https://m.test/p.js", probe)]));
    load(&h, "p", "https://m.test/p.js").unwrap();
    assert_eq!(
        search(&h, "p", "single", "{}").unwrap(),
        r#""undefined,undefined,undefined,undefined,undefined,undefined""#
    );
}

#[test]
fn classes_are_instantiated_and_settings_arrive_as_this_settings() {
    let class =
        "export default class { async single() { return [{ title: this.settings.name }] } }";
    let h = spawn(fast(), modules(&[("https://m.test/c.js", class)]));
    run(
        &h,
        "c",
        Job::Load {
            entry: "https://m.test/c.js".into(),
            settings: r#"{"name":"hello"}"#.into(),
        },
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(
        search(&h, "c", "single", "{}").unwrap(),
        r#"[{"title":"hello"}]"#
    );
    run(
        &h,
        "c",
        Job::SetSettings {
            settings: r#"{"name":"changed"}"#.into(),
        },
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(
        search(&h, "c", "single", "{}").unwrap(),
        r#"[{"title":"changed"}]"#
    );
}

#[test]
fn relative_imports_and_top_level_await() {
    let main = "import { n } from './dep.js'; const x = await Promise.resolve(n); export default { async single() { return [x] } }";
    let h = spawn(
        fast(),
        modules(&[
            ("https://m.test/dir/main.js", main),
            ("https://m.test/dir/dep.js", "export const n = 41 + 1"),
        ]),
    );
    load(&h, "m", "https://m.test/dir/main.js").unwrap();
    assert_eq!(search(&h, "m", "single", "{}").unwrap(), "[42]");
}

#[test]
fn a_module_that_was_not_fetched_fails_to_load() {
    let h = spawn(
        fast(),
        modules(&[(
            "https://m.test/a.js",
            "import './nope.js'; export default {}",
        )]),
    );
    let err = load(&h, "a", "https://m.test/a.js").unwrap_err();
    assert!(err.contains("nope.js"), "{err}");
}

#[test]
fn timers_run_in_order_and_can_be_cleared() {
    let code = "export default { async single() { const out = []; await new Promise(r => { setTimeout(() => out.push('b'), 60); setTimeout(() => out.push('a'), 20); const c = setTimeout(() => out.push('x'), 30); clearTimeout(c); setTimeout(r, 120) }); return out } }";
    let h = spawn(fast(), modules(&[("https://m.test/t.js", code)]));
    load(&h, "t", "https://m.test/t.js").unwrap();
    assert_eq!(search(&h, "t", "single", "{}").unwrap(), r#"["a","b"]"#);
}

#[test]
fn fetch_gets_text_json_and_sends_a_body() {
    let server = Server::start();
    server.text("/hello", "hello \u{3042}");
    server.text("/data.json", r#"{"a":[1,2,3]}"#);
    server.route("/echo", |r| {
        Reply::ok(format!(
            "{} {} {}",
            r.method,
            r.headers.get("x-test").cloned().unwrap_or_default(),
            String::from_utf8_lossy(&r.body)
        ))
        .header("X-Reply", "yes")
    });
    server.route("/teapot", |_| Reply::status(418));
    let base = server.url("");
    let code = format!(
        "const base = '{base}'; export default {{ async single() {{
            const t = await fetch(base + '/hello');
            const j = await (await fetch(base + '/data.json')).json();
            const e = await fetch(base + '/echo', {{ method: 'POST', headers: {{ 'X-Test': 'v' }}, body: 'payload' }});
            const p = await fetch(base + '/teapot');
            const buf = await (await fetch(base + '/hello')).arrayBuffer();
            let refused = 'no';
            try {{ await fetch('http://127.0.0.1:1/') }} catch (err) {{ refused = err instanceof TypeError ? 'TypeError' : 'other' }}
            return {{ text: await t.text(), ok: t.ok, status: t.status, json: j.a.length, echo: await e.text(), reply: e.headers.get('x-reply'),
                      teapot: [p.ok, p.status], bytes: buf.byteLength, refused }}
        }} }}"
    );
    let h = spawn(fast(), modules(&[("https://m.test/f.js", &code)]));
    load(&h, "f", "https://m.test/f.js").unwrap();
    let out: serde_json::Value =
        serde_json::from_str(&search(&h, "f", "single", "{}").unwrap()).unwrap();
    assert_eq!(out["text"], "hello \u{3042}");
    assert_eq!(out["ok"], true);
    assert_eq!(out["status"], 200);
    assert_eq!(out["json"], 3);
    assert_eq!(out["echo"], "POST v payload");
    assert_eq!(out["reply"], "yes");
    assert_eq!(out["teapot"], serde_json::json!([false, 418]));
    assert_eq!(out["bytes"], 9);
    assert_eq!(out["refused"], "TypeError");
}

#[test]
fn fetch_can_be_aborted_and_a_big_body_is_refused() {
    let server = Server::start();
    server.route("/slow", |_| {
        std::thread::sleep(Duration::from_millis(1500));
        Reply::ok("late")
    });
    server.route("/big", |_| {
        Reply::ok(vec![b'x'; (mio_extensions::http::MAX_BODY + 10) as usize])
    });
    let base = server.url("");
    let code = format!(
        "const base = '{base}'; export default {{ async single() {{
            const c = new AbortController(); setTimeout(() => c.abort(), 50);
            let aborted = 'no'; try {{ await fetch(base + '/slow', {{ signal: c.signal }}) }} catch (e) {{ aborted = e.name }}
            let big = 'no'; try {{ await fetch(base + '/big') }} catch (e) {{ big = e instanceof TypeError ? 'TypeError' : 'other' }}
            return {{ aborted, big }}
        }} }}"
    );
    let h = spawn(fast(), modules(&[("https://m.test/ab.js", &code)]));
    load(&h, "ab", "https://m.test/ab.js").unwrap();
    let out: serde_json::Value =
        serde_json::from_str(&search(&h, "ab", "single", "{}").unwrap()).unwrap();
    assert_eq!(out["aborted"], "AbortError");
    assert_eq!(out["big"], "TypeError");
}

#[test]
fn web_globals() {
    let code = r"export default { async single() {
        const u = new URL('../x/y?a=1&b=two%20words#h', 'https://example.com:8080/p/q/r');
        u.searchParams.append('c', 'a b&c');
        const sp = new URLSearchParams({ q: 'one two', r: '1' }); sp.set('r', '2'); sp.append('q', 'again');
        const h = new Headers({ 'Content-Type': 'text/plain' }); h.append('X-A', '1'); h.append('x-a', '2');
        const enc = new TextEncoder().encode('hé'); const dec = new TextDecoder().decode(enc);
        return { href: u.href, host: u.host, origin: u.origin, path: u.pathname, search: u.search, hash: u.hash, b: u.searchParams.get('b'),
                 sp: sp.toString(), all: sp.getAll('q'), hv: h.get('x-a'), ct: h.get('CONTENT-TYPE'), enc: Array.from(enc), dec,
                 b64: btoa('hello?>'), un: atob('aGVsbG8/Pg=='), canParse: [URL.canParse('nope'), URL.canParse('/a', 'http://x.y')] }
    } }";
    let h = spawn(fast(), modules(&[("https://m.test/w.js", code)]));
    load(&h, "w", "https://m.test/w.js").unwrap();
    let out: serde_json::Value =
        serde_json::from_str(&search(&h, "w", "single", "{}").unwrap()).unwrap();
    assert_eq!(
        out["href"],
        "https://example.com:8080/p/x/y?a=1&b=two+words&c=a+b%26c#h"
    );
    assert_eq!(out["host"], "example.com:8080");
    assert_eq!(out["origin"], "https://example.com:8080");
    assert_eq!(out["path"], "/p/x/y");
    assert_eq!(out["hash"], "#h");
    assert_eq!(out["b"], "two words");
    assert_eq!(out["sp"], "q=one+two&r=2&q=again");
    assert_eq!(out["all"], serde_json::json!(["one two", "again"]));
    assert_eq!(out["hv"], "1, 2");
    assert_eq!(out["ct"], "text/plain");
    assert_eq!(out["enc"], serde_json::json!([104, 195, 169]));
    assert_eq!(out["dec"], "h\u{e9}");
    assert_eq!(out["b64"], "aGVsbG8/Pg==");
    assert_eq!(out["un"], "hello?>");
    assert_eq!(out["canParse"], serde_json::json!([false, true]));
}

#[test]
fn anitomyscript_is_imported_and_attached() {
    let code = "import anitomyscript from 'anitomyscript'; export default { async single() {
        const one = await anitomyscript('[SubsPlease] Sousou no Frieren - 05 (1080p) [ABCD1234].mkv');
        const many = await this.anitomyscript(['A - 01', 'B - 02']);
        return { title: one.anime_title, ep: one.episode_number, group: one.release_group, many: many.map(m => m.episode_number) }
    } }";
    let h = spawn(fast(), modules(&[("https://m.test/an.js", code)]));
    load(&h, "an", "https://m.test/an.js").unwrap();
    let out: serde_json::Value =
        serde_json::from_str(&search(&h, "an", "single", "{}").unwrap()).unwrap();
    assert_eq!(out["title"], "Sousou no Frieren");
    assert_eq!(out["ep"], "05");
    assert_eq!(out["group"], "SubsPlease");
    assert_eq!(out["many"], serde_json::json!(["01", "02"]));
}

#[test]
fn a_timed_out_source_is_stopped_and_loads_again_on_the_next_call() {
    let spin = "let n = 0; export default { async single() { setInterval(() => n++, 1); for (;;) await null }, async batch() { return [{ title: 'again ' + n }] } }";
    let h = spawn(
        fast(),
        modules(&[
            ("https://m.test/spin.js", spin),
            ("https://m.test/good.js", GOOD),
        ]),
    );
    load(&h, "spin", "https://m.test/spin.js").unwrap();
    load(&h, "good", "https://m.test/good.js").unwrap();
    let err = run(
        &h,
        "spin",
        Job::Search {
            method: "single".into(),
            query: "{}".into(),
        },
        Duration::from_millis(300),
    )
    .unwrap_err();
    assert!(err.contains("did not answer"), "{err}");
    let started = std::time::Instant::now();
    assert_eq!(
        search(&h, "good", "single", r#"{"episode":3}"#).unwrap(),
        r#"[{"title":"T 3","hash":"ab"}]"#
    );
    assert!(started.elapsed() < Duration::from_millis(500));
    assert_eq!(
        search(&h, "spin", "batch", "{}").unwrap(),
        r#"[{"title":"again 0"}]"#
    );
}

#[test]
fn fetch_reaches_only_allowed_hosts_and_public_names_cannot_point_home() {
    let server = Server::start();
    server.text("/hello", "hello");
    let port = server.url("").rsplit(':').next().unwrap().to_string();
    let code = format!(
        "export default {{ async single() {{
            const out = [];
            for (const url of ['http://127.0.0.1:{port}/hello', 'http://localhost:{port}/hello', 'http://other.test:{port}/hello']) {{
                try {{ out.push(await (await fetch(url)).text()) }} catch (e) {{ out.push(String(e.message || e)) }}
            }}
            return out
        }} }}"
    );
    let policies = Arc::new(Policies::default());
    let list = HostList {
        confirmed: true,
        allowed: vec![
            HostEntry {
                host: "127.0.0.1".into(),
                local: true,
            },
            HostEntry {
                host: "localhost".into(),
                local: false,
            },
        ],
    };
    policies.set("g", &list, vec![]);
    let h = Handle::spawn(
        fast(),
        modules(&[("https://m.test/g.js", &code)]),
        Arc::new(Guards::new(policies.clone())),
    );
    load(&h, "g", "https://m.test/g.js").unwrap();
    let out: Vec<String> = serde_json::from_str(&search(&h, "g", "single", "{}").unwrap()).unwrap();
    assert_eq!(out[0], "hello");
    assert!(out[1].contains("local address"), "{}", out[1]);
    assert!(out[2].contains("not an allowed host"), "{}", out[2]);
    assert_eq!(policies.blocked("g"), ["localhost", "other.test"]);
    assert_eq!(server.hit_count("/hello"), 1);
}

#[cfg(target_os = "linux")]
fn cpu_ticks() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let rest = stat.rsplit_once(')').unwrap().1;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn a_source_that_spins_with_nothing_to_do_is_stopped() {
    let spin = "(async () => { for (;;) await null })(); export default { batch: async () => [{ title: 'up' }] }";
    let h = spawn(fast(), modules(&[("https://m.test/spin.js", spin)]));
    load(&h, "spin", "https://m.test/spin.js").unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let before = cpu_ticks();
    std::thread::sleep(Duration::from_secs(1));
    let used = cpu_ticks() - before;
    assert!(used < 20, "{used} ticks in a second");
}

#[test]
fn timer_and_fetch_floods_are_refused() {
    let server = Server::start();
    server.route("/slow", |_| {
        std::thread::sleep(Duration::from_millis(300));
        Reply::ok("x")
    });
    let flood = "export default { \
        async single() { for (let i = 0; i < 100000; i++) setTimeout(() => {}, 1e9); return [] }, \
        async batch() { const all = []; for (let i = 0; i < 100; i++) all.push(fetch('SLOW')); const r = await Promise.allSettled(all); return [{ title: String(r.filter(x => String(x.reason).includes('too many requests')).length) }] } }"
        .replace("SLOW", &server.url("/slow"));
    let h = spawn(fast(), modules(&[("https://m.test/t.js", &flood)]));
    load(&h, "t", "https://m.test/t.js").unwrap();
    let err = search(&h, "t", "single", "{}").unwrap_err();
    assert!(err.contains("too many timers"), "{err}");
    let out = search(&h, "t", "batch", "{}").unwrap();
    assert_eq!(out, r#"[{"title":"84"}]"#);
}
