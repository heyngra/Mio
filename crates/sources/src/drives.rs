#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Result;

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub name: String,
    pub path: PathBuf,
    pub locked: bool,
    pub detail: String,
    pub used: Option<f32>,
}

const MOUNT_ROOT: &str = "/run/mio/mnt";
const IMG_MOUNT: &str = "/run/mio/img";
const EXTERNAL_ROOTS: [&str; 3] = ["/media", "/mnt", "/run/media"];

const PSEUDO_FS: &[&str] = &[
    "proc",
    "sysfs",
    "tmpfs",
    "devtmpfs",
    "devpts",
    "cgroup",
    "cgroup2",
    "overlay",
    "squashfs",
    "autofs",
    "ramfs",
    "securityfs",
    "debugfs",
    "tracefs",
    "configfs",
    "fusectl",
    "mqueue",
    "hugetlbfs",
    "pstore",
    "bpf",
    "binfmt_misc",
    "efivarfs",
    "rpc_pipefs",
    "nsfs",
    "fuse.gvfsd-fuse",
    "fuse.portal",
    "fuse.lxcfs",
    "selinuxfs",
    "devfs",
    "swap",
    "erofs",
    "9p",
    "virtiofs",
];

pub fn places() -> Vec<Place> {
    let mut out = Vec::new();
    #[cfg(windows)]
    out.extend(windows_drives());
    #[cfg(target_os = "linux")]
    if let Ok(text) = std::fs::read_to_string("/proc/self/mountinfo") {
        out.extend(places_from_mountinfo(&text));
        linux::describe(&mut out, &text);
    }
    #[cfg(target_os = "linux")]
    out.extend(linux::locked());
    #[cfg(target_os = "linux")]
    {
        let demo = PathBuf::from("/usr/share/mio/demo");
        if demo.is_dir() {
            out.push(Place {
                name: "Demo clips".into(),
                path: demo,
                locked: false,
                detail: String::new(),
                used: None,
            });
        }
    }
    if let Some(home) = home_dir().filter(|_| std::env::var_os("MIO_STICK").is_none()) {
        #[cfg(windows)]
        {
            let videos = home.join("Videos");
            if videos.is_dir() {
                out.push(Place {
                    name: "Videos".into(),
                    path: videos,
                    locked: false,
                    detail: String::new(),
                    used: None,
                });
            }
        }
        out.push(Place {
            name: "Home".into(),
            path: home,
            locked: false,
            detail: String::new(),
            used: None,
        });
    }
    out
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    if value >= 10.0 || unit == 0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn filesystem_name(fstype: &str) -> String {
    match fstype {
        "ntfs" | "ntfs3" => "NTFS".into(),
        "exfat" => "exFAT".into(),
        "vfat" | "fat32" => "FAT32".into(),
        other => other.to_string(),
    }
}

fn folder_bytes(dir: &Path) -> u64 {
    let Ok(read) = std::fs::read_dir(dir) else {
        return 0;
    };
    read.flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => folder_bytes(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}

pub fn saved_data_usage(dir: &Path) -> (u64, Option<f32>) {
    let used = folder_bytes(dir);
    #[cfg(target_os = "linux")]
    let share = linux::free_space(dir)
        .filter(|(size, _)| *size > 0)
        .map(|(size, _)| (used as f32 / size as f32).clamp(0.0, 1.0));
    #[cfg(not(target_os = "linux"))]
    let share = None;
    (used, share)
}

pub fn mount_host_drives_readonly() -> Result<Vec<Place>> {
    #[cfg(target_os = "linux")]
    {
        linux::mount_all()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(Vec::new())
    }
}

fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let home = PathBuf::from(std::env::var_os(var)?);
    home.is_dir().then_some(home)
}

#[cfg(windows)]
fn windows_drives() -> Vec<Place> {
    unsafe extern "system" {
        fn GetLogicalDrives() -> u32;
    }
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| {
            let letter = char::from(b'A' + i);
            Place {
                name: format!("{letter}:"),
                path: PathBuf::from(format!("{letter}:\\")),
                locked: false,
                detail: String::new(),
                used: None,
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
struct MountEntry {
    mount_point: String,
    fstype: String,
    source: String,
}

fn unescape_mountinfo(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = |b: u8| (b'0'..=b'7').contains(&b);
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..=i + 3].iter().all(|&b| octal(b))
        {
            let value = (bytes[i + 1] - b'0') as u32 * 64
                + (bytes[i + 2] - b'0') as u32 * 8
                + (bytes[i + 3] - b'0') as u32;
            out.push(value as u8);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_mountinfo(text: &str) -> Vec<MountEntry> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let sep = fields.iter().skip(6).position(|f| *f == "-")? + 6;
            let mount_point = unescape_mountinfo(fields.get(4)?);
            let fstype = (*fields.get(sep + 1)?).to_string();
            let source = fields.get(sep + 2).map(|s| unescape_mountinfo(s));
            Some(MountEntry {
                mount_point,
                fstype,
                source: source.unwrap_or_default(),
            })
        })
        .collect()
}

fn is_pseudo_fs(fstype: &str) -> bool {
    PSEUDO_FS.contains(&fstype)
}

fn places_from_mountinfo(text: &str) -> Vec<Place> {
    let entries = parse_mountinfo(text);
    let mut ours = Vec::new();
    let mut others = Vec::new();
    for entry in entries.iter().filter(|e| !is_pseudo_fs(&e.fstype)) {
        let path = Path::new(&entry.mount_point);
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let place = Place {
            name,
            path: path.to_path_buf(),
            locked: false,
            detail: String::new(),
            used: None,
        };
        if path.parent() == Some(Path::new(MOUNT_ROOT)) {
            ours.push(place);
        } else if EXTERNAL_ROOTS
            .iter()
            .any(|root| path.starts_with(root) && path != Path::new(root))
        {
            others.push(place);
        }
    }
    let mut seen = HashSet::new();
    ours.into_iter()
        .chain(others)
        .filter(|p| seen.insert(p.path.clone()))
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(fields) => fields
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            _ => None,
        }
    }

    fn string(&self, key: &str) -> Option<String> {
        match self.get(key)? {
            Json::Str(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        }
    }

    fn number(&self, key: &str) -> Option<u64> {
        match self.get(key)? {
            Json::Num(n) if *n >= 0.0 => Some(*n as u64),
            Json::Str(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    fn flag(&self, key: &str) -> bool {
        match self.get(key) {
            Some(Json::Bool(b)) => *b,
            Some(Json::Num(n)) => *n != 0.0,
            Some(Json::Str(s)) => s == "1" || s == "true",
            _ => false,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl JsonParser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), String> {
        self.skip_ws();
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("expected '{}' at byte {}", byte as char, self.pos))
        }
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json, String> {
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(value)
        } else {
            Err(format!("bad literal at byte {}", self.pos))
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > 64 {
            return Err("nesting too deep".into());
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => {
                self.pos += 1;
                let mut fields = Vec::new();
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(Json::Obj(fields));
                }
                loop {
                    self.skip_ws();
                    let key = self.string()?;
                    self.expect(b':')?;
                    fields.push((key, self.value(depth + 1)?));
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(Json::Obj(fields));
                        }
                        _ => return Err(format!("bad object at byte {}", self.pos)),
                    }
                }
            }
            Some(b'[') => {
                self.pos += 1;
                let mut items = Vec::new();
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(Json::Arr(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(Json::Arr(items));
                        }
                        _ => return Err(format!("bad array at byte {}", self.pos)),
                    }
                }
            }
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'n') => self.literal("null", Json::Null),
            Some(_) => {
                let start = self.pos;
                while self.peek().is_some_and(|b| {
                    b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E')
                }) {
                    self.pos += 1;
                }
                std::str::from_utf8(&self.bytes[start..self.pos])
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .map(Json::Num)
                    .ok_or_else(|| format!("bad value at byte {start}"))
            }
            None => Err("unexpected end of input".into()),
        }
    }

    fn hex(&mut self, digits: usize) -> Option<u32> {
        let end = self.pos.checked_add(digits)?;
        let text = std::str::from_utf8(self.bytes.get(self.pos..end)?).ok()?;
        let value = u32::from_str_radix(text, 16).ok()?;
        self.pos = end;
        Some(value)
    }

    fn string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err(format!("expected string at byte {}", self.pos));
        }
        self.pos += 1;
        let mut out = Vec::new();
        loop {
            let Some(byte) = self.peek() else {
                return Err("unterminated string".into());
            };
            self.pos += 1;
            match byte {
                b'"' => return Ok(String::from_utf8_lossy(&out).into_owned()),
                b'\\' => {
                    let Some(esc) = self.peek() else {
                        return Err("unterminated string".into());
                    };
                    self.pos += 1;
                    match esc {
                        b'n' => out.push(b'\n'),
                        b't' => out.push(b'\t'),
                        b'r' => out.push(b'\r'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'u' => {
                            let mut code = self.hex(4).unwrap_or(0xFFFD);
                            if (0xD800..0xDC00).contains(&code)
                                && self.bytes[self.pos..].starts_with(b"\\u")
                            {
                                let save = self.pos;
                                self.pos += 2;
                                match self.hex(4) {
                                    Some(low) if (0xDC00..0xE000).contains(&low) => {
                                        code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                    }
                                    _ => self.pos = save,
                                }
                            }
                            let ch = char::from_u32(code).unwrap_or('\u{FFFD}');
                            out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                        }
                        b'x' => match self.hex(2) {
                            Some(v) => out.push(v as u8),
                            None => out.push(b'x'),
                        },
                        other => out.push(other),
                    }
                }
                other => out.push(other),
            }
        }
    }
}

fn parse_json(text: &str) -> Result<Json, String> {
    let mut parser = JsonParser {
        bytes: text.as_bytes(),
        pos: 0,
    };
    parser.value(0)
}

#[derive(Debug, Clone, PartialEq, Default)]
struct BlockDev {
    name: String,
    path: String,
    fstype: Option<String>,
    label: Option<String>,
    size: u64,
    mountpoints: Vec<String>,
    removable: bool,
    kind: String,
    parent: Option<String>,
    partlabel: Option<String>,
    parttype: Option<String>,
    model: Option<String>,
    disk: String,
    has_children: bool,
}

fn collect_devs(node: &Json, tree_parent: Option<&str>, out: &mut Vec<BlockDev>) {
    let Some(name) = node.string("name") else {
        return;
    };
    let mountpoints = match node.get("mountpoints") {
        Some(Json::Arr(items)) => items
            .iter()
            .filter_map(|j| match j {
                Json::Str(s) if !s.is_empty() => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => node.string("mountpoint").into_iter().collect(),
    };
    out.push(BlockDev {
        path: node
            .string("path")
            .unwrap_or_else(|| format!("/dev/{name}")),
        fstype: node.string("fstype"),
        label: node.string("label"),
        size: node.number("size").unwrap_or(0),
        mountpoints,
        removable: node.flag("rm"),
        kind: node.string("type").unwrap_or_default(),
        parent: tree_parent
            .map(str::to_string)
            .or_else(|| node.string("pkname")),
        partlabel: node.string("partlabel"),
        parttype: node.string("parttype"),
        model: node
            .string("model")
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty()),
        name: name.clone(),
        disk: String::new(),
        has_children: false,
    });
    if let Some(Json::Arr(children)) = node.get("children") {
        for child in children {
            collect_devs(child, Some(&name), out);
        }
    }
}

fn parse_lsblk(text: &str) -> Result<Vec<BlockDev>, String> {
    let root = parse_json(text)?;
    let Some(Json::Arr(nodes)) = root.get("blockdevices") else {
        return Err("lsblk output has no blockdevices".into());
    };
    let mut devs = Vec::new();
    for node in nodes {
        collect_devs(node, None, &mut devs);
    }
    let parents: HashMap<String, Option<String>> = devs
        .iter()
        .map(|d| (d.name.clone(), d.parent.clone()))
        .collect();
    let models: HashMap<String, Option<String>> = devs
        .iter()
        .map(|d| (d.name.clone(), d.model.clone()))
        .collect();
    let with_children: HashSet<String> = devs.iter().filter_map(|d| d.parent.clone()).collect();
    for dev in &mut devs {
        let mut disk = dev.name.clone();
        for _ in 0..16 {
            match parents.get(&disk) {
                Some(Some(parent)) => disk = parent.clone(),
                _ => break,
            }
        }
        if dev.model.is_none() {
            dev.model = models.get(&disk).cloned().flatten();
        }
        dev.disk = disk;
        dev.has_children = with_children.contains(&dev.name);
    }
    Ok(devs)
}

fn is_app_partition(dev: &BlockDev) -> bool {
    let root_slot = dev
        .partlabel
        .as_deref()
        .is_some_and(|l| l.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("root-")));
    let data = dev
        .partlabel
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case("data"));
    let img = dev.mountpoints.iter().any(|m| m == IMG_MOUNT);
    let esp = dev
        .label
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case("ESP"))
        && dev
            .partlabel
            .as_deref()
            .is_some_and(|l| l.eq_ignore_ascii_case("ESP"));
    root_slot || data || img || esp
}

#[derive(Debug, Clone, PartialEq)]
struct MountSpec {
    fs_type: &'static str,
    option_sets: Vec<String>,
    fallback: Option<(&'static str, String)>,
}

const BASE_OPTIONS: &str = "ro,nosuid,nodev,noexec,noatime";

fn mount_spec(fstype: &str) -> Option<MountSpec> {
    let with = |extra: &str| {
        if extra.is_empty() {
            BASE_OPTIONS.to_string()
        } else {
            format!("{BASE_OPTIONS},{extra}")
        }
    };
    let mut fallback = None;
    let (fs_type, option_sets) = match fstype.to_ascii_lowercase().as_str() {
        "ntfs" | "ntfs3" => {
            fallback = Some(("ntfs-3g", with("umask=022")));
            ("ntfs3", vec![with("iocharset=utf8,umask=022")])
        }
        "exfat" => ("exfat", vec![with("iocharset=utf8,umask=022")]),
        "vfat" => (
            "vfat",
            vec![with("iocharset=utf8,shortname=mixed,umask=022")],
        ),
        "ext2" => ("ext2", vec![with("")]),
        "ext3" => ("ext3", vec![with("noload")]),
        "ext4" => ("ext4", vec![with("noload")]),
        "xfs" => ("xfs", vec![with("norecovery,nouuid")]),
        "btrfs" => ("btrfs", vec![with("rescue=nologreplay"), with("")]),
        "f2fs" => ("f2fs", vec![with("norecovery"), with("")]),
        "hfsplus" => ("hfsplus", vec![with("")]),
        "iso9660" => ("iso9660", vec![with("")]),
        "udf" => ("udf", vec![with("")]),
        _ => return None,
    };
    Some(MountSpec {
        fs_type,
        option_sets,
        fallback,
    })
}

fn is_virtual_dev(dev: &BlockDev) -> bool {
    matches!(dev.kind.as_str(), "loop" | "ram")
        || ["loop", "ram", "zram"]
            .iter()
            .any(|p| dev.name.starts_with(p))
}

const EFI_PARTITION_TYPE: &str = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b";

const WINDOWS_RECOVERY_TYPE: &str = "de94bba4-06d1-4d40-a16a-bfd50179d6ac";

fn is_recovery_partition(dev: &BlockDev) -> bool {
    dev.parttype
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case(WINDOWS_RECOVERY_TYPE))
}

fn holds_windows(dev: &BlockDev, devs: &[BlockDev]) -> bool {
    !dev.removable
        && devs
            .iter()
            .any(|d| d.disk == dev.disk && is_host_efi_partition(d))
        && !select_locked(devs)
            .iter()
            .any(|d| d.disk == dev.disk && d.size > dev.size)
}

fn is_host_efi_partition(dev: &BlockDev) -> bool {
    dev.partlabel
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case("EFI system partition"))
        || dev
            .parttype
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case(EFI_PARTITION_TYPE))
}

fn select_mountable(devs: &[BlockDev]) -> Vec<(&BlockDev, MountSpec)> {
    devs.iter()
        .filter(|d| !is_app_partition(d))
        .filter(|d| !is_virtual_dev(d) && !d.has_children && d.mountpoints.is_empty())
        .filter(|d| !is_host_efi_partition(d) && !is_recovery_partition(d))
        .filter_map(|d| {
            let spec = mount_spec(d.fstype.as_deref()?)?;
            Some((d, spec))
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BootSector {
    Ntfs,
    BitLocker,
    Other,
}

fn boot_sector(sector: &[u8]) -> BootSector {
    match sector.get(3..11) {
        Some(b"NTFS    ") => BootSector::Ntfs,
        Some(b"-FVE-FS-") => BootSector::BitLocker,
        _ => BootSector::Other,
    }
}

fn select_locked(devs: &[BlockDev]) -> Vec<&BlockDev> {
    devs.iter()
        .filter(|d| !is_app_partition(d) && !is_virtual_dev(d) && !d.has_children)
        .filter(|d| {
            d.fstype
                .as_deref()
                .is_some_and(|f| f.eq_ignore_ascii_case("BitLocker"))
        })
        .collect()
}

fn locked_place(dev: &BlockDev, windows: bool) -> Place {
    let name = match (dev.label.as_deref().filter(|l| !l.is_empty()), &dev.model) {
        _ if windows => "Windows (C:)".to_string(),
        (Some(label), _) => label.to_string(),
        (None, Some(model)) => model.clone(),
        (None, None) => format!("{} GB drive", (dev.size + 500_000_000) / 1_000_000_000),
    };
    let detail = if dev.size > 0 {
        format!("{} · BitLocker", human_size(dev.size))
    } else {
        "BitLocker".to_string()
    };
    Place {
        name,
        path: PathBuf::from(&dev.path),
        locked: true,
        detail,
        used: None,
    }
}

fn sanitize_dir_name(raw: &str) -> String {
    let mapped: String = raw
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    mapped
        .trim_matches(|c| c == '.' || c == '_')
        .chars()
        .take(48)
        .collect()
}

fn unique_dir_name(dev: &BlockDev, used: &HashSet<String>) -> String {
    let base = [dev.label.as_deref().unwrap_or(""), dev.name.as_str()]
        .iter()
        .map(|s| sanitize_dir_name(s))
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| "drive".to_string());
    let mut candidate = base.clone();
    let mut n = 2;
    while used.contains(&candidate.to_lowercase()) {
        candidate = format!("{base}-{n}");
        n += 1;
    }
    candidate
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashSet;
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    use anyhow::{Context, Result, bail};

    use super::{
        BlockDev, BootSector, MOUNT_ROOT, MountSpec, Place, boot_sector, holds_windows,
        is_host_efi_partition, is_recovery_partition, locked_place, parse_lsblk, parse_mountinfo,
        select_locked, select_mountable, unique_dir_name,
    };

    const BITLOCKER_ROOT: &str = "/run/mio/bitlocker";

    fn read_boot_sector(device: &str) -> BootSector {
        use std::io::Read;
        let mut sector = [0u8; 512];
        match fs::File::open(device).and_then(|mut f| f.read_exact(&mut sector)) {
            Ok(()) => boot_sector(&sector),
            Err(_) => BootSector::Other,
        }
    }

    fn opened_bitlocker(dev: &BlockDev) -> std::path::PathBuf {
        Path::new(BITLOCKER_ROOT)
            .join(&dev.name)
            .join("dislocker-file")
    }

    fn open_clear_key(dev: &BlockDev) -> Result<std::path::PathBuf> {
        let image = opened_bitlocker(dev);
        if image.exists() {
            return Ok(image);
        }
        let dir = image
            .parent()
            .context("no directory for the BitLocker image")?;
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        let output = Command::new("dislocker-fuse")
            .args(["--readonly", "--clearkey", "-V"])
            .arg(&dev.path)
            .arg("--")
            .arg(dir)
            .output()
            .context("cannot run dislocker")?;
        if !output.status.success() || !image.exists() {
            let _ = fs::remove_dir(dir);
            bail!(
                "no clear key: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(image)
    }

    pub fn mount_all() -> Result<Vec<Place>> {
        let output = Command::new("lsblk")
            .args([
                "-J",
                "-b",
                "-o",
                "NAME,PATH,FSTYPE,LABEL,SIZE,MOUNTPOINTS,RM,TYPE,PKNAME,PARTLABEL,PARTTYPE,MODEL",
            ])
            .output()
            .context("cannot run lsblk")?;
        if !output.status.success() {
            bail!(
                "lsblk failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let devs = parse_lsblk(&String::from_utf8_lossy(&output.stdout))
            .map_err(|e| anyhow::anyhow!("cannot parse lsblk output: {e}"))?;

        let mut used: HashSet<String> = fs::read_to_string("/proc/self/mountinfo")
            .map(|text| {
                parse_mountinfo(&text)
                    .iter()
                    .filter_map(|e| {
                        Path::new(&e.mount_point)
                            .strip_prefix(MOUNT_ROOT)
                            .ok()
                            .map(|p| p.to_string_lossy().to_lowercase())
                    })
                    .collect()
            })
            .unwrap_or_default();

        fs::create_dir_all(MOUNT_ROOT).with_context(|| format!("cannot create {MOUNT_ROOT}"))?;

        let mut mountable = select_mountable(&devs);
        let mut images = Vec::new();
        for dev in select_locked(&devs) {
            match read_boot_sector(&dev.path) {
                BootSector::Ntfs => {
                    mountable.extend(super::mount_spec("ntfs").map(|spec| (dev, spec)))
                }
                BootSector::BitLocker | BootSector::Other => match open_clear_key(dev) {
                    Ok(image) => images.push((dev, image)),
                    Err(e) => eprintln!("mio-sources: {} stays locked: {e}", dev.path),
                },
            }
        }
        let mut places = Vec::new();
        for (dev, image) in images {
            let dir_name = unique_dir_name(dev, &used);
            let dir = Path::new(MOUNT_ROOT).join(&dir_name);
            if fs::create_dir_all(&dir).is_err() {
                continue;
            }
            let Some(spec) = super::mount_spec("ntfs") else {
                continue;
            };
            match mount_readonly(&image.to_string_lossy(), &dir, &spec) {
                Ok(()) => {
                    used.insert(dir_name.to_lowercase());
                    places.push(mounted_place(dev, dir_name, dir));
                }
                Err(e) => {
                    eprintln!(
                        "mio-sources: cannot mount the opened BitLocker {}: {e}",
                        dev.path
                    );
                    let _ = fs::remove_dir(&dir);
                }
            }
        }
        for (dev, spec) in mountable {
            let dir_name = unique_dir_name(dev, &used);
            let dir = Path::new(MOUNT_ROOT).join(&dir_name);
            if let Err(e) = fs::create_dir_all(&dir) {
                eprintln!("mio-sources: cannot create {}: {e}", dir.display());
                continue;
            }
            match mount_readonly(&dev.path, &dir, &spec) {
                Ok(()) => {
                    used.insert(dir_name.to_lowercase());
                    places.push(mounted_place(dev, dir_name, dir));
                }
                Err(e) => {
                    eprintln!("mio-sources: cannot mount {} read-only: {e}", dev.path);
                    let _ = fs::remove_dir(&dir);
                }
            }
        }
        Ok(places)
    }

    pub fn free_space(dir: &Path) -> Option<(u64, u64)> {
        let output = Command::new("df")
            .args(["-B1", "--output=size,avail"])
            .arg(dir)
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let mut numbers = text.lines().nth(1)?.split_whitespace();
        Some((numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?))
    }

    fn mounted_place(dev: &BlockDev, dir_name: String, dir: std::path::PathBuf) -> Place {
        let name = match dev.label.clone().filter(|l| !l.is_empty()) {
            _ if dir.join("Windows/System32").is_dir() => "Windows (C:)".to_string(),
            Some(label) => label,
            None if dev.model.is_some() => dev.model.clone().unwrap_or_default(),
            None if dev.size > 0 => format!("{} drive", super::human_size(dev.size)),
            None => dir_name,
        };
        let filesystem = dev.fstype.as_deref().map(super::filesystem_name);
        let mut parts: Vec<String> = filesystem.into_iter().collect();
        let usage = free_space(&dir).filter(|(size, _)| *size > 0);
        if dev.size > 0 {
            parts.push(super::human_size(dev.size));
        }
        if let Some((_, free)) = usage {
            parts.push(format!("{} free", super::human_size(free)));
        }
        Place {
            name,
            path: dir,
            locked: false,
            detail: parts.join(" · "),
            used: usage.map(|(size, free)| (1.0 - free as f32 / size as f32).clamp(0.0, 1.0)),
        }
    }

    fn mount_readonly(device: &str, dir: &Path, spec: &MountSpec) -> Result<()> {
        let attempts = spec
            .option_sets
            .iter()
            .map(|o| (spec.fs_type, o.as_str()))
            .chain(spec.fallback.as_ref().map(|(t, o)| (*t, o.as_str())));
        let mut errors = Vec::new();
        for (fs_type, options) in attempts {
            let output = Command::new("mount")
                .arg("-t")
                .arg(fs_type)
                .arg("-o")
                .arg(options)
                .arg(device)
                .arg(dir)
                .output()
                .context("cannot run mount")?;
            if output.status.success() {
                return Ok(());
            }
            errors.push(format!(
                "{fs_type}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        bail!("{}", errors.join("; "))
    }

    fn block_devs() -> Option<Vec<BlockDev>> {
        let output = Command::new("lsblk")
            .args([
                "-J",
                "-b",
                "-o",
                "NAME,PATH,FSTYPE,LABEL,SIZE,MOUNTPOINTS,RM,TYPE,PKNAME,PARTLABEL,PARTTYPE,MODEL",
            ])
            .output()
            .ok()?;
        parse_lsblk(&String::from_utf8_lossy(&output.stdout)).ok()
    }

    pub fn describe(places: &mut Vec<Place>, mountinfo: &str) {
        let Some(devs) = block_devs() else {
            return;
        };
        let mounts = parse_mountinfo(mountinfo);
        places.retain_mut(|place| {
            if place.path.parent() != Some(Path::new(MOUNT_ROOT)) {
                return true;
            }
            let mount = place.path.to_string_lossy().into_owned();
            if let Some(dev) = devs.iter().find(|d| d.mountpoints.contains(&mount)) {
                if is_host_efi_partition(dev) || is_recovery_partition(dev) {
                    return false;
                }
                *place = mounted_place(dev, place.name.clone(), place.path.clone());
                return true;
            }
            !mounts.iter().any(|m| {
                m.mount_point == mount
                    && m.source.starts_with("/dev/")
                    && !devs.iter().any(|d| d.path == m.source)
            })
        });
    }

    pub fn locked() -> Vec<Place> {
        let Some(devs) = block_devs() else {
            return Vec::new();
        };
        select_locked(&devs)
            .into_iter()
            .filter(|d| {
                !opened_bitlocker(d).exists() && read_boot_sector(&d.path) != BootSector::Ntfs
            })
            .map(|d| locked_place(d, holds_windows(d, &devs)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTINFO: &str = "\
22 28 0:21 / /proc rw,nosuid,nodev,noexec,relatime shared:13 - proc proc rw
28 1 0:25 / / rw,relatime shared:1 - tmpfs rootfs rw
40 28 259:2 / /run/mio/mnt/My_Anime ro,nosuid,nodev,noexec,noatime shared:30 - ntfs3 /dev/sda2 ro,uid=0
41 28 8:17 / /run/mio/mnt/Data ro,noatime - ext4 /dev/sdb1 ro
42 28 0:30 / /run/media/user/My\\040Stick rw,relatime shared:40 - exfat /dev/sdc1 rw
43 28 0:31 / /mnt rw - tmpfs tmpfs rw
44 28 0:32 / /mnt/share rw - cifs //srv/share rw
45 28 0:33 / /media/tmp rw - tmpfs tmpfs rw
46 28 0:34 / /run/mio/img ro - vfat /dev/sdd2 ro
47 28 0:35 / /run/mio/mnt/Data ro - ext4 /dev/sdb1 ro
bogus line
";

    fn dev(name: &str, fstype: Option<&str>, disk: &str) -> BlockDev {
        BlockDev {
            name: name.into(),
            path: format!("/dev/{name}"),
            fstype: fstype.map(str::to_string),
            kind: "part".into(),
            disk: disk.into(),
            ..BlockDev::default()
        }
    }

    #[test]
    fn unescapes_octal() {
        assert_eq!(unescape_mountinfo("a\\040b\\011c"), "a b\tc");
        assert_eq!(unescape_mountinfo("a\\134b"), "a\\b");
        assert_eq!(unescape_mountinfo("tail\\04"), "tail\\04");
        assert_eq!(unescape_mountinfo("\\\\"), "\\\\");
    }

    #[test]
    fn parses_mountinfo_lines() {
        let entries = parse_mountinfo(MOUNTINFO);
        assert_eq!(entries.len(), 10);
        assert_eq!(entries[2].mount_point, "/run/mio/mnt/My_Anime");
        assert_eq!(entries[2].fstype, "ntfs3");
        assert_eq!(entries[2].source, "/dev/sda2");
        assert_eq!(entries[4].mount_point, "/run/media/user/My Stick");
    }

    #[test]
    fn places_from_mountinfo_filters_and_orders() {
        let places = places_from_mountinfo(MOUNTINFO);
        let summary: Vec<_> = places
            .iter()
            .map(|p| (p.name.as_str(), p.path.to_string_lossy().into_owned()))
            .collect();
        assert_eq!(
            summary,
            [
                ("My_Anime", "/run/mio/mnt/My_Anime".to_string()),
                ("Data", "/run/mio/mnt/Data".to_string()),
                ("My Stick", "/run/media/user/My Stick".to_string()),
                ("share", "/mnt/share".to_string()),
            ]
        );
    }

    const LSBLK: &str = r#"{
   "blockdevices": [
      {"name": "sda", "path": "/dev/sda", "fstype": null, "label": null, "size": 500107862016, "mountpoints": [null], "rm": false, "type": "disk", "pkname": null, "partlabel": null,
         "children": [
            {"name": "sda1", "path": "/dev/sda1", "fstype": "vfat", "label": null, "size": 104857600, "mountpoints": [null], "rm": false, "type": "part", "pkname": "sda", "partlabel": "EFI system partition"},
            {"name": "sda2", "path": "/dev/sda2", "fstype": "ntfs", "label": "Anime \"Vault\" é", "size": 400000000000, "mountpoints": [null], "rm": false, "type": "part", "pkname": "sda", "partlabel": "Basic data partition"},
            {"name": "sda3", "path": "/dev/sda3", "fstype": "BitLocker", "label": null, "size": 1000, "mountpoints": [null], "rm": false, "type": "part", "pkname": "sda", "partlabel": null},
            {"name": "sda4", "path": "/dev/sda4", "fstype": "swap", "label": null, "size": 1000, "mountpoints": ["[SWAP]"], "rm": false, "type": "part", "pkname": "sda", "partlabel": null}
         ]
      },
      {"name": "sdb", "path": "/dev/sdb", "fstype": null, "label": null, "size": 32000000000, "mountpoints": [null], "rm": true, "type": "disk", "pkname": null, "partlabel": null,
         "children": [
            {"name": "sdb1", "path": "/dev/sdb1", "fstype": "vfat", "label": "ESP", "size": 500000000, "mountpoints": ["/run/mio/img"], "rm": true, "type": "part", "pkname": "sdb", "partlabel": "ESP"},
            {"name": "sdb2", "path": "/dev/sdb2", "fstype": "ext4", "label": "root", "size": 4000000000, "mountpoints": [null], "rm": true, "type": "part", "pkname": "sdb", "partlabel": "root-a"},
            {"name": "sdb3", "path": "/dev/sdb3", "fstype": "ext4", "label": "data", "size": 4000000000, "mountpoints": [null], "rm": true, "type": "part", "pkname": "sdb", "partlabel": "data"}
         ]
      },
      {"name": "sdc", "path": "/dev/sdc", "fstype": "exfat", "label": "Backup", "size": 2000000000000, "mountpoints": [null], "rm": "1", "type": "disk", "pkname": null, "partlabel": null},
      {"name": "sdd", "path": "/dev/sdd", "fstype": "xfs", "label": "Mounted", "size": 1, "mountpoints": ["/media/mounted"], "rm": 0, "type": "disk", "pkname": null, "partlabel": null},
      {"name": "loop0", "path": "/dev/loop0", "fstype": "squashfs", "label": null, "size": 1, "mountpoints": [null], "rm": false, "type": "loop", "pkname": null, "partlabel": null},
      {"name": "sr0", "path": "/dev/sr0", "fstype": "iso9660", "label": "DISC", "size": 1, "mountpoints": [null], "rm": true, "type": "rom", "pkname": null, "partlabel": null}
   ]
}"#;

    #[test]
    fn parses_lsblk_json() {
        let devs = parse_lsblk(LSBLK).unwrap();
        assert_eq!(devs.len(), 13);
        let sda2 = devs.iter().find(|d| d.name == "sda2").unwrap();
        assert_eq!(sda2.label.as_deref(), Some("Anime \"Vault\" \u{e9}"));
        assert_eq!(sda2.disk, "sda");
        assert_eq!(sda2.size, 400_000_000_000);
        assert!(sda2.mountpoints.is_empty());
        let sdb1 = devs.iter().find(|d| d.name == "sdb1").unwrap();
        assert_eq!(sdb1.mountpoints, [IMG_MOUNT]);
        assert!(sdb1.removable);
        assert!(devs.iter().find(|d| d.name == "sdc").unwrap().removable);
        assert!(devs.iter().find(|d| d.name == "sda").unwrap().has_children);
        assert!(!devs.iter().find(|d| d.name == "sdc").unwrap().has_children);
    }

    #[test]
    fn parses_legacy_mountpoint_and_flat_pkname() {
        let text = r#"{"blockdevices":[
            {"name":"sda","type":"disk","pkname":null},
            {"name":"sda1","type":"part","pkname":"sda","fstype":"ext4","mountpoint":"/mnt/x"}]}"#;
        let devs = parse_lsblk(text).unwrap();
        assert_eq!(devs[1].disk, "sda");
        assert_eq!(devs[1].mountpoints, ["/mnt/x"]);
        assert_eq!(devs[1].path, "/dev/sda1");
        assert!(devs[0].has_children);
    }

    #[test]
    fn rejects_garbage_json() {
        assert!(parse_lsblk("").is_err());
        assert!(parse_lsblk("{\"blockdevices\": [").is_err());
        assert!(parse_lsblk("{\"other\": []}").is_err());
    }

    #[test]
    fn json_string_escapes() {
        let json = parse_json(r#"{"a":"xA😀\x41\n\/"}"#).unwrap();
        assert_eq!(json.string("a").as_deref(), Some("xA\u{1F600}A\n/"));
    }

    #[test]
    fn selects_only_safe_host_filesystems() {
        let devs = parse_lsblk(LSBLK).unwrap();
        let picked: Vec<_> = select_mountable(&devs)
            .into_iter()
            .map(|(d, s)| (d.name.as_str(), s.fs_type))
            .collect();
        assert_eq!(
            picked,
            [("sda2", "ntfs3"), ("sdc", "exfat"), ("sr0", "iso9660")]
        );
    }

    #[test]
    fn excludes_app_partitions_by_any_marker() {
        let mut esp = dev("sdx1", Some("vfat"), "sdx");
        esp.label = Some("ESP".into());
        esp.partlabel = Some("ESP".into());
        let mut data = dev("sdx3", Some("ext4"), "sdx");
        data.partlabel = Some("data".into());
        assert!(select_mountable(&[esp, data]).is_empty());

        let mut root = dev("sdy2", Some("ext4"), "sdy");
        root.partlabel = Some("Root-B".into());
        let mut data = dev("sdy3", Some("ext4"), "sdy");
        data.partlabel = Some("data".into());
        let other = dev("sdz1", Some("ext4"), "sdz");
        let devs = [root, data, other];
        let picked: Vec<_> = select_mountable(&devs)
            .into_iter()
            .map(|(d, _)| d.name.as_str())
            .collect();
        assert_eq!(picked, ["sdz1"]);
    }

    #[test]
    fn a_pc_efi_partition_labelled_esp_is_not_the_stick() {
        let mut esp = dev("nvme0n1p1", Some("vfat"), "nvme0n1");
        esp.label = Some("ESP".into());
        esp.partlabel = Some("EFI system partition".into());
        let windows = dev("nvme0n1p3", Some("ntfs"), "nvme0n1");
        let devs = [esp, windows];
        let picked: Vec<_> = select_mountable(&devs)
            .into_iter()
            .map(|(d, _)| d.name.as_str())
            .collect();
        assert_eq!(picked, ["nvme0n1p3"]);
    }

    #[test]
    fn boot_sectors_say_what_they_are() {
        let mut ntfs = [0u8; 512];
        ntfs[3..11].copy_from_slice(b"NTFS    ");
        assert_eq!(boot_sector(&ntfs), BootSector::Ntfs);
        let mut bde = [0u8; 512];
        bde[3..11].copy_from_slice(b"-FVE-FS-");
        assert_eq!(boot_sector(&bde), BootSector::BitLocker);
        assert_eq!(boot_sector(&[0u8; 512]), BootSector::Other);
        assert_eq!(boot_sector(&[0u8; 4]), BootSector::Other);
    }

    #[test]
    fn bitlocker_drives_are_listed_as_locked() {
        let devs = parse_lsblk(LSBLK).unwrap();
        let locked: Vec<_> = select_locked(&devs)
            .into_iter()
            .map(|d| locked_place(d, false))
            .collect();
        assert_eq!(locked.len(), 1);
        assert_eq!(locked[0].path, PathBuf::from("/dev/sda3"));
        assert!(locked[0].locked);
        assert_eq!(locked[0].name, "0 GB drive");
    }

    #[test]
    fn skips_unsupported_and_virtual() {
        for fs in [
            "swap",
            "crypto_LUKS",
            "BitLocker",
            "LVM2_member",
            "linux_raid_member",
        ] {
            assert!(
                select_mountable(&[dev("sda1", Some(fs), "sda")]).is_empty(),
                "{fs}"
            );
        }
        assert!(select_mountable(&[dev("sda1", None, "sda")]).is_empty());
        let mut loop0 = dev("loop0", Some("ext4"), "loop0");
        loop0.kind = "loop".into();
        assert!(select_mountable(&[loop0]).is_empty());
        assert!(select_mountable(&[dev("zram0", Some("ext4"), "zram0")]).is_empty());
    }

    #[test]
    fn options_are_always_read_only() {
        for fs in [
            "ntfs", "ntfs3", "exfat", "vfat", "ext2", "ext3", "ext4", "xfs", "btrfs", "f2fs",
            "hfsplus", "iso9660", "udf",
        ] {
            let spec = mount_spec(fs).unwrap();
            assert!(!spec.option_sets.is_empty());
            for opts in &spec.option_sets {
                let parts: Vec<_> = opts.split(',').collect();
                assert_eq!(parts[0], "ro", "{fs}");
                for needed in ["nosuid", "nodev", "noexec", "noatime"] {
                    assert!(parts.contains(&needed), "{fs} {needed}");
                }
                assert!(!parts.contains(&"rw"), "{fs}");
            }
        }
        assert!(mount_spec("zfs_member").is_none());
    }

    #[test]
    fn options_per_filesystem() {
        assert_eq!(mount_spec("ntfs").unwrap().fs_type, "ntfs3");
        let (fallback, options) = mount_spec("ntfs").unwrap().fallback.unwrap();
        assert_eq!(fallback, "ntfs-3g");
        assert!(options.starts_with("ro,"));
        assert!(mount_spec("ext4").unwrap().option_sets[0].contains("noload"));
        assert_eq!(mount_spec("ext4").unwrap().option_sets.len(), 1);
        assert!(mount_spec("xfs").unwrap().option_sets[0].contains("norecovery"));
        let btrfs = mount_spec("BTRFS").unwrap();
        assert!(btrfs.option_sets[0].contains("rescue=nologreplay"));
        assert_eq!(btrfs.option_sets[1], BASE_OPTIONS);
    }

    #[test]
    fn sanitizes_and_uniquifies_names() {
        assert_eq!(sanitize_dir_name("My Anime/HD"), "My_Anime_HD");
        assert_eq!(sanitize_dir_name("../etc"), "etc");
        assert_eq!(sanitize_dir_name("..."), "");
        assert_eq!(sanitize_dir_name(&"a".repeat(100)).len(), 48);

        let mut d = dev("sda2", Some("ntfs"), "sda");
        d.label = Some("Anime".into());
        let mut used = HashSet::new();
        assert_eq!(unique_dir_name(&d, &used), "Anime");
        used.insert("anime".to_string());
        assert_eq!(unique_dir_name(&d, &used), "Anime-2");
        used.insert("anime-2".to_string());
        assert_eq!(unique_dir_name(&d, &used), "Anime-3");
        d.label = Some("///".into());
        assert_eq!(unique_dir_name(&d, &used), "sda2");
    }

    #[test]
    fn places_does_not_panic_and_mount_is_noop_off_linux() {
        let _ = places();
        if !cfg!(target_os = "linux") {
            assert!(mount_host_drives_readonly().unwrap().is_empty());
        }
    }
}
