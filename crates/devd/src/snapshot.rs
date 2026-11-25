use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use mio_dev::http::{respond_error, respond_json};
use mio_helper::tree::{Dir, exchange, open_file};
use serde_json::{Value, json};

use crate::{Daemon, Tls};

const MARGIN: u64 = 16 << 20;
const BEFORE_RESTORE: &str = ".before-restore";
type Failure = (u16, String);

pub fn valid_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn dir_size(dir: &Dir) -> io::Result<u64> {
    let mut size = 0u64;
    for entry in fs::read_dir(dir.path())? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            size = size.saturating_add(dir_size(&Dir::open(&entry.path())?)?);
        } else if kind.is_file() {
            size = size.saturating_add(open_file(&entry.path())?.metadata()?.len());
        }
    }
    Ok(size)
}

fn make_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)
}

fn copy_dir(from: &Dir, to: &Dir, owner: Option<(u32, u32)>) -> io::Result<()> {
    for entry in fs::read_dir(from.path())? {
        let entry = entry?;
        let target = to.path().join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            make_dir(&target)?;
            copy_dir(&Dir::open(&entry.path())?, &Dir::open(&target)?, owner)?;
            if let Some((uid, gid)) = owner {
                std::os::unix::fs::chown(&target, Some(uid), Some(gid))?;
            }
        } else if kind.is_file() {
            use std::os::unix::fs::OpenOptionsExt;
            let mut input = open_file(&entry.path())?;
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&target)?;
            io::copy(&mut input, &mut out)?;
            if let Some((uid, gid)) = owner {
                std::os::unix::fs::chown(&target, Some(uid), Some(gid))?;
            }
            out.sync_all()?;
        }
    }
    to.sync()
}

fn free_bytes(path: &Path) -> Option<u64> {
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    Some(s.f_bavail as u64 * s.f_frsize as u64)
}

fn missing_dir(path: &Path) -> io::Result<Option<Dir>> {
    match Dir::open(path) {
        Ok(dir) => Ok(Some(dir)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn publish(stage: &Path, target: &Path, exists: bool) -> io::Result<()> {
    if exists {
        exchange(stage, target)
    } else {
        fs::rename(stage, target)
    }
}

struct Staging {
    path: PathBuf,
    preserve: bool,
}

impl Staging {
    fn create(root: &Dir) -> io::Result<Self> {
        let path = root.path().join(format!(
            ".mio-snapshot-{}",
            mio_util::random::random_hex(16).map_err(io::Error::other)?
        ));
        make_dir(&path)?;
        Ok(Self {
            path,
            preserve: false,
        })
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.preserve {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

struct Profile {
    mount: Dir,
    data: Dir,
    machines: Dir,
    name: std::ffi::OsString,
    snapshots: PathBuf,
    generation: u64,
}

impl Profile {
    fn open(stick: &Path, dir: &Path, snapshots: &Path, generation: u64) -> io::Result<Self> {
        let root = stick.join("mio");
        let machines = root.join("machines");
        let Some(name) = dir.strip_prefix(&machines).ok().and_then(|part| {
            match part.components().collect::<Vec<_>>().as_slice() {
                [Component::Normal(name)] => Some(name.to_os_string()),
                _ => None,
            }
        }) else {
            return Err(io::ErrorKind::PermissionDenied.into());
        };
        if snapshots != root.join("dev-snapshots") {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mount = Dir::open(stick)?;
        let data = Dir::open(&mount.path().join("mio"))?;
        let machines = Dir::open(&data.path().join("machines"))?;
        Dir::open(&machines.path().join(&name))?;
        Ok(Self {
            mount,
            data,
            machines,
            name,
            snapshots: snapshots.to_owned(),
            generation,
        })
    }

    fn profile_path(&self) -> PathBuf {
        self.machines.path().join(&self.name)
    }

    fn snapshot_dir(&self, create: bool) -> io::Result<Option<Dir>> {
        let path = self.data.path().join("dev-snapshots");
        let dir = missing_dir(&path)?;
        if dir.is_none() && create {
            make_dir(&path)?;
            self.data.sync()?;
            return Ok(Some(Dir::open(&path)?));
        }
        Ok(dir)
    }
}

fn failed(e: io::Error) -> Failure {
    (500, e.to_string())
}

impl Daemon {
    fn profile(&self) -> Result<Profile, Failure> {
        let generation = self.app_generation();
        let v = self
            .ask_generation(Some(generation), "profile", Value::Null)
            .map_err(|e| (503, e.to_owned()))?;
        let (Some(dir), Some(snapshots)) = (v["dir"].as_str(), v["snapshots"].as_str()) else {
            return Err((
                409,
                format!("the app keeps no profile on disk ({})", v["data"]),
            ));
        };
        Profile::open(
            &self.config.stick_dir,
            Path::new(dir),
            Path::new(snapshots),
            generation,
        )
        .map_err(|_| {
            (
                409,
                "the profile is outside the permitted Mio data directories or unavailable".into(),
            )
        })
    }

    pub(crate) fn snapshots(&self, w: &mut Tls) -> io::Result<()> {
        let _operation = self.app_operations.lock().unwrap();
        let profile = match self.profile() {
            Ok(profile) => profile,
            Err((code, e)) => return respond_error(w, code, &e),
        };
        let mut list = Vec::new();
        if let Some(snaps) = profile.snapshot_dir(false)? {
            for entry in fs::read_dir(snaps.path())? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if !valid_name(&name) && name != BEFORE_RESTORE {
                    continue;
                }
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let dir = Dir::open(&entry.path())?;
                let modified = dir
                    .metadata()?
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |time| time.as_secs());
                list.push(json!({ "name": name, "bytes": dir_size(&dir)?, "modified": modified }));
            }
        }
        list.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        respond_json(
            w,
            200,
            &json!({ "dir": profile.snapshots, "snapshots": list }),
        )
    }

    pub(crate) fn snapshot(&self, body: &Value, w: &mut Tls) -> io::Result<()> {
        let action = body["action"].as_str().unwrap_or("");
        let name = body["name"].as_str().unwrap_or("");
        if !matches!(action, "save" | "restore" | "delete") {
            return respond_error(w, 400, "action must be save, restore or delete");
        }
        if !(valid_name(name) || (action == "restore" && name == BEFORE_RESTORE)) {
            return respond_error(w, 400, "names are 1 to 40 letters, digits, . _ or -");
        }
        let _operation = self.app_operations.lock().unwrap();
        let result = self.profile().and_then(|profile| {
            let snaps = profile
                .snapshot_dir(action == "save")
                .map_err(failed)?
                .ok_or_else(|| (404, format!("no snapshot {name}")))?;
            let target = snaps.path().join(name);
            let found = missing_dir(&target).map_err(failed)?;
            match (action, found) {
                ("save", found) if found.is_none() || body["replace"] == true => {
                    self.save_snapshot(&profile, &snaps, &target, found.is_some())
                }
                ("save", _) => Err((
                    409,
                    "a snapshot with this name exists (replace: true)".into(),
                )),
                ("restore", Some(found)) => self.restore_snapshot(&profile, &snaps, &found),
                ("delete", Some(_)) => fs::remove_dir_all(&target)
                    .and_then(|()| snaps.sync())
                    .map_err(failed),
                _ => Err((404, format!("no snapshot {name}"))),
            }
        });
        match result {
            Ok(()) => respond_json(w, 200, &json!({ "action": action, "name": name })),
            Err((code, e)) => respond_error(w, code, &e),
        }
    }

    fn with_app_stopped<T>(
        &self,
        generation: u64,
        work: impl FnOnce() -> Result<T, Failure>,
        on_restart_failure: impl FnOnce(T) -> io::Result<()>,
    ) -> Result<T, Failure> {
        let flushed = self
            .ask_generation(Some(generation), "flush", Value::Null)
            .map_err(|e| (503, e.to_owned()))?;
        if flushed["ok"] != true {
            return Err((409, "the app could not save its profile".into()));
        }
        if generation != self.app_generation() {
            return Err((409, "the app restarted before saving the snapshot".into()));
        }
        self.expect_exit();
        if let Err(e) = crate::remote::run(&self.config.stop_app) {
            self.state.lock().unwrap().expect_exit = None;
            return Err(failed(e));
        }
        let result = work();
        let restart = crate::remote::run(&self.config.start_app).and_then(|()| {
            self.wait_for_new_app_for(generation, self.config.start_wait)
                .then_some(())
                .ok_or_else(|| io::Error::other("the app did not come back"))
        });
        match (result, restart) {
            (Ok(done), Ok(())) => Ok(done),
            (Err(work), Ok(())) => Err(work),
            (Ok(done), Err(start)) => {
                if let Err(recover) = on_restart_failure(done) {
                    return Err((500, format!("{start}. Recovery failed: {recover}")));
                }
                Err(failed(start))
            }
            (Err(work), Err(start)) => Err((500, format!("{}. {start}", work.1))),
        }
    }

    fn save_snapshot(
        &self,
        profile: &Profile,
        snaps: &Dir,
        target: &Path,
        replace: bool,
    ) -> Result<(), Failure> {
        let mut stage = self.with_app_stopped(
            profile.generation,
            || {
                let source = Dir::open(&profile.profile_path()).map_err(failed)?;
                let need = dir_size(&source).map_err(failed)?.saturating_add(MARGIN);
                if free_bytes(profile.mount.path()).is_some_and(|free| free < need) {
                    return Err((507, format!("not enough room: {} MiB needed", need >> 20)));
                }
                let mut stage = Staging::create(&profile.mount).map_err(failed)?;
                let copy = Dir::open(&stage.path).map_err(failed)?;
                copy_dir(&source, &copy, None).map_err(failed)?;
                publish(&stage.path, target, replace).map_err(failed)?;
                stage.preserve = true;
                snaps
                    .sync()
                    .and_then(|()| profile.mount.sync())
                    .map_err(failed)?;
                Ok(stage)
            },
            |mut stage| {
                if replace {
                    exchange(&stage.path, target)?;
                } else {
                    fs::rename(target, &stage.path)?;
                }
                snaps.sync()?;
                profile.mount.sync()?;
                stage.preserve = false;
                Ok(())
            },
        )?;
        stage.preserve = false;
        Ok(())
    }

    fn restore_snapshot(
        &self,
        profile: &Profile,
        snaps: &Dir,
        source: &Dir,
    ) -> Result<(), Failure> {
        let backup = snaps.path().join(BEFORE_RESTORE);
        let preserve = missing_dir(&backup).map_err(failed)?.is_some();
        let live = profile.profile_path();
        let mut stage = self.with_app_stopped(
            profile.generation,
            || {
                let metadata = Dir::open(&live)
                    .and_then(|d| d.metadata())
                    .map_err(failed)?;
                let owner = (metadata.uid(), metadata.gid());
                let mut stage = Staging::create(&profile.mount).map_err(failed)?;
                let copy = Dir::open(&stage.path).map_err(failed)?;
                let need = dir_size(source).map_err(failed)?.saturating_add(MARGIN);
                if free_bytes(profile.mount.path()).is_some_and(|free| free < need) {
                    return Err((507, format!("not enough room: {} MiB needed", need >> 20)));
                }
                copy_dir(source, &copy, Some(owner)).map_err(failed)?;
                std::os::unix::fs::chown(&stage.path, Some(owner.0), Some(owner.1))
                    .map_err(failed)?;
                fs::set_permissions(
                    &stage.path,
                    fs::Permissions::from_mode(metadata.mode() & 0o777),
                )
                .map_err(failed)?;
                copy.sync().map_err(failed)?;
                exchange(&stage.path, &live).map_err(failed)?;
                stage.preserve = true;
                profile
                    .machines
                    .sync()
                    .and_then(|()| profile.mount.sync())
                    .map_err(failed)?;
                Ok(stage)
            },
            |mut stage| {
                self.expect_exit();
                crate::remote::run(&self.config.stop_app)?;
                exchange(&stage.path, &live)?;
                profile.machines.sync()?;
                profile.mount.sync()?;
                stage.preserve = false;
                let before = self.app_generation();
                crate::remote::run(&self.config.start_app)?;
                self.wait_for_new_app_for(before, self.config.start_wait)
                    .then_some(())
                    .ok_or_else(|| {
                        io::Error::other("the original profile is back, but the app did not start")
                    })
            },
        )?;
        publish(&stage.path, &backup, preserve).map_err(failed)?;
        snaps
            .sync()
            .and_then(|()| profile.mount.sync())
            .map_err(failed)?;
        stage.preserve = false;
        Ok(())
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
        make_dir(&to).unwrap();
        let target = Dir::open(&to).unwrap();
        copy_dir(&Dir::open(&from).unwrap(), &target, None).unwrap();
        assert_eq!(fs::read(to.join("sub").join("b")).unwrap(), b"678");
        assert_eq!(dir_size(&target).unwrap(), 8);
        assert!(free_bytes(dir.path()).unwrap() > 0);
    }

    #[test]
    fn profile_requires_the_active_stick_and_real_subdirectories() {
        let temp = tempfile::tempdir().unwrap();
        let stick = temp.path().join("stick");
        let data = stick.join("mio");
        let outside = temp.path().join("outside");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(outside.join("machine")).unwrap();
        assert!(
            Profile::open(
                &stick,
                &outside.join("machine"),
                &data.join("dev-snapshots"),
                1
            )
            .is_err()
        );
        std::os::unix::fs::symlink(&outside, data.join("machines")).unwrap();
        assert!(
            Profile::open(
                &stick,
                &data.join("machines/machine"),
                &data.join("dev-snapshots"),
                1
            )
            .is_err()
        );
    }
}
