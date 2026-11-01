use std::io::{self, Read, Seek, SeekFrom, Write};

pub const SECTOR: u64 = 512;
const ENTRY_SIZE: usize = 128;
const ENTRY_COUNT: usize = 128;
const ENTRY_SECTORS: u64 = (ENTRY_SIZE * ENTRY_COUNT) as u64 / SECTOR;
const FIRST_USABLE: u64 = 2 + ENTRY_SECTORS;
const BACKUP_SECTORS: u64 = ENTRY_SECTORS + 1;
const ALIGN: u64 = 2048;
const DATA_MIN: u64 = 16 * ALIGN;
const DATA_MAX: u64 = 256 * ALIGN;
pub const CLEAR_SECTORS: u64 = ALIGN;
const LINUX_FS: &str = "0FC63DAF-8483-4772-8E79-3D69D8477DE4";
const ROOT: &str = "root-a";
const SPARE: &str = "root-b";
const DATA: &str = "data";
const SIGNATURE: &[u8; 8] = b"EFI PART";
const HEADER_SIZE: usize = 92;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry([u8; ENTRY_SIZE]);

impl Entry {
    fn empty() -> Self {
        Self([0; ENTRY_SIZE])
    }

    pub fn is_used(&self) -> bool {
        self.0[..16].iter().any(|&b| b != 0)
    }

    pub fn first(&self) -> u64 {
        u64_at(&self.0, 32)
    }

    pub fn last(&self) -> u64 {
        u64_at(&self.0, 40)
    }

    pub fn sectors(&self) -> u64 {
        self.last() - self.first() + 1
    }

    pub fn name(&self) -> String {
        let units: Vec<u16> = self.0[56..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        String::from_utf16_lossy(&units)
    }

    fn new(type_guid: &str, unique: [u8; 16], name: &str) -> Self {
        let mut e = Self::empty();
        e.0[..16].copy_from_slice(&guid_bytes(type_guid));
        e.0[16..32].copy_from_slice(&unique);
        e.set_name(name);
        e
    }

    fn set_name(&mut self, name: &str) {
        self.0[56..].fill(0);
        for (i, unit) in name.encode_utf16().take(36).enumerate() {
            self.0[56 + 2 * i..58 + 2 * i].copy_from_slice(&unit.to_le_bytes());
        }
    }

    pub fn type_guid(&self) -> [u8; 16] {
        self.0[..16].try_into().expect("sixteen bytes")
    }

    pub fn attributes(&self) -> u64 {
        u64_at(&self.0, 48)
    }

    fn place(&mut self, first: u64, last: u64) {
        self.0[32..40].copy_from_slice(&first.to_le_bytes());
        self.0[40..48].copy_from_slice(&last.to_le_bytes());
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub disk_guid: [u8; 16],
    pub entries: Vec<Entry>,
}

impl Table {
    pub fn used(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| e.is_used())
    }
}

#[derive(Debug, Clone)]
pub struct Placed {
    pub name: String,
    pub from: Option<u64>,
    pub to: u64,
    pub sectors: u64,
}

#[derive(Debug)]
pub struct Plan {
    pub table: Table,
    pub placed: Vec<Placed>,
    pub notes: Vec<String>,
}

pub fn needs(image: &Table, total: u64) -> (u64, u64) {
    let align_up = |n: u64| n.div_ceil(ALIGN) * ALIGN;
    let images: u64 = image.used().map(|p| align_up(p.sectors())).sum();
    let spare = image
        .used()
        .find(|p| p.name() == ROOT)
        .map_or(0, |p| align_up(p.sectors()));
    let base = images + data_sectors(total) + ALIGN;
    (base + spare, base)
}

pub fn last_usable(total: u64) -> u64 {
    total.saturating_sub(BACKUP_SECTORS + 1)
}

pub fn with_last(table: &Table, index: usize, new_last: u64) -> Table {
    let mut table = table.clone();
    let first = table.entries[index].first();
    table.entries[index].place(first, new_last);
    table
}

pub fn is_plain_data(entry: &Entry) -> bool {
    const LEGACY_BOOTABLE: u64 = 1 << 2;
    let t = entry.type_guid();
    (t == guid_bytes("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7") || t == guid_bytes(LINUX_FS))
        && entry.attributes() & LEGACY_BOOTABLE == 0
}

pub fn data_sectors(total: u64) -> u64 {
    (total / 100).clamp(DATA_MIN, DATA_MAX) / ALIGN * ALIGN
}

fn guid_bytes(text: &str) -> [u8; 16] {
    let hex: Vec<u8> = text
        .bytes()
        .filter(|b| *b != b'-')
        .map(|b| (b as char).to_digit(16).expect("hex digit") as u8)
        .collect();
    let mut raw = [0u8; 16];
    for (i, pair) in hex.as_chunks::<2>().0.iter().enumerate() {
        raw[i] = pair[0] << 4 | pair[1];
    }
    raw[..4].reverse();
    raw[4..6].reverse();
    raw[6..8].reverse();
    raw
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

pub fn read_sectors<D: Read + Seek>(disk: &mut D, lba: u64, count: u64) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; (count * SECTOR) as usize];
    disk.seek(SeekFrom::Start(lba * SECTOR))
        .and_then(|_| disk.read_exact(&mut buf))
        .map_err(|e| format!("cannot read sector {lba}: {e}"))?;
    Ok(buf)
}

pub fn write_sectors<D: Write + Seek>(disk: &mut D, lba: u64, bytes: &[u8]) -> io::Result<()> {
    disk.seek(SeekFrom::Start(lba * SECTOR))?;
    disk.write_all(bytes)
}

pub fn read_primary<D: Read + Seek>(disk: &mut D) -> Result<Table, String> {
    read_table_at(disk, 1)
}

pub fn read_existing<D: Read + Seek>(disk: &mut D, total: u64) -> Result<Option<Table>, String> {
    if total == 0 {
        return Err("the stick has no sectors".into());
    }
    let head = read_sectors(disk, 0, total.min(ALIGN))?;
    let found = read_table_at(disk, 1).or_else(|_| read_table_at(disk, total.saturating_sub(1)));
    match found {
        Ok(table) => Ok(Some(table)),
        Err(_) if is_blank(&head) => Ok(None),
        Err(e) => Err(format!(
            "the stick has data this tool cannot read as a partition table ({e}). If nothing on it is needed, clear it first, e.g. in diskpart: select disk N, then clean"
        )),
    }
}

fn is_blank(head: &[u8]) -> bool {
    if head[SECTOR as usize..].iter().any(|&b| b != 0) {
        return false;
    }
    let sector = &head[..SECTOR as usize];
    if sector.iter().all(|&b| b == 0) {
        return true;
    }
    sector[510..] == [0x55, 0xAA] && [450, 466, 482, 498].iter().all(|&i| sector[i] == 0)
}

fn read_table_at<D: Read + Seek>(disk: &mut D, lba: u64) -> Result<Table, String> {
    let sector = read_sectors(disk, lba, 1)?;
    let header = parse_header(&sector, lba)?;
    let raw = read_sectors(disk, header.entries_lba, ENTRY_SECTORS)?;
    if crc32(&raw) != header.entries_crc {
        return Err("the partition entries fail their CRC".into());
    }
    let entries = raw
        .as_chunks::<ENTRY_SIZE>()
        .0
        .iter()
        .map(|c| {
            let mut entry = [0u8; ENTRY_SIZE];
            entry.copy_from_slice(c);
            Entry(entry)
        })
        .collect();
    Ok(Table {
        disk_guid: header.disk_guid,
        entries,
    })
}

struct Header {
    disk_guid: [u8; 16],
    entries_lba: u64,
    entries_crc: u32,
}

fn parse_header(sector: &[u8], lba: u64) -> Result<Header, String> {
    if &sector[..8] != SIGNATURE {
        return Err("there is no GPT header".into());
    }
    let size = u32_at(sector, 12) as usize;
    if !(HEADER_SIZE..=SECTOR as usize).contains(&size) {
        return Err(format!("the GPT header has the odd size {size}"));
    }
    let mut signed = sector[..size].to_vec();
    signed[16..20].fill(0);
    if crc32(&signed) != u32_at(sector, 16) {
        return Err("the GPT header fails its CRC".into());
    }
    if u64_at(sector, 24) != lba {
        return Err(format!(
            "the GPT header claims LBA {} instead of {lba}",
            u64_at(sector, 24)
        ));
    }
    if u32_at(sector, 80) as usize != ENTRY_COUNT || u32_at(sector, 84) as usize != ENTRY_SIZE {
        return Err("the GPT uses an entry layout this tool does not know".into());
    }
    let mut disk_guid = [0u8; 16];
    disk_guid.copy_from_slice(&sector[56..72]);
    Ok(Header {
        disk_guid,
        entries_lba: u64_at(sector, 72),
        entries_crc: u32_at(sector, 88),
    })
}

pub fn plan(
    existing: Option<&Table>,
    image: &Table,
    total: u64,
    new_guid: [u8; 16],
) -> Result<Plan, String> {
    let last_usable = total
        .checked_sub(BACKUP_SECTORS + 1)
        .ok_or("the stick is too small for a partition table")?;
    let parts: Vec<&Entry> = image.used().collect();
    if parts.is_empty() {
        return Err("the image has no partitions".into());
    }
    if let Some(bad) = parts.iter().find(|p| p.last() < p.first()) {
        return Err(format!("image partition {} is empty", bad.name()));
    }
    let image_names: Vec<String> = parts.iter().map(|p| p.name()).collect();

    let (disk_guid, mut entries) = match existing {
        Some(table) => {
            let kept = table
                .entries
                .iter()
                .map(|e| {
                    if e.is_used() && (image_names.contains(&e.name()) || e.name() == SPARE) {
                        Entry::empty()
                    } else {
                        e.clone()
                    }
                })
                .collect();
            (table.disk_guid, kept)
        }
        None => (new_guid, vec![Entry::empty(); ENTRY_COUNT]),
    };

    let mut spans: Vec<(u64, u64, String)> = entries
        .iter()
        .filter(|e| e.is_used())
        .map(|e| (e.first(), e.last(), e.name()))
        .collect();
    spans.sort();
    for (i, (first, last, name)) in spans.iter().enumerate() {
        if *first < FIRST_USABLE || last < first || *last > last_usable {
            return Err(format!(
                "partition {name} on the stick lies outside the usable area; its table looks damaged"
            ));
        }
        if i > 0 && spans[i - 1].1 >= *first {
            return Err(format!(
                "partitions {} and {name} overlap on the stick; its table looks damaged",
                spans[i - 1].2
            ));
        }
    }
    let kept_list = if spans.is_empty() {
        "none".to_string()
    } else {
        spans
            .iter()
            .map(|(f, l, n)| format!("{n} ({})", size(l - f + 1)))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let mut free = gaps(
        &spans.iter().map(|(f, l, _)| (*f, *l)).collect::<Vec<_>>(),
        FIRST_USABLE,
        last_usable,
    );
    let mut placed = Vec::new();
    for part in parts {
        let sectors = part.sectors();
        let Some(to) = take_space(&mut free, sectors) else {
            let largest = free.iter().map(|(s, e)| e - s + 1).max().unwrap_or(0);
            let hint = if spans.iter().any(|(_, _, n)| n == DATA) {
                ". Making room would mean shrinking the saved data, which this tool does not do"
            } else {
                ""
            };
            return Err(format!(
                "no room on the stick for {} ({}): the largest free space is {}. Partitions kept: {kept_list}{hint}",
                part.name(),
                size(sectors),
                size(largest),
            ));
        };
        let slot = entries
            .iter()
            .position(|e| !e.is_used())
            .ok_or("the partition table has no free entry")?;
        let mut entry = part.clone();
        entry.place(to, to + sectors - 1);
        entries[slot] = entry;
        placed.push(Placed {
            name: part.name(),
            from: Some(part.first()),
            to,
            sectors,
        });
    }

    let mut notes = Vec::new();
    let mut unique = 0u8;
    let mut reserve = |entries: &mut Vec<Entry>,
                       free: &mut Vec<(u64, u64)>,
                       placed: &mut Vec<Placed>,
                       mut entry: Entry,
                       sectors: u64|
     -> Result<bool, String> {
        let Some(to) = take_space(free, sectors) else {
            return Ok(false);
        };
        let slot = entries
            .iter()
            .position(|e| !e.is_used())
            .ok_or("the partition table has no free entry")?;
        unique += 1;
        let mut guid = new_guid;
        guid[15] = unique;
        entry.0[16..32].copy_from_slice(&guid);
        entry.place(to, to + sectors - 1);
        placed.push(Placed {
            name: entry.name(),
            from: None,
            to,
            sectors,
        });
        entries[slot] = entry;
        Ok(true)
    };
    if !spans.iter().any(|(_, _, n)| n == DATA) {
        let data = Entry::new(LINUX_FS, [0; 16], DATA);
        if !reserve(
            &mut entries,
            &mut free,
            &mut placed,
            data,
            data_sectors(total),
        )? {
            notes.push(format!(
                "no room for the {} data partition: the first boot looks for room again, and without it nothing is saved",
                size(data_sectors(total))
            ));
        }
    }
    if let Some(root) = image.used().find(|p| p.name() == ROOT) {
        let mut spare = root.clone();
        spare.set_name(SPARE);
        if !reserve(&mut entries, &mut free, &mut placed, spare, root.sectors())? {
            notes.push(format!(
                "no room for a second {} root slot ({} is needed): updates will replace the system in place, with no fallback",
                size(root.sectors()),
                size(root.sectors())
            ));
        }
    }
    Ok(Plan {
        table: Table { disk_guid, entries },
        placed,
        notes,
    })
}

fn gaps(used: &[(u64, u64)], lo: u64, hi: u64) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut next = lo;
    for &(first, last) in used {
        if first > next {
            out.push((next, first - 1));
        }
        next = next.max(last + 1);
    }
    if next <= hi {
        out.push((next, hi));
    }
    out
}

fn take_space(free: &mut Vec<(u64, u64)>, sectors: u64) -> Option<u64> {
    for i in 0..free.len() {
        let (free_first, free_last) = free[i];
        let start = free_first.div_ceil(ALIGN) * ALIGN;
        if start > free_last || free_last - start + 1 < sectors {
            continue;
        }
        let end = start + sectors - 1;
        let mut rest = Vec::with_capacity(2);
        if start > free_first {
            rest.push((free_first, start - 1));
        }
        if end < free_last {
            rest.push((end + 1, free_last));
        }
        free.splice(i..=i, rest);
        return Some(start);
    }
    None
}

pub fn encode(table: &Table, total: u64) -> Vec<(u64, Vec<u8>)> {
    let last = total - 1;
    let last_usable = last - BACKUP_SECTORS;
    let entries: Vec<u8> = table.entries.iter().flat_map(|e| e.0).collect();
    let crc = crc32(&entries);
    vec![
        (0, protective_mbr(total)),
        (1, header(&table.disk_guid, 1, last, last_usable, 2, crc)),
        (2, entries.clone()),
        (last - ENTRY_SECTORS, entries),
        (
            last,
            header(
                &table.disk_guid,
                last,
                1,
                last_usable,
                last - ENTRY_SECTORS,
                crc,
            ),
        ),
    ]
}

fn protective_mbr(total: u64) -> Vec<u8> {
    let mut mbr = vec![0u8; SECTOR as usize];
    let entry = &mut mbr[446..462];
    entry[1..4].copy_from_slice(&[0x00, 0x02, 0x00]);
    entry[4] = 0xEE;
    entry[5..8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
    entry[8..12].copy_from_slice(&1u32.to_le_bytes());
    let sectors = (total - 1).min(u64::from(u32::MAX)) as u32;
    entry[12..16].copy_from_slice(&sectors.to_le_bytes());
    mbr[510..512].copy_from_slice(&[0x55, 0xAA]);
    mbr
}

fn header(
    guid: &[u8; 16],
    my_lba: u64,
    alt_lba: u64,
    last_usable: u64,
    entries_lba: u64,
    entries_crc: u32,
) -> Vec<u8> {
    let mut h = vec![0u8; SECTOR as usize];
    h[..8].copy_from_slice(SIGNATURE);
    h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    h[12..16].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
    h[24..32].copy_from_slice(&my_lba.to_le_bytes());
    h[32..40].copy_from_slice(&alt_lba.to_le_bytes());
    h[40..48].copy_from_slice(&FIRST_USABLE.to_le_bytes());
    h[48..56].copy_from_slice(&last_usable.to_le_bytes());
    h[56..72].copy_from_slice(guid);
    h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
    h[80..84].copy_from_slice(&(ENTRY_COUNT as u32).to_le_bytes());
    h[84..88].copy_from_slice(&(ENTRY_SIZE as u32).to_le_bytes());
    h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
    let crc = crc32(&h[..HEADER_SIZE]);
    h[16..20].copy_from_slice(&crc.to_le_bytes());
    h
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().expect("eight bytes"))
}

pub fn size(sectors: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    let bytes = (sectors * SECTOR) as f64;
    if bytes >= 1024.0 * MIB {
        format!("{:.1} GiB", bytes / (1024.0 * MIB))
    } else {
        format!("{:.0} MiB", bytes / MIB)
    }
}

#[cfg(test)]
pub fn test_entry(name: &str, first: u64, last: u64) -> Entry {
    let mut e = Entry::empty();
    e.0[..16].copy_from_slice(&[0xA2; 16]);
    e.0[16..24].copy_from_slice(&first.to_le_bytes());
    e.place(first, last);
    for (i, unit) in name.encode_utf16().enumerate() {
        e.0[56 + 2 * i..58 + 2 * i].copy_from_slice(&unit.to_le_bytes());
    }
    e
}

#[cfg(test)]
pub fn test_table(parts: &[Entry]) -> Table {
    let mut entries = parts.to_vec();
    entries.resize(ENTRY_COUNT, Entry::empty());
    Table {
        disk_guid: [0x42; 16],
        entries,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const TOTAL: u64 = 16_384;
    const STICK_SECTORS: u64 = 120_832_000;

    fn blank(total: u64) -> Cursor<Vec<u8>> {
        Cursor::new(vec![0; (total * SECTOR) as usize])
    }

    fn image_table() -> Table {
        test_table(&[
            test_entry("ESP", 2048, 3071),
            test_entry("root-a", 4096, 4607),
        ])
    }

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn encoded_table_reads_back_from_the_primary_or_the_backup() {
        let table = test_table(&[
            test_entry("ESP", 2048, 3071),
            test_entry("data", 8192, 12287),
        ]);
        let mut disk = blank(TOTAL);
        for (lba, bytes) in encode(&table, TOTAL) {
            write_sectors(&mut disk, lba, &bytes).unwrap();
        }
        assert_eq!(
            read_existing(&mut disk, TOTAL).unwrap(),
            Some(table.clone())
        );
        disk.get_mut()[SECTOR as usize..2 * SECTOR as usize].fill(0);
        assert_eq!(read_existing(&mut disk, TOTAL).unwrap(), Some(table));
    }

    #[test]
    fn blank_and_bare_mbr_sticks_have_no_table() {
        let mut disk = blank(TOTAL);
        assert_eq!(read_existing(&mut disk, TOTAL).unwrap(), None);
        disk.get_mut()[510..512].copy_from_slice(&[0x55, 0xAA]);
        assert_eq!(read_existing(&mut disk, TOTAL).unwrap(), None);
    }

    #[test]
    fn an_empty_stick_is_an_error_not_a_panic() {
        assert!(read_existing(&mut Cursor::new(Vec::new()), 0).is_err());
    }

    #[test]
    fn mbr_partitions_are_refused() {
        let mut disk = blank(TOTAL);
        let mbr = &mut disk.get_mut()[..512];
        mbr[446 + 4] = 0x0C;
        mbr[510..].copy_from_slice(&[0x55, 0xAA]);
        assert!(read_existing(&mut disk, TOTAL).is_err());
    }

    #[test]
    fn blank_stick_gets_the_image_layout() {
        let planned = plan(None, &image_table(), TOTAL, [1; 16]).unwrap();
        let places: Vec<(&str, u64, u64)> = planned
            .placed
            .iter()
            .map(|p| (p.name.as_str(), p.to, p.sectors))
            .collect();
        assert_eq!(
            places,
            vec![
                ("ESP", 2048, 1024),
                ("root-a", 4096, 512),
                ("root-b", 6144, 512)
            ]
        );
        assert_eq!(planned.notes.len(), 1);
        assert_eq!(planned.table.disk_guid, [1; 16]);
    }

    #[test]
    fn data_is_one_percent_of_the_stick_within_limits() {
        const GIB: u64 = 2048 * 1024;
        assert_eq!(data_sectors(4 * GIB), 4 * GIB / 100 / ALIGN * ALIGN);
        assert_eq!(data_sectors(GIB), DATA_MIN);
        assert_eq!(data_sectors(256 * GIB), DATA_MAX);
    }

    #[test]
    fn a_big_stick_gets_only_what_the_system_needs() {
        let image = image_with_root(1000);
        let planned = plan(None, &image, 256 * 2048 * 1024, [7; 16]).unwrap();
        let end = planned.table.used().map(|e| e.last()).max().unwrap();
        let used = (end + 1) / 2048;
        assert_eq!(used, 1 + 256 + 2000 + 256);
        assert!(planned.notes.is_empty());
        let names: Vec<String> = planned.table.used().map(|e| e.name()).collect();
        assert_eq!(names, ["ESP", "root-a", "data", "root-b"]);
        let mut uniques: Vec<[u8; 16]> = planned
            .table
            .used()
            .map(|e| e.0[16..32].try_into().unwrap())
            .collect();
        uniques.sort();
        uniques.dedup();
        assert_eq!(uniques.len(), 4);
    }

    #[test]
    fn a_four_gib_stick_with_a_one_gib_image_gets_two_slots() {
        let image = image_with_root(1000);
        let planned = plan(None, &image, 4 * 2048 * 1024, [7; 16]).unwrap();
        let names: Vec<String> = planned.table.used().map(|e| e.name()).collect();
        assert_eq!(names, ["ESP", "root-a", "data", "root-b"]);
        let data = planned.table.used().find(|e| e.name() == "data").unwrap();
        assert_eq!(data.sectors(), data_sectors(4 * 2048 * 1024));
    }

    #[test]
    fn a_stick_without_room_for_the_second_slot_keeps_a_single_slot() {
        let image = image_with_root(1000);
        let planned = plan(None, &image, 1100 * 2048, [7; 16]).unwrap_err();
        assert!(planned.contains("no room"));
        let planned = plan(None, &image, 1500 * 2048, [7; 16]).unwrap();
        let names: Vec<String> = planned.table.used().map(|e| e.name()).collect();
        assert!(!names.contains(&"root-b".to_string()), "{names:?}");
        assert!(planned.notes.iter().any(|n| n.contains("second")));
    }

    #[test]
    fn guid_text_becomes_mixed_endian_bytes() {
        let b = guid_bytes("0FC63DAF-8483-4772-8E79-3D69D8477DE4");
        assert_eq!(b[..4], [0xAF, 0x3D, 0xC6, 0x0F]);
        assert_eq!(b[8..], [0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4]);
    }

    #[test]
    fn existing_data_partition_is_kept_and_old_image_partitions_replaced() {
        let existing = test_table(&[
            test_entry("ESP", 2048, 4095),
            test_entry("root-a", 4096, 5119),
            test_entry("data", 8192, 12287),
        ]);
        let planned = plan(Some(&existing), &image_table(), TOTAL, [1; 16]).unwrap();
        assert_eq!(planned.table.disk_guid, existing.disk_guid);
        assert_eq!(planned.table.used().count(), 4);
        assert!(
            planned
                .table
                .entries
                .contains(&test_entry("data", 8192, 12287))
        );
        let places: Vec<u64> = planned.placed.iter().take(2).map(|p| p.to).collect();
        assert_eq!(places, vec![2048, 4096]);
    }

    #[test]
    fn refuses_when_the_kept_partitions_leave_no_room() {
        let existing = test_table(&[test_entry("Basic data", 2048, TOTAL - 34)]);
        let err = plan(Some(&existing), &image_table(), TOTAL, [1; 16]).unwrap_err();
        assert!(err.contains("no room"), "{err}");
    }

    fn first_boot_stick() -> Table {
        const MIB: u64 = 2048;
        test_table(&[
            test_entry("ESP", MIB, 257 * MIB - 1),
            test_entry("root-a", 257 * MIB, 877 * MIB - 1),
            test_entry("data", 1497 * MIB, STICK_SECTORS - BACKUP_SECTORS - 1),
        ])
    }

    fn image_with_root(root_mib: u64) -> Table {
        const MIB: u64 = 2048;
        test_table(&[
            test_entry("ESP", MIB, 257 * MIB - 1),
            test_entry("root-a", 1000 * MIB, 1000 * MIB + root_mib * MIB - 1),
        ])
    }

    #[test]
    fn a_root_up_to_the_reserved_gap_fits_and_data_is_not_touched() {
        let existing = first_boot_stick();
        let planned = plan(
            Some(&existing),
            &image_with_root(1240),
            STICK_SECTORS,
            [1; 16],
        )
        .unwrap();
        let root = planned.placed.iter().find(|p| p.name == "root-a").unwrap();
        assert_eq!(root.to, 257 * 2048);
        assert!(planned.table.entries.contains(&existing.entries[2]));
    }

    #[test]
    fn a_root_past_the_reserved_gap_has_no_room_without_shrinking_data() {
        let err = plan(
            Some(&first_boot_stick()),
            &image_with_root(1241),
            STICK_SECTORS,
            [1; 16],
        )
        .unwrap_err();
        assert!(err.contains("no room"), "{err}");
        assert!(err.contains("shrinking the saved data"), "{err}");
    }

    #[test]
    fn refuses_overlapping_partitions() {
        let existing = test_table(&[test_entry("a", 2048, 4096), test_entry("b", 4000, 5000)]);
        let err = plan(Some(&existing), &image_table(), TOTAL, [1; 16]).unwrap_err();
        assert!(err.contains("overlap"), "{err}");
    }

    #[test]
    fn encode_puts_the_backup_at_the_end_of_the_disk() {
        let table = image_table();
        let writes = encode(&table, TOTAL);
        let (backup_entries, backup_header) = (writes[3].0, writes[4].0);
        assert_eq!(backup_header, TOTAL - 1);
        assert_eq!(backup_entries, TOTAL - 33);
        let header = &writes[4].1;
        assert_eq!(u64_at(header, 24), TOTAL - 1);
        assert_eq!(u64_at(header, 32), 1);
        assert_eq!(u64_at(header, 48), TOTAL - 34);
    }
}
