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
        Self {
            origin: Origin::Release(release.image.clone()),
            title: format!("Mio {}", release.version),
            bytes: release.image.size,
            xz: true,
            trust: release_trust(release, github::small).unwrap_or_else(|e| {
                Trust::Unavailable(format!(
                    "Could not download release signature information: {e}"
                ))
            }),
        }
    }

    pub fn open_raw(&self) -> io::Result<Box<dyn Read + Send>> {
        match &self.origin {
            Origin::File(path) => Ok(Box::new(File::open(path)?)),
            Origin::Release(asset) => github::open(asset),
        }
    }

    pub fn read_table(&self) -> Result<Table, String> {
        if let Some(error) = self.trust.error() {
            return Err(error.into());
        }
        let raw = self
            .open_raw()
            .map_err(|e| format!("cannot open {}: {e}", self.title))?;
        let mut head = vec![0u8; (HEAD_SECTORS * SECTOR) as usize];
        decoded(raw, self.xz)
            .read_exact(&mut head)
            .map_err(|e| format!("cannot read {}: {e}", self.title))?;
        gpt::read_image(&mut Cursor::new(head))
            .and_then(|(table, sectors)| {
                if !self.xz && sectors * SECTOR != self.bytes {
                    return Err("the GPT size differs from the image file size".into());
                }
                Ok(table)
            })
            .map_err(|e| format!("{} has no usable partition table: {e}", self.title))
    }
}

fn release_trust(
    release: &Release,
    fetch: impl Fn(&Asset) -> io::Result<Vec<u8>>,
) -> io::Result<Trust> {
    let sums = release.sums.as_ref().map(&fetch).transpose()?;
    match &release.sig {
        Some(sig) => {
            let sig = fetch(sig)?;
            let trust = trust::check(sums.as_deref(), Some(&sig), &release.image.name);
            Ok(if trust.verified() { trust } else { Trust::Bad })
        }
        None if release.legacy_unsigned => Ok(Trust::Legacy(
            trust::check(sums.as_deref(), None, &release.image.name).expected(),
        )),
        None => Ok(Trust::Bad),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn release() -> Release {
        github::parse(r#"[{"tag_name":"v1", "published_at":"2026-11-22T12:00:00Z", "assets":[
          {"name":"mio.img.xz","size":30,"url":"https://api/1","browser_download_url":"https://dl/1"},
          {"name":"SHA256SUMS","size":20,"url":"https://api/2","browser_download_url":"https://dl/2"},
          {"name":"SHA256SUMS.sig","size":64,"url":"https://api/3","browser_download_url":"https://dl/3"}
        ]}]"#).remove(0)
    }

    #[test]
    fn signature_errors_never_become_legacy_unsigned() {
        let mut release = release();
        let fetch = |_: &Asset| Ok(vec![0; 64]);
        assert_eq!(release_trust(&release, fetch).unwrap(), Trust::Bad);
        let failed = |asset: &Asset| {
            if asset.name == trust::SUMS_SIG {
                Err(io::Error::other("offline"))
            } else {
                fetch(asset)
            }
        };
        assert!(release_trust(&release, failed).is_err());
        release.sig = None;
        release.sums = None;
        assert_eq!(release_trust(&release, fetch).unwrap(), Trust::Legacy(None));
        release.legacy_unsigned = false;
        assert_eq!(release_trust(&release, fetch).unwrap(), Trust::Bad);
    }
}
