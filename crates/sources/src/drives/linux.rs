use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use mio_util::fmt::human_size;
use mio_util::mountinfo::Mount;

use super::lsblk::{self, BlockDev};
use super::select::{
    BootSector, MountSpec, boot_sector, holds_windows, is_host_efi_partition,
    is_recovery_partition, locked_place, mount_spec, select_locked, select_mountable,
    unique_dir_name,
};
use super::{MOUNT_ROOT, Place, filesystem_name};

const BITLOCKER_ROOT: &str = "/run/mio/bitlocker";

fn read_boot_sector(device: &str) -> BootSector {
    use std::io::Read;
    let mut sector = [0u8; 512];
    match fs::File::open(device).and_then(|mut f| f.read_exact(&mut sector)) {
        Ok(()) => boot_sector(&sector),
        Err(_) => BootSector::Other,
    }
}

fn opened_bitlocker(dev: &BlockDev) -> std::path::PathBuf {
    Path::new(BITLOCKER_ROOT)
        .join(&dev.name)
        .join("dislocker-file")
}

fn open_clear_key(dev: &BlockDev) -> Result<std::path::PathBuf> {
    let image = opened_bitlocker(dev);
    if image.exists() {
        return Ok(image);
    }
    let dir = image
        .parent()
        .context("no directory for the BitLocker image")?;
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let output = Command::new("dislocker-fuse")
        .args(["--readonly", "--clearkey", "-V"])
        .arg(&dev.path)
        .arg("--")
        .arg(dir)
        .output()
        .context("cannot run dislocker")?;
    if !output.status.success() || !image.exists() {
        let _ = fs::remove_dir(dir);
        bail!(
            "no clear key: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(image)
}

pub(super) fn mount_all() -> Result<Vec<Place>> {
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
    let mut images = Vec::new();
    for dev in select_locked(&devs) {
        match read_boot_sector(&dev.path) {
            BootSector::Ntfs => mountable.extend(mount_spec("ntfs").map(|spec| (dev, spec))),
            BootSector::BitLocker | BootSector::Other => match open_clear_key(dev) {
                Ok(image) => images.push((dev, image)),
                Err(e) => eprintln!("mio-sources: {} stays locked: {e}", dev.path),
            },
        }
    }
    let mut places = Vec::new();
    for (dev, image) in images {
        let dir_name = unique_dir_name(dev, &used);
        let dir = Path::new(MOUNT_ROOT).join(&dir_name);
        if fs::create_dir_all(&dir).is_err() {
            continue;
        }
        let Some(spec) = mount_spec("ntfs") else {
            continue;
        };
        match mount_readonly(&image.to_string_lossy(), &dir, &spec) {
            Ok(()) => {
                used.insert(dir_name.to_lowercase());
                places.push(mounted_place(dev, dir_name, dir));
            }
            Err(e) => {
                eprintln!(
                    "mio-sources: cannot mount the opened BitLocker {}: {e}",
                    dev.path
                );
                let _ = fs::remove_dir(&dir);
            }
        }
    }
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
    select_locked(devs)
        .into_iter()
        .filter(|d| !opened_bitlocker(d).exists() && read_boot_sector(&d.path) != BootSector::Ntfs)
        .map(|d| locked_place(d, holds_windows(d, devs)))
        .collect()
}
