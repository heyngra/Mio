use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde_json::{Value, json};

const TICKS_PER_S: f64 = 100.0;
const PAGE: u64 = 4096;
const WATCH: [&str; 6] = ["mio", "cage", "mio-devd", "pipewire", "wireplumber", "iwd"];

#[derive(Debug, Clone)]
struct Process {
    name: String,
    ticks: u64,
    rss_pages: u64,
    switches: u64,
}

#[derive(Debug, Default)]
pub struct Sample {
    busy: u64,
    total: u64,
    processes: HashMap<u32, Process>,
    mem_total_kib: u64,
    mem_available_kib: u64,
    load: Vec<f64>,
}

fn parse_stat(text: &str) -> Option<Process> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let name = text.get(open + 1..close)?.to_owned();
    let fields: Vec<&str> = text.get(close + 1..)?.split_whitespace().collect();
    let num = |i: usize| fields.get(i).and_then(|s| s.parse::<u64>().ok());
    Some(Process {
        name,
        ticks: num(11)? + num(12)?,
        rss_pages: num(21)?,
        switches: 0,
    })
}

fn meminfo(text: &str, key: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

impl Sample {
    pub fn take(proc: &Path) -> Self {
        let mut s = Self::default();
        if let Ok(stat) = fs::read_to_string(proc.join("stat"))
            && let Some(cpu) = stat.lines().find(|l| l.starts_with("cpu "))
        {
            let v: Vec<u64> = cpu
                .split_whitespace()
                .skip(1)
                .filter_map(|x| x.parse().ok())
                .collect();
            s.total = v.iter().take(8).sum();
            let idle = v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0);
            s.busy = s.total.saturating_sub(idle);
        }
        if let Ok(text) = fs::read_to_string(proc.join("meminfo")) {
            s.mem_total_kib = meminfo(&text, "MemTotal");
            s.mem_available_kib = meminfo(&text, "MemAvailable");
        }
        if let Ok(text) = fs::read_to_string(proc.join("loadavg")) {
            s.load = text
                .split_whitespace()
                .take(3)
                .filter_map(|x| x.parse().ok())
                .collect();
        }
        if let Ok(dir) = fs::read_dir(proc) {
            for entry in dir.flatten() {
                let Some(pid) = entry
                    .file_name()
                    .to_str()
                    .and_then(|n| n.parse::<u32>().ok())
                else {
                    continue;
                };
                if let Some(mut p) = fs::read_to_string(entry.path().join("stat"))
                    .ok()
                    .and_then(|t| parse_stat(&t))
                {
                    if WATCH.contains(&p.name.as_str()) {
                        p.switches = switches(&entry.path());
                    }
                    s.processes.insert(pid, p);
                }
            }
        }
        s
    }
}

fn switches(pid_dir: &Path) -> u64 {
    let Ok(tasks) = fs::read_dir(pid_dir.join("task")) else {
        return 0;
    };
    tasks
        .flatten()
        .filter_map(|t| fs::read_to_string(t.path().join("status")).ok())
        .map(|status| {
            status
                .lines()
                .filter(|l| l.contains("ctxt_switches:"))
                .filter_map(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
                .sum::<u64>()
        })
        .sum()
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

pub fn report(before: &Sample, after: &Sample, window: f64) -> Value {
    let total = after.total.saturating_sub(before.total);
    let busy = after.busy.saturating_sub(before.busy);
    let cpu = if total == 0 {
        0.0
    } else {
        busy as f64 * 100.0 / total as f64
    };
    let mut rows: Vec<(f64, u32, &Process, f64)> = after
        .processes
        .iter()
        .map(|(pid, p)| {
            let prev = before.processes.get(pid).filter(|b| b.name == p.name);
            let was = prev.map_or(p.ticks, |b| b.ticks);
            let pct = p.ticks.saturating_sub(was) as f64 * 100.0 / (TICKS_PER_S * window);
            let woke = prev.map_or(0, |b| p.switches.saturating_sub(b.switches)) as f64 / window;
            (pct, *pid, p, woke)
        })
        .filter(|(pct, _, p, _)| WATCH.contains(&p.name.as_str()) || *pct >= 0.5)
        .collect();
    rows.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    rows.truncate(12);
    json!({
        "window_s": window,
        "cpu_percent": round1(cpu),
        "load": after.load,
        "mem_total_mib": after.mem_total_kib / 1024,
        "mem_available_mib": after.mem_available_kib / 1024,
        "processes": rows.iter().map(|(pct, pid, p, woke)| json!({
            "pid": pid,
            "wakeups_per_s": round1(*woke),
            "name": p.name,
            "cpu_percent": round1(*pct),
            "rss_mib": round1((p.rss_pages * PAGE) as f64 / 1048576.0),
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, cpu: &str, mio_ticks: u64) {
        fs::write(dir.join("stat"), format!("cpu  {cpu}\ncpu0 1 2 3 4\n")).unwrap();
        fs::write(
            dir.join("meminfo"),
            "MemTotal:        2048000 kB\nMemFree: 1 kB\nMemAvailable:    1024000 kB\n",
        )
        .unwrap();
        fs::write(dir.join("loadavg"), "0.50 0.25 0.10 1/100 42\n").unwrap();
        for (pid, name, ticks) in [(10, "mio", mio_ticks), (11, "bash (x)", 5), (12, "idle", 1)] {
            let p = dir.join(pid.to_string());
            fs::create_dir_all(&p).unwrap();
            fs::write(
                p.join("stat"),
                format!(
                    "{pid} ({name}) S 1 1 1 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 0 1 0 100 1000 256 0"
                ),
            )
            .unwrap();
        }
    }

    #[test]
    fn reports_cpu_memory_and_watched_processes() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "100 0 100 700 100 0 0 0 0 0", 50);
        let before = Sample::take(dir.path());
        write(dir.path(), "150 0 150 750 150 0 0 0 0 0", 80);
        let after = Sample::take(dir.path());
        let r = report(&before, &after, 1.0);
        assert_eq!(r["cpu_percent"], 50.0);
        assert_eq!(r["mem_total_mib"], 2000);
        assert_eq!(r["mem_available_mib"], 1000);
        assert_eq!(r["load"][0], 0.5);
        let procs = r["processes"].as_array().unwrap();
        assert_eq!(procs.len(), 1);
        assert_eq!(procs[0]["name"], "mio");
        assert_eq!(procs[0]["cpu_percent"], 30.0);
        assert_eq!(procs[0]["rss_mib"], 1.0);
    }

    #[test]
    fn names_with_parentheses_parse() {
        let p =
            parse_stat("7 (a (b)) S 1 1 1 0 -1 0 0 0 0 0 3 4 0 0 20 0 1 0 100 1000 9 0").unwrap();
        assert_eq!(p.name, "a (b)");
        assert_eq!(p.ticks, 7);
        assert_eq!(p.rss_pages, 9);
    }
}
