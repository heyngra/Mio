use std::fs;
use std::path::{Path, PathBuf};

use mio_util::mountinfo::Mount;

use super::UnlockError;
use crate::sftp::{Runner, System};

pub(super) const FUSE_ROOT: &str = "/run/mio/bitlk";
const LAUNCHER: &str = "env";
const PROGRAM: &str = "dislocker-fuse";
const FUSE_TYPE: &str = "fuse.dislocker-fuse";
const FILE: &str = "dislocker-file";
const NO_KEY: &str = "clear";
const WITH_KEY: &str = "key";
const KEY_REJECTED: &str = "Unable to grab VMK or FVEK";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Secret<'a> {
    ClearKey,
    Password(&'a str),
    RecoveryKey(&'a str),
}

impl<'a> Secret<'a> {
    pub fn of(key: &'a str) -> Self {
        let groups: Vec<&str> = key.split('-').collect();
        let recovery = groups.len() == 8
            && groups
                .iter()
                .all(|g| g.len() == 6 && g.bytes().all(|b| b.is_ascii_digit()));
        if recovery {
            Secret::RecoveryKey(key)
        } else {
            Secret::Password(key)
        }
    }

    pub fn cryptsetup_key(self) -> &'a str {
        match self {
            Secret::ClearKey => "\n",
            Secret::Password(key) | Secret::RecoveryKey(key) => key,
        }
    }

    fn stdin(self) -> Option<&'a str> {
        match self {
            Secret::ClearKey => None,
            Secret::Password(key) | Secret::RecoveryKey(key) => Some(key),
        }
    }

    fn flag(self) -> &'static str {
        match self {
            Secret::ClearKey => "--clearkey",
            Secret::Password(_) => "--user-password",
            Secret::RecoveryKey(_) => "--recovery-password",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Opened {
    pub device: PathBuf,
    pub keyed: bool,
}

impl Opened {
    fn file(&self) -> Option<PathBuf> {
        let kind = if self.keyed { WITH_KEY } else { NO_KEY };
        Some(
            Path::new(FUSE_ROOT)
                .join(kind)
                .join(self.device.file_name()?)
                .join(FILE),
        )
    }

    pub fn serving(&self) -> bool {
        self.file().is_some_and(|file| fs::metadata(file).is_ok())
    }
}

pub(super) fn fuse_mounts(mounts: &[Mount]) -> Vec<Opened> {
    mounts
        .iter()
        .filter(|m| m.fstype == FUSE_TYPE)
        .filter_map(|m| opened_from_file(&Path::new(&m.point).join(FILE)))
        .collect()
}

pub(super) fn opened_from_file(file: &Path) -> Option<Opened> {
    if file.file_name()? != FILE {
        return None;
    }
    let dir = file.parent()?;
    let kind = dir.parent()?;
    if kind.parent()? != Path::new(FUSE_ROOT) {
        return None;
    }
    let keyed = match kind.file_name()?.to_str()? {
        WITH_KEY => true,
        NO_KEY => false,
        _ => return None,
    };
    Some(Opened {
        device: Path::new("/dev").join(dir.file_name()?),
        keyed,
    })
}

fn args(device: &Path, dir: &Path, secret: Secret) -> Vec<String> {
    [
        "--ignore-signal=TERM",
        PROGRAM,
        "-r",
        "-V",
        &device.display().to_string(),
        secret.flag(),
        "--",
        &dir.display().to_string(),
        "-o",
        "ro",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn failure(secret: Secret, output: &str) -> UnlockError {
    match secret {
        Secret::ClearKey => UnlockError::Unsupported,
        _ if output.contains(KEY_REJECTED) => UnlockError::WrongKey,
        _ => UnlockError::Unreadable,
    }
}

pub(super) struct Dislocker<R> {
    runner: R,
    root: PathBuf,
}

impl Dislocker<System> {
    pub fn system() -> Self {
        Self::new(System, FUSE_ROOT)
    }
}

impl<R: Runner> Dislocker<R> {
    pub fn new(runner: R, root: impl Into<PathBuf>) -> Self {
        Self {
            runner,
            root: root.into(),
        }
    }

    fn dir(&self, device: &Path, keyed: bool) -> Option<PathBuf> {
        let kind = if keyed { WITH_KEY } else { NO_KEY };
        Some(self.root.join(kind).join(device.file_name()?))
    }

    pub fn open(&self, device: &Path, secret: Secret) -> Result<PathBuf, UnlockError> {
        let keyed = secret != Secret::ClearKey;
        let dir = self.dir(device, keyed).ok_or(UnlockError::Unreadable)?;
        self.close(device);
        fs::create_dir_all(&dir).map_err(|_| UnlockError::Unreadable)?;
        let output = match self
            .runner
            .run(LAUNCHER, &args(device, &dir, secret), secret.stdin())
        {
            Ok(output) => output,
            Err(_) => {
                let _ = fs::remove_dir(&dir);
                return Err(UnlockError::Unsupported);
            }
        };
        if output.ok {
            return Ok(dir.join(FILE));
        }
        let _ = fs::remove_dir(&dir);
        let text = format!("{}\n{}", output.stdout, output.stderr);
        eprintln!(
            "mio-sources: dislocker cannot open {}: {}",
            device.display(),
            text.lines()
                .filter(|l| l.contains("CRITICAL") || l.contains("ERROR"))
                .collect::<Vec<_>>()
                .join("; ")
        );
        Err(failure(secret, &text))
    }

    pub fn close(&self, device: &Path) {
        for dir in [true, false]
            .into_iter()
            .filter_map(|k| self.dir(device, k))
        {
            if matches!(dir.try_exists(), Ok(false)) {
                continue;
            }
            unmount(&self.runner, &dir);
            let _ = fs::remove_dir(&dir);
        }
    }
}

pub(super) fn unmount(runner: &impl Runner, point: &Path) {
    let point = point.display().to_string();
    let done = |args: &[String]| runner.run("umount", args, None).is_ok_and(|o| o.ok);
    if !done(std::slice::from_ref(&point)) {
        done(&["-l".into(), point]);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io;

    use super::*;
    use crate::sftp::Output;

    struct Call {
        program: String,
        args: Vec<String>,
        stdin: Option<String>,
    }

    #[derive(Default)]
    struct Fake {
        replies: RefCell<VecDeque<Output>>,
        calls: RefCell<Vec<Call>>,
        busy: bool,
    }

    impl Fake {
        fn reply(self, ok: bool, stdout: &str) -> Self {
            self.replies.borrow_mut().push_back(Output {
                ok,
                stdout: stdout.into(),
                stderr: String::new(),
            });
            self
        }

        fn programs(&self) -> Vec<String> {
            self.calls
                .borrow()
                .iter()
                .map(|c| c.program.clone())
                .collect()
        }
    }

    impl Runner for &Fake {
        fn run(&self, program: &str, args: &[String], stdin: Option<&str>) -> io::Result<Output> {
            self.calls.borrow_mut().push(Call {
                program: program.into(),
                args: args.to_vec(),
                stdin: stdin.map(str::to_string),
            });
            if program == "umount" {
                return Ok(Output {
                    ok: !self.busy || args[0] == "-l",
                    ..Output::default()
                });
            }
            Ok(self
                .replies
                .borrow_mut()
                .pop_front()
                .expect("an unexpected command ran"))
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mio-dislocker-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn recovery_keys_are_told_from_passwords() {
        let recovery = "685839-373538-494868-036223-326590-515064-328416-685102";
        assert_eq!(Secret::of(recovery), Secret::RecoveryKey(recovery));
        assert_eq!(Secret::of("anaconda"), Secret::Password("anaconda"));
        assert_eq!(
            Secret::of("685839-373538-494868-036223-326590-515064-328416"),
            Secret::Password("685839-373538-494868-036223-326590-515064-328416")
        );
        assert_eq!(
            Secret::of("68583a-373538-494868-036223-326590-515064-328416-685102"),
            Secret::Password("68583a-373538-494868-036223-326590-515064-328416-685102")
        );
        assert_eq!(Secret::ClearKey.cryptsetup_key(), "\n");
        assert_eq!(Secret::of("pw").cryptsetup_key(), "pw");
    }

    #[test]
    fn opens_read_only_and_never_puts_a_secret_in_argv() {
        let root = temp_root("argv");
        let fake = Fake::default()
            .reply(true, "")
            .reply(true, "")
            .reply(true, "");
        let dislocker = Dislocker::new(&fake, &root);
        let device = Path::new("/dev/nvme0n1p3");
        let recovery = "685839-373538-494868-036223-326590-515064-328416-685102";

        let file = dislocker.open(device, Secret::ClearKey).unwrap();
        assert_eq!(file, root.join("clear/nvme0n1p3/dislocker-file"));
        dislocker.open(device, Secret::Password("hunter2")).unwrap();
        dislocker
            .open(device, Secret::RecoveryKey(recovery))
            .unwrap();

        let calls = fake.calls.borrow();
        let runs: Vec<_> = calls.iter().filter(|c| c.program == LAUNCHER).collect();
        let dir = |kind: &str| root.join(kind).join("nvme0n1p3").display().to_string();
        let expect = |flag: &str, kind: &str| {
            vec![
                "--ignore-signal=TERM".to_string(),
                PROGRAM.into(),
                "-r".into(),
                "-V".into(),
                "/dev/nvme0n1p3".into(),
                flag.into(),
                "--".into(),
                dir(kind),
                "-o".into(),
                "ro".into(),
            ]
        };
        assert_eq!(runs[0].args, expect("--clearkey", "clear"));
        assert_eq!(runs[0].stdin, None);
        assert_eq!(runs[1].args, expect("--user-password", "key"));
        assert_eq!(runs[1].stdin.as_deref(), Some("hunter2"));
        assert_eq!(runs[2].args, expect("--recovery-password", "key"));
        assert_eq!(runs[2].stdin.as_deref(), Some(recovery));
        for call in calls.iter() {
            assert!(
                !call
                    .args
                    .iter()
                    .any(|a| a.contains("hunter2") || a.contains(recovery))
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn failures_name_the_reason_and_leave_nothing_behind() {
        let root = temp_root("fail");
        let rejected = "[CRITICAL] None of the provided decryption mean is decrypting the keys. Abort.\n[CRITICAL] Unable to grab VMK or FVEK. Abort.\n";
        let fake = Fake::default()
            .reply(false, rejected)
            .reply(false, rejected)
            .reply(false, "[CRITICAL] Can't initialize dislocker. Abort.\n");
        let dislocker = Dislocker::new(&fake, &root);
        let device = Path::new("/dev/sdb1");

        assert_eq!(
            dislocker.open(device, Secret::Password("nope")),
            Err(UnlockError::WrongKey)
        );
        assert_eq!(
            dislocker.open(device, Secret::ClearKey),
            Err(UnlockError::Unsupported)
        );
        assert_eq!(
            dislocker.open(device, Secret::Password("pw")),
            Err(UnlockError::Unreadable)
        );
        assert!(!root.join("key/sdb1").exists());
        assert!(!root.join("clear/sdb1").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_stale_mount_is_released_before_opening_and_on_close() {
        let root = temp_root("stale");
        fs::create_dir_all(root.join("key/sdb1")).unwrap();
        let fake = Fake::default().reply(true, "");
        let dislocker = Dislocker::new(&fake, &root);
        dislocker
            .open(Path::new("/dev/sdb1"), Secret::Password("pw"))
            .unwrap();
        assert_eq!(fake.programs(), ["umount", LAUNCHER]);
        dislocker.close(Path::new("/dev/sdb1"));
        assert_eq!(fake.programs(), ["umount", LAUNCHER, "umount"]);
        assert!(!root.join("key/sdb1").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_busy_mount_is_detached_lazily() {
        let root = temp_root("busy");
        fs::create_dir_all(root.join("clear/sdb1")).unwrap();
        let fake = Fake {
            busy: true,
            ..Fake::default()
        };
        Dislocker::new(&fake, &root).close(Path::new("/dev/sdb1"));
        let dir = root.join("clear").join("sdb1").display().to_string();
        let calls = fake.calls.borrow();
        let args: Vec<_> = calls.iter().map(|c| c.args.clone()).collect();
        assert_eq!(args, [vec![dir.clone()], vec!["-l".into(), dir]]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fuse_mounts_name_their_volume_and_a_dead_one_is_not_serving() {
        let mount = |point: &str, fstype: &str| Mount {
            point: point.into(),
            fstype: fstype.into(),
            source: PROGRAM.into(),
        };
        let found = fuse_mounts(&[
            mount("/run/mio/bitlk/clear/nvme0n1p3", FUSE_TYPE),
            mount("/run/mio/bitlk/key/sdb1", FUSE_TYPE),
            mount("/run/mio/mnt/Windows", "ntfs3"),
            mount("/elsewhere/sdc1", FUSE_TYPE),
        ]);
        assert_eq!(
            found,
            [
                Opened {
                    device: PathBuf::from("/dev/nvme0n1p3"),
                    keyed: false
                },
                Opened {
                    device: PathBuf::from("/dev/sdb1"),
                    keyed: true
                }
            ]
        );
        assert!(!found[0].serving());
    }

    #[test]
    fn backing_files_lead_back_to_the_volume() {
        assert_eq!(
            opened_from_file(Path::new("/run/mio/bitlk/clear/nvme0n1p3/dislocker-file")),
            Some(Opened {
                device: PathBuf::from("/dev/nvme0n1p3"),
                keyed: false
            })
        );
        assert_eq!(
            opened_from_file(Path::new("/run/mio/bitlk/key/sdb1/dislocker-file")),
            Some(Opened {
                device: PathBuf::from("/dev/sdb1"),
                keyed: true
            })
        );
        for other in [
            "/run/mio/bitlk/other/sdb1/dislocker-file",
            "/run/mio/bitlk/key/sdb1/other",
            "/var/tmp/key/sdb1/dislocker-file",
            "/home/user/disk.img",
        ] {
            assert_eq!(opened_from_file(Path::new(other)), None, "{other}");
        }
    }
}
