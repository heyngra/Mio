use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};

const HEADER: &str = "# GRUB Environment Block\n";
pub const SIZE: usize = 1024;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Env {
    entries: Vec<(String, String)>,
}

impl Env {
    pub fn parse(block: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(block).context("grubenv is not UTF-8")?;
        let Some(body) = text.strip_prefix(HEADER) else {
            bail!("grubenv has no GRUB header");
        };
        let mut entries = Vec::new();
        for line in body.lines() {
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                entries.push((k.to_owned(), v.to_owned()));
            }
        }
        Ok(Self { entries })
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn set(&mut self, key: &str, value: &str) {
        match self.entries.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = value.to_owned(),
            None => self.entries.push((key.to_owned(), value.to_owned())),
        }
    }

    pub fn format(&self) -> Result<Vec<u8>> {
        let mut out = String::from(HEADER);
        for (k, v) in &self.entries {
            if k.contains(['=', '\n', '\\']) || v.contains(['\n', '\\']) {
                bail!("grubenv cannot hold {k:?}={v:?}");
            }
            out.push_str(&format!("{k}={v}\n"));
        }
        if out.len() > SIZE {
            bail!("grubenv entries do not fit in {SIZE} bytes");
        }
        let mut block = out.into_bytes();
        block.resize(SIZE, b'#');
        Ok(block)
    }

    pub fn read(path: &Path) -> Result<Self> {
        let mut block = Vec::new();
        std::fs::File::open(path)
            .with_context(|| format!("cannot open {}", path.display()))?
            .read_to_end(&mut block)?;
        if block.len() != SIZE {
            bail!("{} is {} bytes, not {SIZE}", path.display(), block.len());
        }
        Self::parse(&block)
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        let block = self.format()?;
        let mut f = OpenOptions::new()
            .write(true)
            .open(path)
            .with_context(|| format!("cannot open {} for writing", path.display()))?;
        if f.metadata()?.len() != SIZE as u64 {
            bail!("{} is not a {SIZE}-byte grubenv", path.display());
        }
        f.seek(SeekFrom::Start(0))?;
        f.write_all(&block)?;
        f.sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_pads_like_grub_editenv() {
        let mut env = Env::default();
        env.set("a_k", "ee6ac20dbb2be428");
        env.set("trial", "");
        let block = env.format().unwrap();
        assert_eq!(block.len(), SIZE);
        assert!(block.starts_with(b"# GRUB Environment Block\na_k=ee6ac20dbb2be428\ntrial=\n#"));
        assert!(block.ends_with(b"####"));
        let back = Env::parse(&block).unwrap();
        assert_eq!(back.get("a_k"), Some("ee6ac20dbb2be428"));
        assert_eq!(back.get("trial"), Some(""));
        assert_eq!(back.get("tries"), None);
    }

    #[test]
    fn set_keeps_order_and_replaces_in_place() {
        let mut env = Env::parse(b"# GRUB Environment Block\na_k=1\nb_k=\ntries=0\n").unwrap();
        env.set("b_k", "2");
        env.set("trial", "b");
        let text = String::from_utf8(env.format().unwrap()).unwrap();
        assert!(text.starts_with("# GRUB Environment Block\na_k=1\nb_k=2\ntries=0\ntrial=b\n#"));
    }

    #[test]
    fn refuses_values_grub_would_escape() {
        let mut env = Env::default();
        env.set("x", "a\nb");
        assert!(env.format().is_err());
        assert!(Env::parse(b"not an env").is_err());
    }
}
