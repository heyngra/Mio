use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;

use mio_dev::http::{Client, Reply};
use mio_dev::pin::Pin;
use serde::{Deserialize, Serialize};

const HELP: &str = "Usage: cargo x dev [--host HOST[:PORT]] <command>

Commands:
  pair            pair this PC with the machine (confirm the code on its screen)
  ping            check the connection and the pairing
  logs [-f] [--source app,journal]
                  print the log report; -f follows the logs live
  shot [-o FILE] [--jpeg] [--scale S]
                  save a screenshot (default .local/shots/) and print its path
  tree [--find TEXT] [--json]
                  list the visible UI elements with labels and screen bounds
  state           print the app state: screen, popup, playback
  perf [--window S] [--watch]
                  CPU, memory and repaints over a window (default 1 s)
  machines        list the machines this PC is paired with

The host defaults to the one last used, then mio.local.";

#[derive(Serialize, Deserialize, Clone)]
struct Machine {
    fingerprint: String,
    token: String,
    host: String,
}

fn store_path() -> PathBuf {
    crate::root()
        .join(".local")
        .join("dev")
        .join("pairings.json")
}

fn load() -> Vec<Machine> {
    fs::read(store_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save(machines: &[Machine]) -> Result<(), String> {
    let path = store_path();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(machines).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn remember(fingerprint: &str, token: Option<String>, host: &str) -> Result<(), String> {
    let mut machines = load();
    if token.is_some() {
        machines.retain(|m| m.host != host || m.fingerprint == fingerprint);
    }
    let old = machines
        .iter()
        .position(|m| m.fingerprint == fingerprint)
        .map(|i| machines.remove(i));
    let Some(token) = token.or(old.map(|m| m.token)) else {
        return Ok(());
    };
    machines.insert(
        0,
        Machine {
            fingerprint: fingerprint.to_owned(),
            token,
            host: host.to_owned(),
        },
    );
    save(&machines)
}

fn resolve(host: &str) -> Result<SocketAddr, String> {
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (
            name,
            port.parse().map_err(|_| format!("bad port in {host}"))?,
        ),
        None => (host, mio_dev::PORT),
    };
    (name, port)
        .to_socket_addrs()
        .map_err(|e| {
            format!(
                "cannot find {host}: {e}. Is developer mode on? Pass --host with the machine's IP"
            )
        })?
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| format!("{host} has no IPv4 address"))
}

fn random_hex(n: usize) -> Result<String, String> {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).map_err(|e| e.to_string())?;
    Ok(mio_dev::to_hex(&b))
}

fn io_error(host: &str, e: std::io::Error) -> String {
    format!("{host}: {e}")
}

fn error_of(reply: Reply) -> String {
    let status = reply.response.status;
    let message = reply
        .json()
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_owned))
        .unwrap_or_default();
    match status {
        401 => format!("{message}: run `cargo x dev pair`"),
        _ => format!("{message} ({status})"),
    }
}

struct Session {
    client: Client,
    host: String,
}

impl Session {
    fn open(host: Option<String>, timeout: Option<Duration>) -> Result<Self, String> {
        let machines = load();
        if machines.is_empty() {
            return Err("this PC is not paired yet: run `cargo x dev pair [--host HOST]`".into());
        }
        let host = host.unwrap_or_else(|| machines[0].host.clone());
        let client = Client {
            addr: resolve(&host)?,
            pin: Pin::only(machines.iter().map(|m| m.fingerprint.clone()).collect()),
            tokens: machines
                .iter()
                .map(|m| (m.fingerprint.clone(), m.token.clone()))
                .collect(),
            timeout,
        };
        Ok(Self { client, host })
    }

    fn get(&self, path: &str) -> Result<Reply, String> {
        let reply = self
            .client
            .send("GET", path, b"")
            .map_err(|e| io_error(&self.host, e))?;
        if reply.response.status != 200 {
            return Err(error_of(reply));
        }
        if let Some(fp) = self.client.pin.seen() {
            remember(&fp, None, &self.host)?;
        }
        Ok(reply)
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    let mut host = None;
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--host" => host = Some(it.next().ok_or("--host needs a host")?.clone()),
            _ => rest.push(a.as_str()),
        }
    }
    match rest.as_slice() {
        ["pair"] => pair(host),
        ["ping"] => ping(host),
        ["logs", opts @ ..] => logs(host, opts),
        ["shot", opts @ ..] => shot(host, opts),
        ["tree", opts @ ..] => tree(host, opts),
        ["state"] => state(host),
        ["perf", opts @ ..] => perf(host, opts),
        ["machines"] => {
            for m in load() {
                println!("{}  {}", &m.fingerprint[..16], m.host);
            }
            Ok(())
        }
        [] | ["help" | "--help" | "-h"] => {
            println!("{HELP}");
            Ok(())
        }
        other => Err(format!("unknown dev command {}\n\n{HELP}", other.join(" "))),
    }
}

fn pair(host: Option<String>) -> Result<(), String> {
    let host = host
        .or_else(|| load().first().map(|m| m.host.clone()))
        .unwrap_or_else(|| "mio.local".into());
    let client = Client {
        addr: resolve(&host)?,
        pin: Pin::any(),
        tokens: Vec::new(),
        timeout: Some(Duration::from_secs(90)),
    };
    let (tls, fp) = client.connect().map_err(|e| io_error(&host, e))?;
    let nonce = random_hex(16)?;
    println!(
        "dev: confirm on the machine, the code is {}",
        mio_dev::pair_code(&fp, &nonce)
    );
    let name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .or_else(|_| fs::read_to_string("/etc/hostname").map(|h| h.trim().to_owned()))
        .unwrap_or_else(|_| "PC".into());
    let body = serde_json::json!({ "name": name, "nonce": nonce }).to_string();
    let reply = client
        .request(tls, &fp, "POST", "/pair", body.as_bytes())
        .map_err(|e| io_error(&host, e))?;
    if reply.response.status != 200 {
        return Err(error_of(reply));
    }
    let v = reply.json().map_err(|e| io_error(&host, e))?;
    let token = v["token"].as_str().ok_or("the machine sent no token")?;
    if v["fingerprint"].as_str() != Some(fp.as_str()) {
        return Err("the machine's certificate changed during pairing".into());
    }
    remember(&fp, Some(token.to_owned()), &host)?;
    println!("dev: paired with {host} ({})", &fp[..16]);
    Ok(())
}

fn ping(host: Option<String>) -> Result<(), String> {
    let s = Session::open(host, Some(Duration::from_secs(10)))?;
    let v = s.get("/ping")?.json().map_err(|e| io_error(&s.host, e))?;
    println!(
        "dev: {} knows this PC as {}",
        s.host,
        v["name"].as_str().unwrap_or("?")
    );
    Ok(())
}

fn logs(host: Option<String>, opts: &[&str]) -> Result<(), String> {
    let mut follow = false;
    let mut source = None;
    let mut it = opts.iter();
    while let Some(o) = it.next() {
        match *o {
            "-f" | "--follow" => follow = true,
            "--source" => source = Some(*it.next().ok_or("--source needs a list")?),
            other => return Err(format!("unknown logs option {other}")),
        }
    }
    if !follow {
        let s = Session::open(host, Some(Duration::from_secs(30)))?;
        let text = s.get("/logs")?.bytes().map_err(|e| io_error(&s.host, e))?;
        return std::io::stdout()
            .write_all(&text)
            .map_err(|e| e.to_string());
    }
    let s = Session::open(host, None)?;
    let path = match source {
        Some(list) => format!("/logs/follow?source={list}"),
        None => "/logs/follow".into(),
    };
    let mut reply = s.get(&path)?;
    let mut out = std::io::stdout();
    let mut buf = [0u8; 8192];
    loop {
        match reply.body.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                out.flush().map_err(|e| e.to_string())?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(io_error(&s.host, e)),
        }
    }
}

fn json_of(s: &Session, path: &str) -> Result<serde_json::Value, String> {
    s.get(path)?.json().map_err(|e| io_error(&s.host, e))
}

fn shot(host: Option<String>, opts: &[&str]) -> Result<(), String> {
    let (mut out, mut jpeg, mut scale) = (None, false, None);
    let mut it = opts.iter();
    while let Some(o) = it.next() {
        match *o {
            "-o" => out = Some(PathBuf::from(*it.next().ok_or("-o needs a file")?)),
            "--jpeg" => jpeg = true,
            "--scale" => scale = Some(*it.next().ok_or("--scale needs a number")?),
            other => return Err(format!("unknown shot option {other}")),
        }
    }
    let s = Session::open(host, Some(Duration::from_secs(30)))?;
    let mut path = String::from("/shot?format=");
    path.push_str(if jpeg { "jpeg" } else { "png" });
    if let Some(scale) = scale {
        path.push_str("&scale=");
        path.push_str(scale);
    }
    let bytes = s.get(&path)?.bytes().map_err(|e| io_error(&s.host, e))?;
    let out = match out {
        Some(p) => p,
        None => {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            crate::root()
                .join(".local")
                .join("shots")
                .join(format!("shot-{secs}.{}", if jpeg { "jpg" } else { "png" }))
        }
    };
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    fs::write(&out, &bytes).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    println!("{}", out.display());
    Ok(())
}

fn tree(host: Option<String>, opts: &[&str]) -> Result<(), String> {
    let (mut find, mut raw) = (None, false);
    let mut it = opts.iter();
    while let Some(o) = it.next() {
        match *o {
            "--find" => find = Some(it.next().ok_or("--find needs text")?.to_lowercase()),
            "--json" => raw = true,
            other => return Err(format!("unknown tree option {other}")),
        }
    }
    let s = Session::open(host, Some(Duration::from_secs(10)))?;
    let v = json_of(&s, "/tree")?;
    let empty = Vec::new();
    let elements: Vec<&serde_json::Value> = v["elements"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter(|e| {
            find.as_ref().is_none_or(|f| {
                e["label"]
                    .as_str()
                    .is_some_and(|l| l.to_lowercase().contains(f))
            })
        })
        .collect();
    if raw {
        println!(
            "{}",
            serde_json::to_string_pretty(&elements).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    println!("screen {}x{} scale {}", v["width"], v["height"], v["scale"]);
    for e in elements {
        println!(
            "{:>5},{:<5} {:>5}x{:<5} {:<10} {}",
            px(&e["x"]),
            px(&e["y"]),
            px(&e["w"]),
            px(&e["h"]),
            e["role"].as_str().unwrap_or("-"),
            e["label"].as_str().unwrap_or("")
        );
    }
    Ok(())
}

fn state(host: Option<String>) -> Result<(), String> {
    let s = Session::open(host, Some(Duration::from_secs(10)))?;
    let v = json_of(&s, "/state")?;
    println!(
        "{}",
        serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn perf(host: Option<String>, opts: &[&str]) -> Result<(), String> {
    let (mut window, mut watch) = ("1".to_owned(), false);
    let mut it = opts.iter();
    while let Some(o) = it.next() {
        match *o {
            "--window" => window = it.next().ok_or("--window needs seconds")?.to_string(),
            "--watch" => watch = true,
            other => return Err(format!("unknown perf option {other}")),
        }
    }
    let s = Session::open(host, Some(Duration::from_secs(30)))?;
    loop {
        let v = json_of(&s, &format!("/perf?window={window}"))?;
        let app = &v["app"];
        println!(
            "cpu {}% | mem {} of {} MiB free | load {} | ui {}/s video {}/s display {} Hz",
            v["cpu_percent"],
            v["mem_available_mib"],
            v["mem_total_mib"],
            v["load"][0],
            app["ui_passes_per_s"],
            app["video_draws_per_s"],
            app["display_hz"]
                .as_f64()
                .map_or("?".into(), |hz| format!("{hz:.2}")),
        );
        if !watch {
            for p in v["processes"].as_array().into_iter().flatten() {
                println!(
                    "  {:<14} {:>6}%  {:>7} MiB  pid {}",
                    p["name"].as_str().unwrap_or("?"),
                    p["cpu_percent"],
                    p["rss_mib"],
                    p["pid"]
                );
            }
            return Ok(());
        }
    }
}

fn px(v: &serde_json::Value) -> i64 {
    v.as_f64().map_or(0, |f| f.round() as i64)
}
