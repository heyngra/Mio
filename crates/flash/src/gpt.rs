use std::io::{self, Read, Seek, SeekFrom, Write};

use crate::exfat;
use mio_util::gpt::{
    ENTRY_COUNT, ENTRY_SIZE, Header, HeaderFields, build_header, crc32, decode_name, guid_bytes,
    u64_at,
};

pub const SECTOR: u64 = 512;
const ENTRY_SECTORS: u64 = (ENTRY_SIZE * ENTRY_COUNT) as u64 / SECTOR;
const FIRST_USABLE: u64 = 2 + ENTRY_SECTORS;
const BACKUP_SECTORS: u64 = ENTRY_SECTORS + 1;
const ALIGN: u64 = 2048;
pub const CLEAR_SECTORS: u64 = ALIGN;
const LINUX_FS: &str = "0FC63DAF-8483-4772-8E79-3D69D8477DE4";
const BASIC_DATA: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";
const EFI_SYSTEM: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
const LINUX_ROOT: &str = "4F68BCE3-E8CD-4DB1-96E7-FBCAF984B709";
const ESP: &str = "ESP";
const ROOT: &str = "root-a";
const SPARE: &str = "root-b";
const DATA: &str = "data";
const MEDIA: &str = "mio-media";
pub const MEDIA_MIN: u64 = exfat::MIN_SECTORS;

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
        decode_name(&self.0)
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

    pub fn unique_guid(&self) -> [u8; 16] {
        self.0[16..32].try_into().expect("sixteen bytes")
    }

    pub fn attributes(&self) -> u64 {
        u64_at(&self.0, 48)
    }

    pub fn is_media(&self) -> bool {
        self.is_used()
            && self.type_guid() == guid_bytes(BASIC_DATA)
            && media_number(&self.name()).is_some()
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
    pub media: Option<Media>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    pub label: String,
    pub serial: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSpec {
    pub label: String,
    pub sectors: u64,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub table: Table,
    pub placed: Vec<Placed>,
    pub notes: Vec<String>,
}

pub fn needs(image: &Table, total: u64) -> (u64, u64) {
    let images: u64 = image.used().map(|p| align_up(p.sectors())).sum();
    let spare = image
        .used()
        .find(|p| p.name() == ROOT)
        .map_or(0, |p| align_up(p.sectors()));
    let base = images + data_sectors(total) + ALIGN + BACKUP_SECTORS + 1;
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
    (t == guid_bytes(BASIC_DATA) || t == guid_bytes(LINUX_FS))
        && entry.attributes() & LEGACY_BOOTABLE == 0
}

pub fn data_sectors(total: u64) -> u64 {
    // Keep in sync with wanted_mib in mio-data. Round disk capacity down to MiB first.
    let total_mib = total / ALIGN;
    (total_mib / 50).min(total_mib / 10).clamp(16, 4096) * ALIGN
}

pub fn read_sectors<D: Read + Seek>(disk: &mut D, lba: u64, count: u64) -> Result<Vec<u8>, String> {
    let offset = lba.checked_mul(SECTOR).ok_or("invalid sector offset")?;
    let len = count
        .checked_mul(SECTOR)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or("invalid sector count")?;
    let mut buf = vec![0u8; len];
    disk.seek(SeekFrom::Start(offset))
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

pub fn read_image<D: Read + Seek>(disk: &mut D) -> Result<(Table, u64), String> {
    let sector = read_sectors(disk, 1, 1)?;
    let header = parse_header(&sector, 1)?;
    let total = header.alt_lba.checked_add(1).ok_or("invalid image size")?;
    let first = u64_at(&sector, 40);
    let entry_end = header.entries_lba.checked_add(ENTRY_SECTORS);
    if header.entries_lba < 2
        || entry_end.is_none_or(|end| end > first)
        || first < FIRST_USABLE
        || first > header.last_usable
        || header.last_usable > last_usable(total)
        || total > u64::MAX / SECTOR
    {
        return Err("the image GPT has invalid partition bounds".into());
    }
    let table = read_table_at(disk, 1)?;
    validate_image(&table, first, header.last_usable)?;
    Ok((table, total))
}

fn system_type(name: &str) -> Option<&'static str> {
    match name {
        ESP => Some(EFI_SYSTEM),
        ROOT | SPARE => Some(LINUX_ROOT),
        _ => None,
    }
}

fn validate_image(image: &Table, first: u64, last: u64) -> Result<Vec<&Entry>, String> {
    let parts: Vec<_> = image.used().collect();
    let find = |name| parts.iter().copied().find(|p| p.name() == name);
    let (Some(esp), Some(root)) = (find(ESP), find(ROOT)) else {
        return Err("the image must contain an ESP and a root-a partition".into());
    };
    if parts.len() != 2
        || esp.type_guid() != guid_bytes(EFI_SYSTEM)
        || root.type_guid() != guid_bytes(LINUX_ROOT)
    {
        return Err("the image must contain only Mio's EFI system and root partitions".into());
    }
    if image.disk_guid == [0; 16]
        || esp.0[16..32] == root.0[16..32]
        || parts.iter().any(|p| {
            p.0[16..32] == [0; 16] || p.first() < first || p.last() < p.first() || p.last() > last
        })
        || (esp.first() <= root.last() && root.first() <= esp.last())
    {
        return Err("the image partitions have invalid or overlapping ranges or GUIDs".into());
    }
    Ok(parts)
}

pub fn read_existing<D: Read + Seek>(disk: &mut D, total: u64) -> Result<Option<Table>, String> {
    if total == 0 {
        return Err("the stick has no sectors".into());
    }
    let head = read_sectors(disk, 0, total.min(ALIGN))?;
    let mut read = |lba| {
        let table = read_table_at(disk, lba)?;
        validate_stick(&table, last_usable(total))?;
        Ok::<_, String>(table)
    };
    let found = match (read(1), read(total - 1)) {
        (Ok(primary), Ok(backup)) if primary != backup => {
            return Err("the primary and backup GPT tables disagree".into());
        }
        (Ok(table), _) | (_, Ok(table)) => Ok(table),
        (_, Err(error)) => Err(error),
    };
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

fn parse_header(sector: &[u8], lba: u64) -> Result<Header, String> {
    let header = Header::parse(sector)?;
    if header.my_lba != lba {
        return Err(format!(
            "the GPT header claims LBA {} instead of {lba}",
            header.my_lba
        ));
    }
    if header.count != ENTRY_COUNT || header.entry_size != ENTRY_SIZE {
        return Err("the GPT uses an entry layout this tool does not know".into());
    }
    Ok(header)
}

fn validate_stick(table: &Table, last: u64) -> Result<(), String> {
    let mut partitions: Vec<_> = table.used().collect();
    partitions.sort_by_key(|e| e.first());
    if partitions
        .iter()
        .any(|e| e.first() < FIRST_USABLE || e.last() > last || e.first() > e.last())
        || partitions
            .windows(2)
            .any(|pair| pair[0].last() >= pair[1].first())
    {
        return Err("the stick's partitions overlap or lie outside the usable area".into());
    }
    Ok(())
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
    let parts = validate_image(image, FIRST_USABLE, u64::MAX / SECTOR - 1)?;

    let (disk_guid, mut entries) = match existing {
        Some(table) => {
            validate_stick(table, last_usable)?;
            let esp = table.used().filter(|e| e.name() == ESP).count();
            let root = table.used().filter(|e| e.name() == ROOT).count();
            let spare = table.used().filter(|e| e.name() == SPARE).count();
            if (esp > 0 || root > 0 || spare > 0) && (esp != 1 || root != 1 || spare > 1) {
                return Err("the stick does not have an unambiguous Mio system layout".into());
            }
            let kept = table
                .entries
                .iter()
                .map(|e| {
                    let name = e.name();
                    match system_type(&name).filter(|_| e.is_used()) {
                        Some(kind) if e.type_guid() == guid_bytes(kind) => Ok(Entry::empty()),
                        Some(_) => Err(format!("partition {name} has a different type and cannot be replaced in keep mode")),
                        None => Ok(e.clone()),
                    }
                })
                .collect::<Result<_, _>>()?;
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
    for &part in &parts {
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
            media: None,
        });
    }

    let needs_data = !spans.iter().any(|(_, _, n)| n == DATA);
    let data_size = data_sectors(total);
    let root = parts
        .into_iter()
        .find(|p| p.name() == ROOT)
        .ok_or("the image must contain a root-a partition")?;
    let mut after_spare = free.clone();
    let mut spare_to = take_space(&mut after_spare, root.sectors());
    let mut data_to = None;
    // Put the spare first when both fit so data can grow into the free space.
    if needs_data {
        data_to = take_space(&mut after_spare, data_size);
        if data_to.is_none() {
            data_to = take_space(&mut free, data_size);
            spare_to = take_space(&mut free, root.sectors());
        }
    }

    let mut notes = Vec::new();
    let mut unique = 0u8;
    let mut reserve = |entries: &mut Vec<Entry>,
                       placed: &mut Vec<Placed>,
                       mut entry: Entry,
                       to: u64,
                       sectors: u64|
     -> Result<(), String> {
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
            media: None,
        });
        entries[slot] = entry;
        Ok(())
    };
    if let Some(to) = spare_to {
        let mut spare = root.clone();
        spare.set_name(SPARE);
        reserve(&mut entries, &mut placed, spare, to, root.sectors())?;
    } else {
        notes.push(format!(
            "no room for a second {} root slot ({} is needed): updates will replace the system in place, with no fallback",
            size(root.sectors()),
            size(root.sectors())
        ));
    }
    if needs_data {
        if let Some(to) = data_to {
            let data = Entry::new(LINUX_FS, [0; 16], DATA);
            reserve(&mut entries, &mut placed, data, to, data_size)?;
        } else {
            notes.push(format!(
                "no room for the {} data partition: the first boot looks for room again, and without it nothing is saved",
                size(data_size)
            ));
        }
    }
    Ok(Plan {
        table: Table { disk_guid, entries },
        placed,
        notes,
    })
}

fn media_number(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(MEDIA)?;
    if rest.is_empty() {
        return Some(1);
    }
    let digits = rest.strip_prefix('-')?;
    (!digits.starts_with('0') && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

fn next_media_name(table: &Table) -> String {
    let taken: Vec<u32> = table
        .used()
        .filter_map(|e| media_number(&e.name()))
        .collect();
    match (1..).find(|n| !taken.contains(n)) {
        Some(1) | None => MEDIA.to_owned(),
        Some(n) => format!("{MEDIA}-{n}"),
    }
}

pub fn headroom(table: &Table, total: u64) -> u64 {
    let root = table
        .used()
        .find(|e| e.name() == ROOT)
        .map_or(0, Entry::sectors);
    align_up(root + root / 4) + ALIGN + data_sectors(total)
}

pub fn free_spans(table: &Table, total: u64) -> Vec<(u64, u64)> {
    let mut used: Vec<_> = table.used().map(|e| (e.first(), e.last())).collect();
    used.sort_unstable();
    gaps(&used, FIRST_USABLE, last_usable(total))
        .into_iter()
        .filter_map(|(first, last)| {
            let first = align_up(first);
            let end = (last + 1) / ALIGN * ALIGN;
            (end > first).then(|| (first, end - first))
        })
        .collect()
}

pub fn room_in(table: &Table, total: u64, span: (u64, u64), reserve: u64) -> u64 {
    let (first, sectors) = span;
    let after = table.used().any(|e| e.first() > first);
    if after {
        sectors
    } else {
        let end = (last_usable(total) + 1) / ALIGN * ALIGN;
        end.saturating_sub(first)
            .saturating_sub(reserve)
            .min(sectors)
            / ALIGN
            * ALIGN
    }
}

pub fn media_room(table: &Table, total: u64) -> Option<(u64, u64)> {
    let reserve = headroom(table, total);
    free_spans(table, total)
        .into_iter()
        .map(|span| (span.0, room_in(table, total, span, reserve)))
        .filter(|&(_, room)| room >= MEDIA_MIN)
        .max_by_key(|&(_, room)| room)
}

pub fn max_media_sectors(existing: Option<&Table>, image: &Table, total: u64) -> u64 {
    plan(existing, image, total, [1; 16])
        .ok()
        .filter(|p| p.notes.is_empty())
        .and_then(|p| media_room(&p.table, total))
        .map_or(0, |(_, room)| room)
}

pub fn plan_with_media(
    existing: Option<&Table>,
    image: &Table,
    total: u64,
    new_guid: [u8; 16],
    media: Option<&MediaSpec>,
) -> Result<Plan, String> {
    let mut plan = plan(existing, image, total, new_guid)?;
    let Some(media) = media else {
        return Ok(plan);
    };
    let label = exfat::clean_label(&media.label)?;
    let sectors = media.sectors / ALIGN * ALIGN;
    let (mut first, room) = media_room(&plan.table, total)
        .filter(|_| plan.notes.is_empty())
        .ok_or("there is no room for an anime partition")?;
    if !(MEDIA_MIN..=room).contains(&sectors) {
        return Err(format!(
            "the anime partition must be between {} and {}",
            size(MEDIA_MIN),
            size(room)
        ));
    }
    if let Some(data) = plan
        .placed
        .iter_mut()
        .find(|p| p.name == DATA && p.from.is_none() && p.to + p.sectors == first)
    {
        first = data.to;
        data.to = first + sectors;
        let (to, last) = (data.to, data.to + data.sectors - 1);
        if let Some(entry) = plan.table.entries.iter_mut().find(|e| e.name() == DATA) {
            entry.place(to, last);
        }
    }
    let mut unique = new_guid;
    unique[15] = 0xA0;
    let serial = u32::from_le_bytes([new_guid[0], new_guid[1], new_guid[2], new_guid[3]]);
    let name = add_media(&mut plan.table, unique, first, sectors)?;
    plan.placed.push(Placed {
        name,
        from: None,
        to: first,
        sectors,
        media: Some(Media { label, serial }),
    });
    Ok(plan)
}

pub fn add_media(
    table: &mut Table,
    unique: [u8; 16],
    first: u64,
    sectors: u64,
) -> Result<String, String> {
    let last = first
        .checked_add(sectors)
        .and_then(|end| end.checked_sub(1))
        .ok_or("invalid partition size")?;
    if !first.is_multiple_of(ALIGN) || !sectors.is_multiple_of(ALIGN) || sectors < MEDIA_MIN {
        return Err("the anime partition has an invalid size or start".into());
    }
    if table.used().any(|e| first <= e.last() && e.first() <= last) {
        return Err("the anime partition would overlap another partition".into());
    }
    if table.used().any(|e| e.unique_guid() == unique) {
        return Err("the partition GUID is already in use".into());
    }
    let name = next_media_name(table);
    let slot = table
        .entries
        .iter()
        .position(|e| !e.is_used())
        .ok_or("the partition table has no free entry")?;
    let mut entry = Entry::new(BASIC_DATA, unique, &name);
    entry.place(first, last);
    table.entries[slot] = entry;
    Ok(name)
}

pub fn remove_media(table: &mut Table, index: usize) -> Result<(), String> {
    let entry = table
        .entries
        .get_mut(index)
        .filter(|e| e.is_media())
        .ok_or("only an anime partition made by Mio can be deleted")?;
    *entry = Entry::empty();
    Ok(())
}

pub fn read_installed<D: Read + Seek>(disk: &mut D, total: u64) -> Result<Table, String> {
    let mut read = |lba| {
        let table = read_table_at(disk, lba)?;
        validate_stick(&table, last_usable(total))?;
        Ok::<_, String>(table)
    };
    read(1).or_else(|_| read(total - 1))
}

fn align_up(sectors: u64) -> u64 {
    sectors.div_ceil(ALIGN) * ALIGN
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
        (
            1,
            build_header(
                SECTOR as usize,
                &HeaderFields {
                    guid: table.disk_guid,
                    my_lba: 1,
                    alt_lba: last,
                    first_usable: FIRST_USABLE,
                    last_usable,
                    entries_lba: 2,
                    entries_crc: crc,
                },
            ),
        ),
        (2, entries.clone()),
        (last - ENTRY_SECTORS, entries),
        (
            last,
            build_header(
                SECTOR as usize,
                &HeaderFields {
                    guid: table.disk_guid,
                    my_lba: last,
                    alt_lba: 1,
                    first_usable: FIRST_USABLE,
                    last_usable,
                    entries_lba: last - ENTRY_SECTORS,
                    entries_crc: crc,
                },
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

pub fn size(sectors: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    let bytes = (sectors * SECTOR) as f64;
    if bytes >= 1024.0 * MIB {
        format!("{:.1} GiB", bytes / (1024.0 * MIB))
    } else {
        format!("{:.0} MiB", bytes / MIB)
    }
}

#[cfg(any(test, feature = "testing"))]
pub fn data_table(parts: &[(&str, u64, u64)]) -> Table {
    let mut entries: Vec<Entry> = parts
        .iter()
        .enumerate()
        .map(|(i, &(name, first, last))| {
            let mut e = Entry::new(
                system_type(name).unwrap_or(BASIC_DATA),
                [i as u8 + 1; 16],
                name,
            );
            e.place(first, last);
            e
        })
        .collect();
    entries.resize(ENTRY_COUNT, Entry::empty());
    Table {
        disk_guid: [0x42; 16],
        entries,
    }
}

#[cfg(test)]
pub fn test_entry(name: &str, first: u64, last: u64) -> Entry {
    let mut e = Entry::empty();
    e.0[..16].copy_from_slice(&system_type(name).map_or([0xA2; 16], guid_bytes));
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
    fn data_layout_matches_first_boot_policy() {
        let image = image_with_root(1000);
        #[cfg(unix)]
        let shell_policy = include_str!("../../../image/mkosi.extra/usr/local/bin/mio-data")
            .split_once("\nmkdir -p ")
            .unwrap()
            .0;
        for (total_mib, expected_mib) in [
            (4 * 1024, 81),
            (8 * 1024, 163),
            (16 * 1024, 327),
            (32 * 1024, 655),
            (64 * 1024, 1310),
            (256 * 1024, 4096),
        ] {
            let total = total_mib * ALIGN;
            let planned = plan(None, &image, total, [7; 16]).unwrap();
            let spare = planned.table.used().find(|e| e.name() == SPARE).unwrap();
            let data = planned.table.used().find(|e| e.name() == DATA).unwrap();
            assert_eq!(data.first(), spare.last() + 1);
            assert_eq!(
                data.sectors(),
                expected_mib * ALIGN,
                "{total_mib} MiB stick"
            );
            #[cfg(unix)]
            {
                let output = std::process::Command::new("sh")
                    .args(["-c", &format!("{shell_policy}\nwanted_mib {total_mib} 0 0")])
                    .output()
                    .unwrap();
                assert!(output.status.success());
                assert_eq!(output.stdout, format!("{expected_mib}\n").as_bytes());
            }
        }
        assert_eq!(data_sectors(1024 * ALIGN), 20 * ALIGN);
        assert_eq!(data_sectors(100 * ALIGN), 16 * ALIGN);
    }

    #[test]
    fn a_big_stick_gets_only_what_the_system_needs() {
        let image = image_with_root(1000);
        let planned = plan(None, &image, 256 * 2048 * 1024, [7; 16]).unwrap();
        let end = planned.table.used().map(|e| e.last()).max().unwrap();
        let used = (end + 1) / 2048;
        assert_eq!(used, 1 + 256 + 2000 + 4096);
        assert!(planned.notes.is_empty());
        let names: Vec<String> = planned.table.used().map(|e| e.name()).collect();
        assert_eq!(names, ["ESP", "root-a", "root-b", "data"]);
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
    fn a_stick_without_room_for_the_second_slot_keeps_a_single_slot() {
        let image = image_with_root(1000);
        let planned = plan(None, &image, 1100 * 2048, [7; 16]).unwrap_err();
        assert!(planned.contains("no room"));
        let planned = plan(None, &image, 2280 * ALIGN, [7; 16]).unwrap();
        let names: Vec<String> = planned.table.used().map(|e| e.name()).collect();
        assert_eq!(names, ["ESP", "root-a", "data"]);
        assert!(planned.notes.iter().any(|n| n.contains("second")));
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

    const GIB: u64 = 1024 * ALIGN;

    fn media(gib: u64) -> MediaSpec {
        MediaSpec {
            label: "Anime".into(),
            sectors: gib * GIB,
        }
    }

    fn order(table: &Table) -> Vec<String> {
        let mut parts: Vec<_> = table.used().collect();
        parts.sort_by_key(|e| e.first());
        parts.iter().map(|e| e.name()).collect()
    }

    #[test]
    fn a_new_stick_puts_the_anime_partition_before_the_saved_data() {
        let image = image_with_root(1000);
        let total = 32 * GIB;
        let planned = plan_with_media(None, &image, total, [7; 16], Some(&media(20))).unwrap();
        assert_eq!(
            order(&planned.table),
            ["ESP", "root-a", "root-b", "mio-media", "data"]
        );
        let last = planned.table.used().map(Entry::last).max().unwrap();
        assert!(last_usable(total) - last >= headroom(&planned.table, total) - ALIGN);
        validate_stick(&planned.table, last_usable(total)).unwrap();
        let media = planned.placed.iter().find(|p| p.media.is_some()).unwrap();
        let entry = planned.table.used().find(|e| e.is_media()).unwrap();
        assert_eq!((media.to, media.sectors), (entry.first(), 20 * GIB));
        let data = planned.placed.iter().find(|p| p.name == DATA).unwrap();
        let entry = planned.table.used().find(|e| e.name() == DATA).unwrap();
        assert_eq!((data.to, data.sectors), (entry.first(), entry.sectors()));
        assert!(encode(&planned.table, total).len() == 5);
    }

    #[test]
    fn the_largest_anime_partition_leaves_room_for_updates() {
        let image = image_with_root(1000);
        for total in [8 * GIB, 16 * GIB, 32 * GIB, 238 * GIB] {
            let most = max_media_sectors(None, &image, total);
            assert_eq!(most % ALIGN, 0);
            assert!(most >= MEDIA_MIN);
            let spec = |sectors| MediaSpec {
                label: "Anime".into(),
                sectors,
            };
            let planned = plan_with_media(None, &image, total, [7; 16], Some(&spec(most))).unwrap();
            let last = planned.table.used().map(Entry::last).max().unwrap();
            assert!(last_usable(total) - last >= 1250 * ALIGN);
            assert!(
                plan_with_media(None, &image, total, [7; 16], Some(&spec(most + ALIGN))).is_err()
            );
            assert!(
                plan_with_media(None, &image, total, [7; 16], Some(&spec(MEDIA_MIN - ALIGN)))
                    .is_err()
            );
        }
        assert_eq!(max_media_sectors(None, &image, 3 * GIB), 0);
    }

    #[test]
    fn a_kept_anime_partition_survives_and_the_next_one_gets_a_number() {
        let image = image_with_root(1000);
        let total = 64 * GIB;
        let first = plan_with_media(None, &image, total, [7; 16], Some(&media(10))).unwrap();
        let kept = first.table.used().find(|e| e.is_media()).unwrap().clone();
        let again = plan(Some(&first.table), &image, total, [8; 16]).unwrap();
        assert!(again.table.entries.contains(&kept));
        assert!(again.placed.iter().all(|p| p.media.is_none()));
        let second =
            plan_with_media(Some(&first.table), &image, total, [8; 16], Some(&media(5))).unwrap();
        assert!(second.table.entries.contains(&kept));
        assert_eq!(second.placed.last().unwrap().name, "mio-media-2");
        assert_eq!(second.table.used().filter(|e| e.is_media()).count(), 2);
    }

    #[test]
    fn only_media_partitions_made_by_mio_can_be_removed() {
        let mut table = data_table(&[
            ("ESP", 2048, 4095),
            ("root-a", 4096, 6143),
            ("data", 6144, 8191),
            ("Basic data partition", 8192, 10239),
            ("mio-media", 10240, 12287),
            ("mio-media-x", 12288, 14335),
            ("mio-media-02", 14336, 16383),
        ]);
        table.entries[7] = test_entry("mio-media-3", 16384, 18431);
        for index in [0, 1, 2, 3, 5, 6, 7, 8, 500] {
            let before = table.clone();
            assert!(remove_media(&mut table, index).is_err(), "{index}");
            assert_eq!(table, before);
        }
        remove_media(&mut table, 4).unwrap();
        assert!(!table.entries[4].is_used());
        assert_eq!(next_media_name(&table), "mio-media");
    }

    #[test]
    fn a_media_partition_never_overlaps() {
        let mut table = data_table(&[("ESP", 2048, 4095), ("data", 2 * GIB, 3 * GIB - 1)]);
        assert!(add_media(&mut table, [9; 16], GIB, GIB).is_ok());
        assert!(add_media(&mut table, [8; 16], GIB / 2, GIB).is_err());
        assert!(add_media(&mut table, [8; 16], 3 * GIB - ALIGN, GIB).is_err());
        assert!(add_media(&mut table, [8; 16], 3 * GIB + 1, GIB).is_err());
        assert!(add_media(&mut table, [9; 16], 3 * GIB, GIB).is_err());
        assert!(add_media(&mut table, [8; 16], u64::MAX / ALIGN * ALIGN, GIB).is_err());
    }

    #[test]
    fn golden_encode_bytes() {
        use sha2::{Digest, Sha256};
        let planned = plan(None, &image_with_root(1000), 4 * 2048 * 1024, [7; 16]).unwrap();
        let mut h = Sha256::new();
        for (lba, bytes) in encode(&planned.table, 4 * 2048 * 1024) {
            h.update(lba.to_le_bytes());
            h.update(&bytes);
        }
        let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "282e5e1d0ea65a35563f974f1e3ef45f61eccc15bbc349db61503b32a33c9282"
        );
    }
}
