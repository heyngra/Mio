use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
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

#[cfg(any(target_os = "linux", test))]
fn source_of(mountinfo: &str, mount: &Path) -> Option<String> {
    mountinfo.lines().find_map(|line| {
        let (before, after) = line.split_once(" - ")?;
        let at = before.split(' ').nth(4)?;
        if Path::new(&unescape(at)) != mount {
            return None;
        }
        after.split(' ').nth(1).map(unescape)
    })
}

#[cfg(any(target_os = "linux", test))]
fn unescape(field: &str) -> String {
    let mut out = String::with_capacity(field.len());
    let mut chars = field.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let digits: String = chars.clone().take(3).collect();
            if digits.len() == 3
                && digits.chars().all(|d| ('0'..='7').contains(&d))
                && let Ok(code) = u8::from_str_radix(&digits, 8)
            {
                out.push(code as char);
                chars.nth(2);
                continue;
            }
        }
        out.push(c);
    }
    out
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

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::mem;
    use std::process::Command;

    use anyhow::{Context, Result, bail};

    use super::*;

    impl Stick {
        pub fn find(mount: &Path) -> Option<Self> {
            let info = fs::read_to_string("/proc/self/mountinfo").ok()?;
            let source = source_of(&info, mount)?;
            let partition = Path::new(&source).file_name()?.to_str()?.to_owned();
            let disk = disk_of(&partition)?;
            let id = fs::read(mount.join("animeos/install-salt")).ok();
            Some(Self {
                mount: mount.to_path_buf(),
                partition,
                disk,
                id,
            })
        }

        pub fn boot() -> Option<Self> {
            let root = fs::canonicalize("/dev/disk/by-partlabel/root-a").ok()?;
            let partition = root.file_name()?.to_str()?.to_owned();
            let disk = disk_of(&partition)?;
            Some(Self {
                mount: PathBuf::new(),
                partition,
                disk,
                id: None,
            })
        }

        pub fn watch_return(mount: &Path, on_back: impl Fn(Stick) + Send + 'static) -> Result<()> {
            let fd = open_uevents()?;
            let mount = mount.to_path_buf();
            std::thread::Builder::new()
                .name("animeos-stick-return".into())
                .spawn(move || {
                    let mut buf = vec![0u8; 8192];
                    loop {
                        let n = unsafe {
                            libc::recv(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), 0)
                        };
                        if n < 0 {
                            if std::io::Error::last_os_error().kind()
                                == std::io::ErrorKind::Interrupted
                            {
                                continue;
                            }
                            break;
                        }
                        let Some(name) = data_partition_added(&buf[..n as usize]) else {
                            continue;
                        };
                        match Stick::find(&mount) {
                            Some(current) if current.is_present() => continue,
                            Some(stale) => stale.cleanup(),
                            None => {}
                        }
                        match remount(&name, &mount) {
                            Ok(stick) => on_back(stick),
                            Err(e) => eprintln!("animeos: cannot mount the stick again: {e:#}"),
                        }
                    }
                    unsafe { libc::close(fd) };
                })?;
            Ok(())
        }

        pub fn is_present(&self) -> bool {
            Path::new("/sys/class/block").join(&self.partition).exists()
        }

        pub fn watch(&self, on_removed: impl FnOnce() + Send + 'static) -> Result<()> {
            let fd = open_uevents()?;
            let stick = self.clone();
            std::thread::Builder::new()
                .name("animeos-stick".into())
                .spawn(move || {
                    let names = [stick.partition.as_str(), stick.disk.as_str()];
                    let mut buf = vec![0u8; 8192];
                    let mut gone = !stick.is_present();
                    while !gone {
                        let n = unsafe {
                            libc::recv(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), 0)
                        };
                        if n < 0 {
                            if std::io::Error::last_os_error().kind()
                                == std::io::ErrorKind::Interrupted
                            {
                                continue;
                            }
                            break;
                        }
                        gone = is_removal(&buf[..n as usize], &names) || !stick.is_present();
                    }
                    unsafe { libc::close(fd) };
                    if gone {
                        on_removed();
                    }
                })?;
            Ok(())
        }

        pub fn eject(&self) -> Result<()> {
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

        pub fn cleanup(&self) {
            let _ = Command::new("umount")
                .args(["-l", "-f"])
                .arg(&self.mount)
                .output();
        }
    }

    fn open_uevents() -> Result<libc::c_int> {
        let fd =
            unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 15) };
        if fd < 0 {
            bail!(
                "cannot listen for device events: {}",
                std::io::Error::last_os_error()
            );
        }
        let mut addr: libc::sockaddr_nl = unsafe { mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        addr.nl_groups = 1;
        let bound = unsafe {
            libc::bind(
                fd,
                &addr as *const _ as *const libc::sockaddr,
                mem::size_of::<libc::sockaddr_nl>() as u32,
            )
        };
        if bound < 0 {
            let err = std::io::Error::last_os_error();
            unsafe { libc::close(fd) };
            bail!("cannot listen for device events: {err}");
        }
        Ok(fd)
    }

    fn remount(name: &str, mount: &Path) -> Result<Stick> {
        let device = Path::new("/dev").join(name);
        for _ in 0..50 {
            if device.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = Command::new("e2fsck").arg("-p").arg(&device).output();
        fs::create_dir_all(mount)?;
        let out = Command::new("mount")
            .args([
                "-o",
                "rw,noatime,nodev,nosuid,noexec,errors=remount-ro,commit=5",
            ])
            .arg(&device)
            .arg(mount)
            .output()
            .context("running mount")?;
        if !out.status.success() {
            bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let disk = disk_of(name).context("finding the disk of the partition")?;
        let id = fs::read(mount.join("animeos/install-salt")).ok();
        Ok(Stick {
            mount: mount.to_path_buf(),
            partition: name.to_owned(),
            disk,
            id,
        })
    }

    fn disk_of(partition: &str) -> Option<String> {
        let real = fs::canonicalize(Path::new("/sys/class/block").join(partition)).ok()?;
        if real.join("partition").exists() {
            return real.parent()?.file_name()?.to_str().map(str::to_owned);
        }
        Some(partition.to_owned())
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
            bail!("the data stick only exists on the Anime OS image")
        }

        pub fn watch_return(
            _mount: &Path,
            _on_back: impl Fn(Stick) + Send + 'static,
        ) -> Result<()> {
            bail!("the data stick only exists on the Anime OS image")
        }

        pub fn eject(&self) -> Result<()> {
            bail!("the data stick only exists on the Anime OS image")
        }

        pub fn cleanup(&self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "\
24 29 0:22 / /sys rw,nosuid,nodev,noexec,relatime shared:7 - sysfs sysfs rw\n\
91 29 8:3 / /run/animeos/stick rw,nosuid,nodev,noexec,noatime shared:40 - ext4 /dev/sda3 rw,errors=remount-ro\n\
92 29 8:4 / /mnt/with\\040space rw - ext4 /dev/disk/by-label/My\\040Disk rw\n";

    #[test]
    fn finds_the_device_of_a_mount() {
        assert_eq!(
            source_of(INFO, Path::new("/run/animeos/stick")).as_deref(),
            Some("/dev/sda3")
        );
        assert_eq!(
            source_of(INFO, Path::new("/mnt/with space")).as_deref(),
            Some("/dev/disk/by-label/My Disk")
        );
        assert_eq!(source_of(INFO, Path::new("/nowhere")), None);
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
