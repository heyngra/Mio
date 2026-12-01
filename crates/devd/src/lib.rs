#![cfg(unix)]

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use mio_util::backoff::Backoff;

use anyhow::{Context, Result};
use mio_dev::http::{Request, respond, respond_error, respond_json, stream_head};
use mio_dev::pin::{fingerprint, server_config};
use mio_dev::wire::{Pairing, ToApp, ToDevd, line};
use mio_dev::{from_hex, pair_code, pair_proof, to_hex, token_hash};
use mio_store::devmode::DevStore;
use mio_util::random::random_hex;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde::Deserialize;

pub const COOLDOWN_MIN: Duration = Duration::from_secs(60);
pub const COOLDOWN_MAX: Duration = Duration::from_secs(3600);

pub mod ask;
mod crash;
mod events;
mod fault;
pub mod logindex;
mod perf;
mod remote;
mod snapshot;
mod uinput;

type Tls = StreamOwned<ServerConnection, TcpStream>;

pub struct Config {
    pub addr: SocketAddr,
    pub socket: PathBuf,
    pub dump: Vec<String>,
    pub follow: Vec<(String, Vec<String>)>,
    pub ask_for: Duration,
    pub query_for: Duration,
    pub shot: Vec<String>,
    pub runtime_dirs: Vec<PathBuf>,
    pub proc_dir: PathBuf,
    pub drm_dir: PathBuf,
    pub restart: Vec<String>,
    pub power: Vec<String>,
    pub app_bin: PathBuf,
    pub app_log: PathBuf,
    pub dev_dir: PathBuf,
    pub swap_wait: Duration,
    pub stop_app: Vec<String>,
    pub start_app: Vec<String>,
    pub start_wait: Duration,
    pub journal: Vec<String>,
    pub crash_settle: Duration,
    pub events_every: Duration,
    pub fault_shell: Vec<String>,
    pub stick_dir: PathBuf,
    pub devd_bin: PathBuf,
    pub restart_devd: Vec<String>,
    pub trusted: Vec<u32>,
    pub code_file: PathBuf,
    pub pin_file: PathBuf,
    pub store: Option<PathBuf>,
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_owned()).collect()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            addr: SocketAddr::from(([0, 0, 0, 0], mio_dev::PORT)),
            socket: PathBuf::from(mio_dev::SOCKET),
            dump: strings(&["/usr/local/bin/mio-logs", "-"]),
            follow: vec![
                (
                    "app".into(),
                    strings(&["tail", "-n", "200", "-F", "/run/mio/player.log"]),
                ),
                (
                    "journal".into(),
                    strings(&[
                        "journalctl",
                        "-f",
                        "-n",
                        "50",
                        "-o",
                        "short-monotonic",
                        "--no-pager",
                    ]),
                ),
            ],
            ask_for: Duration::from_secs(60),
            query_for: Duration::from_secs(3),
            shot: strings(&["grim"]),
            runtime_dirs: mio_util::session::owner()
                .map(|(uid, _)| PathBuf::from(format!("/run/user/{uid}")))
                .into_iter()
                .chain([PathBuf::from("/run/user/0")])
                .collect(),
            proc_dir: PathBuf::from("/proc"),
            drm_dir: PathBuf::from("/sys/class/drm"),
            restart: strings(&["pkill", "-TERM", "-x", "mio|mio-crashed"]),
            power: strings(&["systemctl"]),
            app_bin: PathBuf::from("/usr/bin/mio"),
            app_log: PathBuf::from("/run/mio/player.log"),
            dev_dir: PathBuf::from("/run/mio/dev"),
            swap_wait: Duration::from_secs(25),
            stop_app: strings(&["systemctl", "stop", "mio-player"]),
            start_app: strings(&["systemctl", "start", "mio-player"]),
            start_wait: Duration::from_secs(60),
            journal: strings(&["journalctl", "--no-pager", "-q", "-o", "short-monotonic"]),
            crash_settle: Duration::from_secs(3),
            events_every: events::EVERY,
            fault_shell: strings(&["sh", "-c"]),
            stick_dir: PathBuf::from("/run/mio/stick"),
            devd_bin: PathBuf::from("/usr/bin/mio-devd"),
            restart_devd: strings(&["systemctl", "restart", "mio-devd"]),
            trusted: vec![0],
            code_file: PathBuf::from(mio_store::devmode::CODE),
            pin_file: PathBuf::from(mio_store::devmode::PIN),
            store: Some(PathBuf::from(mio_store::devmode::STICK)),
        }
    }
}

struct Cooldown(Backoff);

impl Default for Cooldown {
    fn default() -> Self {
        Self(Backoff::new(COOLDOWN_MIN, COOLDOWN_MAX))
    }
}

impl Cooldown {
    fn wait(&self, now: Instant) -> Option<Duration> {
        self.0.wait(now)
    }

    fn failed(&mut self, now: Instant) {
        self.0.fail(now);
    }

    fn reset(&mut self) {
        self.0.reset();
    }
}

#[derive(Default)]
struct State {
    tls: Option<Arc<ServerConfig>>,
    fingerprint: String,
    paired: Vec<Pairing>,
    app: Option<(u64, UnixStream)>,
    pending: Option<(u64, mpsc::Sender<bool>)>,
    queries: HashMap<u64, mpsc::Sender<serde_json::Value>>,
    next: u64,
    cooldown: Cooldown,
    control: bool,
    faults: Vec<fault::Fault>,
    expect_exit: Option<Instant>,
    last_state: Option<serde_json::Value>,
    command: (String, f64, f64),
}

#[derive(Default, serde::Serialize, Deserialize)]
struct Saved {
    cert: String,
    key: String,
    paired: Vec<Pairing>,
}

#[derive(Clone)]
pub struct Daemon {
    state: Arc<Mutex<State>>,
    app_messages: Arc<Mutex<()>>,
    app_operations: Arc<Mutex<()>>,
    input: Arc<Mutex<Option<uinput::Devices>>>,
    log: Arc<logindex::LogIndex>,
    config: Arc<Config>,
    store: Arc<Option<DevStore>>,
    pub addr: SocketAddr,
}

const MAX_CONNECTIONS: usize = 64;
const MAX_APP_CONNECTIONS: usize = 8;
const MAX_APP_HELLO: usize = 256 << 10;
const MAX_APP_FRAME: usize = 16 << 20;
const APP_FRAME_TIME: Duration = Duration::from_secs(5);

struct Slot(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

pub(crate) fn now_secs() -> u64 {
    mio_util::time::unix_now().max(0) as u64
}

fn load_tls(cert: &str, key: &str) -> Result<(Arc<ServerConfig>, String)> {
    let cert = from_hex(cert).context("bad cert")?;
    let key = from_hex(key).context("bad key")?;
    let fp = fingerprint(&cert);
    Ok((server_config(cert, key)?, fp))
}

fn generate_cert() -> Result<(String, String)> {
    let c = rcgen::generate_simple_self_signed(vec!["mio.local".into()])?;
    Ok((to_hex(c.cert.der()), to_hex(&c.signing_key.serialize_der())))
}

fn clean_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    match name.trim() {
        "" => "PC".into(),
        n => n.to_owned(),
    }
}

impl Daemon {
    pub fn start(config: Config) -> Result<Self> {
        if let Some(dir) = config.socket.parent() {
            fs::create_dir_all(dir)?;
        }
        let _ = fs::remove_file(&config.socket);
        let unix = UnixListener::bind(&config.socket)
            .with_context(|| format!("cannot listen on {}", config.socket.display()))?;
        let session = mio_util::session::owner().filter(|_| unsafe { libc::geteuid() } == 0);
        if let Some((_, gid)) = session {
            std::os::unix::fs::chown(&config.socket, None, Some(gid))?;
        }
        let mode = if session.is_some() { 0o660 } else { 0o600 };
        fs::set_permissions(&config.socket, fs::Permissions::from_mode(mode))?;
        let tcp = TcpListener::bind(config.addr)
            .with_context(|| format!("cannot listen on {}", config.addr))?;
        let daemon = Self {
            state: Arc::default(),
            app_messages: Arc::default(),
            app_operations: Arc::default(),
            input: Arc::default(),
            log: logindex::LogIndex::new(config.app_log.clone()),
            addr: tcp.local_addr()?,
            store: Arc::new(config.store.as_deref().and_then(DevStore::open_in)),
            config: Arc::new(config),
        };
        daemon.load_saved();
        daemon.clear_leftover_faults();
        let d = daemon.clone();
        std::thread::spawn(move || {
            use std::sync::atomic::{AtomicUsize, Ordering};
            let live = Arc::new(AtomicUsize::new(0));
            for stream in unix.incoming().flatten() {
                if session.is_some_and(|(uid, _)| {
                    !mio_helper::peer_uid(&stream)
                        .is_some_and(|peer| peer == uid || d.config.trusted.contains(&peer))
                }) {
                    continue;
                }
                if live.fetch_add(1, Ordering::AcqRel) >= MAX_APP_CONNECTIONS {
                    live.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let d = d.clone();
                let slot = Slot(live.clone());
                let _ = std::thread::Builder::new()
                    .name("devd-app".into())
                    .spawn(move || {
                        let _slot = slot;
                        d.serve_app(stream);
                    });
            }
        });
        let d = daemon.clone();
        std::thread::spawn(move || {
            let live = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            for stream in tcp.incoming().flatten() {
                if live.fetch_add(1, std::sync::atomic::Ordering::AcqRel) >= MAX_CONNECTIONS {
                    live.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                    continue;
                }
                let (d, slot) = (d.clone(), Slot(live.clone()));
                std::thread::spawn(move || {
                    let _slot = slot;
                    d.serve_tcp(stream);
                });
            }
        });
        Ok(daemon)
    }

    fn load_saved(&self) {
        let Some(store) = &*self.store else {
            return;
        };
        let Ok(saved) = serde_json::from_value::<Saved>(store.load().devd) else {
            return;
        };
        let mut st = self.state.lock().unwrap();
        match load_tls(&saved.cert, &saved.key) {
            Ok((tls, fp)) => {
                st.tls = Some(tls);
                st.fingerprint = fp;
            }
            Err(e) => eprintln!("devd: the saved certificate is unusable: {e:#}"),
        }
        st.paired = saved.paired;
    }

    fn save(&self, cert: Option<(String, String)>) {
        let Some(store) = &*self.store else {
            return;
        };
        let mut state = store.load();
        let mut saved = serde_json::from_value::<Saved>(state.devd.clone()).unwrap_or_default();
        if let Some((cert, key)) = cert {
            saved.cert = cert;
            saved.key = key;
        }
        saved.paired = self.state.lock().unwrap().paired.clone();
        state.devd = serde_json::to_value(&saved).unwrap_or_default();
        if let Err(e) = store.save(&state) {
            eprintln!("devd: cannot save the pairings: {e:#}");
        }
    }

    fn ensure_tls(&self) -> Result<()> {
        if self.state.lock().unwrap().tls.is_some() {
            return Ok(());
        }
        let (cert, key) = generate_cert()?;
        let (tls, fp) = load_tls(&cert, &key)?;
        {
            let mut st = self.state.lock().unwrap();
            st.tls = Some(tls);
            st.fingerprint = fp;
        }
        self.save(Some((cert, key)));
        Ok(())
    }

    fn send_pairings(&self) {
        let paired = self.state.lock().unwrap().paired.clone();
        self.send_app(&ToApp::Pairings { paired });
    }

    fn send_app(&self, message: &ToApp) -> bool {
        let mut st = self.state.lock().unwrap();
        let Some((_, writer)) = &mut st.app else {
            return false;
        };
        let sent = writer.write_all(line(message).as_bytes()).is_ok();
        if !sent {
            let _ = writer.shutdown(std::net::Shutdown::Both);
        }
        sent
    }

    fn serve_app(&self, stream: UnixStream) {
        let Ok(writer) = stream.try_clone() else {
            return;
        };
        let _ = writer.set_write_timeout(Some(std::time::Duration::from_secs(2)));
        let trusted =
            mio_helper::peer_uid(&stream).is_some_and(|uid| self.config.trusted.contains(&uid));
        let mut reader = BufReader::new(stream);
        let Ok(Some(first)) =
            mio_helper::read_frame(&mut reader, MAX_APP_HELLO, APP_FRAME_TIME, false)
        else {
            return;
        };
        let Ok(hello @ ToDevd::Hello { .. }) = serde_json::from_slice(&first) else {
            return;
        };
        let id = {
            let _messages = self.app_messages.lock().unwrap();
            let mut st = self.state.lock().unwrap();
            st.next += 1;
            let id = st.next;
            if let Some((_, previous)) = st.app.replace((id, writer)) {
                let _ = previous.shutdown(std::net::Shutdown::Both);
            }
            st.pending = None;
            st.queries.clear();
            drop(st);
            if let Err(e) = self.on_app(hello, trusted) {
                eprintln!("devd: {e:#}");
            }
            id
        };
        while let Ok(Some(frame)) =
            mio_helper::read_frame(&mut reader, MAX_APP_FRAME, APP_FRAME_TIME, true)
        {
            let _messages = self.app_messages.lock().unwrap();
            if self.app_generation() != id {
                break;
            }
            match serde_json::from_slice::<ToDevd>(&frame) {
                Ok(ToDevd::Hello { .. }) => break,
                Ok(message) => {
                    if let Err(e) = self.on_app(message, trusted) {
                        eprintln!("devd: {e:#}");
                    }
                }
                Err(e) => eprintln!("devd: bad message from the app: {e}"),
            }
        }
        let _messages = self.app_messages.lock().unwrap();
        let current = {
            let mut st = self.state.lock().unwrap();
            let current = st.app.as_ref().is_some_and(|(i, _)| *i == id);
            if current {
                st.app = None;
                st.pending = None;
                st.queries.clear();
            }
            current
        };
        if current {
            self.app_gone();
        }
    }

    fn on_app(&self, message: ToDevd, trusted: bool) -> Result<()> {
        match message {
            ToDevd::Hello { control, .. } if !trusted => {
                self.ensure_tls()?;
                let mut st = self.state.lock().unwrap();
                st.control = control;
                st.expect_exit = None;
                drop(st);
                self.send_pairings();
            }
            ToDevd::Paired { paired } if !trusted => {
                self.state
                    .lock()
                    .unwrap()
                    .paired
                    .retain(|p| paired.iter().any(|kept| kept.id == p.id));
                self.save(None);
            }
            ToDevd::Hello {
                cert,
                key,
                paired,
                control,
            } => {
                let loaded = match cert.zip(key) {
                    Some((c, k)) => load_tls(&c, &k)
                        .map_err(|e| eprintln!("devd: the saved certificate is unusable: {e:#}"))
                        .ok(),
                    None => None,
                };
                let (tls, fp) = match loaded {
                    Some(t) => t,
                    None => {
                        let (cert, key) = generate_cert()?;
                        let t = load_tls(&cert, &key)?;
                        self.send_app(&ToApp::SaveCert { cert, key });
                        t
                    }
                };
                let mut st = self.state.lock().unwrap();
                st.tls = Some(tls);
                st.fingerprint = fp;
                st.paired = paired;
                st.control = control;
                st.expect_exit = None;
            }
            ToDevd::Control { on } => self.state.lock().unwrap().control = on,
            ToDevd::Paired { paired } => self.state.lock().unwrap().paired = paired,
            ToDevd::Answer { id, ok } => {
                let mut st = self.state.lock().unwrap();
                if st.pending.as_ref().is_some_and(|(p, _)| *p == id)
                    && let Some((_, tx)) = st.pending.take()
                {
                    let _ = tx.send(ok);
                }
            }
            ToDevd::Reply { id, data } => {
                if let Some(tx) = self.state.lock().unwrap().queries.remove(&id) {
                    let _ = tx.send(data);
                }
            }
        }
        Ok(())
    }

    fn serve_tcp(&self, tcp: TcpStream) {
        let Some(config) = self.state.lock().unwrap().tls.clone() else {
            return;
        };
        let peer = tcp
            .peer_addr()
            .map_or(IpAddr::from([0, 0, 0, 0]), |a| a.ip());
        let _ = tcp.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(30)));
        let Ok(conn) = ServerConnection::new(config) else {
            return;
        };
        let mut r = BufReader::new(StreamOwned::new(conn, tcp));
        let Ok(req) = Request::read(&mut r) else {
            return;
        };
        if let Err(e) = self.route(&req, &mut r, peer)
            && e.kind() != ErrorKind::BrokenPipe
        {
            eprintln!("devd: {} {}: {e}", req.method, req.path);
        }
        let tls = r.get_mut();
        tls.conn.send_close_notify();
        let _ = tls.flush();
    }

    fn authorized(&self, req: &Request) -> Option<Pairing> {
        let hash = token_hash(req.bearer()?);
        let st = self.state.lock().unwrap();
        st.paired.iter().find(|p| p.hash == hash).cloned()
    }

    fn route(&self, req: &Request, r: &mut BufReader<Tls>, peer: IpAddr) -> io::Result<()> {
        if (req.method.as_str(), req.path.as_str()) == ("POST", "/pair") {
            return self.pair(req, r, peer);
        }
        let Some(pairing) = self.authorized(req) else {
            return respond_error(r.get_mut(), 401, "this PC is not paired with this machine");
        };
        let since_last = self.track_command(req.header("x-mio-command").unwrap_or(""));
        let w = r.get_mut();
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/ping") => {
                let fp = self.state.lock().unwrap().fingerprint.clone();
                respond_json(
                    w,
                    200,
                    &serde_json::json!({ "name": pairing.name, "fingerprint": fp }),
                )
            }
            ("GET", "/logs") if req.param("since").is_some() => self.logs_since(req, since_last, w),
            ("GET", "/logs") => self.dump(w),
            ("GET", "/logs/follow") => self.follow(req, r),
            ("GET", "/events") => self.events(req, r),
            ("GET", p) if p == "/crashes" || p.starts_with("/crashes/") => self.crashes(p, w),
            ("GET", "/shot") => self.shot(req, w),
            ("GET", "/tree" | "/state") => match self.ask_app(&req.path[1..]) {
                Ok(data) => {
                    if req.path == "/state" {
                        self.state.lock().unwrap().last_state = Some(data.clone());
                    }
                    respond_json(w, 200, &data)
                }
                Err(e) => respond_error(w, 503, e),
            },
            ("GET", "/perf") => self.perf(req, w),
            ("POST", "/update") => self.update(req, r, &pairing),
            ("GET", "/update") => match self.ask_app("update_status") {
                Ok(v) => respond_json(w, 200, &v),
                Err(e) => respond_error(w, 503, e),
            },
            ("GET", "/control") => {
                let on = self.state.lock().unwrap().control;
                respond_json(w, 200, &serde_json::json!({ "control": on }))
            }
            ("POST", "/control") => self.control(req, r, &pairing),
            _ if !self.state.lock().unwrap().control => {
                respond_error(w, 403, "remote control is off on the device")
            }
            _ => self.remote(req, r),
        }
    }

    fn pair(&self, req: &Request, r: &mut BufReader<Tls>, peer: IpAddr) -> io::Result<()> {
        #[derive(Deserialize)]
        struct Body {
            name: String,
            nonce: String,
            #[serde(default)]
            proof: String,
        }
        let body = match req.body(r, 4096) {
            Ok(b) => b,
            Err(_) => return respond_error(r.get_mut(), 413, "request too large"),
        };
        let w = r.get_mut();
        let Ok(body) = serde_json::from_slice::<Body>(&body) else {
            return respond_error(w, 400, "expected {name, nonce, proof}");
        };
        if !(32..=128).contains(&body.nonce.len()) || from_hex(&body.nonce).is_none() {
            return respond_error(w, 400, "the nonce must be 32 to 128 hex digits");
        }
        let Some(code) = mio_store::devmode::read_root_file(&self.config.code_file)
            .map(|c| String::from_utf8_lossy(&c).trim().to_owned())
            .filter(|c| !c.is_empty())
        else {
            return respond_error(
                w,
                403,
                "no pair code this boot: turn developer mode off and on, restart and use the code on the screen",
            );
        };
        let fp = {
            let mut st = self.state.lock().unwrap();
            if let Some(wait) = st.cooldown.wait(Instant::now()) {
                return respond_error(
                    w,
                    429,
                    &format!("wrong code recently, try again in {} s", wait.as_secs() + 1),
                );
            }
            let expected = pair_proof(&code, &st.fingerprint, &body.nonce);
            if !same(expected.as_bytes(), body.proof.as_bytes()) {
                st.cooldown.failed(Instant::now());
                drop(st);
                eprintln!("devd: a pairing from {peer} had the wrong code");
                return respond_error(w, 403, "wrong pair code");
            }
            st.cooldown.reset();
            st.fingerprint.clone()
        };
        let (Ok(token), Ok(pid)) = (random_hex(32), random_hex(4)) else {
            return respond_error(w, 503, "no randomness");
        };
        let pairing = Pairing {
            id: pid.clone(),
            name: clean_name(&body.name),
            hash: token_hash(&token),
            added: now_secs(),
        };
        self.state.lock().unwrap().paired.push(pairing.clone());
        let _ = fs::remove_file(&self.config.code_file);
        self.save(None);
        self.send_app(&ToApp::AddPairing { pairing });
        respond_json(
            w,
            200,
            &serde_json::json!({ "token": token, "id": pid, "fingerprint": fp }),
        )
    }

    fn confirm(&self, nonce: &str, label: String) -> Result<(), (u16, String)> {
        let (id, code, rx) = {
            let mut st = self.state.lock().unwrap();
            if st.app.is_none() {
                return Err((503, "the app is not running".into()));
            }
            if let Some(wait) = st.cooldown.wait(Instant::now()) {
                return Err((
                    429,
                    format!("declined recently, try again in {} s", wait.as_secs() + 1),
                ));
            }
            if st.pending.is_some() {
                return Err((409, "another request is waiting on the device".into()));
            }
            st.next += 1;
            let (tx, rx) = mpsc::channel();
            st.pending = Some((st.next, tx));
            (st.next, pair_code(&st.fingerprint, nonce), rx)
        };
        self.send_app(&ToApp::AskControl {
            id,
            name: label,
            code,
        });
        let answer = rx.recv_timeout(self.config.ask_for);
        let mut st = self.state.lock().unwrap();
        if st.pending.as_ref().is_some_and(|(p, _)| *p == id) {
            st.pending = None;
        }
        match answer {
            Ok(true) => {
                st.cooldown.reset();
                Ok(())
            }
            Ok(false) => {
                st.cooldown.failed(Instant::now());
                Err((403, "declined on the device".into()))
            }
            Err(_) => {
                st.cooldown.failed(Instant::now());
                drop(st);
                self.send_app(&ToApp::Cancel { id });
                Err((408, "not confirmed on the device in time".into()))
            }
        }
    }

    fn control(&self, req: &Request, r: &mut BufReader<Tls>, pairing: &Pairing) -> io::Result<()> {
        #[derive(Deserialize)]
        struct Body {
            on: bool,
            #[serde(default)]
            nonce: String,
        }
        let body = match req.body(r, 4096) {
            Ok(b) => b,
            Err(_) => return respond_error(r.get_mut(), 413, "request too large"),
        };
        let w = r.get_mut();
        let Ok(body) = serde_json::from_slice::<Body>(&body) else {
            return respond_error(w, 400, "expected {on, nonce}");
        };
        if body.on && !self.state.lock().unwrap().control {
            if !(32..=128).contains(&body.nonce.len()) || from_hex(&body.nonce).is_none() {
                return respond_error(w, 400, "the nonce must be 32 to 128 hex digits");
            }
            if let Err((code, message)) = self.confirm(&body.nonce, pairing.name.clone()) {
                return respond_error(w, code, &message);
            }
        }
        self.state.lock().unwrap().control = body.on;
        self.send_app(&ToApp::SetControl { on: body.on });
        respond_json(w, 200, &serde_json::json!({ "control": body.on }))
    }

    fn track_command(&self, id: &str) -> f64 {
        let now = logindex::monotonic();
        let mut st = self.state.lock().unwrap();
        let (last, start, prev) = &mut st.command;
        if id.is_empty() {
            return *start;
        }
        if last != id {
            *prev = *start;
            *start = now;
            id.clone_into(last);
        }
        *prev
    }

    fn logs_since(&self, req: &Request, since_last: f64, w: &mut Tls) -> io::Result<()> {
        let now = logindex::monotonic();
        let since = match req.param("since").unwrap_or("") {
            "last" => since_last,
            s => match s.trim_end_matches('s').parse::<f64>() {
                Ok(secs) if secs >= 0.0 => now - secs,
                _ => return respond_error(w, 400, "since is seconds or last"),
            },
        };
        let source = req.param("source").unwrap_or("app,journal");
        let mut lines: Vec<(f64, String)> = Vec::new();
        if source.split(',').any(|s| s == "app") {
            lines.extend(
                self.log
                    .lines_since(since, 5000)
                    .into_iter()
                    .map(|(t, l)| (t, format!("[{t:>10.3}] app: {l}"))),
            );
        }
        if source.split(',').any(|s| s == "journal") {
            for l in self.journal_since(since).lines() {
                let t = l
                    .strip_prefix('[')
                    .and_then(|r| r.split_once(']'))
                    .and_then(|(n, _)| n.trim().parse::<f64>().ok());
                if let Some(t) = t.filter(|t| *t >= since) {
                    let rest = l.split_once("] ").map_or(l, |(_, r)| r);
                    lines.push((t, format!("[{t:>10.3}] sys: {rest}")));
                }
            }
        }
        lines.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut text = String::new();
        for (_, l) in &lines {
            text.push_str(l);
            text.push('\n');
        }
        respond(w, 200, "text/plain; charset=utf-8", text.as_bytes())
    }

    fn dump(&self, w: &mut Tls) -> io::Result<()> {
        let Some((cmd, args)) = self.config.dump.split_first() else {
            return respond_error(w, 404, "no log report");
        };
        match Command::new(cmd).args(args).stdin(Stdio::null()).output() {
            Ok(out) => {
                let mut text = out.stdout;
                text.extend_from_slice(&out.stderr);
                respond(w, 200, "text/plain; charset=utf-8", &text)
            }
            Err(e) => respond_error(w, 503, &format!("cannot run {cmd}: {e}")),
        }
    }

    fn follow(&self, req: &Request, r: &mut BufReader<Tls>) -> io::Result<()> {
        let wanted: Vec<&str> = req
            .param("source")
            .filter(|s| !s.is_empty())
            .map(|s| s.split(',').collect())
            .unwrap_or_default();
        let sources: Vec<_> = self
            .config
            .follow
            .iter()
            .filter(|(name, _)| wanted.is_empty() || wanted.contains(&name.as_str()))
            .collect();
        let w = r.get_mut();
        if sources.is_empty() {
            return respond_error(w, 404, "no such log source");
        }
        stream_head(w, "text/plain; charset=utf-8")?;
        let (tx, rx) = mpsc::channel::<String>();
        let mut children = Vec::new();
        for (name, cmd) in sources {
            let Some((program, args)) = cmd.split_first() else {
                continue;
            };
            let child = Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            match child {
                Ok(mut child) => {
                    if let Some(out) = child.stdout.take() {
                        let (tx, name) = (tx.clone(), name.clone());
                        std::thread::spawn(move || {
                            for l in BufReader::new(out).lines().map_while(Result::ok) {
                                if tx.send(format!("{name}: {l}\n")).is_err() {
                                    break;
                                }
                            }
                        });
                    }
                    children.push(child);
                }
                Err(e) => w.write_all(format!("devd: cannot follow {name}: {e}\n").as_bytes())?,
            }
        }
        drop(tx);
        w.flush()?;
        let result = loop {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(text) => {
                    if let Err(e) = w.write_all(text.as_bytes()).and_then(|()| w.flush()) {
                        break Err(e);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if peer_closed(&w.sock) {
                        break Ok(());
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
            }
        };
        for mut child in children {
            let _ = child.kill();
            let _ = child.wait();
        }
        match result {
            Err(e) if matches!(e.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset) => {
                Ok(())
            }
            other => other,
        }
    }
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn peer_closed(sock: &TcpStream) -> bool {
    if sock.set_nonblocking(true).is_err() {
        return true;
    }
    let mut b = [0u8; 1];
    let closed = !matches!(sock.peek(&mut b), Err(e) if e.kind() == ErrorKind::WouldBlock);
    let _ = sock.set_nonblocking(false);
    closed
}

impl Daemon {
    pub fn ask_app(&self, what: &str) -> Result<serde_json::Value, &'static str> {
        self.ask_app_with(what, serde_json::Value::Null)
    }

    pub fn ask_app_with(
        &self,
        what: &str,
        arg: serde_json::Value,
    ) -> Result<serde_json::Value, &'static str> {
        self.ask_generation(None, what, arg)
    }

    fn ask_generation(
        &self,
        generation: Option<u64>,
        what: &str,
        arg: serde_json::Value,
    ) -> Result<serde_json::Value, &'static str> {
        let (id, rx) = {
            let mut st = self.state.lock().unwrap();
            if !st
                .app
                .as_ref()
                .is_some_and(|(id, _)| generation.is_none_or(|want| want == *id))
            {
                return Err("the app is not running");
            }
            st.next += 1;
            let (tx, rx) = mpsc::channel();
            let id = st.next;
            let (_, writer) = st.app.as_mut().unwrap();
            if writer
                .write_all(
                    line(&ToApp::Query {
                        id,
                        what: what.to_owned(),
                        arg,
                    })
                    .as_bytes(),
                )
                .is_err()
            {
                let _ = writer.shutdown(std::net::Shutdown::Both);
                return Err("the app is not answering");
            }
            st.queries.insert(id, tx);
            (id, rx)
        };
        let answer = rx.recv_timeout(self.config.query_for);
        self.state.lock().unwrap().queries.remove(&id);
        answer.map_err(|_| "the app is not answering")
    }

    fn wayland_display(&self) -> Option<(&Path, String)> {
        self.config.runtime_dirs.iter().find_map(|dir| {
            let mut names: Vec<String> = fs::read_dir(dir)
                .ok()?
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| n.starts_with("wayland-") && !n.ends_with(".lock"))
                .collect();
            names.sort();
            Some((dir.as_path(), names.into_iter().next()?))
        })
    }

    fn shot(&self, req: &Request, w: &mut Tls) -> io::Result<()> {
        let Some((program, base)) = self.config.shot.split_first() else {
            return respond_error(w, 404, "no screenshot tool");
        };
        let Some((runtime_dir, display)) = self.wayland_display() else {
            return respond_error(w, 503, "no Wayland display is running");
        };
        let mut cmd = Command::new(program);
        cmd.args(base)
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .env("WAYLAND_DISPLAY", display)
            .args(["-t", "png"]);
        if let Some(scale) = req.param("scale").and_then(|s| s.parse::<f32>().ok())
            && scale > 0.0
            && scale <= 4.0
        {
            cmd.args(["-s", &scale.to_string()]);
        }
        match cmd.arg("-").stdin(Stdio::null()).output() {
            Ok(out) if out.status.success() && !out.stdout.is_empty() => {
                respond(w, 200, "image/png", &out.stdout)
            }
            Ok(out) => respond_error(
                w,
                503,
                &format!(
                    "{program} failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            ),
            Err(e) => respond_error(w, 503, &format!("cannot run {program}: {e}")),
        }
    }

    fn perf(&self, req: &Request, w: &mut Tls) -> io::Result<()> {
        let window = req
            .param("window")
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|s| (0.1..=10.0).contains(s))
            .unwrap_or(1.0);
        let proc = &self.config.proc_dir;
        let before = perf::Sample::take(proc);
        let app_before = self.ask_app("perf").ok();
        std::thread::sleep(Duration::from_secs_f64(window));
        let after = perf::Sample::take(proc);
        let app_after = self.ask_app("perf").ok();
        let mut report = perf::report(&before, &after, window);
        if let (Some(a), Some(b)) = (app_before, app_after) {
            let rate = |key: &str| {
                let d = b[key]
                    .as_u64()
                    .unwrap_or(0)
                    .saturating_sub(a[key].as_u64().unwrap_or(0));
                ((d as f64 / window) * 10.0).round() / 10.0
            };
            report["app"] = serde_json::json!({
                "ui_passes_per_s": rate("ui_passes"),
                "video_draws_per_s": rate("video_draws"),
                "ui_passes": b["ui_passes"],
                "video_draws": b["video_draws"],
                "display_hz": b["display_hz"],
            });
        }
        respond_json(w, 200, &report)
    }
}

impl Daemon {
    fn update(&self, req: &Request, r: &mut BufReader<Tls>, pairing: &Pairing) -> io::Result<()> {
        let body = match req.body(r, 4096) {
            Ok(b) => b,
            Err(_) => return respond_error(r.get_mut(), 413, "request too large"),
        };
        let w = r.get_mut();
        let Ok(mut body) = serde_json::from_slice::<serde_json::Value>(&body) else {
            return respond_error(w, 400, "expected {url, code}");
        };
        let code = body["code"].as_str().unwrap_or("");
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return respond_error(w, 400, "the code must be 6 digits");
        }
        body["from"] = pairing.name.clone().into();
        let pin = body["manifest_sha256"].as_str().unwrap_or("");
        if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
            return respond_error(w, 400, "no manifest_sha256: update cargo x on the PC");
        }
        let until = now_secs() + mio_store::devmode::PIN_FOR_SECS;
        if let Err(e) = mio_store::devmode::write_root_file(
            &self.config.pin_file,
            format!("{until} {pin}").as_bytes(),
        ) {
            return respond_error(w, 503, &format!("cannot allow the update: {e:#}"));
        }
        match self.ask_app_with("update", body) {
            Ok(v) if v.get("error").is_none() => respond_json(w, 200, &v),
            Ok(v) => respond_json(w, 409, &v),
            Err(e) => respond_error(w, 503, e),
        }
    }
}
