use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::crypt::{self, SALT_LEN, Salt};
use crate::machine_id::{HardwareIds, machine_id, read_hardware_ids_here};

pub const STICK: &str = "/run/mio/stick";
pub const DIR: &str = "mio-dev";
pub const CODE: &str = "/run/mio/devd-code";
pub const PIN: &str = "/run/mio/devd-pin";
pub const PIN_FOR_SECS: u64 = 600;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Off,
    Pending,
    On,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub devd: serde_json::Value,
}

pub struct DevStore {
    dir: PathBuf,
    file: PathBuf,
    key: [u8; 32],
}

fn salt(stick: &Path) -> Option<Salt> {
    let bytes = std::fs::read(stick.join("mio").join("install-salt")).ok()?;
    (bytes.len() == SALT_LEN).then(|| bytes.try_into().ok())?
}

#[cfg(unix)]
fn owned_by_us(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o022 == 0
}

#[cfg(not(unix))]
fn owned_by_us(_meta: &std::fs::Metadata) -> bool {
    true
}

#[cfg(unix)]
fn open_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

#[cfg(not(unix))]
fn open_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

pub fn read_root_file(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut file = open_nofollow(path).ok()?;
    if !owned_by_us(&file.metadata().ok()?) {
        return None;
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

#[cfg(unix)]
pub fn write_root_file(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let _ = std::fs::remove_file(path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    file.write_all(bytes)?;
    Ok(())
}

#[cfg(not(unix))]
pub fn write_root_file(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes)?;
    Ok(())
}

impl DevStore {
    pub fn open_here() -> Option<Self> {
        Self::open_in(Path::new(STICK))
    }

    pub fn open_in(stick: &Path) -> Option<Self> {
        Self::open_for(stick, &read_hardware_ids_here())
    }

    fn open_for(stick: &Path, ids: &HardwareIds) -> Option<Self> {
        let salt = salt(stick)?;
        let keys = crypt::derive(Some(&machine_id(ids)?), &salt);
        let dir = stick.join(DIR);
        Some(Self {
            file: dir.join(&keys.dir_name),
            dir,
            key: keys.key,
        })
    }

    pub fn load(&self) -> State {
        let dir_ok =
            std::fs::symlink_metadata(&self.dir).is_ok_and(|m| m.is_dir() && owned_by_us(&m));
        if !dir_ok {
            return State::default();
        }
        read_root_file(&self.file)
            .and_then(|sealed| crypt::open(&self.key, &sealed).ok())
            .and_then(|plain| serde_json::from_slice(&plain).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, state: &State) -> Result<()> {
        self.own_dir()?;
        let plain = serde_json::to_vec(state)?;
        crypt::write_atomic(&self.file, &crypt::seal(&self.key, &plain)?)
    }

    #[cfg(unix)]
    fn own_dir(&self) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::symlink_metadata(&self.dir) {
            Ok(m) if m.is_dir() && owned_by_us(&m) => return Ok(()),
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(&self.dir)?,
            Ok(_) => std::fs::remove_file(&self.dir)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        std::fs::create_dir(&self.dir)?;
        std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
        let m = std::fs::symlink_metadata(&self.dir)?;
        if !m.is_dir() || !owned_by_us(&m) {
            bail!("{} is not a root folder", self.dir.display());
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn own_dir(&self) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        Ok(())
    }
}

pub fn mode_here() -> Mode {
    DevStore::open_here().map_or(Mode::Off, |s| s.load().mode)
}

pub fn set_mode_here(mode: Mode) -> Result<Mode> {
    let Some(store) = DevStore::open_here() else {
        bail!("developer mode needs the stick's data partition and a stable hardware ID");
    };
    let mut state = store.load();
    state.mode = mode;
    if mode == Mode::Off {
        state.devd = serde_json::Value::Null;
    }
    store.save(&state)?;
    Ok(mode)
}

pub fn arm_here() -> Result<Mode> {
    match mode_here() {
        Mode::On => Ok(Mode::On),
        _ => set_mode_here(Mode::Pending),
    }
}

pub fn pinned_by_devd(pin: &str, now: u64) -> bool {
    let Some(text) = read_root_file(Path::new(PIN)) else {
        return false;
    };
    let text = String::from_utf8_lossy(&text);
    let Some((until, granted)) = text.trim().split_once(' ') else {
        return false;
    };
    let fresh = until.parse::<u64>().is_ok_and(|until| now <= until);
    fresh && !pin.is_empty() && granted.eq_ignore_ascii_case(pin)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stick() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("mio")).unwrap();
        std::fs::write(dir.path().join("mio").join("install-salt"), [7u8; SALT_LEN]).unwrap();
        dir
    }

    #[test]
    fn a_saved_state_reads_back() {
        let stick = stick();
        let ids = HardwareIds {
            board_serial: Some("board-01".into()),
            ..HardwareIds::default()
        };
        let store = DevStore::open_for(stick.path(), &ids).unwrap();
        assert_eq!(store.load().mode, Mode::Off);
        let state = State {
            mode: Mode::Pending,
            devd: serde_json::json!({ "paired": [] }),
        };
        store.save(&state).unwrap();
        assert_eq!(store.load(), state);
        assert!(DevStore::open_for(stick.path(), &HardwareIds::default()).is_none());
    }

    #[test]
    fn no_salt_means_no_store() {
        let dir = tempfile::tempdir().unwrap();
        assert!(DevStore::open_in(dir.path()).is_none());
    }
}
