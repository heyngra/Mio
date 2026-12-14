use mio_dev::http::{Client, Reply};
use mio_dev::pin::Pin;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

mod deploy;
mod flow;
mod help;
mod input;
mod session;
mod store;
mod view;
mod vm;
mod watch;

use self::deploy::*;
pub(crate) use self::deploy::{PushOpts, await_kept, push};
use self::input::*;
use self::session::*;
use self::store::*;
use self::view::*;

pub(crate) use vm::{VM_HOST, seed as vm_seed};

#[derive(Clone, Default)]
pub struct Ctx {
    pub host: Option<String>,
    pub shot: bool,
    pub quiet: bool,
    pub settle: bool,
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
        let out = default_shot_path();
        save_shot(&s, &out, None)?;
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
        ["pair"] => pair(host, None),
        ["pair", code] => pair(host, Some(code.to_string())),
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
        ["pad", buttons @ ..] => steered(ctx, pad(host, buttons)),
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
        ["push", opts @ ..] => push(host, PushOpts::parse(opts)?),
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

fn pair(host: Option<String>, code: Option<String>) -> Result<(), String> {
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
    let name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .or_else(|_| fs::read_to_string("/etc/hostname").map(|h| h.trim().to_owned()))
        .unwrap_or_else(|_| "PC".into());
    let (tls, fp) = client.connect().map_err(|e| io_error(&host, e))?;
    let nonce = mio_util::random::random_hex(16)?;
    let (reply, fp) = match code {
        Some(code) => {
            let proof = mio_dev::pair_proof(&boot_code(&code)?, &fp, &nonce);
            let body = serde_json::json!({ "name": name, "nonce": nonce, "proof": proof });
            let reply = client
                .request(tls, &fp, "POST", "/pair", body.to_string().as_bytes())
                .map_err(|e| io_error(&host, e))?;
            (reply, fp)
        }
        None => {
            println!(
                "dev: if the machine asks to confirm, the code is {}",
                mio_dev::pair_code(&fp, &nonce)
            );
            let body = serde_json::json!({ "name": name, "nonce": nonce }).to_string();
            let reply = client
                .request(tls, &fp, "POST", "/pair", body.as_bytes())
                .map_err(|e| io_error(&host, e))?;
            if reply.response.status != 400 {
                (reply, fp)
            } else {
                print!("dev: the pair code on the machine's screen: ");
                std::io::Write::flush(&mut std::io::stdout()).map_err(|e| e.to_string())?;
                let mut line = String::new();
                std::io::stdin()
                    .read_line(&mut line)
                    .map_err(|e| e.to_string())?;
                let code = boot_code(&line)?;
                let (tls, fp) = client.connect().map_err(|e| io_error(&host, e))?;
                let nonce = mio_util::random::random_hex(16)?;
                let proof = mio_dev::pair_proof(&code, &fp, &nonce);
                let body = serde_json::json!({ "name": name, "nonce": nonce, "proof": proof });
                let reply = client
                    .request(tls, &fp, "POST", "/pair", body.to_string().as_bytes())
                    .map_err(|e| io_error(&host, e))?;
                (reply, fp)
            }
        }
    };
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

fn boot_code(text: &str) -> Result<String, String> {
    let code: String = text.chars().filter(char::is_ascii_digit).collect();
    if code.len() == 6 {
        Ok(code)
    } else {
        Err("the pair code has 6 digits".into())
    }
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
}
