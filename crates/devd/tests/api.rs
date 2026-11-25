#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use mio_dev::http::Client;
use mio_dev::pin::{Pin, fingerprint};
use mio_dev::wire::{ToApp, ToDevd, line};
use mio_dev::{from_hex, pair_proof};
use mio_devd::{Config, Daemon};

struct FakeApp {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl FakeApp {
    fn connect(socket: &PathBuf, hello: ToDevd) -> Self {
        let writer = UnixStream::connect(socket).unwrap();
        writer
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut app = Self {
            reader: BufReader::new(writer.try_clone().unwrap()),
            writer,
        };
        app.send(&hello);
        app
    }

    fn send(&mut self, m: &ToDevd) {
        self.writer.write_all(line(m).as_bytes()).unwrap();
    }

    fn next(&mut self) -> ToApp {
        let mut l = String::new();
        self.reader.read_line(&mut l).unwrap();
        serde_json::from_str(l.trim()).unwrap()
    }
}

fn start(follow: Vec<(String, Vec<String>)>) -> (Daemon, PathBuf, tempfile::TempDir) {
    start_trusting(follow, vec![unsafe { libc::geteuid() }])
}

fn start_trusting(
    follow: Vec<(String, Vec<String>)>,
    trusted: Vec<u32>,
) -> (Daemon, PathBuf, tempfile::TempDir) {
    start_configured(follow, trusted, |_| {})
}

fn start_configured(
    follow: Vec<(String, Vec<String>)>,
    trusted: Vec<u32>,
    configure: impl FnOnce(&mut Config),
) -> (Daemon, PathBuf, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("devd.sock");
    let mut config = Config {
        addr: "127.0.0.1:0".parse().unwrap(),
        socket: socket.clone(),
        dump: vec!["echo".into(), "the dump".into()],
        follow,
        ask_for: Duration::from_secs(3),
        query_for: Duration::from_secs(2),
        shot: vec![
            "sh".into(),
            "-c".into(),
            "printf fake-$WAYLAND_DISPLAY-$1".into(),
        ],
        runtime_dirs: vec![dir.path().to_path_buf()],
        proc_dir: "/proc".into(),
        drm_dir: dir.path().join("drm"),
        restart: vec![
            "touch".into(),
            dir.path().join("restarted").display().to_string(),
        ],
        power: vec!["true".into()],
        app_bin: dir.path().join("mio"),
        app_log: dir.path().join("player.log"),
        dev_dir: dir.path().join("dev"),
        swap_wait: Duration::from_secs(2),
        stop_app: vec!["true".into()],
        start_app: vec![
            "touch".into(),
            dir.path().join("restarted").display().to_string(),
        ],
        start_wait: Duration::from_secs(3),
        journal: vec!["true".into()],
        crash_settle: Duration::from_millis(200),
        events_every: Duration::from_millis(50),
        fault_shell: vec![
            "sh".into(),
            "-c".into(),
            format!(
                "printf '%s\\n---\\n' \"$0\" >> {}",
                dir.path().join("faults.log").display()
            ),
        ],
        stick_dir: dir.path().join("stick"),
        devd_bin: dir.path().join("mio-devd"),
        restart_devd: vec![
            "touch".into(),
            dir.path().join("devd-restarted").display().to_string(),
        ],
        trusted,
        code_file: dir.path().join("code"),
        pin_file: dir.path().join("pin"),
        store: None,
    };
    configure(&mut config);
    let daemon = Daemon::start(config).unwrap();
    std::fs::write(dir.path().join("wayland-1"), "").unwrap();
    std::fs::write(dir.path().join("wayland-1.lock"), "").unwrap();
    (daemon, socket, dir)
}

fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(
            std::time::Instant::now() < end,
            "timed out waiting for: {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn client(d: &Daemon, pin: std::sync::Arc<Pin>, token: Option<&str>) -> Client {
    Client {
        addr: d.addr,
        pin,
        tokens: token
            .map(|t| ("*".to_owned(), t.to_owned()))
            .into_iter()
            .collect(),
        timeout: Some(Duration::from_secs(10)),
        command: String::new(),
    }
}

fn pair_body(nonce: &str, proof: &str) -> Vec<u8> {
    format!(r#"{{"name":"test pc","nonce":"{nonce}","proof":"{proof}"}}"#).into_bytes()
}

fn new_app(socket: &PathBuf) -> (FakeApp, String) {
    let mut app = FakeApp::connect(
        socket,
        ToDevd::Hello {
            cert: None,
            key: None,
            paired: vec![],
            control: false,
        },
    );
    let ToApp::SaveCert { cert, key: _ } = app.next() else {
        panic!("expected a new certificate");
    };
    let fp = fingerprint(&from_hex(&cert).unwrap());
    (app, fp)
}

#[test]
fn pairs_with_the_boot_code_and_then_needs_the_token() {
    let (d, socket, dir) = start(vec![]);
    std::fs::write(
        dir.path().join("code"),
        "123456
",
    )
    .unwrap();
    let (mut app, fp) = new_app(&socket);

    let nonce = "ab".repeat(16);
    let pin = Pin::any();
    let reply = client(&d, pin.clone(), None)
        .send(
            "POST",
            "/pair",
            &pair_body(&nonce, &pair_proof("123456", &fp, &nonce)),
        )
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(pin.seen().unwrap(), fp);
    assert_eq!(reply["fingerprint"], fp.as_str());
    let token = reply["token"].as_str().unwrap().to_owned();
    let ToApp::AddPairing { pairing } = app.next() else {
        panic!("expected the pairing to be shown");
    };
    assert_eq!(pairing.name, "test pc");

    let ok = client(&d, Pin::only(vec![fp.clone()]), Some(&token))
        .send("GET", "/ping", b"")
        .unwrap();
    assert_eq!(ok.response.status, 200);
    assert_eq!(ok.json().unwrap()["name"], "test pc");

    let logs = client(&d, Pin::only(vec![fp.clone()]), Some(&token))
        .send("GET", "/logs", b"")
        .unwrap();
    assert_eq!(
        logs.bytes().unwrap(),
        b"the dump
"
    );

    let wrong = client(&d, Pin::only(vec![fp.clone()]), Some("nope"))
        .send("GET", "/ping", b"")
        .unwrap();
    assert_eq!(wrong.response.status, 401);

    assert!(
        client(&d, Pin::only(vec!["other".into()]), Some(&token))
            .send("GET", "/ping", b"")
            .is_err()
    );

    app.send(&ToDevd::Paired { paired: vec![] });
    eventually("the pairing forgotten", || {
        client(&d, Pin::only(vec![fp.clone()]), Some(&token))
            .send("GET", "/ping", b"")
            .unwrap()
            .response
            .status
            == 401
    });
}

#[test]
fn a_wrong_code_starts_a_cooldown() {
    let (d, socket, dir) = start(vec![]);
    std::fs::write(dir.path().join("code"), "123456").unwrap();
    let (_app, fp) = new_app(&socket);
    let nonce = "cd".repeat(16);
    let first = client(&d, Pin::any(), None)
        .send(
            "POST",
            "/pair",
            &pair_body(&nonce, &pair_proof("654321", &fp, &nonce)),
        )
        .unwrap();
    assert_eq!(first.response.status, 403);
    let again = client(&d, Pin::any(), None)
        .send(
            "POST",
            "/pair",
            &pair_body(&nonce, &pair_proof("123456", &fp, &nonce)),
        )
        .unwrap();
    assert_eq!(again.response.status, 429);
}

#[test]
fn pairing_needs_a_code_from_this_boot() {
    let (d, socket, _dir) = start(vec![]);
    let (_app, fp) = new_app(&socket);
    let nonce = "ef".repeat(16);
    let status = client(&d, Pin::any(), None)
        .send(
            "POST",
            "/pair",
            &pair_body(&nonce, &pair_proof("", &fp, &nonce)),
        )
        .unwrap()
        .response
        .status;
    assert_eq!(status, 403);
}

#[test]
fn an_untrusted_app_cannot_hand_devd_pairings() {
    let (d, socket, _dir) = start_trusting(vec![], vec![]);
    let token = "secret";
    let mut app = FakeApp::connect(
        &socket,
        ToDevd::Hello {
            cert: None,
            key: None,
            paired: vec![mio_dev::wire::Pairing {
                id: "1".into(),
                name: "pc".into(),
                hash: mio_dev::token_hash(token),
                added: 0,
            }],
            control: true,
        },
    );
    assert_eq!(app.next(), ToApp::Pairings { paired: vec![] });
    let status = client(&d, Pin::any(), Some(token))
        .send("GET", "/ping", b"")
        .unwrap()
        .response
        .status;
    assert_eq!(status, 401);
}

#[test]
fn reuses_the_saved_certificate_and_follows_logs() {
    let (d, socket, _dir) = start(vec![(
        "t".into(),
        vec![
            "sh".into(),
            "-c".into(),
            "echo one; echo two; sleep 30".into(),
        ],
    )]);
    let c = rcgen::generate_simple_self_signed(vec!["mio.local".into()]).unwrap();
    let cert = mio_dev::to_hex(c.cert.der());
    let key = mio_dev::to_hex(&c.signing_key.serialize_der());
    let fp = fingerprint(c.cert.der());
    let token = "secret";
    let _app = FakeApp::connect(
        &socket,
        ToDevd::Hello {
            cert: Some(cert),
            key: Some(key),
            paired: vec![mio_dev::wire::Pairing {
                id: "1".into(),
                name: "pc".into(),
                hash: mio_dev::token_hash(token),
                added: 0,
            }],
            control: false,
        },
    );
    std::thread::sleep(Duration::from_millis(200));
    let mut reply = client(&d, Pin::only(vec![fp]), Some(token))
        .send("GET", "/logs/follow?source=t", b"")
        .unwrap();
    assert_eq!(reply.response.status, 200);
    let mut got = String::new();
    while !got.contains("t: two\n") {
        let mut buf = [0u8; 64];
        let n = reply.body.read(&mut buf).unwrap();
        assert!(n > 0);
        got.push_str(std::str::from_utf8(&buf[..n]).unwrap());
    }
    assert_eq!(got, "t: one\nt: two\n");
}

fn paired_app(socket: &PathBuf) -> (FakeApp, String, &'static str) {
    let (app, fp, token, _) = paired_app_with(socket, false);
    (app, fp, token)
}

fn paired_app_with(socket: &PathBuf, control: bool) -> (FakeApp, String, &'static str, ToDevd) {
    let c = rcgen::generate_simple_self_signed(vec!["mio.local".into()]).unwrap();
    let token = "secret";
    let hello = ToDevd::Hello {
        cert: Some(mio_dev::to_hex(c.cert.der())),
        key: Some(mio_dev::to_hex(&c.signing_key.serialize_der())),
        paired: vec![mio_dev::wire::Pairing {
            id: "1".into(),
            name: "pc".into(),
            hash: mio_dev::token_hash(token),
            added: 0,
        }],
        control,
    };
    let app = FakeApp::connect(socket, hello.clone());
    std::thread::sleep(Duration::from_millis(200));
    (app, fingerprint(c.cert.der()), token, hello)
}

#[test]
fn asks_the_app_and_takes_screenshots() {
    let (d, socket, _dir) = start(vec![]);
    let (mut app, fp, token) = paired_app(&socket);
    let answers = std::thread::spawn(move || {
        let mut passes = 100u64;
        loop {
            let ToApp::Query { id, what, .. } = app.next() else {
                continue;
            };
            let data = match what.as_str() {
                "state" => serde_json::json!({ "screen": "Home" }),
                "perf" => {
                    passes += 30;
                    serde_json::json!({ "ui_passes": passes, "video_draws": 0, "display_hz": 60.0 })
                }
                _ => continue,
            };
            app.send(&ToDevd::Reply { id, data });
            if what == "perf" && passes >= 160 {
                return app;
            }
        }
    });
    let get = |path: &str| {
        client(&d, Pin::only(vec![fp.clone()]), Some(token))
            .send("GET", path, b"")
            .unwrap()
    };
    let state = get("/state");
    assert_eq!(state.response.status, 200);
    assert_eq!(state.json().unwrap()["screen"], "Home");

    let shot = get("/shot?scale=0.5");
    assert_eq!(shot.response.status, 200);
    assert_eq!(shot.response.header("content-type"), Some("image/png"));
    assert_eq!(shot.bytes().unwrap(), b"fake-wayland-1-png");

    let perf = get("/perf?window=0.5").json().unwrap();
    assert_eq!(perf["app"]["ui_passes_per_s"], 60.0);
    assert_eq!(perf["app"]["display_hz"], 60.0);
    assert!(perf["mem_total_mib"].as_u64().unwrap() > 0);
    let _app = answers.join().unwrap();

    let silent = get("/tree");
    assert_eq!(silent.response.status, 503);
    assert_eq!(silent.json().unwrap()["error"], "the app is not answering");
}

fn send(
    d: &Daemon,
    fp: &str,
    token: &str,
    method: &str,
    path: &str,
    body: &[u8],
) -> (u16, serde_json::Value) {
    let reply = client(d, Pin::only(vec![fp.to_owned()]), Some(token))
        .send(method, path, body)
        .unwrap();
    let status = reply.response.status;
    (status, reply.json().unwrap())
}

#[test]
fn remote_control_gates_changes_and_can_be_asked_for() {
    let (d, socket, dir) = start(vec![]);
    let (mut app, fp, token, _) = paired_app_with(&socket, false);
    let exec = br#"{"cmd":"echo hi; echo oops >&2; exit 3"}"#;
    let (status, v) = send(&d, &fp, token, "POST", "/exec", exec);
    assert_eq!(status, 403);
    assert_eq!(v["error"], "remote control is off on the device");

    let (d2, fp2) = (d.clone(), fp.clone());
    let nonce = "ab".repeat(16);
    let body = format!(r#"{{"on":true,"nonce":"{nonce}"}}"#);
    let asking =
        std::thread::spawn(move || send(&d2, &fp2, token, "POST", "/control", body.as_bytes()));
    let ToApp::AskControl { id, name, code } = app.next() else {
        panic!("expected the remote control question");
    };
    assert_eq!(name, "pc");
    assert_eq!(code, mio_dev::pair_code(&fp, &nonce));
    app.send(&ToDevd::Answer { id, ok: true });
    assert_eq!(
        asking.join().unwrap(),
        (200, serde_json::json!({ "control": true }))
    );
    assert_eq!(app.next(), ToApp::SetControl { on: true });

    let (status, v) = send(&d, &fp, token, "POST", "/exec", exec);
    assert_eq!(status, 200);
    assert_eq!(v["stdout"], "hi\n");
    assert_eq!(v["stderr"], "oops\n");
    assert_eq!(v["code"], 3);

    let target = dir.path().join("a").join("b.txt");
    let path = format!("/file?path={}&mode=600", target.display());
    let (status, _) = send(&d, &fp, token, "PUT", &path, b"hello");
    assert_eq!(status, 200);
    assert_eq!(std::fs::read(&target).unwrap(), b"hello");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let existing = dir.path().join("existing.conf");
    std::fs::write(&existing, b"original").unwrap();
    let path = format!("/file?path={}", existing.display());
    assert_eq!(send(&d, &fp, token, "PUT", &path, b"patched").0, 200);
    assert_eq!(send(&d, &fp, token, "PUT", &path, b"patched twice").0, 200);
    let (_, files) = send(&d, &fp, token, "GET", "/files", b"");
    assert_eq!(files["files"].as_array().unwrap().len(), 2);
    let (status, v) = send(&d, &fp, token, "DELETE", "/files", b"");
    assert_eq!(status, 200);
    assert_eq!(v["reverted"].as_array().unwrap().len(), 2);
    assert_eq!(std::fs::read(&existing).unwrap(), b"original");
    assert!(!target.exists());

    let (status, _) = send(&d, &fp, token, "POST", "/control", br#"{"on":false}"#);
    assert_eq!(status, 200);
    assert_eq!(app.next(), ToApp::SetControl { on: false });
    assert_eq!(send(&d, &fp, token, "POST", "/exec", exec).0, 403);
}

#[test]
fn a_new_app_that_does_not_come_back_is_reverted() {
    let (d, socket, dir) = start(vec![]);
    let (_app, fp, token, _) = paired_app_with(&socket, true);
    let bin = dir.path().join("mio");
    std::fs::write(&bin, b"old app").unwrap();
    std::fs::write(dir.path().join("player.log"), "line 1\npanicked at main\n").unwrap();
    let (status, v) = send(&d, &fp, token, "PUT", "/app", b"new app");
    assert_eq!(status, 500);
    assert!(v["log"].as_str().unwrap().contains("panicked at main"));
    assert_eq!(std::fs::read(&bin).unwrap(), b"old app");
    assert!(dir.path().join("restarted").exists());
}

#[test]
fn a_new_app_that_answers_is_kept_and_can_be_reverted() {
    let (d, socket, dir) = start(vec![]);
    let (_app, fp, token, hello) = paired_app_with(&socket, true);
    let bin = dir.path().join("mio");
    std::fs::write(&bin, b"old app").unwrap();
    let flag = dir.path().join("restarted");
    let restarted = {
        let (socket, flag) = (socket.clone(), flag.clone());
        std::thread::spawn(move || {
            while !flag.exists() {
                std::thread::sleep(Duration::from_millis(20));
            }
            std::fs::remove_file(&flag).unwrap();
            let mut app = FakeApp::connect(&socket, hello);
            loop {
                let ToApp::Query { id, .. } = app.next() else {
                    continue;
                };
                app.send(&ToDevd::Reply {
                    id,
                    data: serde_json::json!({ "ok": true }),
                });
                return app;
            }
        })
    };
    let (status, v) = send(&d, &fp, token, "PUT", "/app", b"new app");
    assert_eq!((status, &v), (200, &serde_json::json!({ "ok": true })));
    assert_eq!(std::fs::read(&bin).unwrap(), b"new app");
    assert_eq!(
        std::fs::read(dir.path().join("dev").join("app.original")).unwrap(),
        b"old app"
    );
    let _app = restarted.join().unwrap();
    let (status, v) = send(&d, &fp, token, "DELETE", "/app", b"");
    assert_eq!(status, 200);
    assert_eq!(v["reverted"], true);
    assert_eq!(std::fs::read(&bin).unwrap(), b"old app");
}

fn keep_app(socket: PathBuf, hello: ToDevd, flag: PathBuf, profile: serde_json::Value) {
    std::thread::spawn(move || {
        loop {
            let mut app = FakeApp::connect(&socket, hello.clone());
            let profile = profile.clone();
            std::thread::spawn(move || {
                loop {
                    let mut l = String::new();
                    if app.reader.read_line(&mut l).unwrap_or(0) == 0 {
                        return;
                    }
                    let Ok(ToApp::Query { id, what, .. }) = serde_json::from_str(l.trim()) else {
                        continue;
                    };
                    let data = match what.as_str() {
                        "profile" => profile.clone(),
                        _ => serde_json::json!({ "ok": true }),
                    };
                    app.send(&ToDevd::Reply { id, data });
                }
            });
            while !flag.exists() {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = std::fs::remove_file(&flag);
        }
    });
}

#[test]
fn saves_and_restores_profile_snapshots() {
    let (d, socket, dir) = start(vec![]);
    let (app, fp, token, hello) = paired_app_with(&socket, true);
    drop(app);
    let root = dir.path().join("stick").join("mio");
    let profile = root.join("machines").join("abc");
    let snaps = root.join("dev-snapshots");
    std::fs::create_dir_all(profile.join("blobs")).unwrap();
    std::fs::write(profile.join("db"), b"fresh").unwrap();
    std::fs::write(profile.join("blobs").join("x"), b"1").unwrap();
    keep_app(
        socket.clone(),
        hello,
        dir.path().join("restarted"),
        serde_json::json!({ "dir": profile, "snapshots": snaps, "data": "Stick" }),
    );
    std::thread::sleep(Duration::from_millis(300));
    let post = |body: &str| send(&d, &fp, token, "POST", "/snapshot", body.as_bytes());

    let mut concurrent = std::thread::scope(|scope| {
        let first = scope.spawn(|| post(r#"{"action":"save","name":"fresh"}"#).0);
        let second = scope.spawn(|| post(r#"{"action":"save","name":"fresh"}"#).0);
        [first.join().unwrap(), second.join().unwrap()]
    });
    concurrent.sort();
    assert_eq!(concurrent, [200, 409]);
    assert_eq!(
        std::fs::read(snaps.join("fresh").join("db")).unwrap(),
        b"fresh"
    );
    assert_eq!(post(r#"{"action":"save","name":"fresh"}"#).0, 409);
    assert_eq!(post(r#"{"action":"save","name":"../x"}"#).0, 400);

    std::fs::write(profile.join("db"), b"watched things").unwrap();
    let (status, v) = post(r#"{"action":"restore","name":"fresh"}"#);
    assert_eq!((status, &v["name"]), (200, &serde_json::json!("fresh")));
    assert_eq!(std::fs::read(profile.join("db")).unwrap(), b"fresh");
    assert_eq!(
        std::fs::read(profile.join("blobs").join("x")).unwrap(),
        b"1"
    );
    assert_eq!(
        std::fs::read(snaps.join(".before-restore").join("db")).unwrap(),
        b"watched things"
    );

    let (_, list) = send(&d, &fp, token, "GET", "/snapshots", b"");
    let names: Vec<&str> = list["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, [".before-restore", "fresh"]);
    assert_eq!(list["snapshots"][1]["bytes"], 6);

    assert_eq!(post(r#"{"action":"delete","name":"fresh"}"#).0, 200);
    assert_eq!(post(r#"{"action":"restore","name":"fresh"}"#).0, 404);
}

#[test]
fn defers_snapshot_when_the_profile_cannot_flush() {
    let (d, socket, dir) = start(vec![]);
    let (mut app, fp, token, _) = paired_app_with(&socket, true);
    let root = dir.path().join("stick/mio");
    let profile = root.join("machines/abc");
    let snaps = root.join("dev-snapshots");
    std::fs::create_dir_all(&profile).unwrap();
    let operation = std::thread::spawn(move || {
        send(
            &d,
            &fp,
            token,
            "POST",
            "/snapshot",
            br#"{"action":"save","name":"test"}"#,
        )
    });
    let ToApp::Query { id, what, .. } = app.next() else {
        panic!("expected profile query")
    };
    assert_eq!(what, "profile");
    app.send(&ToDevd::Reply {
        id,
        data: serde_json::json!({ "dir": profile, "snapshots": snaps, "data": "Stick" }),
    });
    let ToApp::Query { id, what, .. } = app.next() else {
        panic!("expected flush query")
    };
    assert_eq!(what, "flush");
    app.send(&ToDevd::Reply {
        id,
        data: serde_json::json!({ "ok": false }),
    });
    assert_eq!(operation.join().unwrap().0, 409);
    assert!(!snaps.join("test").exists());
    assert!(!dir.path().join("restarted").exists());
}

#[test]
fn a_failed_restart_preserves_both_the_previous_snapshot_and_live_profile() {
    let (d, socket, dir) = start_configured(vec![], vec![unsafe { libc::geteuid() }], |config| {
        config.start_app = vec!["false".into()];
    });
    let (mut app, fp, token, _) = paired_app_with(&socket, true);
    let root = dir.path().join("stick/mio");
    let profile = root.join("machines/abc");
    let snaps = root.join("dev-snapshots");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(snaps.join("saved")).unwrap();
    std::fs::write(profile.join("db"), b"live").unwrap();
    std::fs::write(snaps.join("saved/db"), b"previous").unwrap();
    for body in [
        br#"{"action":"save","name":"saved","replace":true}"#.as_slice(),
        br#"{"action":"restore","name":"saved"}"#,
    ] {
        let daemon = d.clone();
        let pin = fp.clone();
        let operation =
            std::thread::spawn(move || send(&daemon, &pin, token, "POST", "/snapshot", body));
        let ToApp::Query { id, what, .. } = app.next() else {
            panic!("expected profile query")
        };
        assert_eq!(what, "profile");
        app.send(&ToDevd::Reply {
            id,
            data: serde_json::json!({ "dir": profile, "snapshots": snaps, "data": "Stick" }),
        });
        let ToApp::Query { id, what, .. } = app.next() else {
            panic!("expected flush query")
        };
        assert_eq!(what, "flush");
        app.send(&ToDevd::Reply {
            id,
            data: serde_json::json!({ "ok": true }),
        });
        assert_eq!(operation.join().unwrap().0, 500);
        assert_eq!(std::fs::read(profile.join("db")).unwrap(), b"live");
        assert_eq!(std::fs::read(snaps.join("saved/db")).unwrap(), b"previous");
    }
}

#[test]
fn app_replacement_closes_the_old_connection_and_abandons_its_pending_query() {
    let (d, socket, _dir) = start(vec![]);
    let (mut old, _, _, hello) = paired_app_with(&socket, true);
    let daemon = d.clone();
    let pending = std::thread::spawn(move || daemon.ask_app("state"));
    assert!(matches!(old.next(), ToApp::Query { .. }));
    let mut current = FakeApp::connect(&socket, hello);
    assert_eq!(old.reader.read_line(&mut String::new()).unwrap(), 0);
    assert!(pending.join().unwrap().is_err());
    let pending = std::thread::spawn(move || d.ask_app("state"));
    let ToApp::Query { id, .. } = current.next() else {
        panic!("expected current query")
    };
    current.send(&ToDevd::Reply {
        id,
        data: serde_json::json!({ "active": true }),
    });
    assert_eq!(pending.join().unwrap().unwrap()["active"], true);
}

fn answer_state(mut app: FakeApp, states: Vec<serde_json::Value>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut i = 0;
        loop {
            let mut l = String::new();
            if app.reader.read_line(&mut l).unwrap_or(0) == 0 {
                return;
            }
            let Ok(ToApp::Query { id, what, .. }) = serde_json::from_str(l.trim()) else {
                continue;
            };
            if what != "state" {
                continue;
            }
            let data = states[i.min(states.len() - 1)].clone();
            i += 1;
            app.send(&ToDevd::Reply { id, data });
            if i > states.len() + 2 {
                return;
            }
        }
    })
}

#[test]
fn streams_changes_problems_and_crashes_as_events() {
    let (d, socket, dir) = start(vec![]);
    let (app, fp, token, _) = paired_app_with(&socket, false);
    let log = dir.path().join("player.log");
    std::fs::write(&log, "mio: earlier error that is old news\n").unwrap();
    let home = serde_json::json!({ "screen": "Home", "modal": null, "playing": null });
    let settings = serde_json::json!({ "screen": "Settings", "modal": null, "playing": null });
    let answering = answer_state(app, vec![home.clone(), home, settings]);
    let mut reply = client(&d, Pin::only(vec![fp]), Some(token))
        .send("GET", "/events", b"")
        .unwrap();
    assert_eq!(reply.response.status, 200);
    let mut lines = Vec::new();
    let mut next = || {
        let mut l = String::new();
        reply.body.read_line(&mut l).unwrap();
        serde_json::from_str::<serde_json::Value>(&l).unwrap()
    };
    lines.push(next());
    assert_eq!(lines[0]["event"], "hello");
    let screen = next();
    assert_eq!(screen["event"], "screen");
    assert_eq!(screen["to"], "Settings");
    std::fs::OpenOptions::new()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(b"mio: fine\nthread 'main' panicked at src/app.rs:1:1:\nboom\n")
        .unwrap();
    let mut events = Vec::new();
    while !events
        .iter()
        .any(|e: &serde_json::Value| e["event"] == "crash")
    {
        events.push(next());
    }
    answering.join().unwrap();
    let problems: Vec<&serde_json::Value> = events.iter().filter(|e| e["event"] == "log").collect();
    assert_eq!(problems.len(), 1, "{events:?}");
    assert_eq!(problems[0]["level"], "error");
    assert!(
        events
            .iter()
            .any(|e| e["event"] == "app" && e["up"] == false)
    );
    let crash = events.iter().find(|e| e["event"] == "crash").unwrap();
    assert_eq!(crash["reason"], "panic");
    assert!(crash["summary"].as_str().unwrap().contains("boom"));
}

#[test]
fn keeps_crashes_but_not_restarts_it_asked_for() {
    let (d, socket, dir) = start(vec![]);
    let (app, fp, token, hello) = paired_app_with(&socket, true);
    std::fs::write(dir.path().join("player.log"), "a\n").unwrap();
    assert_eq!(send(&d, &fp, token, "POST", "/restart", b"{}").0, 200);
    drop(app);
    std::thread::sleep(Duration::from_millis(500));
    let (_, v) = send(&d, &fp, token, "GET", "/crashes", b"");
    assert_eq!(v["crashes"].as_array().unwrap().len(), 0);

    let app = FakeApp::connect(&socket, hello);
    std::thread::sleep(Duration::from_millis(100));
    std::fs::OpenOptions::new()
        .append(true)
        .open(dir.path().join("player.log"))
        .unwrap()
        .write_all(b"MIO: PLAYER_EXIT rc=139\n")
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    drop(app);
    std::thread::sleep(Duration::from_millis(600));
    let (_, v) = send(&d, &fp, token, "GET", "/crashes", b"");
    let list = v["crashes"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["summary"], "killed by SIGSEGV (rc=139)");
    let id = list[0]["id"].as_str().unwrap();
    let (status, crash) = send(&d, &fp, token, "GET", &format!("/crashes/{id}"), b"");
    assert_eq!(status, 200);
    assert!(
        crash["log"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l == "MIO: PLAYER_EXIT rc=139")
    );
}

#[test]
fn logs_since_a_time_or_the_last_command() {
    let (d, socket, dir) = start(vec![]);
    let (_app, fp, token, _) = paired_app_with(&socket, false);
    let log = dir.path().join("player.log");
    std::fs::write(&log, "before\n").unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let mut c = client(&d, Pin::only(vec![fp.clone()]), Some(token));
    c.command = "one".into();
    assert_eq!(c.send("GET", "/ping", b"").unwrap().response.status, 200);
    std::thread::sleep(Duration::from_millis(100));
    std::fs::OpenOptions::new()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(b"during one\n")
        .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    c.command = "two".into();
    let text = String::from_utf8(
        c.send("GET", "/logs?since=last&source=app", b"")
            .unwrap()
            .bytes()
            .unwrap(),
    )
    .unwrap();
    assert!(text.contains("] app: during one"), "{text}");
    assert!(!text.contains("before"), "{text}");
    let all = String::from_utf8(
        c.send("GET", "/logs?since=60&source=app", b"")
            .unwrap()
            .bytes()
            .unwrap(),
    )
    .unwrap();
    assert!(all.contains("during one"), "{all}");
    let bad = c.send("GET", "/logs?since=soon", b"").unwrap();
    assert_eq!(bad.response.status, 400);
}

#[test]
fn faults_run_their_undo_when_cleared_or_due() {
    let (d, socket, dir) = start(vec![]);
    let (_app, fp, token, _) = paired_app_with(&socket, true);
    let log = dir.path().join("faults.log");
    let (status, v) = send(
        &d,
        &fp,
        token,
        "POST",
        "/fault",
        br#"{"kind":"net-off","for":1}"#,
    );
    assert_eq!((status, &v["for_s"]), (200, &serde_json::json!(1)));
    assert!(
        std::fs::read_to_string(&log)
            .unwrap()
            .contains("table inet mio_fault")
    );
    let (_, list) = send(&d, &fp, token, "GET", "/faults", b"");
    assert_eq!(list["faults"][0]["kind"], "net-off");
    eventually("the fault undone", || {
        std::fs::read_to_string(&log)
            .unwrap()
            .contains("nft delete table inet mio_fault")
    });
    eventually("the fault list is empty", || {
        let (_, list) = send(&d, &fp, token, "GET", "/faults", b"");
        list["faults"].as_array().unwrap().is_empty()
    });

    assert_eq!(
        send(
            &d,
            &fp,
            token,
            "POST",
            "/fault",
            br#"{"kind":"disk-full","arg":5,"for":0}"#
        )
        .0,
        200
    );
    assert_eq!(send(&d, &fp, token, "DELETE", "/faults", b"").0, 200);
    assert!(std::fs::read_to_string(&log).unwrap().contains("rm -f"));
    assert_eq!(
        send(&d, &fp, token, "POST", "/fault", br#"{"kind":"melt"}"#).0,
        400
    );
}

#[test]
fn swaps_devd_apart_from_the_overlay_files() {
    let (d, socket, dir) = start(vec![]);
    let (_app, fp, token, _) = paired_app_with(&socket, true);
    let bin = dir.path().join("mio-devd");
    std::fs::write(&bin, b"devd v1").unwrap();
    assert_eq!(send(&d, &fp, token, "PUT", "/devd", b"devd v2").0, 200);
    assert_eq!(std::fs::read(&bin).unwrap(), b"devd v2");
    eventually("devd restarted", || {
        dir.path().join("devd-restarted").exists()
    });
    assert!(dir.path().join("devd-restarted").exists());
    let (_, files) = send(&d, &fp, token, "GET", "/files", b"");
    assert_eq!(files["files"].as_array().unwrap().len(), 0);
    let (status, v) = send(&d, &fp, token, "DELETE", "/devd", b"");
    assert_eq!((status, &v["reverted"]), (200, &serde_json::json!(true)));
    assert_eq!(std::fs::read(&bin).unwrap(), b"devd v1");
}
