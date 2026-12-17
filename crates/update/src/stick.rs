use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::{
    Env, REJECTED, Target, Trial, drop_trial, gpt, keep_in, remove_unused_kernels, trial_of,
};

const LOCK: &str = "/run/mio/esp.lock";
const DATA: &str = "/run/mio/stick";
const STAGE_DIR: &str = "/run/mio/stick/mio-update";
pub(crate) const STAGED: &str = "/run/mio/stick/mio-update/root.img";
const DATA_SPARE: u64 = 16 << 20;
const RAM_COPY: &str = "/run/mio/img/root.sfs";

pub fn booted_slot() -> String {
    mio_util::cmdline::value("mio.slot").unwrap_or_else(|| "a".to_owned())
}

pub fn booted_root() -> Option<String> {
    mio_util::cmdline::value("mio.root")?
        .strip_prefix("PARTUUID=")
        .map(str::to_ascii_lowercase)
}

fn by_uuid(uuid: &str) -> Option<PathBuf> {
    fs::canonicalize(Path::new("/dev/disk/by-partuuid").join(uuid)).ok()
}

fn by_label(label: &str) -> Option<PathBuf> {
    fs::canonicalize(Path::new("/dev/disk/by-partlabel").join(label)).ok()
}

fn disk_of(dev: &Path) -> Option<PathBuf> {
    let disk = mio_util::block::parent_disk(dev.file_name()?.to_str()?)?;
    Some(PathBuf::from("/dev").join(disk))
}

pub fn has_slot_b() -> bool {
    let disk = |label| by_label(label).and_then(|dev| disk_of(&dev));
    disk("root-a").is_some_and(|a| disk("root-b") == Some(a))
}

fn booted_into_ram() -> bool {
    fs::read_to_string("/run/mio/boot-mode").is_ok_and(|m| m.trim() == "ram")
}

pub fn updatable() -> bool {
    if Path::new("/run/mio/ventoy").exists() {
        return false;
    }
    has_slot_b() || (by_label("root-a").is_some() && booted_into_ram())
}

pub(crate) fn data_free() -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(Path::new(DATA).as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &raw mut st) } != 0 {
        return None;
    }
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

fn data_used() -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(Path::new(DATA).as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &raw mut st) } != 0 {
        return None;
    }
    Some(st.f_blocks.saturating_sub(st.f_bfree) as u64 * st.f_frsize as u64)
}

fn data_mounted() -> bool {
    fs::read_to_string("/proc/mounts")
        .is_ok_and(|m| m.lines().any(|l| l.split_whitespace().nth(1) == Some(DATA)))
}

fn trusted_directory(path: &Path) -> io::Result<()> {
    let parents: Vec<_> = path.ancestors().collect();
    for dir in parents.into_iter().rev() {
        let m = fs::symlink_metadata(dir)?;
        if !m.is_dir() || m.uid() != 0 || m.mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("unsafe update directory {}", dir.display()),
            ));
        }
    }
    Ok(())
}

fn check_private_file(path: &Path, m: &fs::Metadata) -> io::Result<()> {
    if !m.is_file() || m.uid() != 0 || m.mode() & 0o022 != 0 || m.nlink() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("unsafe update file {}", path.display()),
        ));
    }
    Ok(())
}

pub(crate) fn open_private_file(path: &Path, write: bool, create: bool) -> io::Result<File> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    trusted_directory(parent)?;
    let new = match fs::symlink_metadata(path) {
        Ok(m) => {
            check_private_file(path, &m)?;
            false
        }
        Err(e) if create && e.kind() == io::ErrorKind::NotFound => true,
        Err(e) => return Err(e),
    };
    let file = OpenOptions::new()
        .read(true)
        .write(write)
        .create_new(new)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    check_private_file(path, &file.metadata()?)?;
    Ok(file)
}

fn create_stage_dir() -> io::Result<()> {
    trusted_directory(Path::new(DATA))?;
    match fs::DirBuilder::new().mode(0o700).create(STAGE_DIR) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            trusted_directory(Path::new(STAGE_DIR))
        }
        Err(e) => Err(e),
    }
}

pub(crate) fn staged_image() -> io::Result<Option<File>> {
    match open_private_file(Path::new(STAGED), false, false) {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn no_room(short: u64) -> anyhow::Error {
    if data_used().is_some_and(|used| used < short) {
        return anyhow::anyhow!(
            "this stick is too small for the update; flash Mio onto a larger stick"
        );
    }
    anyhow::anyhow!(
        "there is not enough room on the stick for the update; free {} MiB of saved data and try again",
        short.div_ceil(1 << 20)
    )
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
    root_a_uuid: String,
    disk: PathBuf,
    single: bool,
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
        let booted = booted_root();
        let anchor = mio_util::block::boot_partition()
            .context("the stick Mio started from is not connected; restart to update")?;
        let disk = disk_of(&anchor).context("the running system is not on a partition")?;
        let parts = gpt::names(
            &mut File::open(&disk).with_context(|| format!("cannot open {}", disk.display()))?,
        )?;
        let layout = crate::layout(&parts, booted.as_deref())?;
        let on_stick = |uuid: &str| {
            by_uuid(uuid)
                .filter(|dev| disk_of(dev).as_ref() == Some(&disk))
                .with_context(|| format!("partition {uuid} of the Mio stick is not connected"))
        };
        let esp = on_stick(&layout.esp)?;
        let root_a = on_stick(&layout.root_a)?;
        let (root_b, root_b_uuid, single) = match &layout.root_b {
            Some(uuid) => (on_stick(uuid)?, Some(uuid.clone()), false),
            None => (PathBuf::from(STAGED), None, true),
        };
        let source = Some(PathBuf::from(RAM_COPY))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| root_a.clone());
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
                root_b_uuid,
                root_b,
                esp: mount,
                source: Some(source),
            },
            root_a,
            root_a_uuid: layout.root_a,
            disk,
            single,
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

    pub fn single(&self) -> bool {
        self.single
    }

    pub fn arm_in_place(
        &self,
        manifest: &crate::Manifest,
        progress: &mut dyn FnMut(crate::Progress),
    ) -> Result<()> {
        if !booted_into_ram() {
            bail!(
                "the system runs from the stick, so it cannot replace itself; restart with the stick plugged in and try again"
            );
        }
        let _held = mio_system::inhibit(mio_system::Inhibit::Update)
            .map_err(|e| eprintln!("mio: cannot hold off power actions: {e:#}"))
            .ok();
        crate::arm_in_place(
            manifest,
            &self.target.root_b,
            &self.root_a,
            &self.target.esp,
            progress,
        )
    }

    fn room_on_stick(&self, need: u64) -> Result<()> {
        if !booted_into_ram() {
            bail!(
                "the stick has no second slot and the system runs from it, so it can only be updated by reflashing"
            );
        }
        let slot = File::open(&self.root_a)
            .and_then(|mut f| std::io::Seek::seek(&mut f, std::io::SeekFrom::End(0)))
            .context("cannot read the size of root-a")?;
        if need > slot {
            bail!(
                "the new system ({} MiB) does not fit in root-a ({} MiB); reflash the stick",
                need >> 20,
                slot >> 20
            );
        }
        if !data_mounted() {
            bail!("the stick has no data partition to hold the update; reflash the stick");
        }
        create_stage_dir()?;
        let have = match staged_image()? {
            Some(f) => f.metadata()?.blocks() * 512,
            None => 0,
        };
        let free = data_free().context("cannot read the free space on the stick")?;
        let short = (need + DATA_SPARE).saturating_sub(free + have);
        if short > 0 {
            self.grow_data(short).map_err(|e| {
                eprintln!("mio: cannot grow the data partition: {e:#}");
                no_room(short)
            })?;
            let free = data_free().unwrap_or(0);
            let short = (need + DATA_SPARE).saturating_sub(free + have);
            if short > 0 {
                return Err(no_room(short));
            }
        }
        let f = open_private_file(Path::new(STAGED), true, true)
            .with_context(|| format!("cannot create {STAGED}"))?;
        f.set_len(need)?;
        Ok(())
    }

    pub(crate) fn grow_data(&self, more: u64) -> Result<()> {
        let mut f = OpenOptions::new().read(true).write(true).open(&self.disk)?;
        let uuid = gpt::names(&mut f)?
            .into_iter()
            .find(|(_, name)| name == "data")
            .map(|(uuid, _)| uuid)
            .context("the stick has no data partition")?;
        let dev = by_uuid(&uuid)
            .filter(|dev| disk_of(dev).as_ref() == Some(&self.disk))
            .context("the data partition is not connected")?;
        if fs::metadata(DATA)?.dev() != fs::metadata(&dev)?.rdev() {
            bail!("the active Mio data mount is not the boot stick's data partition");
        }
        let size = File::open(&dev)
            .and_then(|mut d| std::io::Seek::seek(&mut d, std::io::SeekFrom::End(0)))?;
        let target = size
            .checked_add(more)
            .context("the required data partition is too large")?;
        let Some(span) = gpt::extend(&mut f, &uuid, target)? else {
            return Ok(());
        };
        drop(f);
        let name = dev.file_name().context("no device name")?.to_owned();
        let nr = fs::read_to_string(Path::new("/sys/class/block").join(&name).join("partition"))?;
        let _ = Command::new("partx")
            .args(["-u", "--nr", nr.trim()])
            .arg(&self.disk)
            .status();
        let _ = Command::new("udevadm").arg("settle").status();
        let observed = File::open(&dev)?.seek(std::io::SeekFrom::End(0))?;
        if observed < span.bytes() {
            bail!("the data partition was enlarged, but the system did not pick up its new size");
        }
        let status = Command::new("resize2fs").arg(&dev).status()?;
        if !status.success() {
            bail!("resize2fs failed on {}", dev.display());
        }
        Ok(())
    }

    pub fn make_room(&self, need: u64) -> Result<()> {
        if self.single {
            return self.room_on_stick(need);
        }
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

    fn uuids(&self) -> (&str, &str) {
        (
            &self.root_a_uuid,
            self.target.root_b_uuid.as_deref().unwrap_or_default(),
        )
    }

    pub fn check_boot(&self) -> Result<Trial> {
        if self.single
            && let Err(e) =
                crate::settle_in_place(&self.target.esp, &self.root_a, Path::new(STAGED))
        {
            eprintln!("mio: cannot settle the last in-place update: {e:#}");
        }
        let env = Env::read(&self.env_path())?;
        let booted = booted_slot();
        if booted == "a"
            && let Some(current) = env.get("a_root").filter(|r| !r.is_empty())
        {
            let (a, b) = self.uuids();
            if current == b {
                self.name_slots(b, a)?;
            }
        }
        Ok(trial_of(&env, &booted))
    }

    pub fn mark_good(&self) -> Result<()> {
        if let Some((new, old)) = keep_in(&self.target, &booted_slot(), self.uuids())? {
            self.name_slots(&new, &old)?;
        }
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
        if !self.single {
            wipe_start(&self.target.root_b)?;
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn stage_reopens_only_from_a_trusted_directory() {
        // SAFETY: libc::geteuid has no preconditions and is always safe to call.
        if unsafe { libc::geteuid() } != 0 {
            return;
        }
        let dir = tempfile::tempdir_in("/run").unwrap();
        let stage = dir.path().join("mio-update");
        fs::DirBuilder::new().mode(0o700).create(&stage).unwrap();
        let image = stage.join("root.img");
        let mut file = open_private_file(&image, true, true).unwrap();
        file.write_all(b"staged").unwrap();
        assert_eq!(
            open_private_file(&image, false, false)
                .unwrap()
                .metadata()
                .unwrap()
                .len(),
            6
        );
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o770)).unwrap();
        assert_eq!(
            open_private_file(&image, false, false).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }
}
