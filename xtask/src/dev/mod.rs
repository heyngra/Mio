use std::fs;
use std::io::Write;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use mio_dev::http::{Client, Reply};
use mio_dev::pin::Pin;
use serde::{Deserialize, Serialize};

mod flow;
mod help;
mod vm;
mod watch;

pub(crate) use vm::{VM_HOST, seed as vm_seed};

#[derive(Clone, Default)]
pub struct Ctx {
    pub host: Option<String>,
    pub shot: bool,
    pub quiet: bool,
    pub settle: bool,
}

#[derive(Serialize, Deserialize, Clone)]
struct Machine {
    fingerprint: String,
    token: String,
    host: String,
}

fn store_path() -> PathBuf {
    if let Some(path) = std::env::var_os("MIO_DEV_PAIRINGS") {
        return PathBuf::from(path);
    }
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
    write_private(&path, text.as_bytes())
}

/// Writes a file only this user can read: pairings and VM keys grant root on a stick.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        // mode only applies to new files; an older file keeps its bits otherwise.
        if path.exists() {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(fail)?;
        }
    }
    options
        .open(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(fail)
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

fn alias(host: &str) -> String {
    match host {
        "vm" => VM_HOST.to_owned(),
        other => other.to_owned(),
    }
}

fn command_id() -> String {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| random_hex(8).unwrap_or_default()).clone()
}

fn msys_root() -> Option<String> {
    if !cfg!(windows) || std::env::var_os("MSYSTEM").is_none() {
        return None;
    }
    let exe = std::env::var("EXEPATH").unwrap_or_else(|_| r"C:\Program Files\Git\bin".into());
    let exe = exe.replace('\\', "/");
    let root = exe
        .strip_suffix("/bin")
        .unwrap_or(&exe)
        .trim_end_matches('/');
    Some(root.to_owned())
}

pub fn unmangle(arg: &str, root: &str) -> String {
    let lower = arg.to_lowercase();
    let want = root.to_lowercase();
    let mut out = String::new();
    let mut at = 0;
    while let Some(i) = lower[at..].find(&want) {
        let start = at + i;
        let end = start + want.len();
        let boundary = start == 0 || matches!(arg.as_bytes()[start - 1], b'=' | b':' | b' ');
        let next = arg.as_bytes().get(end).copied();
        if !boundary || !matches!(next, None | Some(b'/') | Some(b' ') | Some(b':')) {
            out.push_str(&arg[at..end]);
            at = end;
            continue;
        }
        out.push_str(&arg[at..start]);
        if next != Some(b'/') {
            out.push('/');
        }
        at = end;
    }
    out.push_str(&arg[at..]);
    out
}

fn resolve(host: &str) -> Result<SocketAddr, String> {
    let host = alias(host);
    let host = host.as_str();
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
        let host = alias(&host.unwrap_or_else(|| default_host(&machines)));
        let client = Client {
            addr: resolve(&host)?,
            pin: Pin::only(machines.iter().map(|m| m.fingerprint.clone()).collect()),
            tokens: machines
                .iter()
                .map(|m| (m.fingerprint.clone(), m.token.clone()))
                .collect(),
            timeout,
            command: command_id(),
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
    let root = msys_root();
    let args: Vec<String> = args
        .iter()
        .map(|a| {
            root.as_deref()
                .map_or_else(|| a.clone(), |r| unmangle(a, r))
        })
        .collect();
    let mut ctx = Ctx {
        settle: true,
        ..Ctx::default()
    };
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--host" => ctx.host = Some(it.next().ok_or("--host needs a host")?.clone()),
            "--shot" if rest.is_empty() => ctx.shot = true,
            "-q" | "--quiet" if rest.is_empty() => ctx.quiet = true,
            "--no-settle" if rest.is_empty() => ctx.settle = false,
            _ => rest.push(a.as_str()),
        }
    }
    dispatch(&ctx, &rest)
}

fn steered(ctx: &Ctx, result: Result<(), String>) -> Result<(), String> {
    result?;
    after(ctx)
}

fn after(ctx: &Ctx) -> Result<(), String> {
    if !ctx.settle && !ctx.shot && ctx.quiet {
        return Ok(());
    }
    let s = session(ctx.host.clone(), 20)?;
    let state = if ctx.settle {
        flow::settle(&s)?
    } else {
        json_of(&s, "/state")?
    };
    if !ctx.quiet {
        println!("{}", flow::summary(&state));
    }
    if ctx.shot {
        let out = default_shot_path(false);
        save_shot(&s, &out, false, None)?;
        println!("{}", out.display());
    }
    Ok(())
}

fn with_flags<'a>(ctx: &Ctx, words: &[&'a str]) -> (Ctx, Vec<&'a str>) {
    let mut ctx = ctx.clone();
    if matches!(words.first(), Some(&("type" | "exec" | "run"))) {
        return (ctx, words.to_vec());
    }
    let mut rest = Vec::new();
    for w in words {
        match *w {
            "--shot" => ctx.shot = true,
            "-q" | "--quiet" => ctx.quiet = true,
            "--no-settle" => ctx.settle = false,
            other => rest.push(other),
        }
    }
    (ctx, rest)
}

pub(crate) fn dispatch(ctx: &Ctx, words: &[&str]) -> Result<(), String> {
    let (ctx, rest) = with_flags(ctx, words);
    let ctx = &ctx;
    let rest = rest.as_slice();
    let host = ctx.host.clone();
    match rest {
        ["pair"] => pair(host),
        ["ping"] => ping(host),
        ["logs", opts @ ..] => logs(ctx, opts),
        ["shot", opts @ ..] => shot(host, opts),
        ["tree", opts @ ..] => tree(host, opts),
        ["state"] => state(host),
        ["perf", opts @ ..] => perf(host, opts),
        ["wait", opts @ ..] => wait(host, opts),
        ["until", conds @ ..] => flow::until(ctx, conds, Some(10.0)),
        ["expect", conds @ ..] => flow::until(ctx, conds, None),
        ["run", args @ ..] => flow::run(ctx, args),
        ["events", opts @ ..] => watch::events(ctx, opts),
        ["crashes"] => watch::crashes(ctx, None),
        ["crashes", id] => watch::crashes(ctx, Some(id)),
        ["idle", opts @ ..] => watch::idle(ctx, opts),
        ["fault", args @ ..] => watch::fault(ctx, args),
        ["faults", args @ ..] => watch::faults(ctx, args),
        ["control", what] => control(host, what),
        ["key", opts @ ..] => steered(ctx, key(host, opts)),
        ["type", text @ ..] => steered(
            ctx,
            steps(host, vec![serde_json::json!({ "type": text.join(" ") })]),
        ),
        [verb @ ("click" | "tap" | "hold"), opts @ ..] => {
            steered(ctx, point_verb(host, verb, opts))
        }
        [verb @ ("drag" | "swipe"), opts @ ..] => steered(ctx, drag(host, verb, opts)),
        ["scroll", opts @ ..] => steered(ctx, scroll(host, opts)),
        ["input", json] => steered(
            ctx,
            steps(
                host,
                serde_json::from_str::<Vec<serde_json::Value>>(json)
                    .map_err(|e| format!("input needs a JSON list of steps: {e}"))?,
            ),
        ),
        ["exec", cmd @ ..] => exec(host, &cmd.join(" ")),
        ["restart"] => steered(ctx, restart(host)),
        [action @ ("reboot" | "poweroff")] => send_json(
            host,
            "POST",
            "/power",
            &format!(r#"{{"action":"{action}"}}"#),
            30,
        ),
        ["push", opts @ ..] => push(host, opts),
        ["push-app", opts @ ..] => push_app(host, opts),
        ["revert-app"] => send_json(host, "DELETE", "/app", "", 90),
        ["push-devd", opts @ ..] => push_devd(host, opts),
        ["revert-devd"] => revert_devd(host),
        ["put", local, remote, opts @ ..] => put(host, local, remote, opts),
        ["player", args @ ..] => steered(ctx, player(host, args)),
        ["files"] => send_json(host, "GET", "/files", "", 30),
        ["revert-files"] => send_json(host, "DELETE", "/files", "", 60),
        ["revert-files", path] => send_json(
            host,
            "DELETE",
            &format!("/files?path={}", mio_dev::http::encode(path)),
            "",
            60,
        ),
        ["snapshot", args @ ..] => snapshot(host, args),
        ["machines"] => {
            for m in load() {
                println!("{}  {}", &m.fingerprint[..16], m.host);
            }
            Ok(())
        }
        ["help", "--json"] => {
            println!(
                "{}",
                serde_json::to_string_pretty(&help::json()).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        [] | ["help" | "--help" | "-h"] => {
            println!("{}", help::text());
            Ok(())
        }
        other => Err(format!(
            "unknown dev command {}; see `cargo x dev help`",
            other.join(" ")
        )),
    }
}

fn pair(host: Option<String>) -> Result<(), String> {
    let host = host
        .or_else(|| Some(default_host(&load())).filter(|h| !h.is_empty()))
        .unwrap_or_else(|| "mio.local".into());
    let client = Client {
        addr: resolve(&host)?,
        pin: Pin::any(),
        tokens: Vec::new(),
        timeout: Some(Duration::from_secs(90)),
        command: String::new(),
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

fn logs(ctx: &Ctx, opts: &[&str]) -> Result<(), String> {
    let host = ctx.host.clone();
    let (mut follow, mut errors) = (false, false);
    let (mut source, mut since, mut grep) = (None, None, None);
    let mut it = opts.iter();
    while let Some(o) = it.next() {
        match *o {
            "-f" | "--follow" => follow = true,
            "--source" => source = Some(*it.next().ok_or("--source needs a list")?),
            "--since" => since = Some(*it.next().ok_or("--since needs seconds or last")?),
            "--errors" => errors = true,
            "--grep" => grep = Some(*it.next().ok_or("--grep needs text")?),
            other => return Err(format!("unknown logs option {other}")),
        }
    }
    if let Some(since) = since.filter(|_| !follow) {
        return watch::logs_since(ctx, since, source, errors, grep);
    }
    if !follow && (errors || grep.is_some()) {
        return watch::logs_since(ctx, "100000", source, errors, grep);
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
    let reply = s.get(&path)?;
    let mut out = std::io::stdout();
    for line in std::io::BufRead::lines(std::io::BufReader::new(reply.body)) {
        let line = match line {
            Ok(l) => l,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(io_error(&s.host, e)),
        };
        if watch::filter_follow(&line, errors, grep) {
            writeln!(out, "{line}").map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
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
    let out = out.unwrap_or_else(|| default_shot_path(jpeg));
    save_shot(&s, &out, jpeg, scale)?;
    println!("{}", out.display());
    Ok(())
}

fn default_shot_path(jpeg: bool) -> PathBuf {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    crate::root()
        .join(".local")
        .join("shots")
        .join(format!("shot-{ms}.{}", if jpeg { "jpg" } else { "png" }))
}

fn save_shot(
    s: &Session,
    out: &std::path::Path,
    jpeg: bool,
    scale: Option<&str>,
) -> Result<(), String> {
    let mut path = String::from("/shot?format=");
    path.push_str(if jpeg { "jpeg" } else { "png" });
    if let Some(scale) = scale {
        path.push_str("&scale=");
        path.push_str(scale);
    }
    let bytes = s.get(&path)?.bytes().map_err(|e| io_error(&s.host, e))?;
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    fs::write(out, &bytes).map_err(|e| format!("cannot write {}: {e}", out.display()))
}

fn tree(host: Option<String>, opts: &[&str]) -> Result<(), String> {
    let (mut find, mut raw, mut only_targets) = (None, false, false);
    let mut it = opts.iter();
    while let Some(o) = it.next() {
        match *o {
            "--find" => find = Some(it.next().ok_or("--find needs text")?.to_lowercase()),
            "--json" => raw = true,
            "--targets" => only_targets = true,
            other => return Err(format!("unknown tree option {other}")),
        }
    }
    let s = Session::open(host, Some(Duration::from_secs(10)))?;
    let v = json_of(&s, "/tree")?;
    let empty = Vec::new();
    let all = v["elements"].as_array().unwrap_or(&empty);
    if only_targets {
        let list: Vec<serde_json::Value> = targets(all)
            .into_iter()
            .filter(|t| {
                find.as_ref().is_none_or(|f| {
                    t["label"]
                        .as_str()
                        .is_some_and(|l| l.to_lowercase().contains(f))
                })
            })
            .collect();
        if raw {
            println!(
                "{}",
                serde_json::to_string(&list).map_err(|e| e.to_string())?
            );
        } else {
            for t in list {
                println!(
                    "{:>5},{:<5} {:>5}x{:<5} {}{}",
                    px(&t["x"]),
                    px(&t["y"]),
                    px(&t["w"]),
                    px(&t["h"]),
                    t["label"].as_str().unwrap_or("?"),
                    if t["input"] == true {
                        "  (text input)"
                    } else {
                        ""
                    }
                );
            }
        }
        return Ok(());
    }
    let elements: Vec<&serde_json::Value> = all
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

fn targets(all: &[serde_json::Value]) -> Vec<serde_json::Value> {
    let f = |e: &serde_json::Value, k: &str| e[k].as_f64().unwrap_or(0.0);
    let (sw, sh) = all.iter().fold((1.0f64, 1.0f64), |(w, h), e| {
        (w.max(f(e, "x") + f(e, "w")), h.max(f(e, "y") + f(e, "h")))
    });
    let mut out = Vec::new();
    for t in all
        .iter()
        .filter(|e| e["tap"] == true || e["input"] == true)
    {
        let (x, y, w, h) = (f(t, "x"), f(t, "y"), f(t, "w"), f(t, "h"));
        let own = t["label"].as_str().map(str::trim).filter(|l| !l.is_empty());
        let mut inside: Vec<&str> = Vec::new();
        if own.is_none() {
            for e in all.iter().filter(|e| e["tap"] != true) {
                let (cx, cy) = (f(e, "x") + f(e, "w") / 2.0, f(e, "y") + f(e, "h") / 2.0);
                if cx >= x
                    && cx <= x + w
                    && cy >= y
                    && cy <= y + h
                    && let Some(l) = e["label"].as_str().map(str::trim).filter(|l| !l.is_empty())
                    && !inside.contains(&l)
                {
                    inside.push(l);
                }
            }
        }
        let big = w * h > 0.4 * sw * sh;
        if big && own.is_none() {
            continue;
        }
        inside.truncate(3);
        let label = own
            .map(str::to_owned)
            .or_else(|| (!inside.is_empty()).then(|| inside.join(" / ")));
        let label = label.or_else(|| {
            t["id"]
                .as_str()
                .map(|id| format!("#{}", id.rsplit("::").next().unwrap_or(id)))
        });
        out.push(serde_json::json!({
            "label": label,
            "x": (x + w / 2.0).round(),
            "y": (y + h / 2.0).round(),
            "w": w.round(),
            "h": h.round(),
            "input": t["input"] == true,
        }));
    }
    out
}

fn px(v: &serde_json::Value) -> i64 {
    v.as_f64().map_or(0, |f| f.round() as i64)
}

impl Session {
    fn send(&self, method: &str, path: &str, body: &[u8]) -> Result<Reply, String> {
        let reply = self
            .client
            .send(method, path, body)
            .map_err(|e| io_error(&self.host, e))?;
        if reply.response.status != 200 {
            return Err(error_of(reply));
        }
        Ok(reply)
    }

    fn send_json(&self, method: &str, path: &str, body: &str) -> Result<serde_json::Value, String> {
        self.send(method, path, body.as_bytes())?
            .json()
            .map_err(|e| io_error(&self.host, e))
    }
}

fn session(host: Option<String>, secs: u64) -> Result<Session, String> {
    Session::open(host, Some(Duration::from_secs(secs)))
}

fn send_json(
    host: Option<String>,
    method: &str,
    path: &str,
    body: &str,
    secs: u64,
) -> Result<(), String> {
    let v = session(host, secs)?.send_json(method, path, body)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn wait(host: Option<String>, opts: &[&str]) -> Result<(), String> {
    let secs: u64 = match opts {
        ["--timeout", s] => s.parse().map_err(|_| "bad --timeout")?,
        [] => 300,
        _ => return Err("usage: wait [--timeout S]".into()),
    };
    let started = std::time::Instant::now();
    let mut last = String::new();
    while started.elapsed() < Duration::from_secs(secs) {
        match session(host.clone(), 5).and_then(|s| s.get("/ping").map(|_| ())) {
            Ok(()) => {
                println!("dev: up after {} s", started.elapsed().as_secs());
                return Ok(());
            }
            Err(e) => last = e,
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Err(format!("no answer after {secs} s: {last}"))
}

fn control(host: Option<String>, what: &str) -> Result<(), String> {
    let s = session(host, 90)?;
    match what {
        "status" => {
            let v = s.send_json("GET", "/control", "")?;
            let on = v["control"] == true;
            println!("dev: remote control is {}", if on { "on" } else { "off" });
            Ok(())
        }
        "off" => {
            s.send_json("POST", "/control", r#"{"on":false}"#)?;
            println!("dev: remote control is off");
            Ok(())
        }
        "on" => {
            let (tls, fp) = s.client.connect().map_err(|e| io_error(&s.host, e))?;
            let nonce = random_hex(16)?;
            println!(
                "dev: confirm on the machine if it asks, the code is {}",
                mio_dev::pair_code(&fp, &nonce)
            );
            let body = serde_json::json!({ "on": true, "nonce": nonce }).to_string();
            let reply = s
                .client
                .request(tls, &fp, "POST", "/control", body.as_bytes())
                .map_err(|e| io_error(&s.host, e))?;
            if reply.response.status != 200 {
                return Err(error_of(reply));
            }
            println!("dev: remote control is on");
            Ok(())
        }
        other => Err(format!("control takes on, off or status, not {other}")),
    }
}

fn steps(host: Option<String>, steps: Vec<serde_json::Value>) -> Result<(), String> {
    let body = serde_json::json!({ "steps": steps }).to_string();
    session(host, 120)?.send_json("POST", "/input", &body)?;
    Ok(())
}

fn key(host: Option<String>, opts: &[&str]) -> Result<(), String> {
    let mut repeat = None;
    let mut chords = Vec::new();
    let mut it = opts.iter();
    while let Some(o) = it.next() {
        match *o {
            "--repeat" => {
                let n: u64 = it
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or("--repeat needs a number")?;
                repeat = Some(n);
            }
            chord => chords.push(chord),
        }
    }
    if chords.is_empty() {
        return Err("key needs a key, e.g. down or ctrl+a".into());
    }
    let list = chords
        .iter()
        .map(|c| {
            let mut s = serde_json::json!({ "key": c });
            if let Some(n) = repeat {
                s["repeat"] = n.into();
            }
            s
        })
        .collect();
    steps(host, list)
}

fn number(s: &str) -> Option<f64> {
    s.parse().ok()
}

fn locate(s: &Session, label: &str) -> Result<(f64, f64), String> {
    let v = json_of(s, "/tree")?;
    let want = label.to_lowercase();
    let empty = Vec::new();
    let all = v["elements"].as_array().unwrap_or(&empty);
    let text = |e: &serde_json::Value| e["label"].as_str().unwrap_or("").trim().to_lowercase();
    let hit = all
        .iter()
        .find(|e| text(e) == want)
        .or_else(|| all.iter().find(|e| text(e).contains(&want)))
        .ok_or_else(|| {
            format!("nothing on screen is labelled {label:?} (see `cargo x dev tree`)")
        })?;
    let center = |k: &str, size: &str| {
        hit[k].as_f64().unwrap_or(0.0) + hit[size].as_f64().unwrap_or(0.0) / 2.0
    };
    let at = (center("x", "w"), center("y", "h"));
    println!(
        "dev: {:?} at {:.0},{:.0}",
        hit["label"].as_str().unwrap_or(""),
        at.0,
        at.1
    );
    Ok(at)
}

fn target(s: &Session, args: &[&str]) -> Result<((f64, f64), usize), String> {
    if let [x, y, ..] = args
        && let (Some(x), Some(y)) = (number(x), number(y))
    {
        return Ok(((x, y), 2));
    }
    let label = args.first().ok_or("give X Y or a label")?;
    Ok((locate(s, label)?, 1))
}

fn point_verb(host: Option<String>, verb: &str, opts: &[&str]) -> Result<(), String> {
    let s = session(host, 120)?;
    let ((x, y), used) = target(&s, opts)?;
    let mut step = serde_json::json!({ verb: [x, y] });
    let mut it = opts[used..].iter();
    while let Some(o) = it.next() {
        match *o {
            "--right" => step["button"] = "right".into(),
            "--double" => step["count"] = 2.into(),
            "--ms" => {
                step["ms"] = it
                    .next()
                    .and_then(|n| n.parse::<u64>().ok())
                    .ok_or("--ms needs a number")?
                    .into()
            }
            other => return Err(format!("unknown {verb} option {other}")),
        }
    }
    let body = serde_json::json!({ "steps": [step] }).to_string();
    s.send_json("POST", "/input", &body)?;
    Ok(())
}

fn drag(host: Option<String>, verb: &str, opts: &[&str]) -> Result<(), String> {
    let n: Vec<f64> = opts.iter().take(4).filter_map(|s| number(s)).collect();
    let [x1, y1, x2, y2] = n[..] else {
        return Err(format!("{verb} needs X1 Y1 X2 Y2"));
    };
    let mut step = serde_json::json!({ verb: [[x1, y1], [x2, y2]] });
    if let ["--ms", ms] = opts.get(4..).unwrap_or_default() {
        step["ms"] = ms.parse::<u64>().map_err(|_| "--ms needs a number")?.into();
    }
    steps(host, vec![step])
}

fn scroll(host: Option<String>, opts: &[&str]) -> Result<(), String> {
    let mut it = opts.iter();
    let dy = it
        .next()
        .and_then(|s| number(s))
        .ok_or("scroll needs DY (positive is down)")?;
    let mut step = serde_json::json!({ "scroll": [0, dy] });
    while let Some(o) = it.next() {
        match *o {
            "--dx" => {
                step["scroll"][0] = it
                    .next()
                    .and_then(|s| number(s))
                    .ok_or("--dx needs a number")?
                    .into()
            }
            "--at" => {
                let x = it.next().and_then(|s| number(s)).ok_or("--at needs X Y")?;
                let y = it.next().and_then(|s| number(s)).ok_or("--at needs X Y")?;
                step["at"] = serde_json::json!([x, y]);
            }
            other => return Err(format!("unknown scroll option {other}")),
        }
    }
    steps(host, vec![step])
}

fn exec(host: Option<String>, cmd: &str) -> Result<(), String> {
    if cmd.trim().is_empty() {
        return Err("exec needs a command".into());
    }
    let body = serde_json::json!({ "cmd": cmd, "timeout": 600 }).to_string();
    let v = session(host, 660)?.send_json("POST", "/exec", &body)?;
    print!("{}", v["stdout"].as_str().unwrap_or(""));
    eprint!("{}", v["stderr"].as_str().unwrap_or(""));
    if v["timed_out"] == true {
        return Err("timed out".into());
    }
    match v["code"].as_i64() {
        Some(0) => Ok(()),
        code => Err(format!(
            "exit code {}",
            code.map_or("none".into(), |c| c.to_string())
        )),
    }
}

fn build_linux(package: &str, bin: &str) -> Result<PathBuf, String> {
    crate::linux(&format!(
        "export PATH=$HOME/.cargo/bin:$PATH CARGO_TARGET_DIR=/var/tmp/mio-build/target; \
         cargo build --release -p {package}; mkdir -p .local/dev; \
         cp /var/tmp/mio-build/target/release/{bin} .local/dev/{bin}"
    ))?;
    Ok(crate::root().join(".local").join("dev").join(bin))
}

fn binary(opts: &[&str], package: &str, bin: &str) -> Result<Vec<u8>, String> {
    let path = match opts {
        ["--bin", file] => PathBuf::from(file),
        [] => build_linux(package, bin)?,
        _ => return Err("usage: [--bin FILE]".into()),
    };
    fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

fn push_app(host: Option<String>, opts: &[&str]) -> Result<(), String> {
    let bytes = binary(opts, "mio-os", "mio")?;
    let s = session(host, 120)?;
    println!("dev: sending {} MiB", bytes.len() >> 20);
    let reply = s
        .client
        .send("PUT", "/app", &bytes)
        .map_err(|e| io_error(&s.host, e))?;
    let status = reply.response.status;
    let v = reply.json().map_err(|e| io_error(&s.host, e))?;
    if status == 200 {
        println!("dev: the new app is running");
        return Ok(());
    }
    if let Some(log) = v["log"].as_str() {
        eprintln!("{log}");
    }
    Err(v["error"].as_str().unwrap_or("the swap failed").to_owned())
}

fn put_path(remote: &str, mode: Option<&str>) -> String {
    let mut path = format!("/file?path={}", mio_dev::http::encode(remote));
    if let Some(mode) = mode {
        path.push_str("&mode=");
        path.push_str(mode);
    }
    path
}

fn put(host: Option<String>, local: &str, remote: &str, opts: &[&str]) -> Result<(), String> {
    let mode = match opts {
        ["--mode", m] => Some(*m),
        [] => None,
        _ => return Err("usage: put LOCAL REMOTE [--mode 755]".into()),
    };
    let bytes = fs::read(local).map_err(|e| format!("cannot read {local}: {e}"))?;
    let s = session(host, 120)?;
    s.send("PUT", &put_path(remote, mode), &bytes)?;
    println!("dev: wrote {remote}");
    Ok(())
}

fn push_devd(host: Option<String>, opts: &[&str]) -> Result<(), String> {
    let bytes = binary(opts, "mio-devd", "mio-devd")?;
    let s = session(host.clone(), 120)?;
    s.send("PUT", "/devd", &bytes)?;
    std::thread::sleep(Duration::from_secs(2));
    wait(host, &["--timeout", "60"])
}

fn revert_devd(host: Option<String>) -> Result<(), String> {
    let v = session(host.clone(), 30)?.send_json("DELETE", "/devd", "")?;
    if v["reverted"] != true {
        println!("dev: mio-devd is already the image's");
        return Ok(());
    }
    std::thread::sleep(Duration::from_secs(2));
    wait(host, &["--timeout", "60"])
}

fn restart(host: Option<String>) -> Result<(), String> {
    let s = session(host, 30)?;
    let before = json_of(&s, "/state").ok().map(|v| v["pid"].clone());
    s.send_json("POST", "/restart", "{}")?;
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_secs(90) {
        std::thread::sleep(Duration::from_millis(300));
        if let Ok(v) = json_of(&s, "/state")
            && before.as_ref() != Some(&v["pid"])
        {
            println!(
                "dev: the app is back after {:.1} s",
                started.elapsed().as_secs_f64()
            );
            return Ok(());
        }
    }
    Err("the app did not come back within 90 s (cargo x dev crashes)".into())
}

pub(crate) fn push(host: Option<String>, opts: &[&str]) -> Result<(), String> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    let mut bundle = crate::root().join("dist").join("update");
    let mut advertise = None;
    let mut it = opts.iter();
    while let Some(o) = it.next() {
        match *o {
            "--bundle" => bundle = PathBuf::from(*it.next().ok_or("--bundle needs a folder")?),
            "--advertise" => {
                advertise = Some(it.next().ok_or("--advertise needs a host")?.to_string())
            }
            _ => return Err("usage: push [--bundle DIR] [--advertise HOST]".into()),
        }
    }
    for name in crate::push::FILES {
        if !bundle.join(name).is_file() {
            return Err(format!(
                "{} has no {name}: run `cargo x image` first",
                bundle.display()
            ));
        }
    }
    let manifest_sha256 = std::fs::read(bundle.join("manifest.json"))
        .map(|m| mio_dev::sha256_hex(&m))
        .map_err(|e| format!("cannot read the manifest: {e}"))?;
    let s = session(host.clone(), 30)?;
    let local = std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|u| u.connect(s.client.addr).and_then(|()| u.local_addr()))
        .map_err(|e| format!("no route to {}: {e}", s.host))?
        .ip();
    let served = Arc::new(AtomicU64::new(0));
    let port = crate::push::serve(&bundle, served.clone())?;
    let local = advertise.unwrap_or_else(|| local.to_string());
    let url = format!("http://{local}:{port}/");
    println!("dev: serving {} at {url}", bundle.display());
    let control = s
        .send_json("GET", "/control", "")
        .is_ok_and(|v| v["control"] == true);
    let code = crate::push::code()?;
    s.send_json(
        "POST",
        "/update",
        &serde_json::json!({ "url": url, "code": code, "manifest_sha256": manifest_sha256 })
            .to_string(),
    )?;
    if !control {
        println!("dev: confirm on the machine, the code is {code}");
    }
    let mut shown = String::new();
    let mut misses = 0;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let v = match s.send_json("GET", "/update", "") {
            Ok(v) => {
                misses = 0;
                v
            }
            Err(e) => {
                misses += 1;
                if misses >= 10 {
                    return Err(format!("lost the machine during the update: {e}"));
                }
                continue;
            }
        };
        let line = match v["state"].as_str().unwrap_or("") {
            "installing" => format!(
                "installing {}% ({} MiB sent)",
                v["percent"].as_u64().unwrap_or(0) / 10 * 10,
                served.load(Ordering::Relaxed) >> 26 << 6
            ),
            "restarting" => break,
            "waiting" => "waiting for confirmation on the machine".into(),
            "declined" => return Err("cancelled on the machine".into()),
            "expired" => return Err("not confirmed on the machine within a minute".into()),
            "failed" => {
                let e = v["error"].as_str().unwrap_or("");
                let hint = if cfg!(windows) && e.contains(&url) {
                    format!(
                        "\nthe machine cannot connect back to this PC. Allow it once, in an administrator PowerShell:\n  New-NetFirewallRule -DisplayName \"Mio push (xtask)\" -Direction Inbound -Action Allow -Profile Private -Program \"{}\"",
                        std::env::current_exe()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default()
                    )
                } else {
                    String::new()
                };
                return Err(format!("the update failed: {e}{hint}"));
            }
            other => format!("state {other}"),
        };
        if line != shown {
            println!("dev: {line}");
            shown = line;
        }
    }
    println!("dev: installed, waiting for the machine to restart");
    std::thread::sleep(Duration::from_secs(15));
    wait(host.clone(), &["--timeout", "300"])?;
    let s = session(host, 30)?;
    let started = std::time::Instant::now();
    let mut said = String::new();
    while started.elapsed() < Duration::from_secs(180) {
        let v = s.send_json("GET", "/update", "").unwrap_or_default();
        let slot = v["slot"].as_str().unwrap_or("?").to_owned();
        match v["state"].as_str().unwrap_or("") {
            "kept" => {
                println!("dev: slot {slot} is kept");
                return Ok(());
            }
            "failed" => {
                return Err(format!(
                    "the update is not kept: {}",
                    v["error"].as_str().unwrap_or("")
                ));
            }
            "trial" if said != "trial" => {
                println!("dev: trial boot on slot {slot}, kept after 30 s if the app is well");
                said = "trial".into();
            }
            "idle" if started.elapsed() > Duration::from_secs(60) => {
                return Err(format!(
                    "the machine runs slot {slot} but is not on a trial boot: did it fall back?"
                ));
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Err("the trial boot was not kept within 3 minutes".into())
}

fn default_host(machines: &[Machine]) -> String {
    let local = |m: &&Machine| m.host.starts_with("127.") || m.host.starts_with("localhost");
    machines
        .iter()
        .find(|m| !local(m))
        .or(machines.first())
        .map(|m| m.host.clone())
        .unwrap_or_default()
}

fn player(host: Option<String>, args: &[&str]) -> Result<(), String> {
    let body = match args {
        ["play", target @ ..] if !target.is_empty() => {
            serde_json::json!({ "cmd": "play", "path": target.join(" ") })
        }
        [cmd @ ("pause" | "resume" | "toggle")] => serde_json::json!({ "cmd": cmd }),
        ["seek", at] => {
            let n: f64 = at.parse().map_err(|_| "seek needs seconds, e.g. 90, +10 or -5")?;
            if at.starts_with('+') || at.starts_with('-') {
                serde_json::json!({ "cmd": "seek", "by": n })
            } else {
                serde_json::json!({ "cmd": "seek", "to": n })
            }
        }
        [kind @ ("audio" | "sub"), id] => {
            let id: Option<i64> = match *id {
                "off" => None,
                n => Some(n.parse().map_err(|_| "track ids are numbers, or off")?),
            };
            serde_json::json!({ "cmd": kind, "id": id })
        }
        _ => return Err("usage: player play PATH|URL | pause | resume | toggle | seek S|+S|-S | audio ID|off | sub ID|off".into()),
    };
    session(host, 30)?.send_json("POST", "/player", &body.to_string())?;
    Ok(())
}

fn snapshot(host: Option<String>, args: &[&str]) -> Result<(), String> {
    let s = session(host, 180)?;
    let body = match args {
        ["list"] | [] => {
            let v = s.send_json("GET", "/snapshots", "")?;
            println!("{}", v["dir"].as_str().unwrap_or(""));
            for snap in v["snapshots"].as_array().into_iter().flatten() {
                println!(
                    "  {:<24} {:>8.1} MiB",
                    snap["name"].as_str().unwrap_or(""),
                    snap["bytes"].as_f64().unwrap_or(0.0) / 1048576.0
                );
            }
            return Ok(());
        }
        ["save", name] => serde_json::json!({ "action": "save", "name": name }),
        ["save", name, "--replace"] => {
            serde_json::json!({ "action": "save", "name": name, "replace": true })
        }
        [action @ ("restore" | "delete"), name] => {
            serde_json::json!({ "action": action, "name": name })
        }
        _ => {
            return Err(
                "usage: snapshot list | save NAME [--replace] | restore NAME | delete NAME".into(),
            );
        }
    };
    s.send_json("POST", "/snapshot", &body.to_string())?;
    println!("dev: {} {}", args[0], args[1]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undoes_git_bash_path_conversion() {
        let root = "C:/Program Files/Git";
        assert_eq!(
            unmangle("C:/Program Files/Git/usr/share/mio/a.mkv", root),
            "/usr/share/mio/a.mkv"
        );
        assert_eq!(unmangle("c:/program files/git/etc", root), "/etc");
        assert_eq!(unmangle("C:/Program Files/Git/", root), "/");
        assert_eq!(
            unmangle("--path=C:/Program Files/Git/tmp/x", root),
            "--path=/tmp/x"
        );
        assert_eq!(unmangle("ls C:/Program Files/Git/etc", root), "ls /etc");
        assert_eq!(
            unmangle("C:/Program Files/Gitlab/x", root),
            "C:/Program Files/Gitlab/x"
        );
        assert_eq!(unmangle("screen=Settings", root), "screen=Settings");
    }

    #[test]
    fn names_tap_targets_by_the_text_inside() {
        let all = vec![
            serde_json::json!({ "x": 0, "y": 0, "w": 1920, "h": 1080, "tap": true }),
            serde_json::json!({ "x": 100, "y": 100, "w": 200, "h": 50, "tap": true }),
            serde_json::json!({ "x": 120, "y": 110, "w": 80, "h": 30, "label": "Settings" }),
            serde_json::json!({ "x": 400, "y": 100, "w": 40, "h": 40, "tap": true, "id": "App::close-button" }),
            serde_json::json!({ "x": 500, "y": 100, "w": 300, "h": 40, "input": true }),
        ];
        let t = targets(&all);
        assert_eq!(t.len(), 3);
        assert_eq!(t[0]["label"], "Settings");
        assert_eq!(
            (t[0]["x"].as_f64(), t[0]["y"].as_f64()),
            (Some(200.0), Some(125.0))
        );
        assert_eq!(t[1]["label"], "#close-button");
        assert_eq!(t[2]["input"], true);
    }
}
