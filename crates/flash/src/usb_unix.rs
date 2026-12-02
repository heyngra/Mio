use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::process::Command;

use super::{Candidate, Resize, Stick, Target};
use crate::gpt::{SECTOR, size};
use crate::shrink::Fs;

const NEEDS_ROOT: &str =
    "disks can only be written as root: run the command again with sudo (it asks for it by itself)";

fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{program} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn open_ro_file(path: &str) -> Result<File, String> {
    OpenOptions::new().read(true).open(path).map_err(|e| {
        if e.kind() == io::ErrorKind::PermissionDenied {
            NEEDS_ROOT.to_string()
        } else {
            format!("cannot open {path}: {e}")
        }
    })
}

#[cfg(target_os = "macos")]
fn open_rw(path: &str) -> Result<File, String> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| {
            if e.kind() == io::ErrorKind::PermissionDenied {
                NEEDS_ROOT.to_string()
            } else {
                format!("cannot open {path}: {e}")
            }
        })
}

fn find(id: &str) -> Result<Candidate, String> {
    candidates()?
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| format!("{id} is not a removable USB stick, so it is not written to"))
}

pub fn open(id: &str) -> Result<Stick, String> {
    open_ro(id)
}

pub fn open_ro(id: &str) -> Result<Stick, String> {
    let candidate = find(id)?;
    let file = open_ro_file(&device_path(id))?;
    #[cfg(target_os = "linux")]
    linux::check_opened(id, &file, &candidate.identity, candidate.sectors)?;
    #[cfg(target_os = "macos")]
    if macos::registry_identity(id)? != candidate.identity {
        return Err("The selected USB stick changed while opening it.".into());
    }
    let label = format!("{id}: {} ({})", candidate.model, size(candidate.sectors));
    Ok(Stick {
        file,
        sectors: candidate.sectors,
        id: Some(id.to_string()),
        label,
        identity: candidate.identity,
        locks: Vec::new(),
        #[cfg(target_os = "linux")]
        exclusive: false,
    })
}

#[cfg(target_os = "linux")]
fn device_path(id: &str) -> String {
    format!("/dev/{id}")
}

#[cfg(target_os = "macos")]
fn device_path(id: &str) -> String {
    format!("/dev/r{id}")
}

#[cfg(target_os = "linux")]
pub use linux::{candidates, eject, lock_volumes, refresh, shrink};
#[cfg(target_os = "macos")]
pub use macos::{candidates, eject, lock_volumes, refresh, shrink};

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::fs;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    pub(super) fn check_opened(
        id: &str,
        file: &File,
        identity: &str,
        sectors: u64,
    ) -> Result<(), String> {
        let mut sequence = 0u64;
        let mut bytes = 0u64;
        let mut sector = 0u32;
        let fd = file.as_raw_fd();
        unsafe {
            if libc::ioctl(fd, libc::_IOR::<u64>(0x12, 128) as _, &mut sequence) != 0
                || libc::ioctl(fd, libc::_IOR::<usize>(0x12, 114) as _, &mut bytes) != 0
                || libc::ioctl(fd, libc::_IO(0x12, 104) as _, &mut sector) != 0
            {
                return Err(format!(
                    "Cannot identify /dev/{id}: {}",
                    io::Error::last_os_error()
                ));
            }
        }
        if sequence.to_string() != identity || sector as u64 != SECTOR || bytes / SECTOR != sectors
        {
            return Err(format!("/dev/{id} changed while opening it."));
        }
        Ok(())
    }

    fn pairs(line: &str) -> HashMap<String, String> {
        let mut map = HashMap::new();
        let mut rest = line.trim();
        while let Some(eq) = rest.find("=\"") {
            let key = rest[..eq].trim().to_string();
            let after = &rest[eq + 2..];
            let Some(end) = after.find('"') else { break };
            map.insert(key, after[..end].to_string());
            rest = after[end + 1..].trim_start();
        }
        map
    }

    pub fn candidates() -> Result<Vec<Candidate>, String> {
        let out = run(
            "lsblk",
            &[
                "-b",
                "-d",
                "-n",
                "-P",
                "-o",
                "NAME,TYPE,TRAN,RM,SIZE,MODEL,LOG-SEC",
            ],
        )?;
        let mut sticks = Vec::new();
        for line in out.lines() {
            let f = pairs(line);
            let get = |k: &str| f.get(k).map_or("", String::as_str);
            let bytes: u64 = get("SIZE").parse().unwrap_or(0);
            let test_disk = cfg!(any(test, feature = "testing"))
                && std::env::var("MIO_FLASH_TEST_DISK").is_ok_and(|n| n == get("NAME"));
            let usb = get("TYPE") == "disk" && get("TRAN") == "usb" && get("RM") == "1";
            if !(usb || test_disk) || bytes == 0 {
                continue;
            }
            let id = get("NAME");
            if get("LOG-SEC") != "512" || mount_points(id).is_err() {
                continue;
            }
            let Ok(sequence) = fs::read_to_string(format!("/sys/class/block/{id}/diskseq")) else {
                continue;
            };
            let Ok(sequence) = sequence.trim().parse::<u64>() else {
                continue;
            };
            sticks.push(Candidate {
                id: id.to_string(),
                model: get("MODEL").trim().to_string(),
                sectors: bytes / SECTOR,
                identity: sequence.to_string(),
            });
        }
        Ok(sticks)
    }

    fn mount_points(id: &str) -> Result<Vec<String>, String> {
        let out = run(
            "lsblk",
            &["-n", "-r", "-o", "MAJ:MIN,NAME", &device_path(id)],
        )?;
        let mut devices: Vec<_> = out
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .collect();
        if devices.is_empty() {
            return Err(format!("Cannot resolve block devices under /dev/{id}."));
        }
        let mountinfo = fs::read_to_string("/proc/self/mountinfo")
            .map_err(|e| format!("Cannot identify mounted volumes: {e}"))?;
        let mut parents = Vec::new();
        let mut root_layers = Vec::new();
        for line in mountinfo.lines() {
            let (prefix, suffix) = line.split_once(" - ").ok_or("invalid mount information")?;
            let mut fields = prefix.split_whitespace();
            let dev = fields.nth(2).ok_or("invalid mount device")?;
            let mount = fields.nth(1).ok_or("invalid mount path")?;
            parents.push((dev, mount));
            if mount == "/" && suffix.starts_with("overlay ") {
                let options = suffix
                    .split_whitespace()
                    .nth(2)
                    .ok_or("invalid overlay mount")?;
                for option in options.split(',') {
                    let Some((kind, paths)) = option.split_once('=') else {
                        continue;
                    };
                    if matches!(kind, "lowerdir" | "upperdir" | "workdir") {
                        root_layers.extend(paths.split(':').filter(|path| path.starts_with('/')));
                    }
                }
            }
        }
        let loop_paths = fs::read_dir("/sys/class/block")
            .map_err(|e| format!("Cannot inspect loop devices: {e}"))?;
        let mut loops = Vec::new();
        for path in loop_paths {
            let path = path.map_err(|e| e.to_string())?.path();
            let backing = path.join("loop/backing_file");
            if !backing.is_file() {
                continue;
            }
            let backing = fs::read_to_string(backing).map_err(|e| e.to_string())?;
            let dev = fs::read_to_string(path.join("dev")).map_err(|e| e.to_string())?;
            loops.push((backing, dev.trim().to_string()));
        }
        let backing_device = |path: &str| {
            parents
                .iter()
                .filter(|(_, mount)| in_mount(path, mount))
                .max_by_key(|(_, mount)| mount.len())
                .map(|(dev, _)| *dev)
        };
        loop {
            let before = devices.len();
            for (path, dev) in &loops {
                if !devices.contains(&dev.as_str())
                    && backing_device(path.trim_end())
                        .is_some_and(|parent| devices.contains(&parent))
                {
                    devices.push(dev);
                }
            }
            if devices.len() == before {
                break;
            }
        }
        if root_layers
            .iter()
            .any(|path| backing_device(path).is_some_and(|dev| devices.contains(&dev)))
        {
            return Err(format!("/dev/{id} backs the root filesystem."));
        }
        let mut mounts = Vec::new();
        for (dev, mount) in parents {
            if !devices.contains(&dev) {
                continue;
            }
            if mount == "/"
                || in_mount(mount, "/boot")
                || in_mount(mount, "/cdrom")
                || (in_mount(mount, "/run") && !in_mount(mount, "/run/media"))
                || in_mount(mount, "/usr")
                || in_mount(mount, "/var")
                || in_mount(mount, "/etc")
            {
                return Err(format!("/dev/{id} backs the system mount {mount}."));
            }
            let mount = mount
                .replace("\\040", " ")
                .replace("\\011", "\t")
                .replace("\\012", "\n")
                .replace("\\134", "\\");
            mounts.push(mount);
        }
        mounts.sort_by_key(|path| std::cmp::Reverse(path.len()));
        Ok(mounts)
    }

    fn in_mount(path: &str, mount: &str) -> bool {
        path == mount
            || mount == "/"
            || path
                .strip_prefix(mount)
                .is_some_and(|tail| tail.starts_with('/'))
    }

    fn unmount(stick: &Stick, id: &str) -> Result<(), String> {
        let current = find(id)?;
        stick.check_identity(&current.identity, current.sectors)?;
        for mount in mount_points(id)? {
            run("umount", &["--", &mount])
                .map_err(|e| format!("cannot unmount {mount}, close what uses it: {e}"))?;
        }
        Ok(())
    }

    pub fn lock_volumes(stick: &mut Stick) -> Result<(), String> {
        let Some(id) = stick.id.clone() else {
            return Ok(());
        };
        if stick.exclusive {
            return check_opened(&id, &stick.file, &stick.identity, stick.sectors);
        }
        unmount(stick, &id)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_EXCL)
            .open(device_path(&id))
            .map_err(|e| format!("Cannot take exclusive access to /dev/{id}: {e}"))?;
        check_opened(&id, &file, &stick.identity, stick.sectors)?;
        stick.file = file;
        stick.exclusive = true;
        Ok(())
    }

    pub fn shrink(stick: &mut Stick, target: &Target, new_last: u64) -> Result<Resize, String> {
        let id = stick.id.clone().ok_or("only a real stick can be shrunk")?;
        unmount(stick, &id)?;
        if unsafe { libc::flock(stick.file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(format!(
                "Cannot lock /dev/{id} while resizing: {}",
                io::Error::last_os_error()
            ));
        }
        check_opened(&id, &stick.file, &stick.identity, stick.sectors)?;
        let current = find(&id)?;
        stick.check_identity(&current.identity, current.sectors)?;
        let sectors = new_last - target.first + 1;
        let part = mio_util::block::partition_path(&device_path(&id), target.index + 1);
        let fail = |e: String| format!("could not shrink {} ({part}): {e}", target.name);
        match target.fs {
            Fs::Ntfs => {
                let size = (sectors * SECTOR).to_string();
                run("ntfsresize", &["--no-action", "--size", &size, &part]).map_err(fail)?;
                run("ntfsresize", &["--force", "--size", &size, &part]).map_err(fail)?;
            }
            Fs::Ext => {
                let out = Command::new("e2fsck")
                    .args(["-f", "-p", &part])
                    .output()
                    .map_err(|e| fail(format!("cannot run e2fsck: {e}")))?;
                // e2fsck exits 0 (no errors) or 1 (filesystem errors corrected).
                if !matches!(out.status.code(), Some(0 | 1)) {
                    return Err(fail(format!(
                        "e2fsck -f -p {part} failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    )));
                }
                run("resize2fs", &[&part, &format!("{sectors}s")]).map_err(fail)?;
            }
        }
        Ok(Resize::FilesystemOnly)
    }

    pub fn eject(stick: Stick) -> Result<(), String> {
        let Some(id) = stick.id.clone() else {
            return Ok(());
        };
        let current = find(&id)?;
        stick.check_identity(&current.identity, current.sectors)?;
        drop(stick);
        let path = device_path(&id);
        run("udisksctl", &["power-off", "-b", &path])
            .or_else(|_| run("eject", &[&path]))
            .map(|_| ())
            .map_err(|e| format!("the stick was not ejected: {e}"))
    }

    pub fn refresh(stick: &Stick) -> Result<(), String> {
        let Some(id) = stick.id.as_deref() else {
            return Ok(());
        };
        if unsafe { libc::ioctl(stick.file.as_raw_fd(), libc::_IO(0x12, 95) as _) } != 0 {
            println!(
                "note: the system did not reread the partition table for {id}; unplug and replug the stick"
            );
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use std::ffi::{CString, c_char, c_void};

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOBSDNameMatching(port: u32, options: u32, name: *const c_char) -> *mut c_void;
        fn IOServiceGetMatchingService(port: u32, matching: *mut c_void) -> u32;
        fn IORegistryEntryGetRegistryEntryID(entry: u32, id: *mut u64) -> i32;
        fn IOObjectRelease(object: u32) -> i32;
    }

    pub(super) fn registry_identity(id: &str) -> Result<String, String> {
        let name = CString::new(id).map_err(|e| e.to_string())?;
        unsafe {
            let matching = IOBSDNameMatching(0, 0, name.as_ptr());
            if !matching.is_null() {
                let entry = IOServiceGetMatchingService(0, matching);
                if entry != 0 {
                    let mut number = 0;
                    let result = IORegistryEntryGetRegistryEntryID(entry, &mut number);
                    IOObjectRelease(entry);
                    if result == 0 {
                        return Ok(number.to_string());
                    }
                }
            }
        }
        Err(format!("Cannot identify {id} in the I/O registry."))
    }

    fn field_from(info: &str, key: &str) -> String {
        info.lines()
            .find_map(|l| l.trim().strip_prefix(key)?.strip_prefix(':'))
            .map(|v| v.trim().to_string())
            .unwrap_or_default()
    }

    fn whole_disk_name(slice: &str) -> &str {
        let name = slice.trim().strip_prefix("/dev/").unwrap_or(slice.trim());
        match name.strip_prefix("disk") {
            Some(rest) => match rest.find('s') {
                Some(idx) => &name[..4 + idx],
                None => name,
            },
            None => name,
        }
    }

    fn system_disks() -> std::collections::HashSet<String> {
        let mut out = std::collections::HashSet::new();
        for mount in ["/", "/System/Volumes/Data"] {
            let Ok(info) = run("diskutil", &["info", mount]) else {
                continue;
            };
            let whole = field_from(&info, "Part of Whole");
            if !whole.is_empty() {
                if let Ok(container) = run("diskutil", &["info", &whole]) {
                    let store = field_from(&container, "APFS Physical Store");
                    if !store.is_empty() {
                        out.insert(whole_disk_name(&store).to_string());
                    }
                }
                out.insert(whole);
            }
            let store = field_from(&info, "APFS Physical Store");
            if !store.is_empty() {
                out.insert(whole_disk_name(&store).to_string());
            }
        }
        out
    }

    pub fn candidates() -> Result<Vec<Candidate>, String> {
        let list = run("diskutil", &["list", "external", "physical"])?;
        let excluded = system_disks();
        let mut sticks = Vec::new();
        for id in list
            .lines()
            .filter_map(|l| l.strip_prefix("/dev/"))
            .filter_map(|l| l.split_whitespace().next())
        {
            if excluded.contains(id) {
                continue;
            }
            let info = run("diskutil", &["info", id])?;
            let field = |key: &str| field_from(&info, key);
            if field("Protocol") != "USB"
                || field("Removable Media") != "Removable"
                || field("Device Block Size") != "512 Bytes"
            {
                continue;
            }
            let bytes: u64 = field("Disk Size")
                .split('(')
                .nth(1)
                .and_then(|s| s.split_whitespace().next())
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            if bytes == 0 {
                continue;
            }
            let Ok(identity) = registry_identity(id) else {
                continue;
            };
            sticks.push(Candidate {
                id: id.to_string(),
                model: field("Device / Media Name"),
                sectors: bytes / SECTOR,
                identity,
            });
        }
        Ok(sticks)
    }

    pub fn lock_volumes(stick: &mut Stick) -> Result<(), String> {
        let Some(id) = stick.id.clone() else {
            return Ok(());
        };
        let current = find(&id)?;
        stick.check_identity(&current.identity, current.sectors)?;
        run("diskutil", &["unmountDisk", &format!("/dev/{id}")])
            .map(|_| ())
            .map_err(|e| format!("cannot unmount the stick, close what uses it: {e}"))?;
        let file = open_rw(&device_path(&id))?;
        if registry_identity(&id)? != stick.identity {
            return Err("The selected USB stick changed while locking it.".into());
        }
        stick.file = file;
        Ok(())
    }

    pub fn refresh(_stick: &Stick) -> Result<(), String> {
        Ok(())
    }

    pub fn eject(stick: Stick) -> Result<(), String> {
        let Some(id) = stick.id.clone() else {
            return Ok(());
        };
        run("diskutil", &["eject", &format!("/dev/{id}")])
            .map(|_| ())
            .map_err(|e| format!("the stick was not ejected: {e}"))
    }

    pub fn shrink(_stick: &mut Stick, _target: &Target, _new_last: u64) -> Result<Resize, String> {
        Err(
            "shrinking a partition is not supported on macOS: free up space on the stick first"
                .into(),
        )
    }
}
