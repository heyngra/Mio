use super::*;

pub(super) fn wait(host: Option<String>, opts: &[&str]) -> Result<(), String> {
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

pub(super) fn control(host: Option<String>, what: &str) -> Result<(), String> {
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
            let nonce = mio_util::random::random_hex(16)?;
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

pub(super) fn steps(host: Option<String>, steps: Vec<serde_json::Value>) -> Result<(), String> {
    let body = serde_json::json!({ "steps": steps }).to_string();
    session(host, 120)?.send_json("POST", "/input", &body)?;
    Ok(())
}

pub(super) fn key(host: Option<String>, opts: &[&str]) -> Result<(), String> {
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

pub(super) fn pad(host: Option<String>, buttons: &[&str]) -> Result<(), String> {
    if buttons.is_empty() {
        return Err("pad needs a button, e.g. a, b, down or start".into());
    }
    steps(
        host,
        buttons
            .iter()
            .map(|b| serde_json::json!({ "pad": b }))
            .collect(),
    )
}

pub(super) fn number(s: &str) -> Option<f64> {
    s.parse().ok()
}

pub(super) fn locate(s: &Session, label: &str) -> Result<(f64, f64), String> {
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

pub(super) fn target(s: &Session, args: &[&str]) -> Result<((f64, f64), usize), String> {
    if let [x, y, ..] = args
        && let (Some(x), Some(y)) = (number(x), number(y))
    {
        return Ok(((x, y), 2));
    }
    let label = args.first().ok_or("give X Y or a label")?;
    Ok((locate(s, label)?, 1))
}

pub(super) fn point_verb(host: Option<String>, verb: &str, opts: &[&str]) -> Result<(), String> {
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

pub(super) fn drag(host: Option<String>, verb: &str, opts: &[&str]) -> Result<(), String> {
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

pub(super) fn scroll(host: Option<String>, opts: &[&str]) -> Result<(), String> {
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

pub(super) fn player(host: Option<String>, args: &[&str]) -> Result<(), String> {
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
