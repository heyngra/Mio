use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

#[derive(Debug, Clone)]
pub struct Backlight {
    dir: PathBuf,
    max: u32,
}

impl Backlight {
    pub fn find() -> Option<Self> {
        Self::find_in(Path::new("/sys/class/backlight"))
    }

    fn find_in(root: &Path) -> Option<Self> {
        let mut dirs: Vec<PathBuf> = fs::read_dir(root)
            .ok()?
            .filter_map(|e| Some(e.ok()?.path()))
            .collect();
        dirs.sort();
        dirs.into_iter().find_map(|dir| {
            let max: u32 = fs::read_to_string(dir.join("max_brightness"))
                .ok()?
                .trim()
                .parse()
                .ok()?;
            (max > 0).then_some(Self { dir, max })
        })
    }

    pub fn percent(&self) -> Option<u8> {
        let raw: u32 = fs::read_to_string(self.dir.join("brightness"))
            .ok()?
            .trim()
            .parse()
            .ok()?;
        Some(to_percent(raw, self.max))
    }

    pub fn set_percent(&self, percent: u8) -> Result<()> {
        let raw = to_raw(percent, self.max);
        fs::write(self.dir.join("brightness"), raw.to_string())
            .with_context(|| format!("writing {}", self.dir.join("brightness").display()))
    }

    pub fn step(&self, delta: i32) -> Result<u8> {
        let Some(now) = self.percent() else {
            bail!("cannot read the brightness")
        };
        let next = (now as i32 + delta).clamp(MIN_PERCENT as i32, 100) as u8;
        self.set_percent(next)?;
        Ok(next)
    }
}

const MIN_PERCENT: u8 = 5;

fn to_percent(raw: u32, max: u32) -> u8 {
    ((raw as u64 * 100 + max as u64 / 2) / max.max(1) as u64).min(100) as u8
}

fn to_raw(percent: u8, max: u32) -> u32 {
    let percent = percent.clamp(MIN_PERCENT, 100) as u64;
    ((percent * max as u64 + 50) / 100).max(1) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_between_raw_and_percent() {
        assert_eq!(to_percent(0, 255), 0);
        assert_eq!(to_percent(255, 255), 100);
        assert_eq!(to_percent(128, 255), 50);
        assert_eq!(to_raw(100, 255), 255);
        assert_eq!(to_raw(50, 255), 128);
        assert_eq!(to_raw(0, 255), 13, "never fully dark");
        assert_eq!(to_raw(1, 3), 1);
    }

    #[test]
    fn reads_and_writes_a_fake_backlight() {
        let root = std::env::temp_dir().join(format!("animeos-backlight-{}", std::process::id()));
        let dir = root.join("intel_backlight");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("max_brightness"), "1000\n").unwrap();
        fs::write(dir.join("brightness"), "500\n").unwrap();
        let light = Backlight::find_in(&root).unwrap();
        assert_eq!(light.percent(), Some(50));
        assert_eq!(light.step(10).unwrap(), 60);
        assert_eq!(fs::read_to_string(dir.join("brightness")).unwrap(), "600");
        assert_eq!(light.step(-200).unwrap(), 5);
        assert!(Backlight::find_in(&root.join("missing")).is_none());
        fs::remove_dir_all(&root).ok();
    }
}
