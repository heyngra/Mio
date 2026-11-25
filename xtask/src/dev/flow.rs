use std::time::{Duration, Instant};

use serde_json::Value;

use super::{Ctx, Session, json_of, session};

const POLL: Duration = Duration::from_millis(150);

#[derive(Debug, PartialEq)]
pub enum Cond {
    Up(bool),
    Text(bool, String),
    Set(bool, String),
    Compare(String, Op, String),
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Op {
    Eq,
    Ne,
    Gt,
    Lt,
    Ge,
    Le,
    Has,
}

pub fn parse(text: &str) -> Result<Cond, String> {
    let (neg, body) = match text.strip_prefix('!') {
        Some(rest) if !rest.starts_with('=') => (true, rest),
        _ => (false, text),
    };
    match body {
        "up" => return Ok(Cond::Up(!neg)),
        "down" => return Ok(Cond::Up(neg)),
        _ => {}
    }
    if let Some(label) = body.strip_prefix("text:") {
        return Ok(Cond::Text(!neg, label.to_lowercase()));
    }
    for (token, op) in [
        (">=", Op::Ge),
        ("<=", Op::Le),
        ("!=", Op::Ne),
        ("=", Op::Eq),
        (">", Op::Gt),
        ("<", Op::Lt),
        ("~", Op::Has),
    ] {
        if let Some((path, value)) = body.split_once(token) {
            if neg || path.is_empty() {
                return Err(format!("cannot read the condition {text:?}"));
            }
            return Ok(Cond::Compare(path.to_owned(), op, value.to_owned()));
        }
    }
    if body.is_empty()
        || !body
            .chars()
            .all(|c| c.is_alphanumeric() || "._".contains(c))
    {
        return Err(format!("cannot read the condition {text:?}"));
    }
    Ok(Cond::Set(!neg, body.to_owned()))
}

pub fn lookup<'a>(v: &'a Value, path: &str) -> &'a Value {
    path.split('.')
        .fold(v, |v, key| match key.parse::<usize>() {
            Ok(i) if v.is_array() => &v[i],
            _ => &v[key],
        })
}

fn shown(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(false) => false,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => true,
    }
}

pub fn holds(cond: &Cond, state: Option<&Value>, labels: &[String]) -> bool {
    let Some(state) = state else {
        return matches!(cond, Cond::Up(false));
    };
    match cond {
        Cond::Up(up) => *up,
        Cond::Text(want, label) => labels.iter().any(|l| l.contains(label)) == *want,
        Cond::Set(want, path) => truthy(lookup(state, path)) == *want,
        Cond::Compare(path, op, value) => {
            let got = lookup(state, path);
            let text = shown(got);
            let numbers = got.as_f64().zip(value.parse::<f64>().ok());
            match (op, numbers) {
                (Op::Eq, Some((a, b))) => a == b,
                (Op::Ne, Some((a, b))) => a != b,
                (Op::Eq, None) => text == *value,
                (Op::Ne, None) => text != *value,
                (Op::Has, _) => text.to_lowercase().contains(&value.to_lowercase()),
                (Op::Gt, Some((a, b))) => a > b,
                (Op::Lt, Some((a, b))) => a < b,
                (Op::Ge, Some((a, b))) => a >= b,
                (Op::Le, Some((a, b))) => a <= b,
                _ => false,
            }
        }
    }
}

pub fn summary(v: &Value) -> String {
    let mut parts = vec![format!("screen {}", shown(&v["screen"]))];
    if let Some(m) = v["modal"].as_object() {
        parts.push(format!(
            "popup {:?} [{} | {}] focus {}",
            m.get("title").map(shown).unwrap_or_default(),
            m.get("primary").map(shown).unwrap_or_default(),
            m.get("secondary").map(shown).unwrap_or_default(),
            m.get("focus").map(shown).unwrap_or_default(),
        ));
    }
    if let Some(p) = v["playing"].as_object() {
        let pos = p.get("position").and_then(Value::as_f64).unwrap_or(0.0);
        let dur = p.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
        let mut s = format!(
            "playing {:?} {pos:.1}/{dur:.0}s",
            p.get("title").map(shown).unwrap_or_default()
        );
        if p.get("paused") == Some(&Value::Bool(true)) {
            s.push_str(" paused");
        }
        if p.get("buffering") == Some(&Value::Bool(true)) {
            s.push_str(" buffering");
        }
        if let Some(e) = p.get("error").filter(|e| !e.is_null()) {
            s.push_str(&format!(" error {}", shown(e)));
        }
        parts.push(s);
    }
    if v["save_failed"] == true {
        parts.push("SAVING FAILED".into());
    }
    parts.join(" | ")
}

fn labels(s: &Session) -> Vec<String> {
    json_of(s, "/tree")
        .ok()
        .and_then(|t| t["elements"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|e| e["label"].as_str().map(|l| l.trim().to_lowercase()))
        .collect()
}

pub fn settle(s: &Session) -> Result<Value, String> {
    let started = Instant::now();
    let mut last = json_of(s, "/state")?;
    let max = if last["playing"].is_null() {
        Duration::from_secs(3)
    } else {
        Duration::from_millis(800)
    };
    let mut quiet = 0;
    while started.elapsed() < max && quiet < 2 {
        std::thread::sleep(POLL);
        let now = json_of(s, "/state")?;
        let same = now["ui_passes"] == last["ui_passes"]
            && now["screen"] == last["screen"]
            && now["modal"] == last["modal"];
        quiet = if same { quiet + 1 } else { 0 };
        last = now;
    }
    Ok(last)
}

pub fn until(ctx: &Ctx, args: &[&str], default_timeout: Option<f64>) -> Result<(), String> {
    let mut timeout = default_timeout;
    let mut conds = Vec::new();
    let mut texts = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if *a == "--timeout" {
            let s = it.next().ok_or("--timeout needs seconds")?;
            timeout = Some(s.parse().map_err(|_| "--timeout needs seconds")?);
            continue;
        }
        texts.push(*a);
        conds.push(parse(a)?);
    }
    if conds.is_empty() {
        return Err("give at least one condition, e.g. screen=Settings".into());
    }
    let need_tree = conds.iter().any(|c| matches!(c, Cond::Text(..)));
    let s = session(ctx.host.clone(), 10)?;
    let started = Instant::now();
    let wait = Duration::try_from_secs_f64(timeout.unwrap_or(0.0))
        .map_err(|_| "--timeout requires a finite nonnegative duration")?;
    loop {
        let state = json_of(&s, "/state").ok();
        let labels = if need_tree && state.is_some() {
            labels(&s)
        } else {
            Vec::new()
        };
        let failing: Vec<&str> = conds
            .iter()
            .zip(&texts)
            .filter(|(c, _)| !holds(c, state.as_ref(), &labels))
            .map(|(_, t)| *t)
            .collect();
        if failing.is_empty() {
            if timeout.is_some() && !ctx.quiet {
                println!(
                    "dev: {} after {:.1} s",
                    texts.join(" "),
                    started.elapsed().as_secs_f64()
                );
            }
            if !ctx.quiet
                && let Some(state) = &state
            {
                println!("{}", summary(state));
            }
            return Ok(());
        }
        if started.elapsed() >= wait {
            let now = state
                .as_ref()
                .map_or("the app is not answering".into(), summary);
            return Err(match timeout {
                Some(t) => format!("still not {} after {t} s; {now}", failing.join(" ")),
                None => format!("not {}; {now}", failing.join(" ")),
            });
        }
        std::thread::sleep(POLL);
    }
}

pub fn split(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), '\\') => cur.extend(chars.next()),
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            (None, c) => {
                cur.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err(format!("unclosed quote in {line:?}"));
    }
    if started {
        out.push(cur);
    }
    Ok(out)
}

pub fn substitute(line: &str, vars: &[(String, String)]) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = line;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let end = rest[i..]
            .find('}')
            .ok_or_else(|| format!("unclosed ${{ in {line:?}"))?;
        let name = &rest[i + 2..i + end];
        let value = vars
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var(name).ok())
            .ok_or_else(|| format!("no value for ${{{name}}}: pass --var {name}=..."))?;
        out.push_str(&value);
        rest = &rest[i + end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

pub fn run(ctx: &Ctx, args: &[&str]) -> Result<(), String> {
    let mut file = None;
    let mut vars = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--var" => {
                let kv = it.next().ok_or("--var needs NAME=VALUE")?;
                let (k, v) = kv.split_once('=').ok_or("--var needs NAME=VALUE")?;
                vars.push((k.to_owned(), v.to_owned()));
            }
            f if file.is_none() => file = Some(f),
            other => return Err(format!("unknown run option {other}")),
        }
    }
    let file = file.ok_or("run needs a flow file")?;
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    let name = std::path::Path::new(file)
        .file_stem()
        .map_or("flow".into(), |s| s.to_string_lossy().into_owned());
    vars.push(("FLOW".into(), name.clone()));
    let steps: Vec<(usize, &str)> = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l.trim()))
        .filter(|(_, l)| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let started = Instant::now();
    for (n, (line_no, line)) in steps.iter().enumerate() {
        let words = split(&substitute(line, &vars)?)
            .map_err(|_| format!("{file}:{line_no}: invalid arguments after substitution"))?;
        let command = line.split_whitespace().next().unwrap_or_default();
        println!("dev: [{}/{}] {command}", n + 1, steps.len());
        let result = match words.first().map(String::as_str) {
            Some("sleep") => words
                .get(1)
                .and_then(|s| s.parse::<f64>().ok())
                .and_then(|s| Duration::try_from_secs_f64(s).ok())
                .map(|duration| std::thread::sleep(duration.min(Duration::from_secs(600))))
                .ok_or_else(|| "sleep needs seconds".to_owned()),
            _ => {
                let words: Vec<&str> = words.iter().map(String::as_str).collect();
                super::dispatch(ctx, &words)
            }
        };
        if let Err(e) = result {
            report_failure(ctx, &name);
            return Err(format!("{file}:{line_no}: {command}: {e}"));
        }
    }
    println!(
        "dev: {name} passed, {} steps in {:.1} s",
        steps.len(),
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

fn report_failure(ctx: &Ctx, name: &str) {
    let Ok(s) = session(ctx.host.clone(), 20) else {
        return;
    };
    let release = serde_json::json!({ "steps": [{ "release": true }] }).to_string();
    if let Err(e) = s.send_json("POST", "/input", &release) {
        eprintln!("dev: cannot let go of held pad buttons: {e}");
    }
    if let Ok(state) = json_of(&s, "/state") {
        eprintln!("dev: state at the failure: {}", summary(&state));
    }
    let out = crate::root()
        .join(".local")
        .join("shots")
        .join(format!("{name}-failed.png"));
    if super::save_shot(&s, &out, None).is_ok() {
        eprintln!("dev: screen at the failure: {}", out.display());
    }
    if let Ok(reply) = s.get("/logs?since=last&source=app") {
        let text = reply.bytes().unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        let lines: Vec<&str> = text.lines().collect();
        if !lines.is_empty() {
            eprintln!("dev: app log since the failing step:");
            for l in &lines[lines.len().saturating_sub(30)..] {
                eprintln!("  {l}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_conditions() {
        assert_eq!(
            parse("screen=Settings").unwrap(),
            Cond::Compare("screen".into(), Op::Eq, "Settings".into())
        );
        assert_eq!(
            parse("playing.position>=5").unwrap(),
            Cond::Compare("playing.position".into(), Op::Ge, "5".into())
        );
        assert_eq!(parse("!modal").unwrap(), Cond::Set(false, "modal".into()));
        assert_eq!(
            parse("!text:Skip opening").unwrap(),
            Cond::Text(false, "skip opening".into())
        );
        assert_eq!(parse("down").unwrap(), Cond::Up(false));
        assert!(parse("!screen=Home").is_err());
        assert!(parse("what is this").is_err());
    }

    #[test]
    fn checks_conditions_against_the_state() {
        let state = json!({
            "screen": "Settings",
            "modal": null,
            "playing": { "position": 6.5, "paused": false, "title": "Demo" },
        });
        let ok = |c: &str| holds(&parse(c).unwrap(), Some(&state), &["skip opening".into()]);
        assert!(ok("screen=Settings"));
        assert!(ok("screen!=Home"));
        assert!(ok("!modal"));
        assert!(ok("playing"));
        assert!(ok("playing.position>5"));
        assert!(!ok("playing.position>7"));
        assert!(ok("playing.paused=false"));
        assert!(ok("playing.title~dem"));
        assert!(ok("text:Skip"));
        assert!(!ok("!text:Skip"));
        assert!(ok("up"));
        assert!(holds(&parse("down").unwrap(), None, &[]));
        assert!(!holds(&parse("screen=Settings").unwrap(), None, &[]));
    }

    #[test]
    fn summarises_the_state_in_a_line() {
        let state = json!({
            "screen": "Player",
            "modal": { "title": "Pair?", "primary": "Pair", "secondary": "Cancel", "focus": 0 },
            "playing": { "title": "Demo", "position": 12.34, "duration": 90.0, "paused": true },
        });
        assert_eq!(
            summary(&state),
            "screen Player | popup \"Pair?\" [Pair | Cancel] focus 0 | playing \"Demo\" 12.3/90s paused"
        );
    }

    #[test]
    fn splits_flow_lines() {
        assert_eq!(
            split(r#"tap "Skip opening"  --ms 5"#).unwrap(),
            ["tap", "Skip opening", "--ms", "5"]
        );
        assert_eq!(split("type ''").unwrap(), ["type", ""]);
        assert!(split("tap \"open").is_err());
        let vars = vec![("OUT".to_owned(), "/tmp/x".to_owned())];
        assert_eq!(
            substitute("shot -o ${OUT}/a.png", &vars).unwrap(),
            "shot -o /tmp/x/a.png"
        );
        assert!(substitute("${NOPE_NOT_SET_ANYWHERE}", &vars).is_err());
    }
}
