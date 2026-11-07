#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use mio_dev::http::Client;
use mio_dev::pin::{Pin, fingerprint};
use mio_dev::wire::{ToApp, ToDevd, line};
use mio_dev::{from_hex, pair_code};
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
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("devd.sock");
    let daemon = Daemon::start(Config {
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
        runtime_dir: dir.path().to_path_buf(),
        proc_dir: "/proc".into(),
    })
    .unwrap();
    std::fs::write(dir.path().join("wayland-1"), "").unwrap();
    std::fs::write(dir.path().join("wayland-1.lock"), "").unwrap();
    (daemon, socket, dir)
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
    }
}

fn pair_body(nonce: &str) -> Vec<u8> {
    format!(r#"{{"name":"test pc","nonce":"{nonce}"}}"#).into_bytes()
}

#[test]
fn pairs_after_confirming_and_then_needs_the_token() {
    let (d, socket, _dir) = start(vec![]);
    let mut app = FakeApp::connect(
        &socket,
        ToDevd::Hello {
            cert: None,
            key: None,
            paired: vec![],
        },
    );
    let ToApp::SaveCert { cert, key: _ } = app.next() else {
        panic!("expected a new certificate");
    };
    let fp = fingerprint(&from_hex(&cert).unwrap());

    let nonce = "ab".repeat(16);
    let pin = Pin::any();
    let c = client(&d, pin.clone(), None);
    let body = pair_body(&nonce);
    let pairing =
        std::thread::spawn(move || c.send("POST", "/pair", &body).unwrap().json().unwrap());
    let ToApp::AskPair { id, name, code } = app.next() else {
        panic!("expected a pairing question");
    };
    assert!(name.starts_with("test pc ("));
    assert_eq!(code, pair_code(&fp, &nonce));
    app.send(&ToDevd::Answer { id, ok: true });
    let reply = pairing.join().unwrap();
    assert_eq!(pin.seen().unwrap(), fp);
    assert_eq!(reply["fingerprint"], fp.as_str());
    let token = reply["token"].as_str().unwrap().to_owned();
    let ToApp::AddPairing { pairing } = app.next() else {
        panic!("expected the pairing to be saved");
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
    assert_eq!(logs.bytes().unwrap(), b"the dump\n");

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
    std::thread::sleep(Duration::from_millis(200));
    let forgotten = client(&d, Pin::only(vec![fp]), Some(&token))
        .send("GET", "/ping", b"")
        .unwrap();
    assert_eq!(forgotten.response.status, 401);
}

#[test]
fn a_decline_starts_a_cooldown() {
    let (d, socket, _dir) = start(vec![]);
    let mut app = FakeApp::connect(
        &socket,
        ToDevd::Hello {
            cert: None,
            key: None,
            paired: vec![],
        },
    );
    let ToApp::SaveCert { .. } = app.next() else {
        panic!("expected a new certificate");
    };
    let c = client(&d, Pin::any(), None);
    let body = pair_body(&"cd".repeat(16));
    let first = std::thread::spawn(move || c.send("POST", "/pair", &body).unwrap().response.status);
    let ToApp::AskPair { id, .. } = app.next() else {
        panic!("expected a pairing question");
    };
    app.send(&ToDevd::Answer { id, ok: false });
    assert_eq!(first.join().unwrap(), 403);
    let again = client(&d, Pin::any(), None)
        .send("POST", "/pair", &pair_body(&"cd".repeat(16)))
        .unwrap();
    assert_eq!(again.response.status, 429);
}

#[test]
fn an_unanswered_request_expires_and_is_withdrawn() {
    let (d, socket, _dir) = start(vec![]);
    let mut app = FakeApp::connect(
        &socket,
        ToDevd::Hello {
            cert: None,
            key: None,
            paired: vec![],
        },
    );
    let ToApp::SaveCert { .. } = app.next() else {
        panic!("expected a new certificate");
    };
    let status = client(&d, Pin::any(), None)
        .send("POST", "/pair", &pair_body(&"ef".repeat(16)))
        .unwrap()
        .response
        .status;
    assert_eq!(status, 408);
    let ToApp::AskPair { id, .. } = app.next() else {
        panic!("expected a pairing question");
    };
    assert_eq!(app.next(), ToApp::Cancel { id });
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
    let c = rcgen::generate_simple_self_signed(vec!["mio.local".into()]).unwrap();
    let token = "secret";
    let app = FakeApp::connect(
        socket,
        ToDevd::Hello {
            cert: Some(mio_dev::to_hex(c.cert.der())),
            key: Some(mio_dev::to_hex(&c.signing_key.serialize_der())),
            paired: vec![mio_dev::wire::Pairing {
                id: "1".into(),
                name: "pc".into(),
                hash: mio_dev::token_hash(token),
                added: 0,
            }],
        },
    );
    std::thread::sleep(Duration::from_millis(200));
    (app, fingerprint(c.cert.der()), token)
}

#[test]
fn asks_the_app_and_takes_screenshots() {
    let (d, socket, _dir) = start(vec![]);
    let (mut app, fp, token) = paired_app(&socket);
    let answers = std::thread::spawn(move || {
        let mut passes = 100u64;
        loop {
            let ToApp::Query { id, what } = app.next() else {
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
