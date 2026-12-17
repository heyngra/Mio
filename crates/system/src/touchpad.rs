use std::fs;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicU8, Ordering};

use anyhow::{Context, Result};

#[cfg(target_os = "linux")]
pub const NATURAL_SCROLL_FILE: &str = "/run/mio/natural-scroll";

#[cfg(target_os = "linux")]
static APPLIED: AtomicU8 = AtomicU8::new(2);

#[cfg(not(target_os = "linux"))]
pub fn set_natural_scroll(_enabled: bool) -> Result<()> {
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn set_natural_scroll(enabled: bool) -> Result<()> {
    let want = u8::from(enabled);
    if APPLIED.load(Ordering::Acquire) == want {
        return Ok(());
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return Ok(());
    }
    let parent = unsafe { libc::getppid() };
    let is_cage =
        fs::read_to_string(format!("/proc/{parent}/comm")).is_ok_and(|c| c.trim() == "cage");
    if !is_cage {
        return Ok(());
    }
    set_natural_scroll_at(Path::new(NATURAL_SCROLL_FILE), enabled)?;
    if unsafe { libc::kill(parent, libc::SIGUSR2) } != 0 {
        anyhow::bail!(
            "could not reach the compositor: {}",
            std::io::Error::last_os_error()
        );
    }
    APPLIED.store(want, Ordering::Release);
    Ok(())
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn set_natural_scroll_at(file: &Path, enabled: bool) -> Result<()> {
    if let Some(dir) = file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    fs::write(file, if enabled { "1" } else { "0" })
        .with_context(|| format!("writing {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_natural_scroll_flag() {
        let file = std::env::temp_dir().join(format!("mio-natural-scroll-{}", std::process::id()));
        set_natural_scroll_at(&file, true).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "1");
        set_natural_scroll_at(&file, false).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "0");
        let _ = fs::remove_file(&file);
    }
}
