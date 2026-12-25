use std::io::{Read, Seek};
use std::path::PathBuf;

use mio_flash::exfat;
use mio_flash::gpt::{self, SECTOR, Table};
use mio_flash::shrink::{self, Target};
use mio_flash::usb::{self, Stick};

#[cfg(any(test, feature = "testing"))]
const FILE_PREFIX: &str = "file:";
const GENERIC_NAMES: [&str; 3] = [
    "Basic data partition",
    "Microsoft basic data",
    "Linux filesystem",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    pub first: u64,
    pub last: u64,
    pub fs: Option<&'static str>,
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Layout {
    Blank,
    Gpt(Table, Vec<Part>),
    Other(Vec<Part>),
}

#[derive(Clone, Debug)]
pub struct StickInfo {
    pub id: String,
    pub model: String,
    pub sectors: u64,
    pub identity: String,
    pub layout: Layout,
    pub shrink: Option<Target>,
}

impl StickInfo {
    pub fn bytes(&self) -> u64 {
        self.sectors * SECTOR
    }

    pub fn has_mio(&self) -> bool {
        match &self.layout {
            Layout::Gpt(_, parts) => ["ESP", "root-a"]
                .iter()
                .all(|n| parts.iter().any(|p| p.name == *n)),
            _ => false,
        }
    }

    pub fn has_data(&self) -> bool {
        matches!(&self.layout, Layout::Gpt(_, parts) if parts.iter().any(|p| p.name == "data"))
    }

    pub fn contents(&self) -> Option<String> {
        if self.has_mio() {
            return Some("Mio".into());
        }
        let parts = match &self.layout {
            Layout::Blank => return None,
            Layout::Gpt(_, parts) | Layout::Other(parts) => parts,
        };
        let biggest = parts.iter().max_by_key(|p| p.last - p.first)?;
        Some(display_name(biggest))
    }
}

pub fn display_name(part: &Part) -> String {
    if let Some(label) = &part.label {
        label.clone()
    } else if part.name.is_empty() || GENERIC_NAMES.contains(&part.name.as_str()) {
        part.fs.unwrap_or("Partition").to_string()
    } else {
        part.name.clone()
    }
}

#[cfg(any(test, feature = "testing"))]
pub fn test_files() -> Vec<PathBuf> {
    std::env::var_os("MIO_FLASHER_TARGET_FILE")
        .map(|v| std::env::split_paths(&v).collect())
        .unwrap_or_default()
}

#[cfg(not(any(test, feature = "testing")))]
pub fn test_files() -> Vec<PathBuf> {
    Vec::new()
}

pub fn scan() -> Result<Vec<StickInfo>, String> {
    #[allow(unused_mut)]
    let mut found: Vec<StickInfo> = usb::candidates()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|c| {
            let mut stick = usb::open_ro(&c.id).ok()?;
            stick.check_identity(&c.identity, c.sectors).ok()?;
            let (layout, shrink) = describe(&mut stick.file, stick.sectors);
            Some(StickInfo {
                id: c.id.clone(),
                model: c.model,
                sectors: c.sectors,
                identity: stick.identity,
                layout,
                shrink,
            })
        })
        .collect();
    #[cfg(any(test, feature = "testing"))]
    for path in test_files() {
        let mut stick = match prepare_file(&path).and_then(|path| usb::open_file(&path)) {
            Ok(stick) => stick,
            Err(e) => {
                if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    eprintln!("MIO_FLASHER_TARGET_FILE: {e}");
                }
                continue;
            }
        };
        let (layout, shrink) = describe(&mut stick.file, stick.sectors);
        found.push(StickInfo {
            id: format!("{FILE_PREFIX}{}", path.display()),
            model: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            sectors: stick.sectors,
            identity: stick.identity,
            layout,
            shrink,
        });
    }
    Ok(found)
}

#[cfg(any(test, feature = "testing"))]
static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(any(test, feature = "testing"))]
const TEST_FILE_BYTES: u64 = 8 << 30;

#[cfg(any(test, feature = "testing"))]
fn prepare_file(path: &std::path::Path) -> Result<PathBuf, String> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| format!("cannot open or create {}: {e}", path.display()))?;
    let len = file
        .metadata()
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?
        .len();
    if len == 0 {
        file.set_len(TEST_FILE_BYTES)
            .map_err(|e| format!("cannot grow {}: {e}", path.display()))?;
    }
    std::fs::canonicalize(path).map_err(|e| format!("cannot resolve {}: {e}", path.display()))
}

pub fn open(id: &str) -> Result<Stick, String> {
    #[cfg(any(test, feature = "testing"))]
    if let Some(path) = id.strip_prefix(FILE_PREFIX) {
        return usb::open_file(std::path::Path::new(path));
    }
    usb::open(id)
}

pub fn present(id: &str) -> bool {
    #[cfg(any(test, feature = "testing"))]
    if let Some(path) = id.strip_prefix(FILE_PREFIX) {
        return std::path::Path::new(path).exists();
    }
    usb::candidates().is_ok_and(|c| c.iter().any(|c| c.id == id))
}

pub fn describe<D: Read + Seek>(file: &mut D, sectors: u64) -> (Layout, Option<Target>) {
    match gpt::read_existing(file, sectors) {
        Ok(None) => (Layout::Blank, None),
        Ok(Some(table)) => {
            let mut parts: Vec<Part> = table
                .used()
                .map(|e| Part {
                    name: e.name(),
                    first: e.first(),
                    last: e.last(),
                    fs: shrink::probe(file, e.first()),
                    label: e
                        .is_media()
                        .then(|| {
                            exfat::read_label(|lba, count| {
                                gpt::read_sectors(file, e.first() + lba, count).ok()
                            })
                        })
                        .flatten(),
                })
                .collect();
            parts.sort_by_key(|p| p.first);
            let target = shrink::find(&table, file).ok();
            (Layout::Gpt(table, parts), target)
        }
        Err(_) => (Layout::Other(mbr(file, sectors)), None),
    }
}

fn mbr<D: Read + Seek>(file: &mut D, sectors: u64) -> Vec<Part> {
    let Ok(head) = gpt::read_sectors(file, 0, 1) else {
        return Vec::new();
    };
    if head[510..512] != [0x55, 0xAA] {
        return Vec::new();
    }
    let mut parts: Vec<Part> = (0..4)
        .filter_map(|i| {
            let e = &head[446 + 16 * i..462 + 16 * i];
            let kind = e[4];
            let first = u64::from(u32::from_le_bytes(e[8..12].try_into().ok()?));
            let count = u64::from(u32::from_le_bytes(e[12..16].try_into().ok()?));
            if kind == 0 || kind == 0xEE || count == 0 || first + count > sectors {
                return None;
            }
            Some(Part {
                name: String::new(),
                first,
                last: first + count - 1,
                fs: shrink::probe(file, first),
                label: None,
            })
        })
        .collect();
    parts.sort_by_key(|p| p.first);
    parts
}
