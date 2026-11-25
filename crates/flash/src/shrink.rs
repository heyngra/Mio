use std::io::{Read, Seek};

use crate::gpt::{self, Table};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fs {
    Ntfs,
    Ext,
}

impl Fs {
    pub fn name(self) -> &'static str {
        match self {
            Fs::Ntfs => "NTFS",
            Fs::Ext => "ext4",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub index: usize,
    pub guid: [u8; 16],
    pub name: String,
    pub first: u64,
    pub last: u64,
    pub fs: Fs,
}

fn detect<D: Read + Seek>(disk: &mut D, first: u64) -> Result<Option<Fs>, String> {
    let head = gpt::read_sectors(disk, first, 3)?;
    if &head[3..11] == b"NTFS    " {
        Ok(Some(Fs::Ntfs))
    } else if head[1080..1082] == [0x53, 0xEF] {
        Ok(Some(Fs::Ext))
    } else {
        Ok(None)
    }
}

pub fn probe<D: Read + Seek>(disk: &mut D, first: u64) -> Option<&'static str> {
    let head = gpt::read_sectors(disk, first, 3).ok()?;
    if &head[3..11] == b"NTFS    " {
        Some("NTFS")
    } else if &head[3..11] == b"EXFAT   " {
        Some("exFAT")
    } else if &head[82..90] == b"FAT32   " {
        Some("FAT32")
    } else if &head[54..59] == b"FAT16" || &head[54..59] == b"FAT12" {
        Some("FAT")
    } else if head[1080..1082] == [0x53, 0xEF] {
        Some("ext4")
    } else {
        None
    }
}

pub fn find<D: Read + Seek>(table: &Table, disk: &mut D) -> Result<Target, String> {
    let (index, entry) = table
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.is_used())
        .max_by_key(|(_, e)| e.last())
        .ok_or("the stick has no partition to shrink")?;
    let name = entry.name();
    if ["ESP", "root-a", "root-b", "data"].contains(&name.as_str()) {
        return Err(format!(
            "the last partition ({name}) belongs to Mio, so it is not shrunk"
        ));
    }
    if !gpt::is_plain_data(entry) {
        return Err(format!(
            "the last partition ({name}) is a system, boot or special partition, so it is not shrunk"
        ));
    }
    let fs = detect(disk, entry.first())?.ok_or_else(|| {
        format!("the last partition ({name}) is not NTFS or ext4, which are the only filesystems this tool can shrink")
    })?;
    Ok(Target {
        index,
        guid: entry.unique_guid(),
        name,
        first: entry.first(),
        last: entry.last(),
        fs,
    })
}

pub fn propose(target: &Target, need: u64, total: u64) -> Result<u64, String> {
    const ALIGN: u64 = 2048;
    const KEEP: u64 = 64 * ALIGN;
    let room_end = gpt::last_usable(total).saturating_sub(need);
    let new_last = (room_end + 1) / ALIGN * ALIGN - 1;
    if new_last >= target.last {
        return Err("the partition already leaves enough room".into());
    }
    if new_last < target.first + KEEP {
        return Err(format!(
            "{} ({}) would have to shrink below 64 MiB to make room",
            target.name,
            gpt::size(target.last - target.first + 1)
        ));
    }
    Ok(new_last)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::gpt::{SECTOR, test_entry, test_table};

    const MIB: u64 = 2048;

    #[test]
    fn a_partition_shrinks_to_leave_the_needed_room_at_the_end() {
        let total = 100 * 1024 * MIB;
        let target = Target {
            guid: [1; 16],
            index: 0,
            name: "Data".into(),
            first: MIB,
            last: total - 40,
            fs: Fs::Ntfs,
        };
        let new_last = propose(&target, 3000 * MIB, total).unwrap();
        assert_eq!((new_last + 1) % MIB, 0);
        assert!(gpt::last_usable(total) - new_last >= 3000 * MIB);
        assert!(gpt::last_usable(total) - new_last < 3002 * MIB);
    }

    #[test]
    fn refuses_to_shrink_below_64_mib() {
        let target = Target {
            guid: [1; 16],
            index: 0,
            name: "Data".into(),
            first: MIB,
            last: 1000 * MIB,
            fs: Fs::Ext,
        };
        assert!(propose(&target, 990 * MIB, 1010 * MIB).is_err());
    }

    #[test]
    fn only_the_last_plain_data_partition_with_a_known_filesystem_is_a_target() {
        let mut disk = vec![0u8; 8192 * SECTOR as usize];
        let at = 4096 * SECTOR as usize;
        disk[at + 3..at + 11].copy_from_slice(b"NTFS    ");
        let table = test_table(&[test_entry("Basic data", 4096, 8000)]);
        assert!(find(&table, &mut Cursor::new(disk.clone())).is_err());
        assert_eq!(
            detect(&mut Cursor::new(disk), 4096).unwrap(),
            Some(Fs::Ntfs)
        );
    }
}
