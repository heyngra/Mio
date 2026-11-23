use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::process::Command;

use super::{Candidate, Stick, Target};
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
    let candidate = find(id)?;
    let file = open_rw(&device_path(id))?;
    let label = format!("{id}: {} ({})", candidate.model, size(candidate.sectors));
    Ok(Stick {
        file,
        sectors: candidate.sectors,
        id: Some(id.to_string()),
        label,
        locks: Vec::new(),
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
            let test_disk = std::env::var("MIO_FLASH_TEST_DISK").is_ok_and(|n| n == get("NAME"));
            let usb = get("TYPE") == "disk" && get("TRAN") == "usb" && get("RM") == "1";
            if !(usb || test_disk) || bytes == 0 {
                continue;
            }
            if get("LOG-SEC") != "512" || is_system(get("NAME")) {
                continue;
            }
            sticks.push(Candidate {
                id: get("NAME").to_string(),
                model: get("MODEL").trim().to_string(),
                sectors: bytes / SECTOR,
            });
        }
        Ok(sticks)
    }

    fn mount_points(id: &str) -> Result<Vec<String>, String> {
        let out = run("lsblk", &["-n", "-r", "-o", "MOUNTPOINT", &device_path(id)])?;
        Ok(out
            .lines()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .collect())
    }

    fn is_system(id: &str) -> bool {
        mount_points(id).is_ok_and(|m| {
            m.iter()
                .any(|p| p == "/" || p == "/boot" || p == "/boot/efi")
        })
    }

    pub fn lock_volumes(stick: &mut Stick) -> Result<(), String> {
        let Some(id) = stick.id.clone() else {
            return Ok(());
        };
        for mount in mount_points(&id)? {
            run("umount", &[&mount])
                .map_err(|e| format!("cannot unmount {mount}, close what uses it: {e}"))?;
        }
        Ok(())
    }

    pub fn shrink(stick: &mut Stick, target: &Target, new_last: u64) -> Result<bool, String> {
        let id = stick.id.clone().ok_or("only a real stick can be shrunk")?;
        lock_volumes(stick)?;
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
                run("e2fsck", &["-f", "-p", &part]).map_err(fail)?;
                run("resize2fs", &[&part, &format!("{sectors}s")]).map_err(fail)?;
            }
        }
        Ok(false)
    }

    pub fn eject(stick: &mut Stick) -> Result<(), String> {
        let Some(id) = stick.id.clone() else {
            return Ok(());
        };
        lock_volumes(stick)?;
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
        let path = device_path(id);
        if run("blockdev", &["--rereadpt", &path]).is_err() && run("partprobe", &[&path]).is_err() {
            println!(
                "note: the system did not reread the partition table; unplug and replug the stick"
            );
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;

    pub fn candidates() -> Result<Vec<Candidate>, String> {
        let list = run("diskutil", &["list", "external", "physical"])?;
        let mut sticks = Vec::new();
        for id in list
            .lines()
            .filter_map(|l| l.strip_prefix("/dev/"))
            .filter_map(|l| l.split_whitespace().next())
        {
            let info = run("diskutil", &["info", id])?;
            let field = |key: &str| {
                info.lines()
                    .find_map(|l| l.trim().strip_prefix(key)?.strip_prefix(':'))
                    .map(|v| v.trim().to_string())
                    .unwrap_or_default()
            };
            if field("Protocol") != "USB" || field("Device Block Size") != "512 Bytes" {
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
            sticks.push(Candidate {
                id: id.to_string(),
                model: field("Device / Media Name"),
                sectors: bytes / SECTOR,
            });
        }
        Ok(sticks)
    }

    pub fn lock_volumes(stick: &mut Stick) -> Result<(), String> {
        let Some(id) = stick.id.clone() else {
            return Ok(());
        };
        run("diskutil", &["unmountDisk", &format!("/dev/{id}")])
            .map(|_| ())
            .map_err(|e| format!("cannot unmount the stick, close what uses it: {e}"))
    }

    pub fn refresh(_stick: &Stick) -> Result<(), String> {
        Ok(())
    }

    pub fn eject(stick: &mut Stick) -> Result<(), String> {
        let Some(id) = stick.id.clone() else {
            return Ok(());
        };
        run("diskutil", &["eject", &format!("/dev/{id}")])
            .map(|_| ())
            .map_err(|e| format!("the stick was not ejected: {e}"))
    }

    pub fn shrink(_stick: &mut Stick, _target: &Target, _new_last: u64) -> Result<bool, String> {
        Err(
            "shrinking a partition is not supported on macOS: free up space on the stick first"
                .into(),
        )
    }
}
