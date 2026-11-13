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
            let socket = open_uevents()?;
            let mount = mount.to_path_buf();
            std::thread::Builder::new()
                .name("mio-stick-return".into())
                .spawn(move || {
                    let mut buf = vec![0u8; 8192];
                    while let Ok(n) = socket.recv(&mut buf) {
                        let Some(name) = data_partition_added(&buf[..n]) else {
                            continue;
                        };
                        match Stick::find(&mount) {
                            Some(current) if current.is_present() => continue,
                            Some(stale) => stale.cleanup(),
                            None => {}
                        }
                        match remount(&name, &mount) {
                            Ok(stick) => on_back(stick),
                            Err(e) => eprintln!("mio: cannot mount the stick again: {e:#}"),
                        }
                    }
                })?;
            Ok(())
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
                        let Ok(n) = socket.recv(&mut buf) else {
                            break;
                        };
                        gone = is_removal(&buf[..n], &names) || !stick.is_present();
                    }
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

    fn open_uevents() -> Result<Socket> {
        Socket::open(15, 1).context("cannot listen for device events")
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
        let id = fs::read(mount.join("mio/install-salt")).ok();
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
            bail!("the data stick only exists on the Mio image")
        }

        pub fn watch_return(
            _mount: &Path,
            _on_back: impl Fn(Stick) + Send + 'static,
        ) -> Result<()> {
            bail!("the data stick only exists on the Mio image")
        }

        pub fn eject(&self) -> Result<()> {
            bail!("the data stick only exists on the Mio image")
        }

        pub fn cleanup(&self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
