use std::path::{Path, PathBuf};

use anyhow::Result;

pub const STICK_MOUNT: &str = "/run/mio/stick";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stick {
    pub mount: PathBuf,
    pub partition: String,
    pub disk: String,
    pub id: Option<Vec<u8>>,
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
pub use linux::{remount_here, watch_return_at};
#[cfg(not(target_os = "linux"))]
pub use other::{remount_here, watch_return_at};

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
    use std::process::Command;

    use anyhow::{Context, Result, bail};

    use super::*;
    use crate::netlink::Socket;

    impl Stick {
        pub fn find(mount: &Path) -> Option<Self> {
            let mounts = mio_util::mountinfo::read();
            let source = mio_util::mountinfo::source_of(&mounts, mount.to_str()?)?;
            let partition = Path::new(source).file_name()?.to_str()?.to_owned();
            let disk = disk_of(&partition)?;
            let id = fs::read(mount.join("mio/install-salt")).ok();
            Some(Self {
                mount: mount.to_path_buf(),
                partition,
                disk,
                id,
            })
        }

        pub fn boot() -> Option<Self> {
            let root = boot_root()?;
            let partition = root.file_name()?.to_str()?.to_owned();
            let disk = disk_of(&partition)?;
            Some(Self {
                mount: PathBuf::new(),
                partition,
                disk,
                id: None,
            })
        }

        pub fn watch_return(&self, on_back: impl Fn(Stick) + Send + 'static) -> Result<()> {
            let Some(salt) = self.id.clone() else {
                bail!("the stick has no install salt");
            };
            watch_return_at(self.mount.clone(), salt, on_back)
        }

        pub fn is_present(&self) -> bool {
            Path::new("/sys/class/block").join(&self.partition).exists()
        }

        pub fn watch(&self, on_removed: impl FnOnce() + Send + 'static) -> Result<()> {
            let socket = open_uevents()?;
            let stick = self.clone();
            std::thread::Builder::new()
                .name("mio-stick".into())
                .spawn(move || {
                    let names = [stick.partition.as_str(), stick.disk.as_str()];
                    let mut buf = vec![0u8; 8192];
                    let mut gone = !stick.is_present();
                    while !gone {
                        let Ok(event) = socket.recv_event(&mut buf) else {
                            break;
                        };
                        gone = event.is_some_and(|n| is_removal(&buf[..n], &names))
                            || !stick.is_present();
                    }
                    if gone {
                        on_removed();
                    }
                })?;
            Ok(())
        }

        pub fn watch_drives(on_change: impl Fn() + Send + 'static) -> Result<()> {
            let socket = open_uevents()?;
            std::thread::Builder::new()
                .name("mio-drives".into())
                .spawn(move || {
                    let mut buf = vec![0u8; 8192];
                    while let Ok(event) = socket.recv_event(&mut buf) {
                        if event.is_none_or(|n| drive_plugged(&buf[..n])) {
                            on_change();
                        }
                    }
                })?;
            Ok(())
        }

        pub fn eject_here(&self) -> Result<()> {
            unsafe { libc::sync() };
            let out = Command::new("umount")
                .arg(&self.mount)
                .output()
                .context("running umount")?;
            if !out.status.success() {
                bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
            }
            Ok(())
        }

        pub fn cleanup_here(&self) {
            let _ = Command::new("umount")
                .args(["-l", "-f"])
                .arg(&self.mount)
                .output();
        }
    }

    pub fn watch_return_at(
        mount: PathBuf,
        salt: Vec<u8>,
        on_back: impl Fn(Stick) + Send + 'static,
    ) -> Result<()> {
        let socket = open_uevents()?;
        std::thread::Builder::new()
            .name("mio-stick-return".into())
            .spawn(move || {
                let take_back = |name: String| {
                    match Stick::find(&mount) {
                        Some(current) if current.is_present() => return,
                        Some(stale) => stale.cleanup(),
                        None => {}
                    }
                    for attempt in 0..3 {
                        if attempt > 0 {
                            std::thread::sleep(std::time::Duration::from_secs(5));
                            if !Path::new("/sys/class/block").join(&name).exists() {
                                break;
                            }
                        }
                        match remount(&name, &mount, &salt) {
                            Ok(stick) => {
                                on_back(stick);
                                break;
                            }
                            Err(e) => eprintln!("mio: cannot mount the stick again: {e:#}"),
                        }
                    }
                };
                if let Some(name) = listed_data_partition() {
                    take_back(name);
                }
                let mut buf = vec![0u8; 8192];
                while let Ok(event) = socket.recv_event(&mut buf) {
                    let name = match event {
                        Some(n) => data_partition_added(&buf[..n]),
                        None => listed_data_partition(),
                    };
                    if let Some(name) = name {
                        take_back(name);
                    }
                }
            })?;
        Ok(())
    }

    fn listed_data_partition() -> Option<String> {
        std::fs::read_dir("/sys/class/block")
            .ok()?
            .flatten()
            .find_map(|entry| {
                let uevent = std::fs::read(entry.path().join("uevent")).ok()?;
                let mut message = b"ACTION=add\0SUBSYSTEM=block\0".to_vec();
                message.extend(uevent.iter().map(|&b| if b == b'\n' { 0 } else { b }));
                data_partition_added(&message)
            })
    }

    fn open_uevents() -> Result<Socket> {
        Socket::open(15, 1).context("cannot listen for device events")
    }

    pub fn remount_here(name: &str, mount: &Path, salt: &[u8]) -> Result<Stick> {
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
        if !uevent.lines().any(|line| line == "PARTNAME=data") {
            bail!("{name} is not the stick's data partition");
        }
        fs::create_dir_all(mount)?;
        run_mount(&device, mount, "ro,noload,nodev,nosuid,noexec")?;
        let id = fs::read(mount.join("mio/install-salt")).ok();
        let unmounted = Command::new("umount")
            .arg(mount)
            .status()
            .is_ok_and(|s| s.success());
        if !unmounted {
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
        Ok(Stick {
            mount: mount.to_path_buf(),
            partition: name.to_owned(),
            disk,
            id,
        })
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
            None => fs::canonicalize("/dev/disk/by-partlabel/root-a").ok(),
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

        pub fn watch_return(&self, _on_back: impl Fn(Stick) + Send + 'static) -> Result<()> {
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

    pub fn watch_return_at(
        _mount: PathBuf,
        _salt: Vec<u8>,
        _on_back: impl Fn(Stick) + Send + 'static,
    ) -> Result<()> {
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
}
