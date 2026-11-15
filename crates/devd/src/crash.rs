use std::fs;
use std::io;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mio_dev::http::{respond_error, respond_json};
use serde_json::{Value, json};

use crate::logindex::monotonic;
use crate::{Daemon, Tls};

const KEEP: usize = 20;
const WINDOW: f64 = 120.0;

pub fn exit_code(journal: &str) -> Option<i64> {
    journal
        .lines()
        .rev()
        .find_map(|l| l.split("PLAYER_EXIT rc=").nth(1))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
}

pub fn reason(log: &[String], rc: Option<i64>) -> (String, String) {
    if let Some(i) = log.iter().position(|l| l.contains("panicked at")) {
        let detail = log
            .get(i + 1)
            .filter(|l| !l.contains("note: run with"))
            .map_or(String::new(), |l| format!(": {}", l.trim()));
        return ("panic".into(), format!("{}{detail}", log[i].trim()));
    }
    match rc {
        Some(rc) if rc > 128 => {
            let name = match rc - 128 {
                6 => "SIGABRT",
                9 => "SIGKILL (often out of memory)",
                11 => "SIGSEGV",
                7 => "SIGBUS",
                4 => "SIGILL",
                8 => "SIGFPE",
                15 => "SIGTERM",
                _ => "a signal",
            };
            ("signal".into(), format!("killed by {name} (rc={rc})"))
        }
        Some(0) => ("exited".into(), "exited normally".into()),
        Some(rc) => {
            let why = log
                .iter()
                .rev()
                .find_map(|l| l.split("mio: exiting: ").nth(1));
            let summary = match why {
                Some(why) => format!("exited with rc={rc}: {}", why.trim()),
                None => format!("exited with rc={rc}"),
            };
            ("exited".into(), summary)
        }
        None => ("unknown".into(), "the app went away".into()),
    }
}

impl Daemon {
    pub(crate) fn expect_exit(&self) {
        self.state.lock().unwrap().expect_exit = Some(Instant::now());
    }

    pub(crate) fn app_gone(&self) {
        let expected = self
            .state
            .lock()
            .unwrap()
            .expect_exit
            .is_some_and(|t| t.elapsed() < Duration::from_secs(90));
        if expected {
            return;
        }
        let d = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(d.config.crash_settle);
            if let Err(e) = d.record_crash() {
                eprintln!("devd: cannot record the crash: {e}");
            }
        });
    }

    fn record_crash(&self) -> io::Result<()> {
        let now = monotonic();
        let log: Vec<String> = self
            .log
            .lines_since(now - WINDOW, 400)
            .into_iter()
            .map(|(_, l)| l)
            .collect();
        let journal = self.journal_since(now - WINDOW);
        let wanted = ["mio", "cage", "oom", "segfault", "killed", "player_exit"];
        let journal: Vec<&str> = journal
            .lines()
            .filter(|l| {
                let l = l.to_ascii_lowercase();
                wanted.iter().any(|w| l.contains(w))
            })
            .collect();
        let rc = exit_code(&journal.join("\n")).or_else(|| exit_code(&log.join("\n")));
        let (kind, summary) = reason(&log, rc);
        let wall = crate::now_secs();
        let id = format!("{wall}");
        let state = self
            .state
            .lock()
            .unwrap()
            .last_state
            .clone()
            .unwrap_or(Value::Null);
        let record = json!({
            "id": id,
            "time": wall,
            "uptime": (now * 10.0).round() / 10.0,
            "reason": kind,
            "summary": summary,
            "rc": rc,
            "last_state": state,
            "log": log,
            "journal": journal,
        });
        let dir = self.crash_dir();
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join(format!("{id}.json")),
            serde_json::to_vec_pretty(&record).unwrap_or_default(),
        )?;
        let mut all = self.crash_ids();
        while all.len() > KEEP {
            let _ = fs::remove_file(dir.join(format!("{}.json", all.remove(0))));
        }
        eprintln!("devd: the app crashed: {summary}");
        Ok(())
    }

    fn crash_dir(&self) -> std::path::PathBuf {
        self.config.dev_dir.join("crashes")
    }

    pub(crate) fn crash_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = fs::read_dir(self.crash_dir())
            .map(|d| {
                d.flatten()
                    .filter_map(|e| {
                        e.file_name()
                            .to_str()?
                            .strip_suffix(".json")
                            .map(str::to_owned)
                    })
                    .collect()
            })
            .unwrap_or_default();
        ids.sort();
        ids
    }

    pub(crate) fn crash(&self, id: &str) -> Option<Value> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let bytes = fs::read(self.crash_dir().join(format!("{id}.json"))).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub(crate) fn crashes(&self, path: &str, w: &mut Tls) -> io::Result<()> {
        if let Some(id) = path.strip_prefix("/crashes/") {
            return match self.crash(id) {
                Some(v) => respond_json(w, 200, &v),
                None => respond_error(w, 404, &format!("no crash {id}")),
            };
        }
        let list: Vec<Value> = self
            .crash_ids()
            .iter()
            .filter_map(|id| self.crash(id))
            .map(|c| {
                json!({
                    "id": c["id"],
                    "time": c["time"],
                    "reason": c["reason"],
                    "summary": c["summary"],
                })
            })
            .collect();
        respond_json(w, 200, &json!({ "crashes": list }))
    }

    pub(crate) fn journal_since(&self, since: f64) -> String {
        let Some((program, args)) = self.config.journal.split_first() else {
            return String::new();
        };
        let ago = (monotonic() - since).max(1.0).ceil() as u64;
        let at = crate::now_secs().saturating_sub(ago);
        Command::new(program)
            .args(args)
            .arg(format!("--since=@{at}"))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_exit_code() {
        assert_eq!(exit_code("x\nMIO: PLAYER_EXIT rc=139\n"), Some(139));
        assert_eq!(exit_code("nothing"), None);
    }

    #[test]
    fn names_the_reason() {
        let log = vec![
            "thread 'main' panicked at crates/ui/src/app.rs:10:5:".to_owned(),
            "index out of bounds".to_owned(),
        ];
        let (kind, summary) = reason(&log, Some(101));
        assert_eq!(kind, "panic");
        assert!(summary.contains("index out of bounds"));
        assert_eq!(reason(&[], Some(139)).1, "killed by SIGSEGV (rc=139)");
        assert_eq!(reason(&[], None).0, "unknown");
        let log = vec![
            "[  40.1] app: mio: press at 10,10 on Home".to_owned(),
            "[  45.9] app: mio: exiting: the window event loop failed: Error running winit event loop: Exit Failure: 1".to_owned(),
        ];
        assert_eq!(
            reason(&log, Some(1)).1,
            "exited with rc=1: the window event loop failed: Error running winit event loop: Exit Failure: 1"
        );
        assert_eq!(reason(&[], Some(1)).1, "exited with rc=1");
    }
}
