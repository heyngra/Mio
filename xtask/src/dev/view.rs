use super::*;

pub(super) fn logs(ctx: &Ctx, opts: &[&str]) -> Result<(), String> {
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

pub(super) fn shot(host: Option<String>, opts: &[&str]) -> Result<(), String> {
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

pub(super) fn default_shot_path(jpeg: bool) -> PathBuf {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    crate::root()
        .join(".local")
        .join("shots")
        .join(format!("shot-{ms}.{}", if jpeg { "jpg" } else { "png" }))
}

pub(super) fn save_shot(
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

pub(super) fn tree(host: Option<String>, opts: &[&str]) -> Result<(), String> {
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

pub(super) fn state(host: Option<String>) -> Result<(), String> {
    let s = Session::open(host, Some(Duration::from_secs(10)))?;
    let v = json_of(&s, "/state")?;
    println!(
        "{}",
        serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?
    );
    Ok(())
}

pub(super) fn perf(host: Option<String>, opts: &[&str]) -> Result<(), String> {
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

pub(super) fn targets(all: &[serde_json::Value]) -> Vec<serde_json::Value> {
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

pub(super) fn px(v: &serde_json::Value) -> i64 {
    v.as_f64().map_or(0, |f| f.round() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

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
