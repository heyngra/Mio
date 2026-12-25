use std::fmt;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest as _, Sha256};

use crate::exfat;
use crate::gpt::{self, Placed, Plan, SECTOR, Table};

const CHUNK_SECTORS: u64 = 2048;
// mio-data recognizes this marker, which mkfs.ext4 replaces with its superblock.
const DATA_MARKER: &[u8] = b"MIO-DATA-UNFORMATTED-v1";
const DATA_MARKER_OFFSET: usize = 1024;

pub struct Image<R> {
    pub source: R,
    pub table: Table,
    pub sectors: u64,
}

#[derive(Debug)]
pub enum ImageError {
    Size(u64),
    Table(String),
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Size(len) => write!(f, "is not a disk image ({len} bytes)"),
            Self::Table(e) => write!(f, "has no usable partition table: {e}"),
        }
    }
}

impl<R: Read + Seek> Image<R> {
    pub fn new(mut source: R, len: u64) -> Result<Self, ImageError> {
        if len == 0 || !len.is_multiple_of(SECTOR) {
            return Err(ImageError::Size(len));
        }
        let (table, sectors) = gpt::read_image(&mut source).map_err(ImageError::Table)?;
        if sectors != len / SECTOR {
            return Err(ImageError::Table(
                "the GPT size differs from the image file size".into(),
            ));
        }
        Ok(Self {
            source,
            table,
            sectors: len / SECTOR,
        })
    }
}

pub struct Progress<'a> {
    pub placed: &'a Placed,
    pub sectors_done: u64,
    pub written: u64,
    pub total: u64,
}

pub fn random_guid() -> Result<[u8; 16], String> {
    let bytes = mio_util::random::random_bytes(16)
        .map_err(|e| format!("cannot get random bytes for the disk GUID: {e}"))?;
    Ok(bytes.try_into().expect("sixteen bytes"))
}

#[derive(Debug)]
pub enum WriteError {
    Cancelled,
    Image(io::Error),
    Disk(String, io::Error),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => write!(f, "cancelled"),
            Self::Image(e) => write!(f, "reading the image failed: {e}"),
            Self::Disk(name, e) => write!(f, "writing {name} failed: {e}"),
        }
    }
}

impl From<WriteError> for String {
    fn from(e: WriteError) -> Self {
        e.to_string()
    }
}

pub type Digest = [u8; 32];

pub struct TrackedWrite<'a, D> {
    disk: &'a mut D,
    attempted: bool,
}

impl<'a, D> TrackedWrite<'a, D> {
    pub fn new(disk: &'a mut D) -> Self {
        Self {
            disk,
            attempted: false,
        }
    }

    pub fn attempted(&self) -> bool {
        self.attempted
    }
}

impl<D: Write> Write for TrackedWrite<'_, D> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.attempted = true;
        self.disk.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.disk.flush()
    }
}

impl<D: Seek> Seek for TrackedWrite<'_, D> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.disk.seek(to)
    }
}

enum Fault {
    Cancelled,
    Image(io::Error),
    Disk(io::Error),
}

pub fn write_partitions<I: Read, D: Write + Seek>(
    image: &mut I,
    disk: &mut D,
    plan: &Plan,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<Vec<Digest>, WriteError> {
    let mut order: Vec<usize> = (0..plan.placed.len()).collect();
    order.sort_by_key(|&i| plan.placed[i].from.unwrap_or(u64::MAX));
    let total = plan.placed.iter().map(written_sectors).sum();
    let mut stream = Stream {
        inner: image,
        at: 0,
    };
    let mut digests = vec![[0u8; 32]; plan.placed.len()];
    let mut written = 0;
    for i in order {
        let p = &plan.placed[i];
        let mut report = |sectors_done| {
            progress(Progress {
                placed: p,
                sectors_done,
                written: written + sectors_done,
                total,
            })
        };
        report(0);
        let result = match p.from {
            Some(from) => transfer(
                &mut stream,
                from,
                disk,
                p.to,
                p.sectors,
                &mut report,
                cancel,
            ),
            None => prepare(disk, p, &mut report, cancel),
        };
        digests[i] = result.map_err(|fault| match fault {
            Fault::Cancelled => WriteError::Cancelled,
            Fault::Image(e) => WriteError::Image(e),
            Fault::Disk(e) => WriteError::Disk(shown_name(p), e),
        })?;
        written += written_sectors(p);
    }
    Ok(digests)
}

pub fn read_back<D: Read + Seek>(
    disk: &mut D,
    plan: &Plan,
    digests: &[Digest],
    writes: &[(u64, Vec<u8>)],
    progress: &mut dyn FnMut(u64, u64),
    cancel: &AtomicBool,
) -> Result<(), String> {
    if digests.len() != plan.placed.len() {
        return Err("the read-back digests do not cover the flash plan".into());
    }
    let total: u64 = plan.placed.iter().map(written_sectors).sum();
    let mut done = 0;
    let mut buf = vec![0u8; (CHUNK_SECTORS * SECTOR) as usize];
    for (p, want) in plan.placed.iter().zip(digests) {
        let mut hash = Sha256::new();
        for (start, mut left) in written_regions(p) {
            disk.seek(SeekFrom::Start(start * SECTOR))
                .map_err(|e| format!("reading the stick back failed: {e}"))?;
            while left > 0 {
                if cancel.load(Ordering::Relaxed) {
                    return Err(WriteError::Cancelled.to_string());
                }
                let n = left.min(CHUNK_SECTORS);
                let chunk = &mut buf[..(n * SECTOR) as usize];
                disk.read_exact(chunk)
                    .map_err(|e| format!("reading the stick back failed: {e}"))?;
                hash.update(&*chunk);
                left -= n;
                done += n;
                progress(done, total);
            }
        }
        if hash.finalize()[..] != want[..] {
            return Err(format!(
                "{} on the stick does not match the image; run the command again",
                p.name
            ));
        }
    }
    check_table(disk, writes)
}

pub fn disarm<D: Write + Seek>(disk: &mut D, plan: &Plan) -> Result<(), String> {
    let mut errors = Vec::new();
    for p in plan.placed.iter().filter(|p| p.from.is_some()) {
        let n = p.sectors.min(gpt::CLEAR_SECTORS) * SECTOR;
        if let Err(e) = gpt::write_sectors(disk, p.to, &vec![0; n as usize]) {
            errors.push(format!(
                "cannot clear {} after the failed write: {e}",
                p.name
            ));
        }
    }
    if let Err(e) = disk.flush() {
        errors.push(format!("cannot flush the stick: {e}"));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(". "))
    }
}

fn shown_name(p: &Placed) -> String {
    p.media
        .as_ref()
        .map_or_else(|| p.name.clone(), |media| media.label.clone())
}

fn media_bytes(p: &Placed) -> Option<Vec<u8>> {
    let media = p.media.as_ref()?;
    exfat::metadata(p.to, p.sectors, &media.label, media.serial).ok()
}

fn written_sectors(p: &Placed) -> u64 {
    written_regions(p).map(|(_, sectors)| sectors).sum()
}

fn written_regions(p: &Placed) -> impl Iterator<Item = (u64, u64)> {
    let head = if p.from.is_some() {
        p.sectors
    } else if let Some(sectors) = p
        .media
        .as_ref()
        .and_then(|_| exfat::metadata_sectors(p.sectors).ok())
    {
        sectors
    } else {
        p.sectors.min(gpt::CLEAR_SECTORS)
    };
    let tail = if p.from.is_none() && (p.name == "data" || p.media.is_some()) {
        (p.sectors - head).min(gpt::CLEAR_SECTORS)
    } else {
        0
    };
    [(p.to, head), (p.to + p.sectors - tail, tail)]
        .into_iter()
        .filter(|&(_, sectors)| sectors > 0)
}

pub fn write_table<D: Write + Seek>(disk: &mut D, writes: &[(u64, Vec<u8>)]) -> Result<(), String> {
    for (lba, bytes) in writes {
        gpt::write_sectors(disk, *lba, bytes)
            .map_err(|e| format!("writing the partition table failed: {e}"))?;
    }
    Ok(())
}

pub fn verify<I: Read + Seek, D: Read + Seek>(
    image: &mut I,
    disk: &mut D,
    plan: &Plan,
    writes: &[(u64, Vec<u8>)],
) -> Result<(), String> {
    for p in &plan.placed {
        let same = if let Some(from) = p.from {
            matches_image(image, from, disk, p.to, p.sectors)
                .map_err(|e| format!("reading the stick back failed: {e}"))?
        } else {
            let mut same = true;
            for (start, sectors) in written_regions(p) {
                same &=
                    gpt::read_sectors(disk, start, sectors)? == prepared_bytes(p, start, sectors);
            }
            same
        };
        if !same {
            return Err(format!(
                "{} on the stick does not match the image; run the command again",
                p.name
            ));
        }
    }
    check_table(disk, writes)
}

fn check_table<D: Read + Seek>(disk: &mut D, writes: &[(u64, Vec<u8>)]) -> Result<(), String> {
    for (lba, bytes) in writes {
        let got = gpt::read_sectors(disk, *lba, bytes.len() as u64 / SECTOR)?;
        if got != *bytes {
            return Err(format!(
                "the partition table on the stick does not match at sector {lba}; run the command again"
            ));
        }
    }
    Ok(())
}

struct Stream<'a, I> {
    inner: &'a mut I,
    at: u64,
}

impl<I: Read> Stream<'_, I> {
    fn skip_to(&mut self, offset: u64, buf: &mut [u8], cancel: &AtomicBool) -> Result<(), Fault> {
        if offset < self.at {
            return Err(Fault::Image(io::Error::other(
                "the image partitions overlap",
            )));
        }
        while self.at < offset {
            if cancel.load(Ordering::Relaxed) {
                return Err(Fault::Cancelled);
            }
            let n = (offset - self.at).min(buf.len() as u64) as usize;
            self.read_exact(&mut buf[..n]).map_err(Fault::Image)?;
        }
        Ok(())
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        self.inner.read_exact(buf)?;
        self.at += buf.len() as u64;
        Ok(())
    }
}

fn prepared_bytes(p: &Placed, start: u64, sectors: u64) -> Vec<u8> {
    if start == p.to
        && let Some(bytes) = media_bytes(p)
    {
        return bytes;
    }
    let mut bytes = vec![0; (sectors * SECTOR) as usize];
    if p.name == "data"
        && start == p.to
        && let Some(marker) =
            bytes.get_mut(DATA_MARKER_OFFSET..DATA_MARKER_OFFSET + DATA_MARKER.len())
    {
        marker.copy_from_slice(DATA_MARKER);
    }
    bytes
}

fn prepare<D: Write + Seek>(
    dst: &mut D,
    p: &Placed,
    report: &mut impl FnMut(u64),
    cancel: &AtomicBool,
) -> Result<Digest, Fault> {
    let mut hash = Sha256::new();
    let mut done = 0;
    for (start, sectors) in written_regions(p) {
        if cancel.load(Ordering::Relaxed) {
            return Err(Fault::Cancelled);
        }
        let bytes = prepared_bytes(p, start, sectors);
        gpt::write_sectors(dst, start, &bytes).map_err(Fault::Disk)?;
        hash.update(&bytes);
        done += sectors;
        report(done);
    }
    Ok(hash.finalize().into())
}

fn transfer<I: Read, D: Write + Seek>(
    src: &mut Stream<I>,
    from: u64,
    dst: &mut D,
    to: u64,
    sectors: u64,
    report: &mut impl FnMut(u64),
    cancel: &AtomicBool,
) -> Result<Digest, Fault> {
    let mut buf = vec![0u8; (CHUNK_SECTORS * SECTOR) as usize];
    src.skip_to(from * SECTOR, &mut buf, cancel)?;
    dst.seek(SeekFrom::Start(to * SECTOR))
        .map_err(Fault::Disk)?;
    let mut hash = Sha256::new();
    let mut done = 0;
    while done < sectors {
        if cancel.load(Ordering::Relaxed) {
            return Err(Fault::Cancelled);
        }
        let n = (sectors - done).min(CHUNK_SECTORS);
        let chunk = &mut buf[..(n * SECTOR) as usize];
        src.read_exact(chunk).map_err(Fault::Image)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(Fault::Cancelled);
        }
        dst.write_all(chunk).map_err(Fault::Disk)?;
        hash.update(&*chunk);
        done += n;
        report(done);
    }
    Ok(hash.finalize().into())
}

fn matches_image<I: Read + Seek, D: Read + Seek>(
    image: &mut I,
    from: u64,
    disk: &mut D,
    to: u64,
    sectors: u64,
) -> io::Result<bool> {
    image.seek(SeekFrom::Start(from * SECTOR))?;
    disk.seek(SeekFrom::Start(to * SECTOR))?;
    let mut a = vec![0u8; (CHUNK_SECTORS * SECTOR) as usize];
    let mut b = vec![0u8; a.len()];
    let mut left = sectors;
    while left > 0 {
        let n = left.min(CHUNK_SECTORS) as usize * SECTOR as usize;
        image.read_exact(&mut a[..n])?;
        disk.read_exact(&mut b[..n])?;
        if a[..n] != b[..n] {
            return Ok(false);
        }
        left -= n as u64 / SECTOR;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::gpt::{encode, read_existing, test_entry, test_table, write_sectors};

    const STICK_SECTORS: u64 = 16_384;
    const DATA_FILL: u8 = 0xD0;

    fn disk(total: u64, parts: &[(&str, u64, u64, u8)]) -> (Cursor<Vec<u8>>, Table) {
        let table = test_table(
            &parts
                .iter()
                .map(|&(name, first, sectors, _)| test_entry(name, first, first + sectors - 1))
                .collect::<Vec<_>>(),
        );
        let mut bytes = vec![0u8; (total * SECTOR) as usize];
        for &(_, first, sectors, fill) in parts {
            bytes[(first * SECTOR) as usize..((first + sectors) * SECTOR) as usize].fill(fill);
        }
        let mut cursor = Cursor::new(bytes);
        for (lba, sectors) in encode(&table, total) {
            write_sectors(&mut cursor, lba, &sectors).unwrap();
        }
        (cursor, table)
    }

    fn image() -> (Cursor<Vec<u8>>, Table) {
        disk(
            8192,
            &[("ESP", 2048, 1024, 0xE5), ("root-a", 4096, 512, 0xA7)],
        )
    }

    fn sectors(bytes: &[u8], first: u64, count: u64) -> &[u8] {
        &bytes[(first * SECTOR) as usize..((first + count) * SECTOR) as usize]
    }

    fn flash(image: &mut Cursor<Vec<u8>>, stick: &mut Cursor<Vec<u8>>, plan: &Plan) -> Vec<u64> {
        let writes = encode(&plan.table, STICK_SECTORS);
        let mut seen = Vec::new();
        let stream = image.get_ref().clone();
        let digests = write_partitions(
            &mut stream.as_slice(),
            stick,
            plan,
            &mut |p| seen.push(p.written),
            &AtomicBool::new(false),
        )
        .unwrap();
        write_table(stick, &writes).unwrap();
        verify(image, stick, plan, &writes).unwrap();
        let mut last = 0;
        read_back(
            stick,
            plan,
            &digests,
            &writes,
            &mut |done, _| last = done,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(seen.last(), Some(&last));
        seen
    }

    #[test]
    fn read_back_finds_a_changed_sector_and_disarm_clears_the_esp() {
        let (image, image_table) = image();
        let mut stick = Cursor::new(vec![0u8; (STICK_SECTORS * SECTOR) as usize]);
        let planned = gpt::plan(None, &image_table, STICK_SECTORS, [3; 16]).unwrap();
        let writes = encode(&planned.table, STICK_SECTORS);
        let digests = write_partitions(
            &mut image.get_ref().as_slice(),
            &mut stick,
            &planned,
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        write_table(&mut stick, &writes).unwrap();
        let esp = planned.placed.iter().find(|p| p.name == "ESP").unwrap().to;
        stick.get_mut()[(esp * SECTOR + 700) as usize] ^= 1;
        let err = read_back(
            &mut stick,
            &planned,
            &digests,
            &writes,
            &mut |_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(err.starts_with("ESP "));
        disarm(&mut stick, &planned).unwrap();
        assert!(sectors(stick.get_ref(), esp, 1024).iter().all(|&b| b == 0));
    }

    #[test]
    fn image_goes_in_and_the_data_partition_is_untouched() {
        let (mut image, image_table) = image();
        let (mut stick, existing) = disk(
            STICK_SECTORS,
            &[
                ("ESP", 2048, 2048, 0x11),
                ("root-a", 4096, 1024, 0x22),
                ("data", 8192, 4096, DATA_FILL),
            ],
        );
        let before = stick.get_ref().clone();
        let found = read_existing(&mut stick, STICK_SECTORS).unwrap();
        assert_eq!(found.as_ref(), Some(&existing));

        let planned = gpt::plan(found.as_ref(), &image_table, STICK_SECTORS, [9; 16]).unwrap();
        flash(&mut image, &mut stick, &planned);

        let after = stick.get_ref();
        assert_eq!(
            sectors(after, 8192, 4096),
            sectors(&before, 8192, 4096),
            "data partition changed"
        );
        assert!(sectors(after, 8192, 4096).iter().all(|&b| b == DATA_FILL));
        assert_eq!(
            sectors(after, 2048, 1024),
            sectors(image.get_ref(), 2048, 1024),
            "ESP differs from the image"
        );
        assert_eq!(
            sectors(after, 4096, 512),
            sectors(image.get_ref(), 4096, 512),
            "root-a differs from the image"
        );

        let table_now = read_existing(&mut stick, STICK_SECTORS).unwrap().unwrap();
        assert!(table_now.entries.contains(&test_entry("data", 8192, 12287)));
        assert_eq!(table_now, planned.table);
    }

    #[test]
    fn blank_stick_gets_a_bootable_image_layout() {
        let (mut image, image_table) = image();
        let mut stick = Cursor::new(vec![0u8; (STICK_SECTORS * SECTOR) as usize]);
        assert!(read_existing(&mut stick, STICK_SECTORS).unwrap().is_none());

        let planned = gpt::plan(None, &image_table, STICK_SECTORS, [3; 16]).unwrap();
        let seen = flash(&mut image, &mut stick, &planned);
        let total: u64 = planned.placed.iter().map(written_sectors).sum();
        assert_eq!(seen.last(), Some(&total));
        assert!(seen.windows(2).all(|w| w[0] <= w[1]));

        let table_now = read_existing(&mut stick, STICK_SECTORS).unwrap().unwrap();
        let names: Vec<String> = table_now.used().map(|e| e.name()).collect();
        assert_eq!(names, ["ESP", "root-a", "root-b"]);
    }

    #[test]
    fn an_anime_partition_is_formatted_and_read_back() {
        const STICK: u64 = 700 * 2048;
        let (image, image_table) = image();
        let mut stick = Cursor::new(vec![0xAAu8; (STICK * SECTOR) as usize]);
        let spec = gpt::MediaSpec {
            label: "Anime".into(),
            sectors: gpt::MEDIA_MIN,
        };
        let planned =
            gpt::plan_with_media(None, &image_table, STICK, [3; 16], Some(&spec)).unwrap();
        let writes = encode(&planned.table, STICK);
        let never = AtomicBool::new(false);
        let digests = write_partitions(
            &mut image.get_ref().as_slice(),
            &mut stick,
            &planned,
            &mut |_| {},
            &never,
        )
        .unwrap();
        write_table(&mut stick, &writes).unwrap();
        read_back(
            &mut stick,
            &planned,
            &digests,
            &writes,
            &mut |_, _| {},
            &never,
        )
        .unwrap();
        let media = planned.placed.iter().find(|p| p.media.is_some()).unwrap();
        assert_eq!(crate::shrink::probe(&mut stick, media.to), Some("exFAT"));
        let label = exfat::read_label(|lba, count| {
            gpt::read_sectors(&mut stick, media.to + lba, count).ok()
        });
        assert_eq!(label.as_deref(), Some("Anime"));
        stick.get_mut()[(media.to * SECTOR + 1_500_000) as usize] ^= 1;
        assert!(
            read_back(
                &mut stick,
                &planned,
                &digests,
                &writes,
                &mut |_, _| {},
                &never
            )
            .is_err()
        );
    }

    #[test]
    fn cancel_stops_before_writing() {
        let (image, image_table) = image();
        let mut stick = Cursor::new(vec![0u8; (STICK_SECTORS * SECTOR) as usize]);
        let planned = gpt::plan(None, &image_table, STICK_SECTORS, [3; 16]).unwrap();
        let err = write_partitions(
            &mut image.get_ref().as_slice(),
            &mut stick,
            &planned,
            &mut |_| {},
            &AtomicBool::new(true),
        )
        .unwrap_err();
        assert!(matches!(err, WriteError::Cancelled));
        assert!(stick.get_ref().iter().all(|&b| b == 0));
    }

    #[test]
    fn image_checks_its_size_and_table() {
        let (image, _) = image();
        let len = image.get_ref().len() as u64;
        assert!(Image::new(image, len).is_ok());
        assert!(matches!(
            Image::new(Cursor::new(vec![0u8; 100]), 100),
            Err(ImageError::Size(100))
        ));
        assert!(matches!(
            Image::new(Cursor::new(vec![0u8; 4096]), 4096),
            Err(ImageError::Table(_))
        ));
    }
}
