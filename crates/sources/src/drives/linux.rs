use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};

use mio_util::fmt::human_size;
use mio_util::mountinfo::Mount;

use super::dislocker::{self, Dislocker, Secret};
use super::lsblk::{self, BlockDev};
use super::select::{
    BootSector, MAPPER_DIR, MountSpec, backing_device, boot_sector, encryption, gone_mounts,
    holds_windows, in_naming_order, is_host_efi_partition, is_recovery_partition, locked_place,
    looped, mapped_volume, mapper_in, migrated_name, mount_spec, open_failure, protectors,
    select_locked, select_mountable, unique_dir_name,
};
use super::{Encryption, MOUNT_ROOT, Place, UnlockError};
use crate::sftp::System;

static UNSUPPORTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
static MOUNTED_SEQ: Mutex<Option<HashMap<PathBuf, String>>> = Mutex::new(None);

fn disk_seq(device: &Path) -> Option<String> {
    let name = device.file_name()?.to_str()?;
    let uevent = fs::read_to_string(format!("/sys/class/block/{name}/uevent")).ok()?;
    uevent
        .lines()
        .find_map(|line| line.strip_prefix("DISKSEQ="))
        .map(str::to_owned)
}

fn remember_seq(point: &Path, seq: Option<String>) {
    let mut seqs = MOUNTED_SEQ.lock().unwrap_or_else(|e| e.into_inner());
    let seqs = seqs.get_or_insert_with(HashMap::new);
    match seq {
        Some(seq) => seqs.insert(point.to_path_buf(), seq),
        None => seqs.remove(point),
    };
}

fn same_drive(point: &Path, device: &Path) -> bool {
    if !device.exists() {
        return false;
    }
    let seqs = MOUNTED_SEQ.lock().unwrap_or_else(|e| e.into_inner());
    match seqs.as_ref().and_then(|s| s.get(point)) {
        Some(seq) => disk_seq(device).as_deref() == Some(seq.as_str()),
        None => true,
    }
}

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

fn mapper_name(device: &Path, format: Encryption) -> Option<String> {
    Some(format!(
        "{}{}",
        format.mapper_prefix(),
        device.file_name()?.to_str()?
    ))
}

fn open_mapper(device: &Path, format: Encryption, key: &str) -> Result<(), UnlockError> {
    let path = device.to_str().ok_or(UnlockError::Unreadable)?;
    let name = mapper_name(device, format).ok_or(UnlockError::Unreadable)?;
    let kind = match format {
        Encryption::BitLocker => "bitlk",
        Encryption::Luks => "luks",
    };
    let mut child = Command::new("cryptsetup")
        .env("LC_ALL", "C")
        .args([
            "open",
            "--type",
            kind,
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
    match format {
        Encryption::BitLocker => {
            eprintln!("mio-sources: cannot open {path}: {}", stderr.trim());
            Err(open_failure(output.status.code(), &stderr, || {
                cryptsetup(&["isBitlk", path])
            }))
        }
        Encryption::Luks if stderr.contains("No key available") => Err(UnlockError::WrongKey),
        Encryption::Luks => Err(UnlockError::Unreadable),
    }
}

fn open_volume(device: &Path, secret: Secret) -> Result<Option<Place>, UnlockError> {
    let opened = match open_mapper(device, Encryption::BitLocker, secret.cryptsetup_key()) {
        Err(UnlockError::Unsupported) => open_with_dislocker(device, secret).map(Some),
        other => other.map(|()| None),
    };
    if opened == Err(UnlockError::Unsupported)
        && let Some(path) = device.to_str()
    {
        unsupported().insert(path.to_owned());
    }
    opened
}

fn probe_fstype(source: &str) -> Option<String> {
    let output = Command::new("blkid")
        .args(["-p", "-o", "value", "-s", "TYPE", source])
        .output()
        .ok()?;
    let fstype = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!fstype.is_empty()).then_some(fstype)
}

fn open_with_dislocker(device: &Path, secret: Secret) -> Result<Place, UnlockError> {
    let devs = lsblk::read().map_err(|_| UnlockError::Unreadable)?;
    let dev = devs
        .iter()
        .find(|d| Path::new(&d.path) == device)
        .ok_or(UnlockError::Unreadable)?;
    let dislocker = Dislocker::system();
    let file = dislocker.open(device, secret)?;
    let mounted = file.to_str().and_then(|source| {
        let spec = looped(mount_spec(&probe_fstype(source)?)?);
        mount_device(dev, source, &spec, &mut used_names())
    });
    mounted.ok_or_else(|| {
        dislocker.close(device);
        UnlockError::Unmountable
    })
}

fn dislocker_mounts() -> Vec<(PathBuf, dislocker::Opened)> {
    mio_util::mountinfo::read()
        .into_iter()
        .filter(|m| Path::new(&m.point).parent() == Some(Path::new(MOUNT_ROOT)))
        .filter_map(|m| {
            let name = m.source.strip_prefix("/dev/")?;
            let backing =
                fs::read_to_string(format!("/sys/block/{name}/loop/backing_file")).ok()?;
            let opened = dislocker::opened_from_file(Path::new(backing.trim()))?;
            Some((PathBuf::from(m.point), opened))
        })
        .collect()
}

fn dislocker_opened() -> HashSet<PathBuf> {
    dislocker_mounts()
        .into_iter()
        .map(|(_, opened)| opened.device)
        .collect()
}

fn mapper_of(mount: &Path) -> Option<String> {
    if mount.parent() != Some(Path::new(MOUNT_ROOT)) {
        return None;
    }
    mio_util::mountinfo::read()
        .into_iter()
        .find(|m| Path::new(&m.point) == mount)
        .map(|m| m.source)
        .and_then(|source| mapper_in(&source).map(str::to_owned))
}

pub(super) fn opened_volume(mount: &Path) -> Option<(PathBuf, Encryption)> {
    if let Some(mapper) = mapper_of(mount) {
        return mapped_volume(&mapper);
    }
    dislocker_mounts()
        .into_iter()
        .find(|(point, opened)| point == mount && opened.keyed)
        .map(|(_, opened)| (opened.device, Encryption::BitLocker))
}

pub(super) fn volume_id(device: &Path, format: Encryption) -> Option<String> {
    let dir = match format {
        Encryption::BitLocker => "/dev/disk/by-partuuid",
        Encryption::Luks => "/dev/disk/by-uuid",
    };
    let id = fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| fs::canonicalize(e.path()).ok().as_deref() == Some(device))
        .and_then(|e| e.file_name().to_str().map(str::to_ascii_lowercase))?;
    Some(match format {
        Encryption::BitLocker => id,
        Encryption::Luks => format!("luks:{id}"),
    })
}

pub(super) fn unlock(device: &Path, key: &str) -> Result<(), UnlockError> {
    let _one_at_a_time = MOUNTING.lock().unwrap_or_else(|e| e.into_inner());
    let devs = lsblk::read().map_err(|_| UnlockError::Unreadable)?;
    let format = select_locked(&devs)
        .into_iter()
        .find(|d| Path::new(&d.path) == device)
        .and_then(encryption)
        .ok_or(UnlockError::Unreadable)?;
    let mapper = mapper_name(device, format).ok_or(UnlockError::Unreadable)?;
    if format == Encryption::Luks {
        open_mapper(device, format, key)?;
        let source = format!("{MAPPER_DIR}{mapper}");
        settle_devices();
        let mounted = lsblk::read().ok().and_then(|devs| {
            let dev = devs.iter().find(|d| d.name == mapper)?;
            let spec = mount_spec(dev.fstype.as_deref()?)?;
            fs::create_dir_all(MOUNT_ROOT).ok()?;
            mount_device(dev, &source, &spec, &mut used_names())
        });
        if mounted.is_some() {
            return Ok(());
        }
        cryptsetup(&["close", &mapper]);
        return Err(UnlockError::Unmountable);
    }
    let opened = open_volume(device, Secret::of(key))?;
    if opened.is_some() {
        return Ok(());
    }
    let _ = mount_all_locked();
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

fn unmount(mount: &Path) -> Result<()> {
    let status = Command::new("umount")
        .arg(mount)
        .status()
        .context("cannot run umount")?;
    if !status.success() {
        bail!("cannot unmount {}", mount.display());
    }
    remember_seq(mount, None);
    let _ = fs::remove_dir(mount);
    Ok(())
}

pub(super) fn lock(mount: &Path) -> Result<()> {
    let _one_at_a_time = MOUNTING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mapper) = mapper_of(mount) {
        unmount(mount)?;
        if !cryptsetup(&["close", &mapper]) {
            bail!("cannot close {mapper}");
        }
        return Ok(());
    }
    let (_, opened) = dislocker_mounts()
        .into_iter()
        .find(|(point, _)| point == mount)
        .context("not an opened BitLocker drive")?;
    unmount(mount)?;
    Dislocker::system().close(&opened.device);
    Ok(())
}

fn release(mount: &Path, device: &Path) {
    dislocker::unmount(&System, mount);
    let _ = fs::remove_dir(mount);
    Dislocker::system().close(device);
}

pub(super) fn close_all() {
    let _one_at_a_time = MOUNTING.lock().unwrap_or_else(|e| e.into_inner());
    for mount in mio_util::mountinfo::read() {
        let point = Path::new(&mount.point);
        if point.parent() == Some(Path::new(MOUNT_ROOT))
            && let Some(mapper) = mapper_in(&mount.source)
            && mapper.starts_with(Encryption::Luks.mapper_prefix())
        {
            if unmount(point).is_err() {
                let _ = Command::new("umount").arg("-l").arg(point).status();
                remember_seq(point, None);
                let _ = fs::remove_dir(point);
            }
            cryptsetup(&["close", "--deferred", mapper]);
        }
    }
    for (mount, opened) in dislocker_mounts() {
        release(&mount, &opened.device);
    }
}

fn release_gone() {
    for gone in gone_mounts(&mio_util::mountinfo::read(), same_drive) {
        eprintln!(
            "mio-sources: releasing {}, its drive is gone",
            gone.point.display()
        );
        let _ = Command::new("umount").arg("-l").arg(&gone.point).status();
        if let Some(mapper) = &gone.mapper {
            cryptsetup(&["close", "--deferred", mapper]);
        }
        remember_seq(&gone.point, None);
        let _ = fs::remove_dir(&gone.point);
    }
}

fn release_stale() {
    release_gone();
    for (mount, opened) in dislocker_mounts() {
        if !opened.serving() {
            eprintln!("mio-sources: releasing stale {}", mount.display());
            release(&mount, &opened.device);
        }
    }
    for opened in dislocker::fuse_mounts(&mio_util::mountinfo::read()) {
        if !opened.serving() {
            Dislocker::system().close(&opened.device);
        }
    }
}

fn used_names() -> HashSet<String> {
    mio_util::mountinfo::read()
        .iter()
        .filter_map(|e| {
            Path::new(&e.point)
                .strip_prefix(MOUNT_ROOT)
                .ok()
                .map(|p| p.to_string_lossy().to_lowercase())
        })
        .collect()
}

fn mount_device(
    dev: &BlockDev,
    source: &str,
    spec: &MountSpec,
    used: &mut HashSet<String>,
) -> Option<Place> {
    let dir_name = unique_dir_name(dev, used);
    let dir = Path::new(MOUNT_ROOT).join(&dir_name);
    if let Err(e) = fs::create_dir_all(&dir) {
        eprintln!("mio-sources: cannot create {}: {e}", dir.display());
        return None;
    }
    match mount_readonly(source, &dir, spec) {
        Ok(()) => {
            used.insert(dir_name.to_lowercase());
            if let Some(old) = migrated_name(dev).filter(|old| *old != dir_name) {
                renamed()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push((Path::new(MOUNT_ROOT).join(old), dir.clone()));
            }
            Some(mounted_place(dev, dir_name, dir))
        }
        Err(e) => {
            eprintln!("mio-sources: cannot mount {source} read-only: {e}");
            let _ = fs::remove_dir(&dir);
            None
        }
    }
}

static MOUNTING: Mutex<()> = Mutex::new(());

pub(super) fn renamed() -> &'static Mutex<Vec<(PathBuf, PathBuf)>> {
    static RENAMED: Mutex<Vec<(PathBuf, PathBuf)>> = Mutex::new(Vec::new());
    &RENAMED
}

fn settle_devices() {
    let _ = Command::new("udevadm")
        .args(["settle", "--timeout=5"])
        .status();
}

pub(super) fn mount_all() -> Result<Vec<Place>> {
    let _one_at_a_time = MOUNTING.lock().unwrap_or_else(|e| e.into_inner());
    mount_all_locked()
}

fn mount_all_locked() -> Result<Vec<Place>> {
    release_stale();
    settle_devices();
    let devs = lsblk::read()?;
    let opened = dislocker_opened();
    let locked: Vec<&BlockDev> = select_locked(&devs)
        .into_iter()
        .filter(|dev| encryption(dev) == Some(Encryption::BitLocker))
        .filter(|dev| !opened.contains(Path::new(&dev.path)))
        .filter(|dev| read_boot_sector(&dev.path) != BootSector::Ntfs)
        .collect();
    unsupported().retain(|path| locked.iter().any(|d| &d.path == path));
    let mut places = Vec::new();
    for dev in locked {
        let Some(keys) = protectors(&bitlk_dump(&dev.path)) else {
            continue;
        };
        if !keys.clear_key && !keys.takes_key {
            unsupported().insert(dev.path.clone());
            continue;
        }
        if !keys.clear_key {
            continue;
        }
        match open_volume(Path::new(&dev.path), Secret::ClearKey) {
            Ok(place) => places.extend(place),
            Err(e) => eprintln!("mio-sources: {} stays locked: {e:?}", dev.path),
        }
    }
    let devs = lsblk::read()?;
    let mut used = used_names();

    fs::create_dir_all(MOUNT_ROOT).with_context(|| format!("cannot create {MOUNT_ROOT}"))?;

    let mut mountable = select_mountable(&devs);
    mountable.extend(
        select_locked(&devs)
            .into_iter()
            .filter(|dev| encryption(dev) == Some(Encryption::BitLocker))
            .filter(|dev| read_boot_sector(&dev.path) == BootSector::Ntfs)
            .filter_map(|dev| Some((dev, mount_spec("ntfs")?))),
    );
    in_naming_order(&mut mountable);
    places.extend(
        mountable
            .into_iter()
            .filter_map(|(dev, spec)| mount_device(dev, &dev.path, &spec, &mut used)),
    );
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
    let usage = free_space(&dir).filter(|(size, _)| *size > 0);
    let detail = match usage {
        Some((_, free)) => format!("{} free", human_size(free)),
        None if dev.size > 0 => human_size(dev.size),
        None => String::new(),
    };
    Place {
        name,
        path: dir,
        locked: false,
        encryption: None,
        unsupported: false,
        detail,
        used: usage.map(|(size, free)| (1.0 - free as f32 / size as f32).clamp(0.0, 1.0)),
    }
}

const IDMAPPED: [&str; 6] = ["ext2", "ext3", "ext4", "xfs", "btrfs", "f2fs"];
const FIRST_USER: u32 = 1000;

fn mount_attempts(spec: &MountSpec, owner: Option<(u32, u32)>) -> Vec<(&'static str, String)> {
    let plain = spec
        .option_sets
        .iter()
        .map(|o| (spec.fs_type, o.clone()))
        .chain(spec.fallback.iter().map(|(t, o)| (*t, o.clone())));
    let mapped = owner
        .filter(|_| IDMAPPED.contains(&spec.fs_type))
        .map(|owner| {
            let map = mio_util::session::idmap(FIRST_USER, owner);
            spec.option_sets
                .iter()
                .map(move |o| (spec.fs_type, format!("{o},X-mount.idmap={map}")))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    mapped.into_iter().chain(plain).collect()
}

fn mount_readonly(device: &str, dir: &Path, spec: &MountSpec) -> Result<()> {
    let attempts = mount_attempts(spec, mio_util::session::owner());
    let mut errors = Vec::new();
    for (fs_type, options) in attempts {
        let output = Command::new("mount")
            .arg("-t")
            .arg(fs_type)
            .arg("-o")
            .arg(&options)
            .arg(device)
            .arg(dir)
            .output()
            .context("cannot run mount")?;
        if output.status.success() {
            remember_seq(dir, backing_device(device).and_then(|d| disk_seq(&d)));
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
    let opened = dislocker_opened();
    let unsupported = unsupported();
    select_locked(devs)
        .into_iter()
        .filter_map(|dev| match encryption(dev)? {
            Encryption::Luks => Some(locked_place(dev, Encryption::Luks, false, false)),
            Encryption::BitLocker
                if !opened.contains(Path::new(&dev.path))
                    && read_boot_sector(&dev.path) != BootSector::Ntfs =>
            {
                Some(locked_place(
                    dev,
                    Encryption::BitLocker,
                    holds_windows(dev, devs),
                    unsupported.contains(&dev.path),
                ))
            }
            Encryption::BitLocker => None,
        })
        .collect()
}

#[cfg(test)]
mod idmap_tests {
    use super::*;

    fn spec(fs_type: &'static str) -> MountSpec {
        MountSpec {
            fs_type,
            option_sets: vec!["ro".into()],
            fallback: None,
        }
    }

    #[test]
    fn linux_drives_try_the_session_mapping_first() {
        let tried = mount_attempts(&spec("ext4"), Some((900, 901)));
        assert_eq!(tried[0].1, "ro,X-mount.idmap=u:1000:900:1 g:1000:901:1");
        assert_eq!(tried[1].1, "ro");
    }

    #[test]
    fn windows_drives_and_root_sessions_mount_plainly() {
        assert_eq!(mount_attempts(&spec("ntfs3"), Some((900, 901))).len(), 1);
        assert_eq!(mount_attempts(&spec("ext4"), None).len(), 1);
    }
}
