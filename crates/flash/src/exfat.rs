use mio_util::gpt::{u32_at, u64_at};

const SECTOR: usize = 512;
const ALIGN: u64 = 2048;
const BOOT_SECTORS: usize = 12;
const FAT_OFFSET: u64 = ALIGN;
const MIB: u64 = 2048;
const FIRST_CLUSTER: u32 = 2;
const END_OF_CHAIN: u32 = 0xFFFF_FFFF;
const UPCASE: &[u8] = include_bytes!("upcase.bin");
const FORBIDDEN: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];

pub const LABEL_MAX: usize = 11;
pub const MIN_SECTORS: u64 = 256 * MIB;
const MAX_SECTORS: u64 = 4 * 1024 * 1024 * MIB;

pub fn allowed_in_label(c: char) -> bool {
    !c.is_control() && !FORBIDDEN.contains(&c)
}

pub fn clean_label(label: &str) -> Result<String, &'static str> {
    let label = label.trim();
    if label.is_empty() {
        return Err("Enter a name");
    }
    if !label.chars().all(allowed_in_label) {
        return Err("The name cannot contain / \\ : * ? \" < > |");
    }
    if label.encode_utf16().count() > LABEL_MAX {
        return Err("The name can have 11 characters at most");
    }
    Ok(label.to_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Geometry {
    sectors: u64,
    per_cluster: u64,
    fat_sectors: u64,
    heap: u64,
    clusters: u32,
}

impl Geometry {
    fn of(sectors: u64) -> Result<Self, String> {
        if !(MIN_SECTORS..=MAX_SECTORS).contains(&sectors) {
            return Err("an exFAT partition must be between 256 MiB and 4 TiB".into());
        }
        let per_cluster = if sectors <= 32 * 1024 * MIB { 64 } else { 256 };
        let most = sectors / per_cluster;
        let fat_sectors = ((most + 2) * 4).div_ceil(SECTOR as u64);
        let heap = (FAT_OFFSET + fat_sectors).next_multiple_of(ALIGN);
        let clusters = u32::try_from((sectors - heap) / per_cluster)
            .map_err(|_| "the partition is too large for exFAT")?;
        Ok(Self {
            sectors,
            per_cluster,
            fat_sectors,
            heap,
            clusters,
        })
    }

    fn bitmap_len(&self) -> usize {
        (self.clusters as usize).div_ceil(8)
    }

    fn spans(&self) -> [u32; 3] {
        [
            self.bitmap_len().div_ceil(self.cluster_bytes()) as u32,
            UPCASE.len().div_ceil(self.cluster_bytes()) as u32,
            1,
        ]
    }

    fn metadata_sectors(&self) -> u64 {
        let used = u64::from(self.spans().iter().sum::<u32>());
        (self.heap + used * self.per_cluster).next_multiple_of(ALIGN)
    }

    fn cluster_bytes(&self) -> usize {
        self.per_cluster as usize * SECTOR
    }

    fn offset_of(&self, cluster: u32) -> usize {
        (self.heap as usize + (cluster - FIRST_CLUSTER) as usize * self.per_cluster as usize)
            * SECTOR
    }
}

pub fn metadata_sectors(sectors: u64) -> Result<u64, String> {
    Geometry::of(sectors).map(|g| g.metadata_sectors())
}

pub fn metadata(first_lba: u64, sectors: u64, label: &str, serial: u32) -> Result<Vec<u8>, String> {
    let label = clean_label(label)?;
    let g = Geometry::of(sectors)?;
    let bitmap_len = g.bitmap_len();
    let spans = g.spans();
    let bitmap = FIRST_CLUSTER;
    let upcase = bitmap + spans[0];
    let root = upcase + spans[1];
    let used = spans.iter().sum::<u32>();
    let mut out = vec![0u8; g.metadata_sectors() as usize * SECTOR];

    let boot = boot_region(first_lba, &g, root, used, serial);
    out[..boot.len()].copy_from_slice(&boot);
    out[boot.len()..2 * boot.len()].copy_from_slice(&boot);

    let fat = &mut out[FAT_OFFSET as usize * SECTOR..];
    let mut set = |cluster: u32, value: u32| {
        let at = cluster as usize * 4;
        fat[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    set(0, 0xFFFF_FFF8);
    set(1, END_OF_CHAIN);
    let mut cluster = FIRST_CLUSTER;
    for span in spans {
        for at in 0..span {
            let next = if at + 1 == span {
                END_OF_CHAIN
            } else {
                cluster + 1
            };
            set(cluster, next);
            cluster += 1;
        }
    }

    let at = g.offset_of(bitmap);
    for i in 0..used as usize {
        out[at + i / 8] |= 1 << (i % 8);
    }
    let at = g.offset_of(upcase);
    out[at..at + UPCASE.len()].copy_from_slice(UPCASE);

    let at = g.offset_of(root);
    let entries = &mut out[at..at + 96];
    entries[0] = 0x83;
    entries[1] = label.encode_utf16().count() as u8;
    for (i, unit) in label.encode_utf16().enumerate() {
        entries[2 + 2 * i..4 + 2 * i].copy_from_slice(&unit.to_le_bytes());
    }
    let mut system_entry = |at: usize, kind: u8, first: u32, len: u64| {
        entries[at] = kind;
        entries[at + 20..at + 24].copy_from_slice(&first.to_le_bytes());
        entries[at + 24..at + 32].copy_from_slice(&len.to_le_bytes());
    };
    system_entry(32, 0x81, bitmap, bitmap_len as u64);
    system_entry(64, 0x82, upcase, UPCASE.len() as u64);
    entries[68..72].copy_from_slice(&table_checksum(UPCASE).to_le_bytes());
    Ok(out)
}

fn boot_region(first_lba: u64, g: &Geometry, root: u32, used: u32, serial: u32) -> Vec<u8> {
    let mut region = vec![0u8; BOOT_SECTORS * SECTOR];
    let boot = &mut region[..SECTOR];
    boot[..3].copy_from_slice(&[0xEB, 0x76, 0x90]);
    boot[3..11].copy_from_slice(b"EXFAT   ");
    boot[64..72].copy_from_slice(&first_lba.to_le_bytes());
    boot[72..80].copy_from_slice(&g.sectors.to_le_bytes());
    for (at, value) in [
        (80, FAT_OFFSET as u32),
        (84, g.fat_sectors as u32),
        (88, g.heap as u32),
        (92, g.clusters),
        (96, root),
        (100, serial),
    ] {
        boot[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    boot[104..106].copy_from_slice(&0x0100u16.to_le_bytes());
    boot[108] = SECTOR.trailing_zeros() as u8;
    boot[109] = g.per_cluster.trailing_zeros() as u8;
    boot[110] = 1;
    boot[111] = 0x80;
    boot[112] = (u64::from(used) * 100 / u64::from(g.clusters)) as u8;
    boot[120..510].fill(0xF4);
    for sector in 0..9 {
        let end = (sector + 1) * SECTOR;
        region[end - 2..end].copy_from_slice(&[0x55, 0xAA]);
    }
    let sum = boot_checksum(&region[..11 * SECTOR]).to_le_bytes();
    for word in region[11 * SECTOR..].as_chunks_mut::<4>().0 {
        *word = sum;
    }
    region
}

fn boot_checksum(sectors: &[u8]) -> u32 {
    sectors
        .iter()
        .enumerate()
        .filter(|(i, _)| ![106, 107, 112].contains(i))
        .fold(0u32, |sum, (_, &b)| {
            sum.rotate_right(1).wrapping_add(u32::from(b))
        })
}

fn table_checksum(table: &[u8]) -> u32 {
    table.iter().fold(0u32, |sum, &b| {
        sum.rotate_right(1).wrapping_add(u32::from(b))
    })
}

pub fn read_label(mut read: impl FnMut(u64, u64) -> Option<Vec<u8>>) -> Option<String> {
    let boot = read(0, 1)?;
    if &boot[3..11] != b"EXFAT   " || boot[108] != 9 || boot[109] > 16 {
        return None;
    }
    let root = u32_at(&boot, 96).checked_sub(FIRST_CLUSTER)?;
    let at = u64::from(u32_at(&boot, 88)) + (u64::from(root) << boot[109]);
    if at >= u64_at(&boot, 72) {
        return None;
    }
    let entries = read(at, 8)?;
    let entry = entries
        .as_chunks::<32>()
        .0
        .iter()
        .take_while(|e| e[0] != 0)
        .find(|e| e[0] == 0x83)?;
    let units: Vec<u16> = entry[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .take(usize::from(entry[1]).min(LABEL_MAX))
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let label = String::from_utf16_lossy(&units);
    (!label.is_empty()).then_some(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * MIB;

    #[test]
    fn labels_are_checked_like_exfat_does() {
        assert_eq!(clean_label("  Anime ").unwrap(), "Anime");
        assert_eq!(clean_label("アニメ").unwrap(), "アニメ");
        assert!(clean_label("elevenchars").is_ok());
        assert!(clean_label("twelve chars").is_err());
        assert!(clean_label("🎬🎬🎬🎬🎬🎬").is_err());
        assert!(clean_label("   ").is_err());
        for c in FORBIDDEN {
            assert!(clean_label(&format!("a{c}b")).is_err());
        }
        assert!(clean_label("a\u{7}b").is_err());
    }

    #[test]
    fn both_boot_regions_carry_a_valid_checksum() {
        let out = metadata(4096, GIB, "Anime", 7).unwrap();
        let (main, backup) = (
            &out[..BOOT_SECTORS * SECTOR],
            &out[BOOT_SECTORS * SECTOR..2 * BOOT_SECTORS * SECTOR],
        );
        assert_eq!(main, backup);
        let sum = boot_checksum(&main[..11 * SECTOR]);
        assert!(
            main[11 * SECTOR..]
                .as_chunks::<4>()
                .0
                .iter()
                .all(|w| u32::from_le_bytes(*w) == sum)
        );
        assert_eq!(u64_at(main, 64), 4096);
        assert_eq!(u64_at(main, 72), GIB);
        assert_eq!(table_checksum(UPCASE), 0xE619_D30D);
    }

    #[test]
    fn the_fat_chains_and_the_bitmap_cover_the_system_clusters() {
        for sectors in [
            MIN_SECTORS,
            GIB,
            32 * GIB,
            32 * GIB + MIB,
            238 * GIB,
            2048 * GIB,
        ] {
            let out = metadata(2048, sectors, "Anime", 1).unwrap();
            let g = Geometry::of(sectors).unwrap();
            assert_eq!(out.len() % (1 << 20), 0);
            assert_eq!(g.heap % ALIGN, 0);
            assert!(g.heap + u64::from(g.clusters) * g.per_cluster <= sectors);
            assert!(FAT_OFFSET + g.fat_sectors <= g.heap);
            assert!((u64::from(g.clusters) + 2) * 4 <= g.fat_sectors * SECTOR as u64);
            let fat = |c: u32| u32_at(&out, FAT_OFFSET as usize * SECTOR + c as usize * 4);
            assert_eq!((fat(0), fat(1)), (0xFFFF_FFF8, END_OF_CHAIN));
            let root = u32_at(&out, 96);
            let entries = g.offset_of(root);
            let first = |at: usize| u32_at(&out, entries + at + 20);
            assert_eq!(out[entries + 32], 0x81);
            assert_eq!(out[entries + 64], 0x82);
            let mut seen = 0;
            for start in [first(32), first(64), root] {
                let mut cluster = start;
                loop {
                    let i = (cluster - 2) as usize;
                    assert_ne!(out[g.offset_of(2) + i / 8] & (1 << (i % 8)), 0);
                    seen += 1;
                    if fat(cluster) == END_OF_CHAIN {
                        break;
                    }
                    cluster = fat(cluster);
                }
            }
            assert_eq!(seen, root - 1);
            assert_eq!(fat(root + 1), 0);
            assert_eq!(
                u64_at(&out, entries + 32 + 24),
                u64::from(g.clusters).div_ceil(8)
            );
        }
    }

    #[test]
    fn the_label_reads_back() {
        let out = metadata(2048, GIB, "アニメ 2", 1).unwrap();
        let read = |lba: u64, count: u64| {
            out.get(lba as usize * SECTOR..(lba + count) as usize * SECTOR)
                .map(<[u8]>::to_vec)
        };
        assert_eq!(read_label(read).as_deref(), Some("アニメ 2"));
        assert_eq!(read_label(|_, n| Some(vec![0; n as usize * SECTOR])), None);
    }

    #[test]
    fn sizes_outside_the_limits_are_refused() {
        assert!(metadata(2048, MIN_SECTORS - 1, "Anime", 1).is_err());
        assert!(metadata(2048, MAX_SECTORS + 1, "Anime", 1).is_err());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn fsck_accepts_the_result() {
        use std::os::unix::fs::FileExt;
        if std::process::Command::new("fsck.exfat")
            .arg("-V")
            .output()
            .is_err()
        {
            eprintln!("skipped: fsck.exfat is not installed");
            return;
        }
        for (i, sectors) in [MIN_SECTORS, 3 * GIB + 5, 32 * GIB, 238 * GIB]
            .into_iter()
            .enumerate()
        {
            let path =
                std::env::temp_dir().join(format!("mio-exfat-{}-{i}.img", std::process::id()));
            let file = std::fs::File::create(&path).unwrap();
            file.set_len(sectors * SECTOR as u64).unwrap();
            file.write_all_at(&metadata(2048, sectors, "Anime", 9).unwrap(), 0)
                .unwrap();
            let out = std::process::Command::new("fsck.exfat")
                .arg("-n")
                .arg(&path)
                .output()
                .unwrap();
            let _ = std::fs::remove_file(&path);
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stdout)
            );
        }
    }
}
