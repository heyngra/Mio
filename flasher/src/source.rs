use std::fs::{self, File};
use std::io::{self, BufReader, Cursor, Read};
use std::path::{Path, PathBuf};

use lzma_rust2::XzReader;
use mio_flash::gpt::{self, SECTOR, Table};

use crate::github::{self, Asset, Release};
use crate::trust::{self, Trust};

const HEAD_SECTORS: u64 = 64;

#[derive(Clone, Debug)]
pub enum Origin {
    File(PathBuf),
    Release(Asset),
}

#[derive(Clone, Debug)]
pub struct Image {
    pub origin: Origin,
    pub title: String,
    pub bytes: u64,
    pub xz: bool,
    pub trust: Trust,
}

impl Image {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let bytes = fs::metadata(path)?.len();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = path.parent().unwrap_or(Path::new("."));
        let sums = fs::read(dir.join(trust::SUMS)).ok();
        let sig = fs::read(dir.join(trust::SUMS_SIG)).ok();
        Ok(Self {
            origin: Origin::File(path.to_path_buf()),
            xz: is_xz(&name),
            trust: trust::check(sums.as_deref(), sig.as_deref(), &name),
            title: name,
            bytes,
        })
    }

    pub fn from_release(release: &Release) -> Self {
        let sums = release.sums.as_ref().and_then(github::small);
        let sig = release.sig.as_ref().and_then(github::small);
        Self {
            origin: Origin::Release(release.image.clone()),
            title: format!("Mio {}", release.version),
            bytes: release.image.size,
            xz: true,
            trust: trust::check(sums.as_deref(), sig.as_deref(), &release.image.name),
        }
    }

    pub fn open_raw(&self) -> io::Result<Box<dyn Read + Send>> {
        match &self.origin {
            Origin::File(path) => Ok(Box::new(File::open(path)?)),
            Origin::Release(asset) => github::open(asset),
        }
    }

    pub fn read_table(&self) -> Result<Table, String> {
        let raw = self
            .open_raw()
            .map_err(|e| format!("cannot open {}: {e}", self.title))?;
        let mut head = vec![0u8; (HEAD_SECTORS * SECTOR) as usize];
        decoded(raw, self.xz)
            .read_exact(&mut head)
            .map_err(|e| format!("cannot read {}: {e}", self.title))?;
        gpt::read_primary(&mut Cursor::new(head))
            .map_err(|e| format!("{} has no usable partition table: {e}", self.title))
    }
}

pub fn is_xz(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".xz")
}

pub fn decoded<'a, R: Read + 'a>(raw: R, xz: bool) -> Box<dyn Read + 'a> {
    let raw = BufReader::with_capacity(1 << 16, raw);
    if xz {
        Box::new(BufReader::with_capacity(1 << 20, XzReader::new(raw, true)))
    } else {
        Box::new(raw)
    }
}

pub fn is_image_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".img") || lower.ends_with(".img.xz")
}
