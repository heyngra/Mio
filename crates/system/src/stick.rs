use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::Result;

pub const STICK_MOUNT: &str = "/run/mio/stick";
pub const VENTOY_INFO: &str = "/run/mio/ventoy";
pub const VENTOY_SETUP_FLAG: &str = "/run/mio/ventoy-setup";
#[cfg(target_os = "linux")]
const VENTOY_HOST: &str = "/run/mio/ventoy-host";
#[cfg(target_os = "linux")]
const VENTOY_LOOP: &str = "/run/mio/ventoy-loop";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VentoyInfo {
    pub disk: String,
    pub partition: String,
    pub diskseq: Option<String>,
}

pub fn parse_ventoy_info(text: &str) -> Option<VentoyInfo> {
    let mut disk = None;
    let mut partition = None;
    let mut diskseq = None;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            match k.trim() {
                "DISK" => disk = Some(v.to_owned()),
                "PART" => partition = Some(v.to_owned()),
                "DISKSEQ" => diskseq = Some(v.to_owned()),
                _ => {}
            }
        }
    }
    Some(VentoyInfo {
        disk: disk?,
        partition: partition?,
        diskseq,
    })
}

pub fn ventoy_info() -> Option<VentoyInfo> {
    let text = std::fs::read_to_string(VENTOY_INFO).ok()?;
    parse_ventoy_info(&text)
}

pub fn is_ventoy() -> bool {
    Path::new(VENTOY_INFO).exists()
}

pub fn ventoy_needs_setup() -> bool {
    Path::new(VENTOY_SETUP_FLAG).exists()
}

pub fn setup_ventoy_data() -> Result<()> {
    if mio_helper::remote() {
        return mio_helper::call(crate::privileged::VENTOY_SETUP, &());
    }
    setup_ventoy_data_here()
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stick {
    pub mount: PathBuf,
    pub partition: String,
    pub disk: String,
    pub id: Option<Vec<u8>>,
    #[serde(default)]
    pub diskseq: Option<String>,
}

pub fn data_partition_added(message: &[u8]) -> Option<String> {
    let (mut added, mut block, mut partition, mut data) = (false, false, false, false);
    let mut name = None;
    for field in message.split(|b| *b == 0) {
        let Ok(field) = std::str::from_utf8(field) else {
            continue;
        };
        match field.split_once('=') {
            Some(("ACTION", "add")) => added = true,
            Some(("SUBSYSTEM", "block")) => block = true,
            Some(("DEVTYPE", "partition")) => partition = true,
            Some(("PARTNAME", "data")) => data = true,
            Some(("DEVNAME", n)) => name = Some(n.to_owned()),
            _ => {}
        }
    }
    if added && block && partition && data {
        name
    } else {
        None
    }
}

pub fn is_removal(message: &[u8], names: &[&str]) -> bool {
    let mut removed = false;
    let mut block = false;
    let mut matches_name = false;
    for field in message.split(|b| *b == 0) {
        let Ok(field) = std::str::from_utf8(field) else {
            continue;
        };
        match field.split_once('=') {
            Some(("ACTION", "remove")) => removed = true,
            Some(("SUBSYSTEM", "block")) => block = true,
            Some(("DEVNAME", name)) => matches_name |= names.contains(&name),
            _ => {}
        }
    }
    removed && block && matches_name
}

impl Stick {
    pub fn eject(&self) -> Result<()> {
        if mio_helper::remote() {
            return mio_helper::call(crate::privileged::STICK_EJECT, self);
        }
        self.eject_here()
    }

    pub fn cleanup(&self) {
        if mio_helper::remote() {
            if let Err(e) = mio_helper::call::<_, ()>(crate::privileged::STICK_CLEANUP, self) {
                eprintln!("mio: cannot let go of the stick: {e:#}");
            }
            return;
        }
        self.cleanup_here();
    }
}

pub fn remount(name: &str, mount: &Path, salt: &[u8]) -> Result<Stick> {
    if mio_helper::remote() {
        let asked = crate::privileged::Remount {
            name: name.to_owned(),
            mount: mount.to_path_buf(),
            salt: salt.to_vec(),
        };
        return mio_helper::call(crate::privileged::STICK_REMOUNT, &asked);
    }
    remount_here(name, mount, salt)
}

#[cfg(target_os = "linux")]
pub use linux::{ReturnWatcher, remount_here, setup_ventoy_data_here, watch_return_at};
#[cfg(target_os = "linux")]
pub(crate) use linux::{operation, remount_locked};
#[cfg(not(target_os = "linux"))]
pub use other::{ReturnWatcher, remount_here, setup_ventoy_data_here, watch_return_at};

pub fn short_of_ram(boot_mode: &str, cmdline: &str) -> bool {
    boot_mode.trim() == "usb" && !cmdline.split_whitespace().any(|arg| arg == "mio.nocopy")
}

pub fn ram_copy_failed() -> bool {
    std::fs::read_to_string("/run/mio/boot-why").is_ok_and(|why| why.trim() == "copy")
}

pub fn running_from_stick() -> bool {
    let mode = std::fs::read_to_string("/run/mio/boot-mode").unwrap_or_default();
    let cmdline = std::fs::read_to_string("/proc/cmdline").unwrap_or_default();
    short_of_ram(&mode, &cmdline)
}

#[cfg(any(target_os = "linux", test))]
fn filesystem_ready(code: Option<i32>) -> bool {
    matches!(code, Some(0 | 1))
}

#[cfg(any(target_os = "linux", test))]
fn uevent_field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .filter(|v| !v.is_empty())
}

#[cfg(any(target_os = "linux", test))]
fn disk_seq_in(sys: &Path, partition: &str) -> Option<String> {
    let uevent = std::fs::read_to_string(sys.join(partition).join("uevent")).ok()?;
    uevent_field(&uevent, "DISKSEQ").map(str::to_owned)
}

#[cfg(any(target_os = "linux", test))]
fn is_present_in(sys: &Path, partition: &str, expected_seq: Option<&str>) -> bool {
    let block = sys.join(partition);
    if !block.exists() {
        return false;
    }
    match expected_seq {
        Some(expected) => disk_seq_in(sys, partition).as_deref() == Some(expected),
        None => true,
    }
}

#[cfg(any(target_os = "linux", test))]
fn listed_data_partitions_in(sys: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(sys) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let uevent = std::fs::read(entry.path().join("uevent")).ok()?;
            let mut message = b"ACTION=add\0SUBSYSTEM=block\0".to_vec();
            message.extend(uevent.iter().map(|&b| if b == b'\n' { 0 } else { b }));
            data_partition_added(&message)
        })
        .collect()
}

#[cfg(any(target_os = "linux", test))]
fn boot_root_partlabel(slot: Option<&str>) -> String {
    let slot = slot
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .unwrap_or("a");
    format!("root-{slot}")
}

pub fn drive_plugged(message: &[u8]) -> bool {
    let (mut action, mut block, mut media) = (None, false, false);
    let mut name = "";
    for field in message.split(|b| *b == 0) {
        let Ok(field) = std::str::from_utf8(field) else {
            continue;
        };
        match field.split_once('=') {
            Some(("ACTION", a)) => action = Some(a),
            Some(("SUBSYSTEM", "block")) => block = true,
            Some(("DISK_MEDIA_CHANGE", "1")) => media = true,
            Some(("DEVNAME", n)) => name = n,
            _ => {}
        }
    }
    let virtual_device = ["loop", "ram", "zram", "dm-", "nbd"]
        .iter()
        .any(|prefix| name.starts_with(prefix));
    let action = match action {
        Some("add" | "remove") => true,
        Some("change") => media,
        _ => false,
    };
    block && action && !name.is_empty() && !virtual_device
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::process::Command;
    use std::sync::atomic::Ordering;
    use std::sync::{Mutex, MutexGuard};

    use anyhow::{Context, Result, bail};

    use super::*;
    use crate::netlink::Socket;

    static STICK_OP: Mutex<()> = Mutex::new(());

    pub(crate) fn operation() -> MutexGuard<'static, ()> {
        STICK_OP.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[derive(Clone)]
    pub struct ReturnWatcher {
        wake: Arc<OwnedFd>,
    }

    impl ReturnWatcher {
        pub fn recheck(&self) {
            let byte = 1u8;
            let _ = unsafe { libc::write(self.wake.as_raw_fd(), (&raw const byte).cast(), 1) };
        }
    }

    fn wake_pipe() -> Result<(OwnedFd, OwnedFd)> {
        let mut fds = [-1; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(std::io::Error::last_os_error()).context("creating stick wake pipe");
        }
        Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
    }

    fn drain_pipe(fd: &OwnedFd) {
        let mut buf = [0u8; 64];
        while unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
    }

    fn disk_seq(partition: &str) -> Option<String> {
        disk_seq_in(Path::new("/sys/class/block"), partition)
    }

    impl Stick {
        pub fn find(mount: &Path) -> Option<Self> {
            let mounts = mio_util::mountinfo::read();
            let source = mio_util::mountinfo::source_of(&mounts, mount.to_str()?)?;
            let raw_part = Path::new(source).file_name()?.to_str()?.to_owned();
            let id = fs::read(mount.join("mio/install-salt")).ok();
            if raw_part.starts_with("loop")
                && let Some(v) = ventoy_info()
            {
                let diskseq = v.diskseq.or_else(|| disk_seq(&v.partition));
                return Some(Self {
                    mount: mount.to_path_buf(),
                    partition: v.partition,
                    disk: v.disk,
                    id,
                    diskseq,
                });
            }
            let disk = disk_of(&raw_part)?;
            let diskseq = disk_seq(&raw_part);
            Some(Self {
                mount: mount.to_path_buf(),
                partition: raw_part,
                disk,
                id,
                diskseq,
            })
        }

        pub fn boot() -> Option<Self> {
            if let Some(v) = ventoy_info()
                && is_present_in(
                    Path::new("/sys/class/block"),
                    &v.partition,
                    v.diskseq.as_deref(),
                )
            {
                return Some(Self {
                    mount: PathBuf::new(),
                    partition: v.partition,
                    disk: v.disk,
                    id: None,
                    diskseq: v.diskseq,
                });
            }
            let root = boot_root()?;
            let partition = root.file_name()?.to_str()?.to_owned();
            let disk = disk_of(&partition)?;
            let diskseq = disk_seq(&partition);
            Some(Self {
                mount: PathBuf::new(),
                partition,
                disk,
                id: None,
                diskseq,
            })
        }

        pub fn watch_return(
            &self,
            attached: Arc<AtomicBool>,
            on_back: impl Fn(Stick) + Send + 'static,
        ) -> Result<ReturnWatcher> {
            let Some(salt) = self.id.clone() else {
                bail!("the stick has no install salt");
            };
            watch_return_at(self.mount.clone(), salt, attached, on_back)
        }

        pub fn is_present(&self) -> bool {
            is_present_in(
                Path::new("/sys/class/block"),
                &self.partition,
                self.diskseq.as_deref(),
            )
        }

        pub fn watch(&self, on_removed: impl FnOnce() + Send + 'static) -> Result<()> {
            let mut socket = open_uevents()?;
            let stick = self.clone();
            std::thread::Builder::new()
                .name("mio-stick".into())
                .spawn(move || {
                    let names = [stick.partition.as_str(), stick.disk.as_str()];
                    let mut buf = vec![0u8; 8192];
                    let mut gone = !stick.is_present();
                    while !gone {
                        match socket.recv_event(&mut buf) {
                            Ok(event) => {
                                gone = event.is_some_and(|n| is_removal(&buf[..n], &names))
                                    || !stick.is_present();
                            }
                            Err(e) => {
                                eprintln!("mio: stick event watcher error: {e}; reopening");
                                if !stick.is_present() {
                                    gone = true;
                                    break;
                                }
                                std::thread::sleep(std::time::Duration::from_secs(1));
                                match open_uevents() {
                                    Ok(reopened) => socket = reopened,
                                    Err(reopen_err) => {
                                        eprintln!(
                                            "mio: cannot reopen stick watcher: {reopen_err:#}"
                                        );
                                    }
                                }
                                gone = !stick.is_present();
                            }
                        }
                    }
                    if gone {
                        on_removed();
                    }
                })?;
            Ok(())
        }

        pub fn watch_drives(on_change: impl Fn() + Send + 'static) -> Result<()> {
            let mut socket = open_uevents()?;
            std::thread::Builder::new()
                .name("mio-drives".into())
                .spawn(move || {
                    let mut buf = vec![0u8; 8192];
                    loop {
                        match socket.recv_event(&mut buf) {
                            Ok(event) => {
                                if event.is_none_or(|n| drive_plugged(&buf[..n])) {
                                    on_change();
                                }
                            }
                            Err(e) => {
                                eprintln!("mio: drive event watcher error: {e}; reopening");
                                std::thread::sleep(std::time::Duration::from_secs(1));
                                match open_uevents() {
                                    Ok(reopened) => {
                                        socket = reopened;
                                        on_change();
                                    }
                                    Err(reopen_err) => {
                                        eprintln!(
                                            "mio: cannot reopen drive watcher: {reopen_err:#}"
                                        );
                                    }
                                }
                            }
                        }
                    }
                })?;
            Ok(())
        }

        pub fn eject_here(&self) -> Result<()> {
            let _op = operation();
            unsafe { libc::sync() };
            let out = Command::new("umount")
                .arg(&self.mount)
                .output()
                .context("running umount")?;
            if !out.status.success() {
                bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
            }
            teardown_ventoy_backing(false)?;
            Ok(())
        }

        pub fn cleanup_here(&self) {
            let _op = operation();
            force_unmount(&self.mount);
            let _ = teardown_ventoy_backing(true);
        }
    }

    fn teardown_ventoy_backing(force: bool) -> Result<()> {
        if let Ok(loop_dev) = fs::read_to_string(VENTOY_LOOP) {
            let loop_dev = loop_dev.trim();
            if !loop_dev.is_empty() {
                let _ = Command::new("losetup").args(["-d", loop_dev]).output();
            }
            let _ = fs::remove_file(VENTOY_LOOP);
        }
        let host = Path::new(VENTOY_HOST);
        let mounted =
            mio_util::mountinfo::source_of(&mio_util::mountinfo::read(), VENTOY_HOST).is_some();
        if mounted {
            if force {
                force_unmount(host);
            } else {
                unsafe { libc::sync() };
                let out = Command::new("umount")
                    .arg(host)
                    .output()
                    .context("unmounting Ventoy partition")?;
                if !out.status.success() {
                    bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
                }
            }
        }
        Ok(())
    }

    pub fn setup_ventoy_data_here() -> Result<()> {
        let _op = operation();
        if !is_ventoy() {
            bail!("not booted from Ventoy");
        }
        let out = Command::new("/usr/local/bin/mio-data")
            .arg("--ventoy-create")
            .output()
            .context("running mio-data --ventoy-create")?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            let msg = if err.is_empty() {
                String::from_utf8_lossy(&out.stdout).trim().to_owned()
            } else {
                err
            };
            bail!(
                "{}",
                if msg.is_empty() {
                    "could not set up saved data on the Ventoy stick".to_owned()
                } else {
                    msg
                }
            );
        }
        Ok(())
    }

    fn force_unmount(mount: &Path) {
        let _ = Command::new("umount")
            .args(["-l", "-f"])
            .arg(mount)
            .output();
    }

    pub fn watch_return_at(
        mount: PathBuf,
        salt: Vec<u8>,
        attached: Arc<AtomicBool>,
        on_back: impl Fn(Stick) + Send + 'static,
    ) -> Result<ReturnWatcher> {
        let mut socket = open_uevents()?;
        let (wake_read, wake_write) = wake_pipe()?;
        let watcher = ReturnWatcher {
            wake: Arc::new(wake_write),
        };
        std::thread::Builder::new()
            .name("mio-stick-return".into())
            .spawn(move || {
                let take_back = |name: String| {
                    if attached.load(Ordering::Acquire)
                        && Stick::find(&mount).is_some_and(|current| current.is_present())
                    {
                        return;
                    }
                    if let Some(stale) = Stick::find(&mount) {
                        stale.cleanup();
                    }
                    for attempt in 0..3 {
                        if attached.load(Ordering::Acquire) {
                            break;
                        }
                        if attempt > 0 {
                            std::thread::sleep(std::time::Duration::from_secs(5));
                            if !Path::new("/sys/class/block").join(&name).exists() {
                                break;
                            }
                        }
                        match remount(&name, &mount, &salt) {
                            Ok(stick) => {
                                eprintln!("mio: remounted the stick from /dev/{name}");
                                on_back(stick);
                                break;
                            }
                            Err(e) => eprintln!("mio: cannot mount the stick again ({name}): {e:#}"),
                        }
                    }
                };
                let check_listed = || {
                    for name in listed_data_partitions_in(Path::new("/sys/class/block")) {
                        if attached.load(Ordering::Acquire) {
                            break;
                        }
                        take_back(name);
                    }
                };
                check_listed();
                let mut buf = vec![0u8; 8192];
                loop {
                    let mut fds = [
                        libc::pollfd {
                            fd: socket.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                        libc::pollfd {
                            fd: wake_read.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                    ];
                    let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
                    if rc < 0 {
                        if std::io::Error::last_os_error().kind()
                            == std::io::ErrorKind::Interrupted
                        {
                            continue;
                        }
                        std::thread::sleep(std::time::Duration::from_secs(1));
                        continue;
                    }
                    if fds[1].revents & libc::POLLIN != 0 {
                        drain_pipe(&wake_read);
                        check_listed();
                    }
                    if fds[1].revents & libc::POLLHUP != 0 {
                        break;
                    }
                    if fds[0].revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) != 0 {
                        match socket.recv_event(&mut buf) {
                            Ok(Some(n)) => {
                                if let Some(name) = data_partition_added(&buf[..n]) {
                                    take_back(name);
                                }
                            }
                            Ok(None) => check_listed(),
                            Err(e) => {
                                eprintln!("mio: stick return watcher error: {e}; reopening");
                                std::thread::sleep(std::time::Duration::from_secs(1));
                                match open_uevents() {
                                    Ok(reopened) => {
                                        socket = reopened;
                                        check_listed();
                                    }
                                    Err(reopen_err) => {
                                        eprintln!(
                                            "mio: cannot reopen stick return watcher: {reopen_err:#}"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            })?;
        Ok(watcher)
    }

    fn open_uevents() -> Result<Socket> {
        Socket::open(15, 1).context("cannot listen for device events")
    }

    pub fn remount_here(name: &str, mount: &Path, salt: &[u8]) -> Result<Stick> {
        let _op = operation();
        remount_locked(name, mount, salt, false)
    }

    pub(crate) fn remount_locked(
        name: &str,
        mount: &Path,
        salt: &[u8],
        known_data: bool,
    ) -> Result<Stick> {
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
            bail!("{name} is not a partition name");
        }
        let device = Path::new("/dev").join(name);
        for _ in 0..50 {
            if device.exists() && boot_disk().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let disk = disk_of(name).context("finding the disk of the partition")?;
        if boot_disk().as_deref() != Some(disk.as_str()) {
            bail!("{name} is not on the boot stick");
        }
        let uevent = fs::read_to_string(Path::new("/sys/class/block").join(name).join("uevent"))
            .unwrap_or_default();
        if !known_data && !uevent.lines().any(|line| line == "PARTNAME=data") {
            bail!("{name} is not the stick's data partition");
        }
        if let Some(mount_str) = mount.to_str()
            && mio_util::mountinfo::source_of(&mio_util::mountinfo::read(), mount_str).is_some()
        {
            let unmounted = Command::new("umount")
                .arg(mount)
                .status()
                .is_ok_and(|s| s.success());
            if !unmounted {
                force_unmount(mount);
            }
        }
        fs::create_dir_all(mount)?;
        run_mount(&device, mount, "ro,noload,nodev,nosuid,noexec")?;
        let id = fs::read(mount.join("mio/install-salt")).ok();
        let unmounted = Command::new("umount")
            .arg(mount)
            .status()
            .is_ok_and(|s| s.success());
        if !unmounted {
            force_unmount(mount);
            bail!("cannot unmount the read-only check of {name}");
        }
        if id.as_deref() != Some(salt) {
            bail!("{name} holds another stick's data");
        }
        let check = Command::new("e2fsck")
            .arg("-p")
            .arg(&device)
            .status()
            .context("running e2fsck on the data partition")?;
        if !filesystem_ready(check.code()) {
            bail!("filesystem check on {name} failed ({check})");
        }
        run_mount(
            &device,
            mount,
            "rw,noatime,nodev,nosuid,noexec,errors=remount-ro,commit=5",
        )?;
        record_reconnected_root();
        let diskseq = disk_seq(name);
        Ok(Stick {
            mount: mount.to_path_buf(),
            partition: name.to_owned(),
            disk,
            id,
            diskseq,
        })
    }

    fn record_reconnected_root() {
        let by_uuid =
            mio_util::cmdline::value("mio.root").is_some_and(|v| v.starts_with("PARTUUID="));
        let Some(root) = boot_root().filter(|_| by_uuid) else {
            return;
        };
        let Some(name) = root.file_name().and_then(|n| n.to_str()) else {
            return;
        };
        if let Err(e) = mio_util::block::record_boot_partition(name) {
            eprintln!("mio: cannot record where the stick is now: {e}");
        }
    }

    fn run_mount(device: &Path, mount: &Path, options: &str) -> Result<()> {
        let out = Command::new("mount")
            .args(["-t", "ext4", "-o", options])
            .arg(device)
            .arg(mount)
            .output()
            .context("running mount")?;
        if !out.status.success() {
            bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }

    fn boot_disk() -> Option<String> {
        let root = boot_root()?;
        disk_of(root.file_name()?.to_str()?)
    }

    fn boot_root() -> Option<PathBuf> {
        match mio_util::cmdline::value("mio.root")
            .as_deref()
            .and_then(|v| v.strip_prefix("PARTUUID="))
        {
            Some(uuid) => {
                fs::canonicalize(Path::new("/dev/disk/by-partuuid").join(uuid.to_ascii_lowercase()))
                    .ok()
            }
            None => {
                let label = boot_root_partlabel(mio_util::cmdline::value("mio.slot").as_deref());
                fs::canonicalize(Path::new("/dev/disk/by-partlabel").join(label))
                    .ok()
                    .or_else(|| fs::canonicalize("/dev/disk/by-partlabel/root-a").ok())
            }
        }
    }

    fn disk_of(partition: &str) -> Option<String> {
        Some(mio_util::block::parent_disk(partition).unwrap_or_else(|| partition.to_owned()))
    }
}

#[cfg(not(target_os = "linux"))]
mod other {
    use anyhow::{Result, bail};

    use super::*;

    #[derive(Clone)]
    pub struct ReturnWatcher;

    impl ReturnWatcher {
        pub fn recheck(&self) {}
    }

    impl Stick {
        pub fn find(_mount: &Path) -> Option<Self> {
            None
        }

        pub fn boot() -> Option<Self> {
            None
        }

        pub fn is_present(&self) -> bool {
            false
        }

        pub fn watch(&self, _on_removed: impl FnOnce() + Send + 'static) -> Result<()> {
            bail!("the data stick only exists on the Mio image")
        }

        pub fn watch_return(
            &self,
            _attached: Arc<AtomicBool>,
            _on_back: impl Fn(Stick) + Send + 'static,
        ) -> Result<ReturnWatcher> {
            bail!("the data stick only exists on the Mio image")
        }

        pub fn watch_drives(_on_change: impl Fn() + Send + 'static) -> Result<()> {
            bail!("drive events only exist on Linux")
        }

        pub fn eject_here(&self) -> Result<()> {
            bail!("the data stick only exists on the Mio image")
        }

        pub fn cleanup_here(&self) {}
    }

    pub fn remount_here(_name: &str, _mount: &Path, _salt: &[u8]) -> Result<Stick> {
        bail!("the data stick only exists on the Mio image")
    }

    pub fn setup_ventoy_data_here() -> Result<()> {
        bail!("Ventoy data setup only exists on the Mio image")
    }

    pub fn watch_return_at(
        _mount: PathBuf,
        _salt: Vec<u8>,
        _attached: Arc<AtomicBool>,
        _on_back: impl Fn(Stick) + Send + 'static,
    ) -> Result<ReturnWatcher> {
        bail!("the data stick only exists on the Mio image")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_clean_or_corrected_filesystems_can_be_remounted() {
        assert!(filesystem_ready(Some(0)));
        assert!(filesystem_ready(Some(1)));
        for code in [None, Some(2), Some(3), Some(4), Some(8)] {
            assert!(!filesystem_ready(code));
        }
    }

    #[test]
    fn recognises_a_data_partition_being_plugged_in() {
        let added =
            b"ACTION=add\0DEVNAME=sdb3\0SUBSYSTEM=block\0DEVTYPE=partition\0PARTNAME=data\0";
        assert_eq!(data_partition_added(added).as_deref(), Some("sdb3"));
        let other =
            b"ACTION=add\0DEVNAME=sdb2\0SUBSYSTEM=block\0DEVTYPE=partition\0PARTNAME=root-a\0";
        assert_eq!(data_partition_added(other), None);
        let removed =
            b"ACTION=remove\0DEVNAME=sdb3\0SUBSYSTEM=block\0DEVTYPE=partition\0PARTNAME=data\0";
        assert_eq!(data_partition_added(removed), None);
    }

    #[test]
    fn only_a_stick_boot_without_the_dev_flag_is_short_of_ram() {
        assert!(short_of_ram("usb\n", "BOOT_IMAGE=/vmlinuz boot=mio quiet"));
        assert!(!short_of_ram("usb\n", "boot=mio mio.nocopy"));
        assert!(!short_of_ram("ram\n", "boot=mio"));
        assert!(!short_of_ram("", ""));
    }

    #[test]
    fn plugging_or_pulling_a_real_drive_counts_and_loop_devices_do_not() {
        assert!(drive_plugged(
            b"ACTION=add\0DEVNAME=sdc\0SUBSYSTEM=block\0DEVTYPE=disk\0"
        ));
        assert!(drive_plugged(
            b"ACTION=remove\0DEVNAME=sdc1\0SUBSYSTEM=block\0DEVTYPE=partition\0"
        ));
        assert!(drive_plugged(
            b"ACTION=change\0DEVNAME=mmcblk0\0SUBSYSTEM=block\0DISK_MEDIA_CHANGE=1\0"
        ));
        assert!(!drive_plugged(
            b"ACTION=change\0DEVNAME=sdc\0SUBSYSTEM=block\0"
        ));
        assert!(!drive_plugged(
            b"ACTION=add\0DEVNAME=loop3\0SUBSYSTEM=block\0"
        ));
        assert!(!drive_plugged(b"ACTION=add\0DEVNAME=sdc\0SUBSYSTEM=usb\0"));
    }

    #[test]
    fn recognises_removal_of_the_stick_only() {
        let names = ["sda3", "sda"];
        let remove = b"remove@/devices/pci0000:00/usb1/1-1/block/sda/sda3\0ACTION=remove\0DEVNAME=sda3\0SUBSYSTEM=block\0";
        assert!(is_removal(remove, &names));
        let disk = b"ACTION=remove\0DEVNAME=sda\0SUBSYSTEM=block\0DEVTYPE=disk\0";
        assert!(is_removal(disk, &names));
        let other = b"ACTION=remove\0DEVNAME=sdb1\0SUBSYSTEM=block\0";
        assert!(!is_removal(other, &names));
        let add = b"ACTION=add\0DEVNAME=sda3\0SUBSYSTEM=block\0";
        assert!(!is_removal(add, &names));
        let usb = b"ACTION=remove\0DEVNAME=sda3\0SUBSYSTEM=usb\0";
        assert!(!is_removal(usb, &names));
        assert!(!is_removal(b"", &names));
        assert!(!is_removal(&[0xff, 0xfe, 0, 0xff], &names));
    }

    #[test]
    fn presence_rejects_a_reused_device_name_with_a_new_diskseq() {
        let dir = std::env::temp_dir().join(format!("mio-stick-seq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sda3")).unwrap();
        std::fs::write(
            dir.join("sda3/uevent"),
            "DEVNAME=sda3\nDEVTYPE=partition\nPARTNAME=data\nDISKSEQ=7\n",
        )
        .unwrap();
        assert!(is_present_in(&dir, "sda3", Some("7")));
        assert!(!is_present_in(&dir, "sda3", Some("3")));
        assert!(is_present_in(&dir, "sda3", None));
        assert!(!is_present_in(&dir, "sdb3", Some("7")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn listed_data_partitions_returns_every_candidate() {
        let dir = std::env::temp_dir().join(format!("mio-stick-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (name, uevent) in [
            ("sda3", "DEVNAME=sda3\nDEVTYPE=partition\nPARTNAME=data\n"),
            ("sdb2", "DEVNAME=sdb2\nDEVTYPE=partition\nPARTNAME=root-a\n"),
            ("sdc3", "DEVNAME=sdc3\nDEVTYPE=partition\nPARTNAME=data\n"),
        ] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("uevent"), uevent).unwrap();
        }
        let mut found = listed_data_partitions_in(&dir);
        found.sort();
        assert_eq!(found, ["sda3", "sdc3"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn boot_root_label_follows_the_active_slot() {
        assert_eq!(boot_root_partlabel(None), "root-a");
        assert_eq!(boot_root_partlabel(Some("a")), "root-a");
        assert_eq!(boot_root_partlabel(Some("b")), "root-b");
        assert_eq!(boot_root_partlabel(Some("")), "root-a");
        assert_eq!(boot_root_partlabel(Some("../etc")), "root-a");
    }

    #[test]
    fn parses_ventoy_handoff_file() {
        let info = parse_ventoy_info(
            "DISK=sda\nPART=sda1\nPART_ID=1\nPART_TYPE=exfat\nDISKSEQ=5\nIMG_PATH=/mio.img\n",
        )
        .unwrap();
        assert_eq!(info.disk, "sda");
        assert_eq!(info.partition, "sda1");
        assert_eq!(info.diskseq.as_deref(), Some("5"));
        assert!(parse_ventoy_info("DISK=sda\n").is_none());
    }
}
