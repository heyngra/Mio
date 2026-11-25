use std::io::{BufRead, BufReader, Write};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::flow::summary;
use super::{Ctx, Session, io_error, json_of, session};

pub fn logs_since(
    ctx: &Ctx,
    since: &str,
    source: Option<&str>,
    errors: bool,
    grep: Option<&str>,
) -> Result<(), String> {
    let s = session(ctx.host.clone(), 30)?;
    let mut path = format!("/logs?since={since}");
    if let Some(source) = source {
        path.push_str("&source=");
        path.push_str(source);
    }
    let text = s.get(&path)?.bytes().map_err(|e| io_error(&s.host, e))?;
    let text = String::from_utf8_lossy(&text);
    let mut out = std::io::stdout();
    for line in text.lines().filter(|l| filter_follow(l, errors, grep)) {
        writeln!(out, "{line}").map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn filter_follow(line: &str, errors: bool, grep: Option<&str>) -> bool {
    (!errors || mio_dev::log_level(line).is_some())
        && grep.is_none_or(|g| line.to_lowercase().contains(&g.to_lowercase()))
}

fn describe(e: &Value) -> String {
    let t = e["t"].as_f64().unwrap_or(0.0);
    let what = match e["event"].as_str().unwrap_or("") {
        "hello" => format!("now: {}", summary(&e["state"])),
        "app" if e["up"] == true => "the app is up".into(),
        "app" => "the app is gone".into(),
        "screen" => format!(
            "screen {} -> {}",
            e["from"].as_str().unwrap_or("-"),
            e["to"].as_str().unwrap_or("-")
        ),
        "modal" if e["modal"].is_null() => "popup closed".into(),
        "modal" => format!("popup {:?}", e["modal"]["title"].as_str().unwrap_or("")),
        "playing" => format!("playing {:?}", e["title"].as_str().unwrap_or("")),
        "stopped" => format!("stopped {:?}", e["title"].as_str().unwrap_or("")),
        "paused" if e["paused"] == true => "paused".into(),
        "paused" => "resumed".into(),
        "buffering" if e["buffering"] == true => "buffering".into(),
        "buffering" => "buffered".into(),
        "player_error" => format!("player error: {}", e["error"]),
        "save_failed" => "SAVING FAILED".into(),
        "log" => format!(
            "{} {}",
            e["level"].as_str().unwrap_or(""),
            e["line"].as_str().unwrap_or("")
        ),
        "crash" => format!(
            "CRASH {}: {} (cargo x dev crashes {})",
            e["reason"].as_str().unwrap_or(""),
            e["summary"].as_str().unwrap_or(""),
            e["id"].as_str().unwrap_or("")
        ),
        other => format!("{other} {e}"),
    };
    format!("{t:>9.1}  {what}")
}

pub fn events(ctx: &Ctx, opts: &[&str]) -> Result<(), String> {
    let (mut raw, mut logs, mut until, mut timeout) = (false, true, None, None);
    let mut it = opts.iter();
    while let Some(o) = it.next() {
        match *o {
            "--json" => raw = true,
            "--no-logs" => logs = false,
            "--until" => until = Some(it.next().ok_or("--until needs an event kind")?.to_string()),
            "--timeout" => {
                timeout = Some(
                    it.next()
                        .and_then(|s| s.parse::<f64>().ok())
                        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
                        .ok_or("--timeout requires a finite nonnegative duration")?,
                )
            }
            other => return Err(format!("unknown events option {other}")),
        }
    }
    let s = Session::open(ctx.host.clone(), timeout)?;
    let path = if logs { "/events" } else { "/events?logs=off" };
    let reply = s.get(path)?;
    let started = Instant::now();
    let mut out = std::io::stdout();
    for line in BufReader::new(reply.body).lines() {
        let line = match line {
            Ok(l) => l,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(io_error(&s.host, e)),
        };
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if raw {
            writeln!(out, "{line}").map_err(|e| e.to_string())?;
        } else {
            writeln!(out, "{}", describe(&event)).map_err(|e| e.to_string())?;
        }
        out.flush().map_err(|e| e.to_string())?;
        if let Some(kind) = &until {
            let (want, value) = kind.split_once('=').unwrap_or((kind, ""));
            let hit = event["event"] == want
                && (value.is_empty()
                    || ["to", "title", "reason", "level"]
                        .iter()
                        .any(|k| event[*k].as_str() == Some(value)));
            if hit {
                return Ok(());
            }
        }
        if timeout.is_some_and(|t| started.elapsed() >= t) {
            break;
        }
    }
    match (&until, timeout) {
        (Some(kind), Some(t)) => Err(format!("no {kind} event within {} s", t.as_secs_f64())),
        _ => Ok(()),
    }
}

pub fn crashes(ctx: &Ctx, id: Option<&str>) -> Result<(), String> {
    let s = session(ctx.host.clone(), 20)?;
    if let Some(id) = id {
        let v = json_of(&s, &format!("/crashes/{id}"))?;
        println!(
            "{} {}: {}",
            v["id"].as_str().unwrap_or(""),
            v["reason"].as_str().unwrap_or(""),
            v["summary"].as_str().unwrap_or("")
        );
        if !v["last_state"].is_null() {
            println!("last state: {}", summary(&v["last_state"]));
        }
        println!("== app log");
        for l in v["log"].as_array().into_iter().flatten() {
            println!("{}", l.as_str().unwrap_or(""));
        }
        println!("== journal");
        for l in v["journal"].as_array().into_iter().flatten() {
            println!("{}", l.as_str().unwrap_or(""));
        }
        return Ok(());
    }
    let v = json_of(&s, "/crashes")?;
    let list = v["crashes"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        println!("dev: no crashes since the machine started");
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    for c in list {
        let ago = now.saturating_sub(c["time"].as_u64().unwrap_or(0));
        println!(
            "{}  {:>5} min ago  {:<8} {}",
            c["id"].as_str().unwrap_or(""),
            ago / 60,
            c["reason"].as_str().unwrap_or(""),
            c["summary"].as_str().unwrap_or("")
        );
    }
    Ok(())
}

pub fn idle(ctx: &Ctx, opts: &[&str]) -> Result<(), String> {
    let (mut secs, mut max_cpu, mut max_wakeups) = (10.0f64, 1.0f64, 20.0f64);
    let mut it = opts.iter();
    while let Some(o) = it.next() {
        let mut num = |name: &str| -> Result<f64, String> {
            it.next()
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|n| n.is_finite() && *n >= 0.0)
                .ok_or(format!("{name} needs a finite nonnegative number"))
        };
        match *o {
            "--secs" => secs = num("--secs")?.clamp(1.0, 600.0),
            "--max-cpu" => max_cpu = num("--max-cpu")?,
            "--max-wakeups" => max_wakeups = num("--max-wakeups")?,
            other => return Err(format!("unknown idle option {other}")),
        }
    }
    let s = session(ctx.host.clone(), 30)?;
    let state = super::flow::settle(&s)?;
    let playing = !state["playing"].is_null();
    let rounds = (secs / 10.0).ceil() as u32;
    let window = secs / f64::from(rounds);
    let (mut passes, mut draws, mut cpu, mut wakeups) = (0.0, 0.0, 0.0f64, 0.0f64);
    let mut left = rounds;
    let mut remeasured = false;
    while left > 0 {
        left -= 1;
        let v = json_of(&s, &format!("/perf?window={window}"))?;
        let round_passes = v["app"]["ui_passes_per_s"].as_f64().unwrap_or(0.0) * window;
        passes += round_passes;
        draws += v["app"]["video_draws_per_s"].as_f64().unwrap_or(0.0) * window;
        if !playing && !remeasured && round_passes.round() >= 1.0 && passes.round() <= 1.0 {
            remeasured = true;
            left += 1;
            continue;
        }
        if let Some(p) = v["processes"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|p| p["name"] == "mio")
        {
            cpu = cpu.max(p["cpu_percent"].as_f64().unwrap_or(0.0));
            wakeups = wakeups.max(p["wakeups_per_s"].as_f64().unwrap_or(0.0));
        }
    }
    let checks = [
        (
            "repaints",
            passes.round() <= 1.0,
            format!("{passes:.0} in {secs:.0} s"),
        ),
        (
            "video draws",
            playing || draws.round() == 0.0,
            format!(
                "{draws:.0} in {secs:.0} s{}",
                if playing { " (playing)" } else { "" }
            ),
        ),
        ("cpu", cpu <= max_cpu, format!("{cpu:.1}% (max {max_cpu}%)")),
        (
            "wakeups",
            wakeups <= max_wakeups,
            format!("{wakeups:.1}/s (max {max_wakeups}/s)"),
        ),
    ];
    let mut failed = Vec::new();
    for (name, ok, detail) in &checks {
        println!(
            "dev: {} {name}: {detail}",
            if *ok { "ok  " } else { "FAIL" }
        );
        if !ok {
            failed.push(*name);
        }
    }
    if failed.is_empty() {
        println!("dev: idle on {}", summary(&state));
        Ok(())
    } else {
        Err(format!(
            "not idle ({}) on {}",
            failed.join(", "),
            summary(&state)
        ))
    }
}

pub fn fault(ctx: &Ctx, args: &[&str]) -> Result<(), String> {
    let s = session(ctx.host.clone(), 60)?;
    let (kind, rest) = args.split_first().ok_or("fault needs a kind")?;
    let mut body = json!({ "kind": kind });
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match *a {
            "--for" => {
                body["for"] = it
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
                    .ok_or("--for needs seconds")?
                    .into()
            }
            n => {
                body["arg"] = n
                    .parse::<u64>()
                    .map_err(|_| format!("unknown fault option {n}"))?
                    .into()
            }
        }
    }
    let v = s.send_json("POST", "/fault", &body.to_string())?;
    match v["for_s"].as_u64() {
        Some(0) => println!("dev: {kind} is on until `cargo x dev faults clear`"),
        Some(n) => println!("dev: {kind} is on for {n} s"),
        None => println!("dev: {kind} is on"),
    }
    Ok(())
}

pub fn faults(ctx: &Ctx, args: &[&str]) -> Result<(), String> {
    let s = session(ctx.host.clone(), 60)?;
    match args {
        [] => {
            let v = s.send_json("GET", "/faults", "")?;
            let list = v["faults"].as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("dev: no faults are on");
            }
            for f in list {
                let left = f["left_s"]
                    .as_u64()
                    .map_or("until cleared".into(), |n| format!("{n} s left"));
                println!(
                    "{:<10} {:<6} {left}",
                    f["kind"].as_str().unwrap_or(""),
                    f["arg"].as_u64().map(|a| a.to_string()).unwrap_or_default()
                );
            }
            Ok(())
        }
        ["clear"] => {
            s.send_json("DELETE", "/faults", "")?;
            println!("dev: all faults are undone");
            Ok(())
        }
        ["clear", kind] => {
            s.send_json("DELETE", &format!("/faults?kind={kind}"), "")?;
            println!("dev: {kind} is undone");
            Ok(())
        }
        _ => Err("usage: faults [clear [KIND]]".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_events_in_a_line() {
        let e = json!({ "t": 12.34, "event": "screen", "from": "Home", "to": "Settings" });
        assert_eq!(describe(&e), "     12.3  screen Home -> Settings");
        let c =
            json!({ "t": 1.0, "event": "crash", "id": "17", "reason": "panic", "summary": "boom" });
        assert!(describe(&c).contains("CRASH panic: boom (cargo x dev crashes 17)"));
    }

    #[test]
    fn follows_only_what_is_asked_for() {
        assert!(filter_follow("mio: cannot open x", true, None));
        assert!(!filter_follow("mio: press at 1,2", true, None));
        assert!(filter_follow("mio: press at 1,2", false, Some("PRESS")));
    }
}
