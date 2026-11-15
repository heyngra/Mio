use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};

use mio_util::fmt::human_size;
use mio_util::mountinfo::Mount;

use super::lsblk::{self, BlockDev};
use super::select::{
    BootSector, MountSpec, boot_sector, holds_windows, is_host_efi_partition,
    is_recovery_partition, locked_place, mount_spec, open_failure, protectors, select_locked,
    select_mountable, unique_dir_name,
};
use super::{MOUNT_ROOT, Place, UnlockError, filesystem_name};

const MAPPER_DIR: &str = "/dev/mapper/";
const MAPPER_PREFIX: &str = "mio-bitlk-";
const CLEAR_KEY_PROBE: &str = "\n";

static UNSUPPORTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn unsupported() -> std::sync::MutexGuard<'static, BTreeSet<String>> {
    UNSUPPORTED.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_boot_sector(device: &str) -> BootSector {
    use std::io::Read;
    let mut sector = [0u8; 512];
    match fs::File::open(device).and_then(|mut f| f.read_exact(&mut sector)) {
        Ok(()) => boot_sector(&sector),
        Err(_) => BootSector::Other,
    }
}

fn cryptsetup(args: &[&str]) -> bool {
    Command::new("cryptsetup")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn bitlk_dump(device: &str) -> String {
    Command::new("cryptsetup")
        .args(["bitlkDump", device])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn mapper_name(device: &Path) -> Option<String> {
    Some(format!("{MAPPER_PREFIX}{}", device.file_name()?.to_str()?))
}

fn open_bitlocker(device: &Path, key: &str) -> Result<(), UnlockError> {
    let path = device.to_str().ok_or(UnlockError::Unreadable)?;
    let name = mapper_name(device).ok_or(UnlockError::Unreadable)?;
    let mut child = Command::new("cryptsetup")
        .args([
            "open",
            "--type",
            "bitlk",
            "--readonly",
            "--key-file=-",
            path,
            &name,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| UnlockError::Unreadable)?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(key.as_bytes());
    }
    let output = child
        .wait_with_output()
        .map_err(|_| UnlockError::Unreadable)?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    eprintln!("mio-sources: cannot open {path}: {}", stderr.trim());
    let error = open_failure(output.status.code(), &stderr, || {
        cryptsetup(&["isBitlk", path])
    });
    if error == UnlockError::Unsupported {
        unsupported().insert(path.to_owned());
    }
    Err(error)
}

fn mapper_of(mount: &Path) -> Option<String> {
    mio_util::mountinfo::read()
        .into_iter()
        .find(|m| Path::new(&m.point) == mount)
        .map(|m| m.source)
        .and_then(|source| Some(source.strip_prefix(MAPPER_DIR)?.to_owned()))
        .filter(|name| name.starts_with(MAPPER_PREFIX))
}

pub(super) fn bitlocker_volume(mount: &Path) -> Option<PathBuf> {
    let mapper = mapper_of(mount)?;
    Some(Path::new("/dev").join(mapper.strip_prefix(MAPPER_PREFIX)?))
}

pub(super) fn volume_id(device: &Path) -> Option<String> {
    fs::read_dir("/dev/disk/by-partuuid")
        .ok()?
        .flatten()
        .find(|e| fs::canonicalize(e.path()).ok().as_deref() == Some(device))
        .and_then(|e| e.file_name().to_str().map(str::to_ascii_lowercase))
}

pub(super) fn unlock(device: &Path, key: &str) -> Result<(), UnlockError> {
    let mapper = mapper_name(device).ok_or(UnlockError::Unreadable)?;
    open_bitlocker(device, key)?;
    let _ = mount_all();
    let source = format!("{MAPPER_DIR}{mapper}");
    if mio_util::mountinfo::read()
        .iter()
        .any(|m| m.source == source)
    {
        return Ok(());
    }
    cryptsetup(&["close", &mapper]);
    Err(UnlockError::Unmountable)
}

pub(super) fn lock(mount: &Path) -> Result<()> {
    let mapper = mapper_of(mount).context("not an opened BitLocker drive")?;
    let status = Command::new("umount")
        .arg(mount)
        .status()
        .context("cannot run umount")?;
    if !status.success() {
        bail!("cannot unmount {}", mount.display());
    }
    let _ = fs::remove_dir(mount);
    if !cryptsetup(&["close", &mapper]) {
        bail!("cannot close {mapper}");
    }
    Ok(())
}

pub(super) fn mount_all() -> Result<Vec<Place>> {
    let devs = lsblk::read()?;
    let locked: Vec<&BlockDev> = select_locked(&devs)
        .into_iter()
        .filter(|dev| read_boot_sector(&dev.path) != BootSector::Ntfs)
        .collect();
    unsupported().retain(|path| locked.iter().any(|d| &d.path == path));
    for dev in locked {
        let Some(keys) = protectors(&bitlk_dump(&dev.path)) else {
            continue;
        };
        if !keys.clear_key && !keys.takes_key {
            unsupported().insert(dev.path.clone());
            continue;
        }
        if keys.clear_key && open_bitlocker(Path::new(&dev.path), CLEAR_KEY_PROBE).is_err() {
            eprintln!("mio-sources: {} stays locked", dev.path);
        }
    }
    let devs = lsblk::read()?;

    let mut used: HashSet<String> = mio_util::mountinfo::read()
        .iter()
        .filter_map(|e| {
            Path::new(&e.point)
                .strip_prefix(MOUNT_ROOT)
                .ok()
                .map(|p| p.to_string_lossy().to_lowercase())
        })
        .collect();

    fs::create_dir_all(MOUNT_ROOT).with_context(|| format!("cannot create {MOUNT_ROOT}"))?;

    let mut mountable = select_mountable(&devs);
    mountable.extend(
        select_locked(&devs)
            .into_iter()
            .filter(|dev| read_boot_sector(&dev.path) == BootSector::Ntfs)
            .filter_map(|dev| Some((dev, mount_spec("ntfs")?))),
    );
    let mut places = Vec::new();
    for (dev, spec) in mountable {
        let dir_name = unique_dir_name(dev, &used);
        let dir = Path::new(MOUNT_ROOT).join(&dir_name);
        if let Err(e) = fs::create_dir_all(&dir) {
            eprintln!("mio-sources: cannot create {}: {e}", dir.display());
            continue;
        }
        match mount_readonly(&dev.path, &dir, &spec) {
            Ok(()) => {
                used.insert(dir_name.to_lowercase());
                places.push(mounted_place(dev, dir_name, dir));
            }
            Err(e) => {
                eprintln!("mio-sources: cannot mount {} read-only: {e}", dev.path);
                let _ = fs::remove_dir(&dir);
            }
        }
    }
    Ok(places)
}

pub(super) fn free_space(dir: &Path) -> Option<(u64, u64)> {
    let output = Command::new("df")
        .args(["-B1", "--output=size,avail"])
        .arg(dir)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut numbers = text.lines().nth(1)?.split_whitespace();
    Some((numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?))
}

fn mounted_place(dev: &BlockDev, dir_name: String, dir: std::path::PathBuf) -> Place {
    let name = match dev.label.clone().filter(|l| !l.is_empty()) {
        _ if dir.join("Windows/System32").is_dir() => "Windows (C:)".to_string(),
        Some(label) => label,
        None if dev.model.is_some() => dev.model.clone().unwrap_or_default(),
        None if dev.size > 0 => format!("{} drive", human_size(dev.size)),
        None => dir_name,
    };
    let filesystem = dev.fstype.as_deref().map(filesystem_name);
    let mut parts: Vec<String> = filesystem.into_iter().collect();
    let usage = free_space(&dir).filter(|(size, _)| *size > 0);
    if dev.size > 0 {
        parts.push(human_size(dev.size));
    }
    if let Some((_, free)) = usage {
        parts.push(format!("{} free", human_size(free)));
    }
    Place {
        name,
        path: dir,
        locked: false,
        unsupported: false,
        detail: parts.join(" · "),
        used: usage.map(|(size, free)| (1.0 - free as f32 / size as f32).clamp(0.0, 1.0)),
    }
}

fn mount_readonly(device: &str, dir: &Path, spec: &MountSpec) -> Result<()> {
    let attempts = spec
        .option_sets
        .iter()
        .map(|o| (spec.fs_type, o.as_str()))
        .chain(spec.fallback.as_ref().map(|(t, o)| (*t, o.as_str())));
    let mut errors = Vec::new();
    for (fs_type, options) in attempts {
        let output = Command::new("mount")
            .arg("-t")
            .arg(fs_type)
            .arg("-o")
            .arg(options)
            .arg(device)
            .arg(dir)
            .output()
            .context("cannot run mount")?;
        if output.status.success() {
            return Ok(());
        }
        errors.push(format!(
            "{fs_type}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    bail!("{}", errors.join("; "))
}

pub(super) fn describe(places: &mut Vec<Place>, mounts: &[Mount], devs: &[BlockDev]) {
    places.retain_mut(|place| {
        if place.path.parent() != Some(Path::new(MOUNT_ROOT)) {
            return true;
        }
        let mount = place.path.to_string_lossy().into_owned();
        if let Some(dev) = devs.iter().find(|d| d.mountpoints.contains(&mount)) {
            if is_host_efi_partition(dev) || is_recovery_partition(dev) {
                return false;
            }
            *place = mounted_place(dev, place.name.clone(), place.path.clone());
            return true;
        }
        !mounts.iter().any(|m| {
            m.point == mount
                && m.source.starts_with("/dev/")
                && !devs.iter().any(|d| d.path == m.source)
        })
    });
}

pub(super) fn locked(devs: &[BlockDev]) -> Vec<Place> {
    let unsupported = unsupported();
    select_locked(devs)
        .into_iter()
        .filter(|d| read_boot_sector(&d.path) != BootSector::Ntfs)
        .map(|d| locked_place(d, holds_windows(d, devs), unsupported.contains(&d.path)))
        .collect()
}
