use anyhow::{Result, bail};
use mio_flash::gpt::{self, Entry, Table};
#[cfg(any(target_os = "linux", test))]
use mio_util::gpt::guid_string;
use serde::{Deserialize, Serialize};

use crate::privileged;
use crate::stick::Stick;

pub use mio_flash::exfat::{LABEL_MAX, allowed_in_label, clean_label};
pub use mio_flash::gpt::MEDIA_MIN;
pub use mio_flash::size;

pub const MIB: u64 = 2048;
#[cfg(target_os = "linux")]
const MARGIN: u64 = 64 * MIB;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    System,
    Data,
    MioMedia,
    External,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub min: u64,
    pub max: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub partuuid: String,
    pub name: String,
    pub label: Option<String>,
    pub role: Role,
    pub fs: Option<String>,
    pub first: u64,
    pub sectors: u64,
    pub limits: Option<Limits>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Free {
    pub first: u64,
    pub sectors: u64,
    pub room: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Map {
    pub model: String,
    pub sectors: u64,
    pub parts: Vec<Part>,
    pub free: Vec<Free>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Create {
    pub start_lba: u64,
    pub sectors: u64,
    pub label: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Rename {
    pub partuuid: String,
    pub label: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Shrink {
    pub partuuid: String,
    pub new_sectors: u64,
}

pub fn role_of(entry: &Entry, fs: Option<&str>) -> Role {
    let name = entry.name();
    if name == "data" {
        return Role::Data;
    }
    if ["ESP", "root-a", "root-b"].contains(&name.as_str()) {
        return Role::System;
    }
    if !gpt::is_plain_data(entry) {
        return Role::Other;
    }
    if entry.is_media() {
        return Role::MioMedia;
    }
    match fs {
        Some("NTFS" | "ext4") => Role::External,
        _ => Role::Other,
    }
}

pub fn free_in(table: &Table, total: u64) -> Vec<Free> {
    let reserve = gpt::headroom(table, total);
    gpt::free_spans(table, total)
        .into_iter()
        .map(|span| {
            let room = gpt::room_in(table, total, span, reserve);
            Free {
                first: span.0,
                sectors: span.1,
                room: if room < MEDIA_MIN { 0 } else { room },
            }
        })
        .collect()
}

pub fn data_max(table: &Table, total: u64, data: &Entry) -> u64 {
    let reserve = gpt::headroom(table, total).saturating_sub(gpt::data_sectors(total));
    let next = (data.last() + 1).next_multiple_of(MIB);
    let more = gpt::free_spans(table, total)
        .into_iter()
        .find(|span| span.0 == next)
        .map_or(0, |span| gpt::room_in(table, total, span, reserve));
    (data.sectors() + more) / MIB * MIB
}

#[cfg(any(target_os = "linux", test))]
fn find(table: &Table, partuuid: &str) -> Result<usize> {
    let mut found = table.entries.iter().enumerate().filter(|(_, e)| {
        e.is_used() && guid_string(&e.unique_guid()).eq_ignore_ascii_case(partuuid)
    });
    match (found.next(), found.next()) {
        (Some((index, _)), None) => Ok(index),
        _ => bail!("the partition is no longer on the stick"),
    }
}

#[cfg(any(target_os = "linux", test))]
fn only_changes(before: &Table, after: &Table, index: usize) -> Result<()> {
    let same = before.disk_guid == after.disk_guid
        && before.entries.len() == after.entries.len()
        && before
            .entries
            .iter()
            .zip(&after.entries)
            .enumerate()
            .all(|(i, (a, b))| i == index || a == b);
    if !same {
        bail!("the change would touch another partition");
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn sized(entry: &Entry, new_sectors: u64) -> Result<u64> {
    if new_sectors == 0 || !new_sectors.is_multiple_of(MIB) {
        bail!("not a partition size");
    }
    entry
        .first()
        .checked_add(new_sectors - 1)
        .ok_or_else(|| anyhow::anyhow!("not a partition size"))
}

#[cfg(any(target_os = "linux", test))]
fn number_in(text: &str, after: &str) -> Option<u64> {
    let rest = text.split_once(after)?.1.trim_start();
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

macro_rules! asked {
    ($op:expr, $args:expr, $here:expr) => {{
        if mio_helper::remote() {
            return mio_helper::call($op, &$args);
        }
        $here
    }};
}

pub fn inspect() -> Result<Map> {
    asked!(privileged::PARTITIONS_INSPECT, (), inspect_here())
}

pub fn create_media(start_lba: u64, sectors: u64, label: &str) -> Result<()> {
    asked!(
        privileged::PARTITIONS_CREATE,
        Create {
            start_lba,
            sectors,
            label: label.to_owned(),
        },
        create_media_here(start_lba, sectors, label)
    )
}

pub fn delete_media(partuuid: &str) -> Result<()> {
    asked!(
        privileged::PARTITIONS_DELETE,
        partuuid,
        delete_media_here(partuuid)
    )
}

pub fn rename_media(partuuid: &str, label: &str) -> Result<()> {
    asked!(
        privileged::PARTITIONS_RENAME,
        Rename {
            partuuid: partuuid.to_owned(),
            label: label.to_owned(),
        },
        rename_media_here(partuuid, label)
    )
}

pub fn shrink_limits(partuuid: &str) -> Result<Limits> {
    asked!(
        privileged::PARTITIONS_LIMITS,
        partuuid,
        shrink_limits_here(partuuid)
    )
}

pub fn shrink_external(partuuid: &str, new_sectors: u64) -> Result<()> {
    asked!(
        privileged::PARTITIONS_SHRINK,
        Shrink {
            partuuid: partuuid.to_owned(),
            new_sectors,
        },
        shrink_external_here(partuuid, new_sectors)
    )
}

pub fn resize_data(new_sectors: u64) -> Result<Stick> {
    asked!(
        privileged::PARTITIONS_RESIZE_DATA,
        new_sectors,
        resize_data_here(new_sectors, &privileged::known_salt()?)
    )
}

#[cfg(target_os = "linux")]
pub use linux::changing;
#[cfg(target_os = "linux")]
pub(crate) use linux::{
    create_media_here, delete_media_here, inspect_here, rename_media_here, resize_data_here,
    shrink_external_here, shrink_limits_here,
};

#[cfg(not(target_os = "linux"))]
mod other {
    use super::*;

    const ONLY_IMAGE: &str = "partitions can only be changed on the Mio image";

    pub fn changing() -> bool {
        false
    }

    pub(crate) fn inspect_here() -> Result<Map> {
        bail!(ONLY_IMAGE)
    }

    pub(crate) fn create_media_here(_start: u64, _sectors: u64, _label: &str) -> Result<()> {
        bail!(ONLY_IMAGE)
    }

    pub(crate) fn delete_media_here(_partuuid: &str) -> Result<()> {
        bail!(ONLY_IMAGE)
    }

    pub(crate) fn rename_media_here(_partuuid: &str, _label: &str) -> Result<()> {
        bail!(ONLY_IMAGE)
    }

    pub(crate) fn shrink_limits_here(_partuuid: &str) -> Result<Limits> {
        bail!(ONLY_IMAGE)
    }

    pub(crate) fn shrink_external_here(_partuuid: &str, _new_sectors: u64) -> Result<()> {
        bail!(ONLY_IMAGE)
    }

    pub(crate) fn resize_data_here(_new_sectors: u64, _salt: &[u8]) -> Result<Stick> {
        bail!(ONLY_IMAGE)
    }
}
#[cfg(not(target_os = "linux"))]
pub use other::changing;
#[cfg(not(target_os = "linux"))]
pub(crate) use other::{
    create_media_here, delete_media_here, inspect_here, rename_media_here, resize_data_here,
    shrink_external_here, shrink_limits_here,
};

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::{self, File, OpenOptions};
    use std::io::{Seek, SeekFrom};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::FileExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use anyhow::Context;
    use mio_flash::{exfat, shrink};

    use super::*;
    use crate::stick::{self, STICK_MOUNT};

    const ESP_LOCK: &str = "/run/mio/esp.lock";
    const DRIVES: &str = "/run/mio/mnt";
    const BLKFLSBUF: libc::Ioctl = 0x1261;
    const BLKPG: libc::Ioctl = 0x1269;
    const BLKPG_RESIZE_PARTITION: i32 = 3;

    #[repr(C)]
    struct BlkpgPartition {
        start: i64,
        length: i64,
        pno: i32,
        devname: [u8; 64],
        volname: [u8; 64],
    }

    #[repr(C)]
    struct BlkpgArg {
        op: i32,
        flags: i32,
        datalen: i32,
        data: *mut BlkpgPartition,
    }

    static CHANGING: AtomicBool = AtomicBool::new(false);

    pub fn changing() -> bool {
        CHANGING.load(Ordering::Acquire)
    }

    struct Changing;

    impl Changing {
        fn start() -> Result<Self> {
            if CHANGING.swap(true, Ordering::AcqRel) {
                bail!("another partition change is still running");
            }
            Ok(Self)
        }
    }

    impl Drop for Changing {
        fn drop(&mut self) {
            CHANGING.store(false, Ordering::Release);
        }
    }

    pub(super) struct Disk {
        pub(super) name: String,
        pub(super) seq: String,
        pub(super) total: u64,
        pub(super) file: File,
        pub(super) mount: PathBuf,
    }

    struct Guard {
        _inhibit: crate::power::Inhibitor,
        _esp: File,
        _changing: Changing,
    }

    fn e(text: String) -> anyhow::Error {
        anyhow::anyhow!(text)
    }

    fn sys(name: &str, file: &str) -> Option<String> {
        let text = fs::read_to_string(Path::new("/sys/class/block").join(name).join(file)).ok()?;
        Some(text.trim().to_owned())
    }

    fn sys_number(name: &str, file: &str) -> Option<u64> {
        sys(name, file)?.parse().ok()
    }

    fn try_lock(file: &File) -> bool {
        (0..30).any(|attempt| {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(100));
            }
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
        })
    }

    fn boot_name() -> Result<String> {
        if stick::is_ventoy() {
            bail!("a Ventoy stick is managed by Ventoy");
        }
        let boot = mio_util::block::boot_partition()
            .context("the stick Mio started from is not connected")?;
        let boot = boot
            .file_name()
            .and_then(|n| n.to_str())
            .context("the stick Mio started from has no name")?;
        mio_util::block::parent_disk(boot).context("the running system is not on a partition")
    }

    fn guard() -> Result<Guard> {
        if stick::running_from_stick() {
            bail!("Mio is running from the stick, so its partitions cannot be changed");
        }
        let changing = Changing::start()?;
        let esp = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(ESP_LOCK)?;
        if !try_lock(&esp) {
            bail!("an update is running; try again when it is done");
        }
        Ok(Guard {
            _inhibit: crate::power::inhibit_here(crate::power::Inhibit::Update)?,
            _esp: esp,
            _changing: changing,
        })
    }

    fn output(program: &str, args: &[&str]) -> Result<Output> {
        Command::new(program)
            .env("LC_ALL", "C.UTF-8")
            .args(args)
            .output()
            .with_context(|| format!("cannot run {program}"))
    }

    fn said(out: &Output) -> String {
        let text = |bytes: &[u8]| {
            String::from_utf8_lossy(bytes)
                .lines()
                .map(str::trim)
                .rfind(|l| !l.is_empty())
                .map(str::to_owned)
        };
        text(&out.stderr)
            .or_else(|| text(&out.stdout))
            .unwrap_or_else(|| out.status.to_string())
    }

    fn run(program: &str, args: &[&str]) -> Result<String> {
        let out = output(program, args)?;
        if !out.status.success() {
            bail!("{program} failed: {}", said(&out));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn check_ext(device: &str) -> Result<()> {
        let out = output("e2fsck", &["-f", "-p", device])?;
        if !matches!(out.status.code(), Some(0 | 1)) {
            bail!("the filesystem check failed: {}", said(&out));
        }
        Ok(())
    }

    fn mounts_of(device: &str) -> Vec<PathBuf> {
        mio_util::mountinfo::read()
            .iter()
            .filter(|m| {
                m.source == device
                    || fs::canonicalize(&m.source).is_ok_and(|real| real == Path::new(device))
            })
            .map(|m| PathBuf::from(&m.point))
            .collect()
    }

    fn unmount(mount: &Path) -> Result<()> {
        let mut last = String::new();
        for attempt in 0..12 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(250));
            }
            let out = Command::new("umount").arg(mount).output()?;
            if out.status.success() {
                return Ok(());
            }
            last = said(&out);
        }
        eprintln!("mio: cannot unmount {}: {last}", mount.display());
        bail!("the partition is in use; stop what is using it and try again")
    }

    fn release(device: &str) -> Result<()> {
        let mounts = mounts_of(device);
        if let Some(other) = mounts
            .iter()
            .find(|m| m.parent() != Some(Path::new(DRIVES)))
        {
            bail!("the partition is in use at {}", other.display());
        }
        for mount in mounts {
            unmount(&mount)?;
            let _ = fs::remove_dir(&mount);
        }
        Ok(())
    }

    fn ext_minimum(device: &str) -> Result<u64> {
        let said = run("resize2fs", &["-P", device])?;
        let blocks = number_in(&said, "Estimated minimum size of the filesystem:")
            .context("resize2fs did not name a minimum size")?;
        let mut log = [0; 4];
        File::open(device)?.read_exact_at(&mut log, 1024 + 24)?;
        let log = u32::from_le_bytes(log);
        if log > 6 {
            bail!("the filesystem has an unknown block size");
        }
        Ok(blocks.saturating_mul(2 << log))
    }

    fn ntfs_minimum(device: &str) -> Result<u64> {
        let said = run(
            "ntfsresize",
            &["--info", "--no-progress-bar", "--force", device],
        )?;
        let bytes = number_in(&said, "You might resize at")
            .context("this partition has no space that can be freed")?;
        Ok(bytes.div_ceil(512))
    }

    fn with_margin(minimum: u64) -> u64 {
        minimum.saturating_add(MARGIN).next_multiple_of(MIB)
    }

    impl Disk {
        fn boot(write: bool) -> Result<Self> {
            let name = boot_name()?;
            let disk = Self::open(&name, Path::new(STICK_MOUNT), write)?;
            if boot_name()? != name {
                bail!("the stick was reconnected; try again");
            }
            Ok(disk)
        }

        pub(super) fn open(name: &str, mount: &Path, write: bool) -> Result<Self> {
            let seq = sys(name, "diskseq").context("the stick cannot be identified")?;
            if sys(name, "queue/logical_block_size").as_deref() != Some("512") {
                bail!("the stick does not use 512-byte sectors");
            }
            let mut file = OpenOptions::new()
                .read(true)
                .write(write)
                .open(Path::new("/dev").join(name))
                .context("cannot open the stick")?;
            if write && !try_lock(&file) {
                bail!("another program is using the stick");
            }
            if unsafe { libc::ioctl(file.as_raw_fd(), BLKFLSBUF, 0) } != 0 {
                return Err(std::io::Error::last_os_error()).context("cannot read the stick");
            }
            let total = file.seek(SeekFrom::End(0))? / 512;
            let disk = Self {
                name: name.to_owned(),
                seq,
                total,
                file,
                mount: mount.to_path_buf(),
            };
            disk.same()?;
            Ok(disk)
        }

        fn same(&self) -> Result<()> {
            if sys(&self.name, "diskseq").as_deref() != Some(self.seq.as_str()) {
                bail!("the stick was removed");
            }
            Ok(())
        }

        pub(super) fn table(&mut self) -> Result<Table> {
            gpt::read_installed(&mut self.file, self.total).map_err(e)
        }

        fn part_name(&self, index: usize) -> String {
            mio_util::block::partition_path(&self.name, index + 1)
        }

        fn device(&self, table: &Table, index: usize) -> Result<String> {
            let name = self.part_name(index);
            let entry = &table.entries[index];
            let span = (sys_number(&name, "start"), sys_number(&name, "size"));
            if span != (Some(entry.first()), Some(entry.sectors())) {
                bail!("the system sees another partition table; restart and try again");
            }
            Ok(format!("/dev/{name}"))
        }

        fn data(&self, table: &Table) -> Result<(usize, String)> {
            let point = self.mount.to_str().context("no mount folder")?;
            let mounts = mio_util::mountinfo::read();
            let source = mio_util::mountinfo::source_of(&mounts, point)
                .context("the stick is not connected")?;
            let source = fs::canonicalize(source)?;
            for (index, entry) in table.entries.iter().enumerate() {
                if entry.is_used() && role_of(entry, None) == Role::Data {
                    let device = self.device(table, index)?;
                    if Path::new(&device) == source {
                        return Ok((index, device));
                    }
                }
            }
            bail!("the saved data is not on this stick")
        }

        fn fs(&mut self, entry: &Entry) -> Option<&'static str> {
            shrink::probe(&mut self.file, entry.first())
        }

        fn role(&mut self, entry: &Entry) -> Role {
            let fs = self.fs(entry);
            role_of(entry, fs)
        }

        fn write(&mut self, table: &Table) -> Result<()> {
            self.same()?;
            let mut writes: Vec<_> = gpt::encode(table, self.total)
                .into_iter()
                .filter(|(lba, _)| *lba != 0)
                .collect();
            writes.sort_by_key(|(lba, _)| *lba);
            let backup = writes.split_off(2);
            for copy in [&writes, &backup] {
                self.same()?;
                for (lba, bytes) in copy {
                    gpt::write_sectors(&mut self.file, *lba, bytes)?;
                }
                self.file.sync_all()?;
            }
            if self.table()? != *table {
                bail!("the partition table did not read back as written");
            }
            Ok(())
        }

        fn change(&mut self, before: &Table, after: &Table, index: usize) -> Result<()> {
            only_changes(before, after, index)?;
            if let Err(error) = self.write(after) {
                if let Err(undo) = self.write(before) {
                    eprintln!("mio: cannot put the partition table back: {undo:#}");
                }
                return Err(error.context("the partition table could not be written"));
            }
            Ok(())
        }

        fn partx(&self, action: &str, index: usize) -> Result<()> {
            let nr = (index + 1).to_string();
            run(
                "partx",
                &[action, "--nr", &nr, &format!("/dev/{}", self.name)],
            )?;
            Ok(())
        }

        fn resized(&self, table: &Table, index: usize) -> Result<()> {
            let entry = &table.entries[index];
            let bytes = |sectors: u64| i64::try_from(sectors * 512);
            let mut part = BlkpgPartition {
                start: bytes(entry.first())?,
                length: bytes(entry.sectors())?,
                pno: i32::try_from(index + 1)?,
                devname: [0; 64],
                volname: [0; 64],
            };
            let mut arg = BlkpgArg {
                op: BLKPG_RESIZE_PARTITION,
                flags: 0,
                datalen: i32::try_from(size_of::<BlkpgPartition>())?,
                data: &raw mut part,
            };
            if unsafe { libc::ioctl(self.file.as_raw_fd(), BLKPG, &raw mut arg) } != 0 {
                return Err(std::io::Error::last_os_error())
                    .context("the system did not take the new size; restart Mio");
            }
            Ok(())
        }

        fn wait_for(&self, table: &Table, index: usize) -> Result<String> {
            for _ in 0..30 {
                if let Ok(device) = self.device(table, index)
                    && Path::new(&device).exists()
                {
                    return Ok(device);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            bail!("the partition was changed, but the system did not pick it up; restart Mio")
        }

        pub(super) fn map(&mut self) -> Result<Map> {
            let table = self.table()?;
            let data = self.data(&table).ok();
            let mut parts = Vec::new();
            for (index, entry) in table.entries.iter().enumerate() {
                if !entry.is_used() {
                    continue;
                }
                let fs = self.fs(entry);
                let role = role_of(entry, fs);
                let file = &mut self.file;
                let label = (role == Role::MioMedia)
                    .then(|| {
                        exfat::read_label(|lba, count| {
                            gpt::read_sectors(file, entry.first() + lba, count).ok()
                        })
                    })
                    .flatten();
                let limits = data
                    .as_ref()
                    .filter(|(at, _)| *at == index)
                    .and_then(|(_, device)| self.data_limits(&table, entry, device).ok());
                parts.push(Part {
                    partuuid: guid_string(&entry.unique_guid()),
                    name: entry.name(),
                    label,
                    role,
                    fs: fs.map(str::to_owned),
                    first: entry.first(),
                    sectors: entry.sectors(),
                    limits,
                });
            }
            parts.sort_by_key(|p| p.first);
            let vendor = sys(&self.name, "device/vendor").unwrap_or_default();
            let model = sys(&self.name, "device/model").unwrap_or_default();
            let model = if model.starts_with(&vendor) {
                model
            } else {
                format!("{vendor} {model}").trim().to_owned()
            };
            Ok(Map {
                model,
                sectors: self.total,
                parts,
                free: free_in(&table, self.total),
            })
        }

        fn data_limits(&self, table: &Table, entry: &Entry, device: &str) -> Result<Limits> {
            let now = entry.sectors() / MIB * MIB;
            Ok(Limits {
                min: with_margin(ext_minimum(device)?)
                    .max(gpt::data_sectors(self.total))
                    .min(now),
                max: data_max(table, self.total, entry),
            })
        }

        pub(super) fn create(&mut self, start: u64, sectors: u64, label: &str) -> Result<()> {
            let label = exfat::clean_label(label).map_err(|e| anyhow::anyhow!(e))?;
            let before = self.table()?;
            self.data(&before)?;
            let fits = free_in(&before, self.total)
                .iter()
                .any(|free| free.first == start && sectors >= MEDIA_MIN && sectors <= free.room);
            if !fits {
                bail!("there is not enough free space on the stick");
            }
            let mut after = before.clone();
            let guid = mio_flash::random_guid().map_err(e)?;
            gpt::add_media(&mut after, guid, start, sectors).map_err(e)?;
            let index = find(&after, &guid_string(&guid))?;
            if before.entries[index].is_used()
                || Path::new("/dev").join(self.part_name(index)).exists()
            {
                bail!("the partition number is still in use; restart and try again");
            }
            let serial = guid[..4].try_into().map(u32::from_le_bytes)?;
            let head = exfat::metadata(start, sectors, &label, serial).map_err(e)?;
            self.same()?;
            gpt::write_sectors(
                &mut self.file,
                start + sectors - MIB,
                &vec![0; (MIB * 512) as usize],
            )?;
            gpt::write_sectors(&mut self.file, start, &head)?;
            self.file.sync_all()?;
            let written = gpt::read_sectors(&mut self.file, start, head.len() as u64 / 512);
            if written.map_err(e)? != head {
                bail!("the new partition did not read back as written");
            }
            self.change(&before, &after, index)?;
            self.partx("-a", index)?;
            self.wait_for(&after, index)?;
            Ok(())
        }

        fn media(&mut self, table: &Table, partuuid: &str) -> Result<(usize, String)> {
            let index = find(table, partuuid)?;
            let entry = &table.entries[index];
            if self.role(entry) != Role::MioMedia || !entry.is_media() {
                bail!("only an anime partition made by Mio can be changed");
            }
            let device = self.device(table, index)?;
            Ok((index, device))
        }

        pub(super) fn delete(&mut self, partuuid: &str) -> Result<()> {
            let before = self.table()?;
            self.data(&before)?;
            let (index, device) = self.media(&before, partuuid)?;
            let first = before.entries[index].first();
            release(&device)?;
            let mut after = before.clone();
            gpt::remove_media(&mut after, index).map_err(e)?;
            self.partx("-d", index)
                .context("the partition is in use; stop what is using it and try again")?;
            if let Err(error) = self.change(&before, &after, index) {
                let _ = self.partx("-a", index);
                return Err(error);
            }
            self.same()?;
            gpt::write_sectors(&mut self.file, first, &vec![0; (MIB * 512) as usize])?;
            self.file.sync_all()?;
            Ok(())
        }

        pub(super) fn rename(&mut self, partuuid: &str, label: &str) -> Result<()> {
            let label = exfat::clean_label(label).map_err(|e| anyhow::anyhow!(e))?;
            let table = self.table()?;
            let (_, device) = self.media(&table, partuuid)?;
            release(&device)?;
            self.same()?;
            run("tune.exfat", &["-L", &label, &device])?;
            File::open(&device)?.sync_all()?;
            Ok(())
        }

        fn external(
            &mut self,
            table: &Table,
            partuuid: &str,
        ) -> Result<(usize, String, &'static str)> {
            let index = find(table, partuuid)?;
            let entry = &table.entries[index];
            let fs = self.fs(entry);
            if role_of(entry, fs) != Role::External || !gpt::is_plain_data(entry) {
                bail!("this partition cannot be made smaller by Mio");
            }
            let device = self.device(table, index)?;
            Ok((index, device, fs.context("no filesystem")?))
        }

        pub(super) fn limits(&mut self, partuuid: &str) -> Result<Limits> {
            let table = self.table()?;
            let (index, device, fs) = self.external(&table, partuuid)?;
            release(&device)?;
            let minimum = match fs {
                "NTFS" => ntfs_minimum(&device)?,
                _ => ext_minimum(&device)?,
            };
            let now = table.entries[index].sectors() / MIB * MIB;
            Ok(Limits {
                min: with_margin(minimum).min(now),
                max: now,
            })
        }

        pub(super) fn shrink(&mut self, partuuid: &str, new_sectors: u64) -> Result<()> {
            let before = self.table()?;
            self.data(&before)?;
            let limits = self.limits(partuuid)?;
            let (index, device, fs) = self.external(&before, partuuid)?;
            let entry = &before.entries[index];
            let last = sized(entry, new_sectors)?;
            if new_sectors < limits.min || last >= entry.last() {
                bail!("the partition cannot be made that small");
            }
            self.same()?;
            let bytes = (new_sectors * 512).to_string();
            if fs == "NTFS" {
                run(
                    "ntfsresize",
                    &[
                        "--no-action",
                        "--no-progress-bar",
                        "--size",
                        &bytes,
                        &device,
                    ],
                )?;
                self.same()?;
                run(
                    "ntfsresize",
                    &["--force", "--no-progress-bar", "--size", &bytes, &device],
                )?;
            } else {
                check_ext(&device)?;
                self.same()?;
                run("resize2fs", &[&device, &format!("{}K", new_sectors / 2)])?;
            }
            File::open(&device)?.sync_all()?;
            let after = gpt::with_last(&before, index, last);
            if let Err(error) = self.change(&before, &after, index) {
                let regrown = if fs == "NTFS" {
                    run("ntfsresize", &["--force", "--no-progress-bar", &device])
                } else {
                    run("resize2fs", &[&device])
                };
                if let Err(undo) = regrown {
                    eprintln!("mio: cannot grow {device} back: {undo:#}");
                }
                return Err(error);
            }
            self.resized(&after, index)?;
            self.wait_for(&after, index)?;
            Ok(())
        }

        pub(super) fn grow_data(&mut self, new_sectors: u64) -> Result<()> {
            let before = self.table()?;
            let (index, device) = self.data(&before)?;
            let entry = &before.entries[index];
            let last = sized(entry, new_sectors)?;
            if new_sectors > data_max(&before, self.total, entry) || last <= entry.last() {
                bail!("there is not enough free space next to the saved data");
            }
            let after = gpt::with_last(&before, index, last);
            self.change(&before, &after, index)?;
            self.resized(&after, index)?;
            self.wait_for(&after, index)?;
            run("resize2fs", &[&device])?;
            Ok(())
        }

        pub(super) fn shrink_data<T>(
            &mut self,
            new_sectors: u64,
            remount: impl Fn(&str) -> Result<T>,
        ) -> Result<T> {
            let before = self.table()?;
            let (index, device) = self.data(&before)?;
            let entry = before.entries[index].clone();
            let last = sized(&entry, new_sectors)?;
            let limits = self.data_limits(&before, &entry, &device)?;
            if new_sectors < limits.min || last >= entry.last() {
                bail!("the saved data does not fit in that size");
            }
            let mount = self.mount.clone();
            unsafe { libc::sync() };
            unmount(&mount)?;
            let shrunk = self.shrink_unmounted_data(&before, index, &device, new_sectors);
            if shrunk.is_err() {
                let _ = output("resize2fs", &[&device]);
            }
            let name = self.part_name(index);
            let mounted = remount(&name).or_else(|_| {
                std::thread::sleep(Duration::from_secs(1));
                remount(&name)
            });
            shrunk?;
            mounted.context("the saved data was resized but could not be opened again; restart Mio")
        }

        fn shrink_unmounted_data(
            &mut self,
            before: &Table,
            index: usize,
            device: &str,
            new_sectors: u64,
        ) -> Result<()> {
            if !mounts_of(device).is_empty() {
                bail!("the saved data is still in use");
            }
            self.same()?;
            check_ext(device)?;
            let entry = &before.entries[index];
            if new_sectors < with_margin(ext_minimum(device)?) {
                bail!("the saved data does not fit in that size");
            }
            self.same()?;
            run("resize2fs", &[device, &format!("{}K", new_sectors / 2)])?;
            File::open(device)?.sync_all()?;
            let after = gpt::with_last(before, index, sized(entry, new_sectors)?);
            self.change(before, &after, index)?;
            self.resized(&after, index)?;
            self.wait_for(&after, index)?;
            check_ext(device)
        }
    }

    fn settle() {
        let _ = Command::new("udevadm")
            .args(["settle", "--timeout=5"])
            .status();
    }

    fn refresh_links(disk: &str) {
        let Ok(entries) = fs::read_dir(Path::new("/sys/class/block").join(disk)) else {
            return;
        };
        let parts = entries
            .flatten()
            .filter(|e| e.path().join("partition").exists())
            .map(|e| Path::new("/dev").join(e.file_name()));
        let _ = Command::new("udevadm")
            .args(["trigger", "--action=change", "--settle"])
            .args(parts)
            .status();
    }

    fn mutate<T>(work: impl FnOnce(&mut Disk) -> Result<T>) -> Result<T> {
        let _guard = guard()?;
        let _op = stick::operation();
        settle();
        let mut disk = Disk::boot(true)?;
        let done = work(&mut disk);
        let name = disk.name.clone();
        drop(disk);
        settle();
        refresh_links(&name);
        done
    }

    pub(crate) fn inspect_here() -> Result<Map> {
        Disk::boot(false)?.map()
    }

    pub(crate) fn create_media_here(start: u64, sectors: u64, label: &str) -> Result<()> {
        mutate(|disk| disk.create(start, sectors, label))
    }

    pub(crate) fn delete_media_here(partuuid: &str) -> Result<()> {
        mutate(|disk| disk.delete(partuuid))
    }

    pub(crate) fn rename_media_here(partuuid: &str, label: &str) -> Result<()> {
        mutate(|disk| disk.rename(partuuid, label))
    }

    pub(crate) fn shrink_limits_here(partuuid: &str) -> Result<Limits> {
        mutate(|disk| disk.limits(partuuid))
    }

    pub(crate) fn shrink_external_here(partuuid: &str, new_sectors: u64) -> Result<()> {
        mutate(|disk| disk.shrink(partuuid, new_sectors))
    }

    pub(crate) fn resize_data_here(new_sectors: u64, salt: &[u8]) -> Result<Stick> {
        mutate(|disk| {
            let table = disk.table()?;
            let (index, _) = disk.data(&table)?;
            if new_sectors > table.entries[index].sectors() {
                disk.grow_data(new_sectors)?;
                return Stick::find(Path::new(STICK_MOUNT)).context("the stick was removed");
            }
            disk.shrink_data(new_sectors, |name| {
                stick::remount_locked(name, Path::new(STICK_MOUNT), salt, true)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use mio_flash::gpt::data_table;

    use super::*;

    const GIB: u64 = 1024 * MIB;

    fn laid(parts: &[(&str, u64, u64)]) -> Table {
        let spans: Vec<_> = parts
            .iter()
            .map(|&(name, first, sectors)| (name, first, first + sectors - 1))
            .collect();
        data_table(&spans)
    }

    fn stick() -> Table {
        laid(&[
            ("ESP", MIB, 256 * MIB),
            ("root-a", 257 * MIB, GIB),
            ("data", 2 * GIB, GIB),
            ("mio-media", 4 * GIB, 8 * GIB),
            ("Movies", 13 * GIB, 4 * GIB),
        ])
    }

    fn entry<'a>(table: &'a Table, name: &str) -> &'a Entry {
        table.used().find(|e| e.name() == name).unwrap()
    }

    #[test]
    fn roles_keep_foreign_partitions_apart() {
        let table = stick();
        let role = |name, fs| role_of(entry(&table, name), fs);
        assert_eq!(role("ESP", Some("FAT32")), Role::System);
        assert_eq!(role("root-a", None), Role::System);
        assert_eq!(role("data", Some("ext4")), Role::Data);
        assert_eq!(role("mio-media", Some("exFAT")), Role::MioMedia);
        assert_eq!(role("Movies", Some("NTFS")), Role::External);
        assert_eq!(role("Movies", Some("exFAT")), Role::Other);
        assert_eq!(role("Movies", None), Role::Other);
    }

    #[test]
    fn a_change_to_a_second_partition_is_refused() {
        let table = stick();
        let at = |name: &str| table.entries.iter().position(|e| e.name() == name).unwrap();
        let moved = gpt::with_last(&table, at("Movies"), 15 * GIB - 1);
        assert!(only_changes(&table, &moved, at("Movies")).is_ok());
        assert!(only_changes(&table, &moved, at("mio-media")).is_err());
        let mut gone = table.clone();
        assert!(gpt::remove_media(&mut gone, at("Movies")).is_err());
        assert!(gpt::remove_media(&mut gone, at("data")).is_err());
        assert!(gpt::remove_media(&mut gone, at("mio-media")).is_ok());
    }

    #[test]
    fn the_saved_data_grows_only_into_the_space_after_it() {
        let table = stick();
        assert_eq!(data_max(&table, 32 * GIB, entry(&table, "data")), 2 * GIB);
        let tail = laid(&[("root-a", MIB, GIB), ("data", 2 * GIB, GIB)]);
        let max = data_max(&tail, 32 * GIB, entry(&tail, "data"));
        assert!(max > 27 * GIB && max < 29 * GIB, "{}", max / MIB);
    }

    #[test]
    fn small_gaps_have_no_room_for_a_partition() {
        let free = free_in(&stick(), 64 * GIB);
        let at = |first| free.iter().find(|f| f.first == first).unwrap();
        assert_eq!(at(3 * GIB).room, GIB);
        assert!(at(17 * GIB).room < at(17 * GIB).sectors);
        let gap = laid(&[("ESP", MIB, 256 * MIB), ("root-a", 300 * MIB, GIB)]);
        assert_eq!(free_in(&gap, 64 * GIB)[0].room, 0);
    }

    #[test]
    fn partitions_are_found_by_a_unique_guid() {
        let table = stick();
        let uuid = guid_string(&entry(&table, "Movies").unique_guid());
        assert_eq!(uuid.len(), 36);
        assert_eq!(table.entries[find(&table, &uuid).unwrap()].name(), "Movies");
        assert!(find(&table, "00000000-0000-0000-0000-000000000000").is_err());
        assert!(sized(entry(&table, "Movies"), 1000).is_err());
        assert!(sized(entry(&table, "Movies"), 0).is_err());
        assert!(sized(entry(&table, "Movies"), u64::MAX / MIB * MIB).is_err());
    }

    #[test]
    fn tool_output_is_read() {
        let ntfs = "You might resize at 314572800 bytes or 315 MB (freeing 100 MB).";
        assert_eq!(number_in(ntfs, "You might resize at"), Some(314_572_800));
        assert_eq!(number_in("nothing", "You might resize at"), None);
    }

    #[cfg(target_os = "linux")]
    mod loop_device {
        use std::fs;
        use std::path::{Path, PathBuf};
        use std::process::Command;

        use super::super::linux::Disk;
        use super::*;

        fn sh(line: &str) -> String {
            let out = Command::new("bash").args(["-ec", line]).output().unwrap();
            assert!(
                out.status.success(),
                "{line}: {}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        }

        struct Loop {
            name: String,
            dir: PathBuf,
        }

        impl Loop {
            fn mount(&self, nr: u32, at: &str) -> String {
                let point = self.dir.join(at);
                fs::create_dir_all(&point).unwrap();
                sh(&format!(
                    "mount /dev/{}p{nr} {}",
                    self.name,
                    point.display()
                ));
                point.display().to_string()
            }

            fn sums(&self, nr: u32) -> String {
                let at = self.mount(nr, "check");
                let sums = sh(&format!("cd {at} && sha256sum *.bin"));
                sh(&format!("umount {at}"));
                sums
            }
        }

        impl Drop for Loop {
            fn drop(&mut self) {
                let dir = self.dir.display();
                let _ = Command::new("bash")
                    .args([
                        "-c",
                        &format!(
                            "umount {dir}/stick {dir}/check; losetup -d /dev/{}; rm -r {dir}",
                            self.name
                        ),
                    ])
                    .output();
            }
        }

        #[test]
        fn partitions_change_without_touching_their_neighbours() {
            if std::env::var_os("MIO_LOOP_TEST").is_none() {
                return;
            }
            let dir = PathBuf::from(format!("/var/tmp/mio-parts-{}", std::process::id()));
            fs::create_dir_all(dir.join("stick")).unwrap();
            let image = dir.join("stick.img");
            let total = 16 * GIB;
            let mut file = fs::File::create_new(&image).unwrap();
            file.set_len(total * 512).unwrap();
            let table = laid(&[
                ("ESP", MIB, 32 * MIB),
                ("root-a", 40 * MIB, 100 * MIB),
                ("data", 200 * MIB, 2 * GIB),
                ("Windows", 5 * GIB, 600 * MIB),
                ("Linux", 6 * GIB, 600 * MIB),
            ]);
            for (lba, bytes) in gpt::encode(&table, total) {
                gpt::write_sectors(&mut file, lba, &bytes).unwrap();
            }
            drop(file);
            let device = sh(&format!("losetup -fP --show {}", image.display()));
            let stick = Loop {
                name: device.trim_start_matches("/dev/").to_owned(),
                dir: dir.clone(),
            };
            sh(&format!(
                "mkfs.vfat {device}p1; head -c 100M /dev/urandom > {device}p2; \
                 mkfs.ext4 -q {device}p3; mkfs.ntfs -Q -F {device}p4; mkfs.ext4 -q {device}p5"
            ));
            for nr in [3, 4, 5] {
                let at = stick.mount(nr, "check");
                sh(&format!(
                    "cd {at}; for i in 1 2 3; do head -c 20M /dev/urandom > $i.bin; done; \
                     head -c 200M /dev/urandom > gap; cp 1.bin 4.bin; rm gap; cd /; umount {at}"
                ));
            }
            let raw = || {
                sh(&format!(
                    "blockdev --flushbufs {device}; sha256sum < {device}p1; sha256sum < {device}p2"
                ))
            };
            let system = raw();
            let sums: Vec<_> = [3, 4, 5].map(|nr| stick.sums(nr)).into();
            let mount = dir.join("stick");
            stick.mount(3, "stick");
            let made = |nr: u32| {
                use std::os::linux::fs::MetadataExt;
                fs::metadata(format!("/sys/class/block/{}p{nr}", stick.name))
                    .unwrap()
                    .st_ino()
            };
            let kept = [3, 4, 5].map(made);
            let open = || Disk::open(&stick.name, &mount, true).unwrap();
            let map = || open().map().unwrap();
            let named = |name: &str| map().parts.into_iter().find(|p| p.name == name);

            let before = map();
            assert_eq!(before.parts.len(), 5);
            let data = named("data").unwrap();
            let limits = data.limits.unwrap();
            assert!(limits.min < 2 * GIB && limits.max > 4 * GIB, "{limits:?}");

            let tail = before.free.last().unwrap().clone();
            open().create(tail.first, GIB, "Filmy żółć").unwrap();
            let media = named("mio-media").unwrap();
            assert_eq!(media.label.as_deref(), Some("Filmy żółć"));
            sh(&format!("fsck.exfat -n {device}p6"));
            let at = stick.mount(6, "check");
            sh(&format!(
                "cp {}/1.bin {at}/film.mkv; umount {at}",
                mount.display()
            ));
            assert!(open().create(tail.first, GIB, "Twice").is_err());

            open().rename(&media.partuuid, "Seriale").unwrap();
            assert_eq!(
                named("mio-media").unwrap().label.as_deref(),
                Some("Seriale")
            );
            sh(&format!("fsck.exfat -n {device}p6"));

            for name in ["ESP", "root-a", "data", "Windows", "Linux"] {
                let uuid = named(name).unwrap().partuuid;
                assert!(open().delete(&uuid).is_err(), "{name}");
                assert!(open().rename(&uuid, "X").is_err(), "{name}");
            }
            for name in ["ESP", "root-a", "data", "mio-media"] {
                let uuid = named(name).unwrap().partuuid;
                assert!(open().shrink(&uuid, 64 * MIB).is_err(), "{name}");
            }

            for (name, nr) in [("Windows", 4), ("Linux", 5)] {
                let uuid = named(name).unwrap().partuuid;
                let limits = open().limits(&uuid).unwrap();
                assert!(limits.min < 500 * MIB, "{name} {limits:?}");
                assert!(open().shrink(&uuid, limits.min - MIB).is_err());
                open().shrink(&uuid, limits.min).unwrap();
                assert_eq!(named(name).unwrap().sectors, limits.min);
                assert_eq!(
                    sh(&format!("blockdev --getsz {device}p{nr}")),
                    limits.min.to_string()
                );
            }

            open().grow_data(3 * GIB).unwrap();
            assert_eq!(named("data").unwrap().sectors, 3 * GIB);
            assert!(open().grow_data(6 * GIB).is_err());
            let min = named("data").unwrap().limits.unwrap().min;
            let again = |name: &str| {
                sh(&format!("mount /dev/{name} {}", mount.display()));
                Ok(())
            };
            assert!(open().shrink_data(min - MIB, again).is_err());
            let held = fs::File::open(mount.join("1.bin")).unwrap();
            assert!(open().shrink_data(min, again).is_err());
            assert_eq!(named("data").unwrap().sectors, 3 * GIB);
            drop(held);
            open().shrink_data(min, again).unwrap();
            assert_eq!(named("data").unwrap().sectors, min);
            assert!(Path::new(&mount).join("1.bin").exists());

            assert_eq!([3, 4, 5].map(made), kept);

            open().delete(&media.partuuid).unwrap();
            assert!(named("mio-media").is_none());
            assert!(!Path::new(&format!("{device}p6")).exists());
            assert_eq!(map().parts.len(), 5);

            sh(&format!("umount {}", mount.display()));
            sh(&format!(
                "e2fsck -fn {device}p3; e2fsck -fn {device}p5; sfdisk --verify {device}"
            ));
            assert_eq!(raw(), system);
            let after: Vec<_> = [3, 4, 5].map(|nr| stick.sums(nr)).into();
            assert_eq!(after, sums);
        }
    }
}
