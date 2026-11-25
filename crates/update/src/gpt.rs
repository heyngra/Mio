use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

use anyhow::{Context, Result, bail};
use mio_util::gpt::{
    Header, NAME_AT, NAME_LEN, crc32, decode_name, guid_string, is_used, sign_header, u32_at,
    u64_at,
};

fn encode_name(name: &str) -> Result<[u8; NAME_LEN]> {
    let mut out = [0u8; NAME_LEN];
    let units: Vec<u16> = name.encode_utf16().collect();
    if units.len() > NAME_LEN / 2 {
        bail!("partition name {name:?} is too long");
    }
    for (i, u) in units.iter().enumerate() {
        out[i * 2..i * 2 + 2].copy_from_slice(&u.to_le_bytes());
    }
    Ok(out)
}

fn read_at(f: &mut File, at: u64, len: usize) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; len];
    f.seek(SeekFrom::Start(at))?;
    f.read_exact(&mut buf)?;
    Ok(buf)
}

fn write_at(f: &mut File, at: u64, data: &[u8]) -> Result<()> {
    f.seek(SeekFrom::Start(at))?;
    f.write_all(data)?;
    Ok(())
}

fn sector_size(f: &mut File) -> Result<u64> {
    for size in [512u64, 4096] {
        if read_at(f, size, 8).is_ok_and(|sig| sig == b"EFI PART") {
            return Ok(size);
        }
    }
    bail!("no GPT header found")
}

struct Table {
    header: Vec<u8>,
    parsed: Header,
    entries: Vec<u8>,
}

fn table(f: &mut File, sector: u64, header_lba: u64) -> Result<Table> {
    let header = read_at(f, header_lba * sector, sector as usize)?;
    let parsed = Header::parse(&header).map_err(|e| anyhow::anyhow!("{e} at LBA {header_lba}"))?;
    let (count, entry_size) = (parsed.count, parsed.entry_size);
    if entry_size < 128 || count == 0 || count * entry_size > 1 << 20 {
        bail!("odd GPT entry table ({count} x {entry_size})");
    }
    let entries = read_at(f, parsed.entries_lba * sector, count * entry_size)?;
    if crc32(&entries) != parsed.entries_crc {
        bail!(
            "the GPT entry table at LBA {} fails its checksum",
            parsed.entries_lba
        );
    }
    Ok(Table {
        header,
        parsed,
        entries,
    })
}

fn edit_in(
    f: &mut File,
    sector: u64,
    header_lba: u64,
    edit: &mut dyn FnMut(&mut [u8], usize) -> Result<()>,
) -> Result<u64> {
    let mut t = table(f, sector, header_lba)?;
    edit(&mut t.entries, t.parsed.entry_size)?;
    let crc = crc32(&t.entries);
    t.header[88..92].copy_from_slice(&crc.to_le_bytes());
    sign_header(&mut t.header, t.parsed.size);
    write_at(f, t.parsed.entries_lba * sector, &t.entries)?;
    write_at(f, header_lba * sector, &t.header)?;
    f.sync_all()?;
    Ok(t.parsed.alt_lba)
}

fn edit_both(f: &mut File, edit: &mut dyn FnMut(&mut [u8], usize) -> Result<()>) -> Result<()> {
    let sector = sector_size(f)?;
    let backup = edit_in(f, sector, 1, edit).context("primary GPT")?;
    edit_in(f, sector, backup, edit).context("backup GPT")?;
    Ok(())
}

pub fn set_names(f: &mut File, names: &[(&str, &str)]) -> Result<()> {
    let names: Vec<(String, [u8; NAME_LEN])> = names
        .iter()
        .map(|(uuid, name)| Ok((uuid.to_ascii_lowercase(), encode_name(name)?)))
        .collect::<Result<_>>()?;
    edit_both(f, &mut |entries, size| {
        let mut found = 0;
        for entry in entries.chunks_mut(size) {
            let uuid = guid_string(&entry[16..32]);
            if let Some((_, name)) = names.iter().find(|(u, _)| *u == uuid) {
                entry[NAME_AT..NAME_AT + NAME_LEN].copy_from_slice(name);
                found += 1;
            }
        }
        if found != names.len() {
            bail!("not every partition to rename is in the GPT");
        }
        Ok(())
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub first: u64,
    pub last: u64,
    pub sector: u64,
}

impl Span {
    pub fn bytes(&self) -> u64 {
        (self.last + 1 - self.first) * self.sector
    }
}

const MIB: u64 = 1 << 20;

pub fn grow(f: &mut File, uuid: &str, need: u64) -> Result<Option<Span>> {
    resize(f, uuid, need, false)
}

pub fn extend(f: &mut File, uuid: &str, need: u64) -> Result<Option<Span>> {
    resize(f, uuid, need, true)
}

fn resize(f: &mut File, uuid: &str, need: u64, keep_start: bool) -> Result<Option<Span>> {
    let uuid = uuid.to_ascii_lowercase();
    let sector = sector_size(f)?;
    let t = table(f, sector, 1)?;
    let mut mine = None;
    let mut others_end = 0;
    let mut others_start = Vec::new();
    for e in t.entries.chunks(t.parsed.entry_size).filter(|e| is_used(e)) {
        let (first, last) = (u64_at(e, 32), u64_at(e, 40));
        if guid_string(&e[16..32]) == uuid {
            mine = Some((first, last));
        } else {
            others_end = others_end.max(last);
            others_start.push(first);
        }
    }
    let (first, last) = mine.with_context(|| format!("partition {uuid} is not in the GPT"))?;
    if (last + 1 - first) * sector >= need {
        return Ok(None);
    }
    let align = MIB / sector;
    let start = if keep_start || first > others_end {
        first
    } else {
        (others_end + 1).div_ceil(align) * align
    };
    let last_usable = if keep_start {
        others_start
            .into_iter()
            .filter(|&start| start > last)
            .min()
            .map_or(t.parsed.last_usable, |start| start - 1)
    } else {
        t.parsed.last_usable
    };
    let free = (last_usable + 1).saturating_sub(start) * sector;
    let pick = [need.saturating_add(need / 4), need]
        .into_iter()
        .filter_map(|bytes| bytes.div_ceil(MIB).checked_mul(MIB))
        .find(|&bytes| bytes <= free)
        .with_context(|| {
            format!(
                "the new system needs {} MiB, but the stick has room for {} MiB; reflash it",
                need.div_ceil(MIB),
                free / MIB
            )
        })?;
    let span = Span {
        first: start,
        last: start + pick / sector - 1,
        sector,
    };
    edit_both(f, &mut |entries, size| {
        let entry = entries
            .chunks_mut(size)
            .find(|e| guid_string(&e[16..32]) == uuid)
            .context("the partition is missing from the backup GPT")?;
        entry[32..40].copy_from_slice(&span.first.to_le_bytes());
        entry[40..48].copy_from_slice(&span.last.to_le_bytes());
        Ok(())
    })?;
    Ok(Some(span))
}

pub fn names(f: &mut File) -> Result<Vec<(String, String)>> {
    let sector = sector_size(f)?;
    let header = read_at(f, sector, sector as usize)?;
    let (lba, count, size) = (
        u64_at(&header, 72),
        u32_at(&header, 80) as usize,
        u32_at(&header, 84) as usize,
    );
    let entries = read_at(f, lba * sector, count * size)?;
    Ok(entries
        .chunks(size)
        .filter(|e| is_used(e))
        .map(|e| (guid_string(&e[16..32]), decode_name(e)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECTOR: u64 = 512;
    const DISK_SECTORS: u64 = 64 * 2048;
    const SLOTS: [(&str, u64, u64); 4] = [
        ("ESP", 2048, 10239),
        ("root-a", 10240, 18431),
        ("data", 18432, 20479),
        ("root-b", 20480, 28671),
    ];

    fn guid(n: u8) -> [u8; 16] {
        let mut g = [0u8; 16];
        for (i, b) in g.iter_mut().enumerate() {
            *b = n.wrapping_mul(17).wrapping_add(i as u8);
        }
        g
    }

    fn header(current: u64, backup: u64, entries_lba: u64, entries_crc: u32) -> Vec<u8> {
        let mut h = vec![0u8; SECTOR as usize];
        h[..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[24..32].copy_from_slice(&current.to_le_bytes());
        h[32..40].copy_from_slice(&backup.to_le_bytes());
        h[40..48].copy_from_slice(&34u64.to_le_bytes());
        h[48..56].copy_from_slice(&(DISK_SECTORS - 34).to_le_bytes());
        h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
        h[80..84].copy_from_slice(&128u32.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
        let crc = crc32(&h[..92]);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        h
    }

    fn disk(dir: &std::path::Path) -> File {
        let mut entries = vec![0u8; 128 * 128];
        for (i, (name, first, last)) in SLOTS.iter().enumerate() {
            let e = &mut entries[i * 128..(i + 1) * 128];
            e[..16].copy_from_slice(&guid(100));
            e[16..32].copy_from_slice(&guid(i as u8));
            e[32..40].copy_from_slice(&first.to_le_bytes());
            e[40..48].copy_from_slice(&last.to_le_bytes());
            e[NAME_AT..NAME_AT + NAME_LEN].copy_from_slice(&encode_name(name).unwrap());
        }
        let crc = crc32(&entries);
        let path = dir.join("disk.img");
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        f.set_len(DISK_SECTORS * SECTOR).unwrap();
        let last = DISK_SECTORS - 1;
        write_at(&mut f, SECTOR, &header(1, last, 2, crc)).unwrap();
        write_at(&mut f, 2 * SECTOR, &entries).unwrap();
        write_at(&mut f, (last - 32) * SECTOR, &entries).unwrap();
        write_at(&mut f, last * SECTOR, &header(last, 1, last - 32, crc)).unwrap();
        f
    }

    fn check_crcs(f: &mut File, lba: u64) {
        let mut h = read_at(f, lba * SECTOR, 512).unwrap();
        let stored = u32_at(&h, 16);
        h[16..20].fill(0);
        assert_eq!(crc32(&h[..92]), stored, "header crc at {lba}");
        let entries = read_at(f, u64_at(&h, 72) * SECTOR, 128 * 128).unwrap();
        assert_eq!(crc32(&entries), u32_at(&h, 88), "entries crc at {lba}");
    }

    #[test]
    fn renames_by_guid_in_both_tables_and_is_repeatable() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = disk(dir.path());
        let a = guid_string(&guid(1));
        let b = guid_string(&guid(3));
        for _ in 0..2 {
            set_names(&mut f, &[(&b, "root-a"), (&a, "root-b")]).unwrap();
            let got = names(&mut f).unwrap();
            assert_eq!(
                got.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>(),
                ["ESP", "root-b", "data", "root-a"]
            );
            check_crcs(&mut f, 1);
            check_crcs(&mut f, DISK_SECTORS - 1);
        }
        assert!(set_names(&mut f, &[("00000000-0000-0000-0000-000000000000", "x")]).is_err());
    }

    fn spans(f: &mut File, lba: u64) -> Vec<(u64, u64)> {
        let h = read_at(f, lba * SECTOR, 512).unwrap();
        let entries = read_at(f, u64_at(&h, 72) * SECTOR, 128 * 128).unwrap();
        entries
            .chunks(128)
            .take(4)
            .map(|e| (u64_at(e, 32), u64_at(e, 40)))
            .collect()
    }

    #[test]
    fn grows_the_last_partition_in_place_with_headroom() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = disk(dir.path());
        let b = guid_string(&guid(3));
        assert_eq!(grow(&mut f, &b, 3 * MIB).unwrap(), None);
        let span = grow(&mut f, &b, 6 * MIB).unwrap().unwrap();
        assert_eq!((span.first, span.bytes()), (20480, 8 * MIB));
        for lba in [1, DISK_SECTORS - 1] {
            check_crcs(&mut f, lba);
            assert_eq!(spans(&mut f, lba)[3], (20480, 20480 + 8 * 2048 - 1));
        }
        assert_eq!(grow(&mut f, &b, 6 * MIB).unwrap(), None);
    }

    #[test]
    fn moves_a_partition_in_the_middle_past_the_last_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = disk(dir.path());
        let a = guid_string(&guid(1));
        let span = grow(&mut f, &a, 6 * MIB).unwrap().unwrap();
        assert_eq!((span.first, span.last), (28672, 28672 + 8 * 2048 - 1));
        for lba in [1, DISK_SECTORS - 1] {
            check_crcs(&mut f, lba);
            let got = spans(&mut f, lba);
            assert_eq!(got[1], (span.first, span.last));
            assert_eq!(got[3], (20480, 28671));
        }
        assert_eq!(names(&mut f).unwrap()[1].1, "root-a");
    }

    #[test]
    fn extends_data_into_an_adjacent_gap_without_moving_either_root() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = disk(dir.path());
        edit_both(&mut f, &mut |entries, size| {
            let b = &mut entries[size * 3..size * 4];
            b[32..40].copy_from_slice(&26624u64.to_le_bytes());
            b[40..48].copy_from_slice(&34815u64.to_le_bytes());
            Ok(())
        })
        .unwrap();
        let data = guid_string(&guid(2));
        let before = spans(&mut f, 1);
        assert!(extend(&mut f, &data, 5 * MIB).is_err());
        let span = extend(&mut f, &data, 4 * MIB).unwrap().unwrap();
        assert_eq!((span.first, span.last), (18432, 26623));
        for lba in [1, DISK_SECTORS - 1] {
            let after = spans(&mut f, lba);
            assert_eq!(after[1], before[1]);
            assert_eq!(after[3], before[3]);
            check_crcs(&mut f, lba);
        }
    }

    #[test]
    fn takes_only_what_is_needed_when_headroom_does_not_fit_and_refuses_beyond() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = disk(dir.path());
        let b = guid_string(&guid(3));
        let span = grow(&mut f, &b, 51 * MIB).unwrap().unwrap();
        assert_eq!(span.bytes(), 51 * MIB);
        let a = guid_string(&guid(1));
        assert!(extend(&mut f, &a, 6 * MIB).is_err());
        let err = grow(&mut f, &a, 20 * MIB).unwrap_err().to_string();
        assert!(
            err.contains("needs 20 MiB") && err.contains("room for 2 MiB"),
            "{err}"
        );
        assert_eq!(spans(&mut f, 1)[1], (10240, 18431));
    }

    #[test]
    fn golden_edit_bytes() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let mut f = disk(dir.path());
        let a = guid_string(&guid(1));
        let b = guid_string(&guid(3));
        set_names(&mut f, &[(&b, "root-a"), (&a, "root-b")]).unwrap();
        grow(&mut f, &b, 6 * MIB).unwrap();
        grow(&mut f, &a, 6 * MIB).unwrap();
        let bytes = read_at(&mut f, 0, (DISK_SECTORS * SECTOR) as usize).unwrap();
        let hex: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            hex,
            "0490dff0be0282ebbc398c4fa1a8976f3cfeea7a890253cf069dc7e8151ca938"
        );
    }
}
