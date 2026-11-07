use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use mio_dev::http::{respond_error, respond_json};
use serde_json::{Value, json};

use crate::{Daemon, Tls};

const MARGIN: u64 = 16 << 20;
const BEFORE_RESTORE: &str = ".before-restore";

pub fn valid_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

pub fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn free_bytes(path: &Path) -> Option<u64> {
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    Some(s.f_bavail as u64 * s.f_frsize as u64)
}

fn modified(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn move_dir(from: &Path, to: &Path) -> io::Result<()> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_dir(from, to)?;
    fs::remove_dir_all(from)
}

impl Daemon {
    fn profile(&self) -> Result<(PathBuf, PathBuf), (u16, String)> {
        let v = self.ask_app("profile").map_err(|e| (503, e.to_owned()))?;
        let dir = v["dir"].as_str().map(PathBuf::from);
        let snaps = v["snapshots"].as_str().map(PathBuf::from);
        match (dir, snaps) {
            (Some(d), Some(s)) if d.is_dir() => Ok((d, s)),
            _ => Err((
                409,
                format!("the app keeps no profile on disk ({})", v["data"]),
            )),
        }
    }

    pub(crate) fn snapshots(&self, w: &mut Tls) -> io::Result<()> {
        let (_, snaps) = match self.profile() {
            Ok(p) => p,
            Err((code, e)) => return respond_error(w, code, &e),
        };
        let mut list: Vec<Value> = fs::read_dir(&snaps)
            .map(|d| {
                d.flatten()
                    .filter(|e| e.path().is_dir())
                    .map(|e| {
                        json!({
                            "name": e.file_name().to_string_lossy(),
                            "bytes": dir_size(&e.path()),
                            "modified": modified(&e.path()),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        list.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        respond_json(w, 200, &json!({ "dir": snaps, "snapshots": list }))
    }

    pub(crate) fn snapshot(&self, body: &Value, w: &mut Tls) -> io::Result<()> {
        let action = body["action"].as_str().unwrap_or("");
        let name = body["name"].as_str().unwrap_or("");
        let allowed = valid_name(name) || (action == "restore" && name == BEFORE_RESTORE);
        if !allowed {
            return respond_error(w, 400, "names are 1 to 40 letters, digits, . _ or -");
        }
        let (dir, snaps) = match self.profile() {
            Ok(p) => p,
            Err((code, e)) => return respond_error(w, code, &e),
        };
        let target = snaps.join(name);
        let result = match action {
            "save" => self.save_snapshot(&dir, &snaps, &target, body["replace"] == true),
            "restore" => self.restore_snapshot(&dir, &snaps, &target),
            "delete" => {
                if !target.is_dir() {
                    return respond_error(w, 404, &format!("no snapshot {name}"));
                }
                fs::remove_dir_all(&target).map_err(|e| (500, e.to_string()))
            }
            _ => return respond_error(w, 400, "action must be save, restore or delete"),
        };
        match result {
            Ok(()) => respond_json(w, 200, &json!({ "action": action, "name": name })),
            Err((code, e)) => respond_error(w, code, &e),
        }
    }

    fn with_app_stopped(
        &self,
        work: impl FnOnce() -> Result<(), (u16, String)>,
    ) -> Result<(), (u16, String)> {
        let _ = self.ask_app("flush");
        let before = self.app_generation();
        self.expect_exit();
        crate::remote::run(&self.config.stop_app).map_err(|e| (500, e.to_string()))?;
        let result = work();
        crate::remote::run(&self.config.start_app).map_err(|e| (500, e.to_string()))?;
        if !self.wait_for_new_app_for(before, self.config.start_wait) {
            return Err((
                500,
                result
                    .err()
                    .map_or("the app did not come back".into(), |e| e.1),
            ));
        }
        result
    }

    fn save_snapshot(
        &self,
        dir: &Path,
        snaps: &Path,
        target: &Path,
        replace: bool,
    ) -> Result<(), (u16, String)> {
        if target.exists() && !replace {
            return Err((
                409,
                "a snapshot with this name exists (replace: true)".into(),
            ));
        }
        fs::create_dir_all(snaps).map_err(|e| (500, e.to_string()))?;
        let need = dir_size(dir) + MARGIN;
        if free_bytes(snaps).is_some_and(|free| free < need) {
            return Err((507, format!("not enough room: {} MiB needed", need >> 20)));
        }
        let staged = snaps.join(".saving");
        self.with_app_stopped(|| {
            let _ = fs::remove_dir_all(&staged);
            copy_dir(dir, &staged).map_err(|e| (500, format!("copy failed: {e}")))?;
            if target.exists() {
                fs::remove_dir_all(target).map_err(|e| (500, e.to_string()))?;
            }
            fs::rename(&staged, target).map_err(|e| (500, e.to_string()))
        })
    }

    fn restore_snapshot(
        &self,
        dir: &Path,
        snaps: &Path,
        source: &Path,
    ) -> Result<(), (u16, String)> {
        if !source.is_dir() {
            return Err((404, format!("no snapshot {}", source.display())));
        }
        let backup = snaps.join(BEFORE_RESTORE);
        let staged = snaps.join(".restoring");
        let _ = fs::remove_dir_all(&staged);
        copy_dir(source, &staged).map_err(|e| (500, format!("copy failed: {e}")))?;
        self.with_app_stopped(|| {
            let _ = fs::remove_dir_all(&backup);
            move_dir(dir, &backup).map_err(|e| (500, e.to_string()))?;
            if let Err(e) = move_dir(&staged, dir) {
                let _ = move_dir(&backup, dir);
                return Err((500, e.to_string()));
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain() {
        assert!(valid_name("fresh"));
        assert!(valid_name("with-history_2.0"));
        assert!(!valid_name(""));
        assert!(!valid_name(".hidden"));
        assert!(!valid_name("a/b"));
        assert!(!valid_name("../x"));
        assert!(!valid_name(&"a".repeat(41)));
    }

    #[test]
    fn copies_and_measures_trees() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        fs::create_dir_all(from.join("sub")).unwrap();
        fs::write(from.join("a"), b"12345").unwrap();
        fs::write(from.join("sub").join("b"), b"678").unwrap();
        let to = dir.path().join("to");
        copy_dir(&from, &to).unwrap();
        assert_eq!(fs::read(to.join("sub").join("b")).unwrap(), b"678");
        assert_eq!(dir_size(&to), 8);
        assert!(free_bytes(dir.path()).unwrap() > 0);
    }
}
