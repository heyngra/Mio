use std::io::{self, BufReader, ErrorKind, Write};
use std::time::Duration;

use mio_dev::http::{Request, stream_head};
use serde_json::{Value, json};

use crate::logindex::monotonic;
use crate::{Daemon, Tls, peer_closed};

pub fn diff(before: &Value, after: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    let up = |v: &Value| !v.is_null();
    if up(before) != up(after) {
        out.push(json!({ "event": "app", "up": up(after) }));
        if !up(after) {
            return out;
        }
    }
    if before["screen"] != after["screen"] {
        out.push(json!({ "event": "screen", "from": before["screen"], "to": after["screen"] }));
    }
    if before["modal"] != after["modal"] {
        out.push(json!({ "event": "modal", "modal": after["modal"] }));
    }
    let (p, q) = (&before["playing"], &after["playing"]);
    match (p.is_null(), q.is_null()) {
        (true, false) => out.push(json!({ "event": "playing", "title": q["title"] })),
        (false, true) => out.push(json!({ "event": "stopped", "title": p["title"] })),
        (false, false) => {
            if p["title"] != q["title"] {
                out.push(json!({ "event": "playing", "title": q["title"] }));
            }
            if p["paused"] != q["paused"] {
                out.push(json!({ "event": "paused", "paused": q["paused"] }));
            }
            if p["buffering"] != q["buffering"] {
                out.push(json!({ "event": "buffering", "buffering": q["buffering"] }));
            }
        }
        (true, true) => {}
    }
    if !q["error"].is_null() && p["error"] != q["error"] {
        out.push(json!({ "event": "player_error", "error": q["error"] }));
    }
    if before["save_failed"] != after["save_failed"] && after["save_failed"] == true {
        out.push(json!({ "event": "save_failed" }));
    }
    out
}

impl Daemon {
    pub(crate) fn events(&self, req: &Request, r: &mut BufReader<Tls>) -> io::Result<()> {
        let logs = req.param("logs") != Some("off");
        let w = r.get_mut();
        stream_head(w, "application/x-ndjson")?;
        let mut last = self.ask_app("state").unwrap_or(Value::Null);
        let mut seen_crashes = self.crash_ids();
        let mut log_at = monotonic();
        let hello = json!({ "event": "hello", "state": last });
        let result = (|| -> io::Result<()> {
            emit(w, hello)?;
            loop {
                std::thread::sleep(self.config.events_every);
                let now = self.ask_app("state").unwrap_or(Value::Null);
                if !now.is_null() {
                    self.state.lock().unwrap().last_state = Some(now.clone());
                }
                let mut batch = diff(&last, &now);
                last = now;
                if logs {
                    let lines = self.log.lines_since(log_at, 200);
                    if let Some((t, _)) = lines.last() {
                        log_at = *t + 1e-6;
                    }
                    for (_, line) in lines {
                        if let Some(level) = mio_dev::log_level(&line) {
                            batch.push(json!({ "event": "log", "level": level, "line": line }));
                        }
                    }
                }
                let crashes = self.crash_ids();
                for id in crashes.iter().filter(|id| !seen_crashes.contains(id)) {
                    if let Some(c) = self.crash(id) {
                        batch.push(json!({
                            "event": "crash",
                            "id": id,
                            "reason": c["reason"],
                            "summary": c["summary"],
                        }));
                    }
                }
                seen_crashes = crashes;
                if batch.is_empty() {
                    if peer_closed(&w.sock) {
                        return Ok(());
                    }
                    continue;
                }
                for event in batch {
                    emit(w, event)?;
                }
            }
        })();
        match result {
            Err(e) if matches!(e.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset) => {
                Ok(())
            }
            other => other,
        }
    }
}

fn emit(w: &mut Tls, mut event: Value) -> io::Result<()> {
    event["t"] = json!((monotonic() * 10.0).round() / 10.0);
    let mut line = serde_json::to_vec(&event).unwrap_or_default();
    line.push(b'\n');
    w.write_all(&line)?;
    w.flush()
}

pub const EVERY: Duration = Duration::from_millis(250);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_what_changed() {
        let a = json!({ "screen": "Home", "modal": null, "playing": null });
        let b = json!({ "screen": "Settings", "modal": null, "playing": { "title": "x", "paused": false } });
        let kinds: Vec<_> = diff(&a, &b).iter().map(|e| e["event"].clone()).collect();
        assert_eq!(kinds, [json!("screen"), json!("playing")]);
        let c = json!({ "screen": "Settings", "modal": null, "playing": { "title": "x", "paused": true } });
        assert_eq!(diff(&b, &c)[0]["event"], "paused");
        assert_eq!(
            diff(&c, &Value::Null)[0],
            json!({ "event": "app", "up": false })
        );
        assert!(diff(&c, &c).is_empty());
    }
}
