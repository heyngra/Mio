use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::{
    Env, REJECTED, Target, Trial, drop_trial, gpt, promote, remove_unused_kernels, trial_of,
};

const LOCK: &str = "/run/mio/esp.lock";

pub fn booted_slot() -> String {
    fs::read_to_string("/proc/cmdline")
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|a| a.strip_prefix("mio.slot="))
        .next_back()
        .unwrap_or("a")
        .to_owned()
}

fn by_label(label: &str) -> Option<PathBuf> {
    fs::canonicalize(Path::new("/dev/disk/by-partlabel").join(label)).ok()
}

fn disk_of(dev: &Path) -> Option<PathBuf> {
    let part = fs::canonicalize(Path::new("/sys/class/block").join(dev.file_name()?)).ok()?;
    if !part.join("partition").exists() {
        return None;
    }
    Some(PathBuf::from("/dev").join(part.parent()?.file_name()?))
}

fn partuuid(dev: &Path) -> Option<String> {
    fs::read_dir("/dev/disk/by-partuuid")
        .ok()?
        .flatten()
        .find_map(|e| {
            (fs::canonicalize(e.path()).ok()? == dev)
                .then(|| e.file_name().to_str().map(str::to_ascii_lowercase))?
        })
}

fn wipe_start(dev: &Path) -> Result<()> {
    let mut f = OpenOptions::new().write(true).open(dev)?;
    f.write_all(&vec![0u8; 1 << 20])?;
    f.sync_all()?;
    Ok(())
}

pub struct Stick {
    pub target: Target,
    root_a: PathBuf,
    disk: PathBuf,
    _lock: File,
}

fn lock() -> Result<File> {
    fs::create_dir_all("/run/mio")?;
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(LOCK)?;
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
        bail!("cannot lock {LOCK}: {}", std::io::Error::last_os_error());
    }
    Ok(f)
}

impl Stick {
    pub fn find() -> Result<Self> {
        let root_a =
            by_label("root-a").context("not booted from a Mio stick (no root-a partition)")?;
        let disk = disk_of(&root_a).context("root-a is not a partition")?;
        let on_stick =
            |label: &str| by_label(label).filter(|dev| disk_of(dev).as_ref() == Some(&disk));
        let esp = on_stick("ESP").context("the stick has no ESP partition")?;
        let root_b = on_stick("root-b").context(
            "the stick has no root-b partition, so it can only be updated by reflashing",
        )?;
        let lock = lock()?;
        let mount = PathBuf::from(format!("/run/mio/esp-{}", std::process::id()));
        fs::create_dir_all(&mount)?;
        let _ = Command::new("umount").arg(&mount).status();
        let status = Command::new("mount")
            .args(["-t", "vfat", "-o", "rw,nodev,nosuid,noexec,flush"])
            .arg(&esp)
            .arg(&mount)
            .status()
            .context("cannot run mount")?;
        if !status.success() {
            bail!("cannot mount the ESP {}", esp.display());
        }
        Ok(Self {
            target: Target {
                root_b_uuid: partuuid(&root_b),
                root_b,
                esp: mount,
            },
            root_a,
            disk,
            _lock: lock,
        })
    }

    pub fn open() -> Result<Self> {
        let stick = Self::find()?;
        match stick.trial()? {
            Trial::Running => bail!("this update is still on trial; try again in a minute"),
            Trial::Rejected => bail!(
                "this update could not open the saved data; restart to go back to the previous version"
            ),
            _ => Ok(stick),
        }
    }

    pub fn trial(&self) -> Result<Trial> {
        Ok(trial_of(&Env::read(&self.env_path())?, &booted_slot()))
    }

    pub fn reject_trial(&self) -> Result<()> {
        let path = self.env_path();
        let mut env = Env::read(&path)?;
        if trial_of(&env, &booted_slot()) == Trial::Running {
            env.set("trial", REJECTED);
            env.write(&path)?;
        }
        Ok(())
    }

    pub fn make_room(&self, need: u64) -> Result<()> {
        let uuid = self
            .target
            .root_b_uuid
            .clone()
            .context("root-b has no PARTUUID")?;
        let mut f = OpenOptions::new().read(true).write(true).open(&self.disk)?;
        let Some(span) = gpt::grow(&mut f, &uuid, need)? else {
            return Ok(());
        };
        drop(f);
        let name = self
            .target
            .root_b
            .file_name()
            .context("root-b has no device name")?
            .to_owned();
        let sys = Path::new("/sys/class/block").join(&name);
        let nr = fs::read_to_string(sys.join("partition"))
            .context("cannot read root-b's partition number")?;
        let nr = nr.trim();
        let want = (span.first * span.sector / 512, span.bytes() / 512);
        let kernel_view = || -> Option<(u64, u64)> {
            let read = |f: &str| fs::read_to_string(sys.join(f)).ok()?.trim().parse().ok();
            Some((read("start")?, read("size")?))
        };
        for _ in 0..5 {
            let _ = Command::new("udevadm").arg("settle").status();
            let _ = Command::new("partx")
                .args(["-d", "--nr", nr])
                .arg(&self.disk)
                .status();
            let _ = Command::new("partx")
                .args(["-a", "--nr", nr])
                .arg(&self.disk)
                .status();
            let _ = Command::new("udevadm").arg("settle").status();
            if kernel_view() == Some(want) && self.target.root_b.exists() {
                eprintln!("mio: root-b is now {} MiB", span.bytes() >> 20);
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        bail!(
            "root-b was made bigger on the stick, but the system did not pick it up; restart and try again"
        )
    }

    fn env_path(&self) -> PathBuf {
        self.target.esp.join("EFI/debian/grubenv")
    }

    fn name_slots(&self, current: &str, other: &str) -> Result<()> {
        let mut f = OpenOptions::new().read(true).write(true).open(&self.disk)?;
        gpt::set_names(&mut f, &[(current, "root-a"), (other, "root-b")])?;
        drop(f);
        let _ = Command::new("udevadm")
            .args(["trigger", "--action=change", "--settle"])
            .arg(&self.root_a)
            .arg(&self.target.root_b)
            .status();
        Ok(())
    }

    fn uuids(&self) -> Result<(String, String)> {
        let a = partuuid(&self.root_a).context("root-a has no PARTUUID")?;
        let b = self
            .target
            .root_b_uuid
            .clone()
            .context("root-b has no PARTUUID")?;
        Ok((a, b))
    }

    pub fn check_boot(&self) -> Result<Trial> {
        let env = Env::read(&self.env_path())?;
        let booted = booted_slot();
        if booted == "a"
            && let Some(current) = env.get("a_root").filter(|r| !r.is_empty())
        {
            let (a, b) = self.uuids()?;
            if current == b {
                self.name_slots(&b, &a)?;
            }
        }
        Ok(trial_of(&env, &booted))
    }

    pub fn mark_good(&self) -> Result<()> {
        let path = self.env_path();
        let mut env = Env::read(&path)?;
        if trial_of(&env, &booted_slot()) != Trial::Running {
            return Ok(());
        }
        let (a, b) = self.uuids()?;
        let new = env
            .get("b_root")
            .filter(|r| !r.is_empty())
            .unwrap_or(&b)
            .to_owned();
        let (old, old_dev) = if new == a {
            (b, self.target.root_b.clone())
        } else {
            (a, self.root_a.clone())
        };
        promote(&mut env, &new)?;
        env.write(&path)?;
        self.name_slots(&new, &old)?;
        wipe_start(&old_dev).context("cannot clear the previous system")?;
        let keep = env.get("a_k").unwrap_or_default().to_owned();
        remove_unused_kernels(&self.target.esp, &[&keep]);
        Ok(())
    }

    pub fn forget_failed_trial(&self) -> Result<()> {
        let path = self.env_path();
        let mut env = Env::read(&path)?;
        if trial_of(&env, &booted_slot()) != Trial::FellBack {
            return Ok(());
        }
        if self.target.root_b_uuid.is_some()
            && env.get("a_root") == self.target.root_b_uuid.as_deref()
        {
            bail!("root-b is the running system");
        }
        drop_trial(&mut env);
        env.write(&path)?;
        wipe_start(&self.target.root_b)?;
        let keep = env.get("a_k").unwrap_or_default().to_owned();
        remove_unused_kernels(&self.target.esp, &[&keep]);
        Ok(())
    }
}

impl Drop for Stick {
    fn drop(&mut self) {
        if Command::new("umount")
            .arg(&self.target.esp)
            .status()
            .is_ok_and(|s| s.success())
        {
            let _ = fs::remove_dir(&self.target.esp);
        }
    }
}
