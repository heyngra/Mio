use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

use anyhow::{Context, Result, bail};

const NAME_AT: usize = 56;
const NAME_LEN: usize = 72;

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

pub fn guid_string(g: &[u8]) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{}",
        le32(g, 0),
        u16::from_le_bytes([g[4], g[5]]),
        u16::from_le_bytes([g[6], g[7]]),
        g[8],
        g[9],
        g[10..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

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
    header_size: usize,
    entries_lba: u64,
    entry_size: usize,
    entries: Vec<u8>,
}

fn table(f: &mut File, sector: u64, header_lba: u64) -> Result<Table> {
    let header = read_at(f, header_lba * sector, sector as usize)?;
    if &header[..8] != b"EFI PART" {
        bail!("no GPT header at LBA {header_lba}");
    }
    let header_size = le32(&header, 12) as usize;
    if !(92..=sector as usize).contains(&header_size) {
        bail!("odd GPT header size {header_size}");
    }
    let mut zeroed = header[..header_size].to_vec();
    zeroed[16..20].fill(0);
    if crc32(&zeroed) != le32(&header, 16) {
        bail!("the GPT header at LBA {header_lba} fails its checksum");
    }
    let entries_lba = le64(&header, 72);
    let count = le32(&header, 80) as usize;
    let entry_size = le32(&header, 84) as usize;
    if entry_size < 128 || count == 0 || count * entry_size > 1 << 20 {
        bail!("odd GPT entry table ({count} x {entry_size})");
    }
    let entries = read_at(f, entries_lba * sector, count * entry_size)?;
    if crc32(&entries) != le32(&header, 88) {
        bail!("the GPT entry table at LBA {entries_lba} fails its checksum");
    }
    Ok(Table {
        header,
        header_size,
        entries_lba,
        entry_size,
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
    edit(&mut t.entries, t.entry_size)?;
    let crc = crc32(&t.entries);
    t.header[88..92].copy_from_slice(&crc.to_le_bytes());
    t.header[16..20].fill(0);
    let hcrc = crc32(&t.header[..t.header_size]);
    t.header[16..20].copy_from_slice(&hcrc.to_le_bytes());
    write_at(f, t.entries_lba * sector, &t.entries)?;
    write_at(f, header_lba * sector, &t.header)?;
    f.sync_all()?;
    Ok(le64(&t.header, 32))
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
    let uuid = uuid.to_ascii_lowercase();
    let sector = sector_size(f)?;
    let t = table(f, sector, 1)?;
    let mut mine = None;
    let mut others_end = 0;
    for e in t
        .entries
        .chunks(t.entry_size)
        .filter(|e| e[..16].iter().any(|&b| b != 0))
    {
        let (first, last) = (le64(e, 32), le64(e, 40));
        if guid_string(&e[16..32]) == uuid {
            mine = Some((first, last));
        } else {
            others_end = others_end.max(last);
        }
    }
    let (first, last) = mine.with_context(|| format!("partition {uuid} is not in the GPT"))?;
    if (last + 1 - first) * sector >= need {
        return Ok(None);
    }
    let align = MIB / sector;
    let start = if first > others_end {
        first
    } else {
        (others_end + 1).div_ceil(align) * align
    };
    let last_usable = le64(&t.header, 48);
    let free = (last_usable + 1).saturating_sub(start) * sector;
    let pick = [need + need / 4, need]
        .into_iter()
        .map(|bytes| bytes.div_ceil(MIB) * MIB)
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
        le64(&header, 72),
        le32(&header, 80) as usize,
        le32(&header, 84) as usize,
    );
    let entries = read_at(f, lba * sector, count * size)?;
    Ok(entries
        .chunks(size)
        .filter(|e| e[..16].iter().any(|&b| b != 0))
        .map(|e| {
            let units: Vec<u16> = e[NAME_AT..NAME_AT + NAME_LEN]
                .chunks(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&u| u != 0)
                .collect();
            (guid_string(&e[16..32]), String::from_utf16_lossy(&units))
        })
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
        let stored = le32(&h, 16);
        h[16..20].fill(0);
        assert_eq!(crc32(&h[..92]), stored, "header crc at {lba}");
        let entries = read_at(f, le64(&h, 72) * SECTOR, 128 * 128).unwrap();
        assert_eq!(crc32(&entries), le32(&h, 88), "entries crc at {lba}");
    }

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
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
        let entries = read_at(f, le64(&h, 72) * SECTOR, 128 * 128).unwrap();
        entries
            .chunks(128)
            .take(4)
            .map(|e| (le64(e, 32), le64(e, 40)))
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
    fn takes_only_what_is_needed_when_headroom_does_not_fit_and_refuses_beyond() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = disk(dir.path());
        let b = guid_string(&guid(3));
        let span = grow(&mut f, &b, 51 * MIB).unwrap().unwrap();
        assert_eq!(span.bytes(), 51 * MIB);
        let a = guid_string(&guid(1));
        let err = grow(&mut f, &a, 20 * MIB).unwrap_err().to_string();
        assert!(
            err.contains("needs 20 MiB") && err.contains("room for 2 MiB"),
            "{err}"
        );
        assert_eq!(spans(&mut f, 1)[1], (10240, 18431));
    }

    #[test]
    fn guid_strings_use_the_mixed_endian_layout() {
        let g = [
            0x33, 0x22, 0x11, 0x00, 0x55, 0x44, 0x77, 0x66, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        assert_eq!(guid_string(&g), "00112233-4455-6677-8899-aabbccddeeff");
    }
}
