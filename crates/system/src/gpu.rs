use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

const CARDS: &str = "/sys/class/drm";

pub struct GpuBoost {
    restore: Vec<(PathBuf, String)>,
    #[cfg(target_os = "linux")]
    _remote: Option<mio_helper::Held>,
}

impl Drop for GpuBoost {
    fn drop(&mut self) {
        for (path, value) in &self.restore {
            if let Err(e) = fs::write(path, value) {
                eprintln!("mio: cannot restore {}: {e}", path.display());
            }
        }
    }
}

pub fn boost_gpu() -> Result<GpuBoost> {
    #[cfg(target_os = "linux")]
    if mio_helper::remote() {
        let held = mio_helper::Held::take(crate::privileged::GPU_BOOST, &())?;
        return Ok(GpuBoost {
            restore: Vec::new(),
            _remote: Some(held),
        });
    }
    boost_here()
}

pub fn boost_here() -> Result<GpuBoost> {
    raise_floors(Path::new(CARDS))
}

fn mhz(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn raise_floors(cards: &Path) -> Result<GpuBoost> {
    let mut boost = GpuBoost {
        restore: Vec::new(),
        #[cfg(target_os = "linux")]
        _remote: None,
    };
    for entry in fs::read_dir(cards).context("cannot list the graphics cards")? {
        let card = entry?.path();
        let floor = card.join("gt_min_freq_mhz");
        let (Some(now), Some(top)) = (mhz(&floor), mhz(&card.join("gt_RP0_freq_mhz"))) else {
            continue;
        };
        let wanted = top * 2 / 3;
        if wanted <= now {
            continue;
        }
        fs::write(&floor, wanted.to_string())
            .with_context(|| format!("cannot write {}", floor.display()))?;
        boost.restore.push((floor, now.to_string()));
    }
    Ok(boost)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_floor_rises_and_comes_back() {
        let dir = std::env::temp_dir().join(format!("mio-gpu-{}", std::process::id()));
        let card = dir.join("card0");
        fs::create_dir_all(&card).unwrap();
        fs::write(card.join("gt_min_freq_mhz"), "300\n").unwrap();
        fs::write(card.join("gt_RP0_freq_mhz"), "1100\n").unwrap();
        fs::create_dir_all(dir.join("card0-eDP-1")).unwrap();
        let boost = raise_floors(&dir).unwrap();
        assert_eq!(mhz(&card.join("gt_min_freq_mhz")), Some(733));
        drop(boost);
        assert_eq!(mhz(&card.join("gt_min_freq_mhz")), Some(300));
        fs::remove_dir_all(dir).unwrap();
    }
}
