use std::fs;
use std::io;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mio_dev::http::{Request, respond_error, respond_json};
use serde_json::{Value, json};

use crate::{Daemon, Tls};

pub const KINDS: &[&str] = &["net-off", "dns-off", "slow-net", "usb-pull", "disk-full"];
const MAX_FOR: u64 = 3600;

#[derive(Clone)]
pub struct Fault {
    pub id: u64,
    pub kind: String,
    pub arg: Option<u64>,
    pub undo: String,
    pub until: Option<Instant>,
}

fn net_off(port: u16) -> (String, String) {
    (
        format!(
            "nft -f - <<'EOF'\n\
             table inet mio_fault {{\n\
             chain input {{ type filter hook input priority -10; policy drop; iif lo accept; tcp dport {port} accept; udp dport {{ 67, 68, 5353 }} accept; }}\n\
             chain output {{ type filter hook output priority -10; policy drop; oif lo accept; tcp sport {port} accept; udp dport {{ 67, 68, 5353 }} accept; udp sport {{ 68, 5353 }} accept; }}\n\
             }}\n\
             EOF"
        ),
        "nft delete table inet mio_fault".into(),
    )
}

fn dns_off() -> (String, String) {
    (
        "nft -f - <<'EOF'\n\
         table inet mio_fault_dns {\n\
         chain output { type filter hook output priority -10; udp dport 53 drop; tcp dport 53 drop; udp dport 853 drop; tcp dport 853 drop; }\n\
         }\n\
         EOF\n\
         resolvectl flush-caches 2>/dev/null; true"
            .into(),
        "nft delete table inet mio_fault_dns".into(),
    )
}

const LINKS: &str = "for i in $(ls /sys/class/net); do [ \"$i\" = lo ] && continue";

pub fn script(
    kind: &str,
    arg: Option<u64>,
    port: u16,
    stick: &str,
) -> Result<(String, String), String> {
    Ok(match kind {
        "net-off" => net_off(port),
        "dns-off" => dns_off(),
        "slow-net" => {
            let ms = arg.unwrap_or(500).clamp(1, 10_000);
            (
                format!(
                    "{LINKS}; tc qdisc replace dev \"$i\" root netem delay {ms}ms || exit 1; done"
                ),
                format!("{LINKS}; tc qdisc del dev \"$i\" root 2>/dev/null; done; true"),
            )
        }
        "usb-pull" => (
            format!(
                "src=$(findmnt -n -o SOURCE {stick}) || {{ echo 'the stick is not mounted' >&2; exit 1; }}; \
                 dev=$(lsblk -no PKNAME \"$src\" | head -n1); [ -n \"$dev\" ] || dev=$(basename \"$src\"); \
                 echo 1 > \"/sys/block/$dev/device/delete\""
            ),
            "for h in /sys/class/scsi_host/host*/scan; do echo '- - -' > \"$h\"; done; true".into(),
        ),
        "disk-full" => {
            let free = arg.unwrap_or(1);
            (
                format!(
                    "[ -d {stick}/mio ] || {{ echo 'the stick is not mounted' >&2; exit 1; }}; \
                     avail=$(df -k --output=avail {stick} | tail -n1); n=$((avail / 1024 - {free})); \
                     [ \"$n\" -gt 0 ] || exit 0; fallocate -l \"${{n}}M\" {stick}/mio/.dev-fill"
                ),
                format!("rm -f {stick}/mio/.dev-fill"),
            )
        }
        other => {
            return Err(format!(
                "unknown fault {other}; one of {}",
                KINDS.join(", ")
            ));
        }
    })
}

impl Daemon {
    fn shell(&self, script: &str) -> Result<(), String> {
        let Some((program, args)) = self.config.fault_shell.split_first() else {
            return Ok(());
        };
        let out = Command::new(program)
            .args(args)
            .arg(script)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("cannot run {program}: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }

    fn save_faults(&self) {
        let list: Vec<Value> = self
            .state
            .lock()
            .unwrap()
            .faults
            .iter()
            .map(|f| json!({ "kind": f.kind, "undo": f.undo }))
            .collect();
        let path = self.config.dev_dir.join("faults.json");
        if list.is_empty() {
            let _ = fs::remove_file(path);
        } else {
            let _ = fs::create_dir_all(&self.config.dev_dir);
            let _ = fs::write(path, serde_json::to_vec(&list).unwrap_or_default());
        }
    }

    pub(crate) fn clear_leftover_faults(&self) {
        let path = self.config.dev_dir.join("faults.json");
        let left: Vec<Value> = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        for f in left {
            if let Some(undo) = f["undo"].as_str() {
                let _ = self.shell(undo);
            }
        }
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(self.config.stick_dir.join("mio").join(".dev-fill"));
    }

    fn undo(&self, kind: Option<&str>) -> Vec<String> {
        let gone: Vec<Fault> = {
            let mut st = self.state.lock().unwrap();
            let (gone, keep) = std::mem::take(&mut st.faults)
                .into_iter()
                .partition(|f| kind.is_none_or(|k| f.kind == k));
            st.faults = keep;
            gone
        };
        let mut errors = Vec::new();
        let mut failed = Vec::new();
        for f in gone {
            if let Err(e) = self.shell(&f.undo) {
                errors.push(format!("{}: {e}", f.kind));
                failed.push(f);
            }
        }
        if !failed.is_empty() {
            self.state.lock().unwrap().faults.extend(failed);
        }
        self.save_faults();
        errors
    }

    pub(crate) fn faults(&self, req: &Request, body: &Value, w: &mut Tls) -> io::Result<()> {
        match req.method.as_str() {
            "GET" => {
                let list: Vec<Value> = self
                    .state
                    .lock()
                    .unwrap()
                    .faults
                    .iter()
                    .map(|f| {
                        json!({
                            "kind": f.kind,
                            "arg": f.arg,
                            "left_s": f.until.map(|u| u.saturating_duration_since(Instant::now()).as_secs()),
                        })
                    })
                    .collect();
                respond_json(w, 200, &json!({ "faults": list, "kinds": KINDS }))
            }
            "DELETE" => {
                if req.param("kind").is_none() {
                    self.release_pad();
                }
                let errors = self.undo(req.param("kind"));
                if errors.is_empty() {
                    respond_json(w, 200, &json!({ "cleared": true }))
                } else {
                    respond_error(w, 500, &errors.join("; "))
                }
            }
            _ => self.add_fault(body, w),
        }
    }

    fn add_fault(&self, body: &Value, w: &mut Tls) -> io::Result<()> {
        let kind = body["kind"].as_str().unwrap_or("");
        let arg = body["arg"].as_u64();
        let secs = body["for"].as_u64().unwrap_or(60).clamp(1, MAX_FOR);
        let stick = self.config.stick_dir.to_string_lossy().into_owned();
        let (apply, undo) = match script(kind, arg, self.addr.port(), &stick) {
            Ok(s) => s,
            Err(e) => return respond_error(w, 400, &e),
        };
        self.undo(Some(kind));
        if let Err(e) = self.shell(&apply) {
            let _ = self.shell(&undo);
            return respond_error(w, 500, &format!("{kind} failed: {e}"));
        }
        let id = {
            let mut st = self.state.lock().unwrap();
            st.next += 1;
            let id = st.next;
            st.faults.push(Fault {
                id,
                kind: kind.to_owned(),
                arg,
                undo,
                until: (secs > 0).then(|| Instant::now() + Duration::from_secs(secs)),
            });
            id
        };
        self.save_faults();
        if secs > 0 {
            let d = self.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(secs));
                let undo = {
                    let mut st = d.state.lock().unwrap();
                    let i = st.faults.iter().position(|f| f.id == id);
                    i.map(|i| st.faults.remove(i).undo)
                };
                if let Some(undo) = undo {
                    if let Err(e) = d.shell(&undo) {
                        eprintln!("devd: cannot undo a fault: {e}");
                    }
                    d.save_faults();
                }
            });
        }
        respond_json(w, 200, &json!({ "kind": kind, "for_s": secs }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_a_script() {
        for kind in KINDS {
            let (apply, undo) = script(kind, None, 7878, "/run/mio/stick").unwrap();
            assert!(!apply.is_empty() && !undo.is_empty(), "{kind}");
        }
        assert!(
            script("net-off", None, 7878, "/s")
                .unwrap()
                .0
                .contains("tcp dport 7878 accept")
        );
        assert!(
            script("slow-net", Some(200), 1, "/s")
                .unwrap()
                .0
                .contains("delay 200ms")
        );
        assert!(
            script("disk-full", Some(5), 1, "/s")
                .unwrap()
                .0
                .contains("- 5))")
        );
        assert!(script("melt", None, 1, "/s").is_err());
    }
}
