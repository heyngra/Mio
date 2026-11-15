#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

mod dislocker;
#[cfg(target_os = "linux")]
mod linux;
mod lsblk;
mod select;
#[cfg(windows)]
mod windows;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::Result;
use mio_util::mountinfo::Mount;

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub name: String,
    pub path: PathBuf,
    pub locked: bool,
    pub unsupported: bool,
    pub detail: String,
    pub used: Option<f32>,
}

impl Place {
    pub fn plain(name: impl Into<String>, path: PathBuf) -> Self {
        Self {
            name: name.into(),
            path,
            locked: false,
            unsupported: false,
            detail: String::new(),
            used: None,
        }
    }
}

const MOUNT_ROOT: &str = "/run/mio/mnt";
const IMG_MOUNT: &str = "/run/mio/img";
const EXTERNAL_ROOTS: [&str; 3] = ["/media", "/mnt", "/run/media"];

const PSEUDO_FS: &[&str] = &[
    "proc",
    "sysfs",
    "tmpfs",
    "devtmpfs",
    "devpts",
    "cgroup",
    "cgroup2",
    "overlay",
    "squashfs",
    "autofs",
    "ramfs",
    "securityfs",
    "debugfs",
    "tracefs",
    "configfs",
    "fusectl",
    "mqueue",
    "hugetlbfs",
    "pstore",
    "bpf",
    "binfmt_misc",
    "efivarfs",
    "rpc_pipefs",
    "nsfs",
    "fuse.gvfsd-fuse",
    "fuse.portal",
    "fuse.lxcfs",
    "selinuxfs",
    "devfs",
    "swap",
    "erofs",
    "9p",
    "virtiofs",
];

pub fn places() -> Vec<Place> {
    let mut out = Vec::new();
    #[cfg(windows)]
    out.extend(windows::drives());
    #[cfg(target_os = "linux")]
    {
        let mounts = mio_util::mountinfo::read();
        out.extend(places_from_mounts(&mounts));
        let devs = lsblk::read().ok();
        if let Some(devs) = &devs {
            linux::describe(&mut out, &mounts, devs);
            out.extend(linux::locked(devs));
        }
        let demo = PathBuf::from("/usr/share/mio/demo");
        if demo.is_dir() {
            out.push(Place::plain("Demo clips", demo));
        }
    }
    if let Some(home) = home_dir().filter(|_| std::env::var_os("MIO_STICK").is_none()) {
        #[cfg(windows)]
        {
            let videos = home.join("Videos");
            if videos.is_dir() {
                out.push(Place::plain("Videos", videos));
            }
        }
        out.push(Place::plain("Home", home));
    }
    out
}

pub fn filesystem_name(fstype: &str) -> String {
    match fstype {
        "ntfs" | "ntfs3" => "NTFS".into(),
        "exfat" => "exFAT".into(),
        "vfat" | "fat32" => "FAT32".into(),
        other => other.to_string(),
    }
}

fn folder_bytes(dir: &Path) -> u64 {
    let Ok(read) = std::fs::read_dir(dir) else {
        return 0;
    };
    read.flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => folder_bytes(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}

pub fn saved_data_usage(dir: &Path) -> (u64, Option<f32>) {
    let used = folder_bytes(dir);
    #[cfg(target_os = "linux")]
    let share = linux::free_space(dir)
        .filter(|(size, _)| *size > 0)
        .map(|(size, _)| (used as f32 / size as f32).clamp(0.0, 1.0));
    #[cfg(not(target_os = "linux"))]
    let share = None;
    (used, share)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnlockError {
    WrongKey,
    Unsupported,
    Unmountable,
    Unreadable,
}

pub fn unlock(device: &Path, key: &str) -> Result<(), UnlockError> {
    #[cfg(target_os = "linux")]
    {
        linux::unlock(device, key)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (device, key);
        Err(UnlockError::Unreadable)
    }
}

pub fn lock(mount: &Path) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        linux::lock(mount)
    }
    #[cfg(not(target_os = "linux"))]
    {
        anyhow::bail!("{} is not an opened BitLocker drive", mount.display())
    }
}

pub fn close_all() {
    #[cfg(target_os = "linux")]
    linux::close_all();
}

pub fn bitlocker_volume(mount: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        linux::bitlocker_volume(mount)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = mount;
        None
    }
}

pub fn volume_id(device: &Path) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        linux::volume_id(device)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = device;
        None
    }
}

pub fn mount_host_drives_readonly() -> Result<Vec<Place>> {
    #[cfg(target_os = "linux")]
    {
        linux::mount_all()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(Vec::new())
    }
}

fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = PathBuf::from(std::env::var_os(var)?);
    home.is_dir().then_some(home)
}

fn is_pseudo_fs(fstype: &str) -> bool {
    PSEUDO_FS.contains(&fstype)
}

fn places_from_mounts(mounts: &[Mount]) -> Vec<Place> {
    let mut ours = Vec::new();
    let mut others = Vec::new();
    for entry in mounts.iter().filter(|e| !is_pseudo_fs(&e.fstype)) {
        let path = Path::new(&entry.point);
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let place = Place::plain(name, path.to_path_buf());
        if path.parent() == Some(Path::new(MOUNT_ROOT)) {
            ours.push(place);
        } else if EXTERNAL_ROOTS
            .iter()
            .any(|root| path.starts_with(root) && path != Path::new(root))
        {
            others.push(place);
        }
    }
    let mut seen = HashSet::new();
    ours.into_iter()
        .chain(others)
        .filter(|p| seen.insert(p.path.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTINFO: &str = "\
22 28 0:21 / /proc rw,nosuid,nodev,noexec,relatime shared:13 - proc proc rw
28 1 0:25 / / rw,relatime shared:1 - tmpfs rootfs rw
40 28 259:2 / /run/mio/mnt/My_Anime ro,nosuid,nodev,noexec,noatime shared:30 - ntfs3 /dev/sda2 ro,uid=0
41 28 8:17 / /run/mio/mnt/Data ro,noatime - ext4 /dev/sdb1 ro
42 28 0:30 / /run/media/user/My\\040Stick rw,relatime shared:40 - exfat /dev/sdc1 rw
43 28 0:31 / /mnt rw - tmpfs tmpfs rw
44 28 0:32 / /mnt/share rw - cifs //srv/share rw
45 28 0:33 / /media/tmp rw - tmpfs tmpfs rw
46 28 0:34 / /run/mio/img ro - vfat /dev/sdd2 ro
47 28 0:35 / /run/mio/mnt/Data ro - ext4 /dev/sdb1 ro
bogus line
";

    #[test]
    fn places_from_mountinfo_filters_and_orders() {
        let places = places_from_mounts(&mio_util::mountinfo::parse(MOUNTINFO));
        let summary: Vec<_> = places
            .iter()
            .map(|p| (p.name.as_str(), p.path.to_string_lossy().into_owned()))
            .collect();
        assert_eq!(
            summary,
            [
                ("My_Anime", "/run/mio/mnt/My_Anime".to_string()),
                ("Data", "/run/mio/mnt/Data".to_string()),
                ("My Stick", "/run/media/user/My Stick".to_string()),
                ("share", "/mnt/share".to_string()),
            ]
        );
    }

    #[test]
    fn places_does_not_panic_and_mount_is_noop_off_linux() {
        let _ = places();
        if !cfg!(target_os = "linux") {
            assert!(mount_host_drives_readonly().unwrap().is_empty());
        }
    }
}
