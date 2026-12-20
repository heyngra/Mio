use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

#[cfg(target_os = "linux")]
pub fn unblock() -> Result<bool> {
    if mio_helper::remote() {
        mio_helper::call(crate::privileged::WIFI_UNBLOCK, &())
    } else {
        unblock_here()
    }
}

#[cfg(target_os = "linux")]
pub fn unblock_here() -> Result<bool> {
    unblock_in(Path::new("/sys/class/rfkill"), Radio::Wifi)
}

#[cfg(target_os = "linux")]
pub fn unblock_bluetooth() -> Result<bool> {
    if mio_helper::remote() {
        mio_helper::call(crate::privileged::BT_UNBLOCK, &())
    } else {
        unblock_bluetooth_here()
    }
}

#[cfg(target_os = "linux")]
pub fn unblock_bluetooth_here() -> Result<bool> {
    unblock_in(Path::new("/sys/class/rfkill"), Radio::Bluetooth)
}

#[derive(Clone, Copy)]
enum Radio {
    Wifi,
    Bluetooth,
}

impl Radio {
    fn kind(self) -> &'static str {
        match self {
            Self::Wifi => "wlan",
            Self::Bluetooth => "bluetooth",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Wifi => "Wi-Fi",
            Self::Bluetooth => "Bluetooth",
        }
    }
}

fn unblock_in(root: &Path, radio: Radio) -> Result<bool> {
    let label = radio.label();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).context("cannot read rfkill switches"),
    };
    let mut hard = false;
    let mut available = false;
    let mut changed = false;
    for entry in entries {
        let path = entry?.path();
        let read = |key: &str| {
            fs::read_to_string(path.join(key))
                .with_context(|| format!("cannot read rfkill {key} at {}", path.display()))
        };
        if read("type")?.trim() != radio.kind() {
            continue;
        }
        if read("hard")?.trim() == "1" {
            hard = true;
            continue;
        }
        if read("soft")?.trim() == "1" {
            fs::write(path.join("soft"), b"0\n")
                .with_context(|| format!("cannot clear the {label} software block"))?;
            ensure!(
                read("soft")?.trim() == "0",
                "{label} is still blocked by software (rfkill)"
            );
            changed = true;
        }
        available = true;
    }
    if hard && !available {
        bail!("{label} is blocked by hardware. Check the wireless switch or airplane mode key.");
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn switch(root: &Path, id: u8, kind: &str, hard: bool, soft: bool) -> std::path::PathBuf {
        let path = root.join(format!("rfkill{id}"));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("type"), format!("{kind}\n")).unwrap();
        fs::write(path.join("hard"), if hard { "1\n" } else { "0\n" }).unwrap();
        let state = path.join("soft");
        fs::write(&state, if soft { "1\n" } else { "0\n" }).unwrap();
        state
    }

    #[test]
    fn only_unblocks_wifi_and_only_once() {
        let dir = tempfile::tempdir().unwrap();
        let wlan = switch(dir.path(), 0, "wlan", false, true);
        let bt = switch(dir.path(), 1, "bluetooth", false, true);
        assert!(unblock_in(dir.path(), Radio::Wifi).unwrap());
        assert_eq!(fs::read_to_string(wlan).unwrap(), "0\n");
        assert_eq!(fs::read_to_string(bt).unwrap(), "1\n");
        assert!(!unblock_in(dir.path(), Radio::Wifi).unwrap());
    }

    #[test]
    fn bluetooth_enable_clears_only_its_software_block() {
        let dir = tempfile::tempdir().unwrap();
        let wifi = switch(dir.path(), 0, "wlan", false, true);
        let bluetooth = switch(dir.path(), 1, "bluetooth", true, true);
        let error = unblock_in(dir.path(), Radio::Bluetooth).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Bluetooth is blocked by hardware")
        );
        assert_eq!(fs::read_to_string(&bluetooth).unwrap(), "1\n");

        fs::write(bluetooth.with_file_name("hard"), "0\n").unwrap();
        assert!(unblock_in(dir.path(), Radio::Bluetooth).unwrap());
        assert_eq!(fs::read_to_string(bluetooth).unwrap(), "0\n");
        assert_eq!(fs::read_to_string(wifi).unwrap(), "1\n");
    }

    #[test]
    fn hardware_block_does_not_hide_a_second_usable_adapter() {
        let dir = tempfile::tempdir().unwrap();
        let locked = switch(dir.path(), 0, "wlan", true, true);
        let error = unblock_in(dir.path(), Radio::Wifi).unwrap_err();
        assert!(error.to_string().contains("blocked by hardware"));
        switch(dir.path(), 1, "wlan", false, false);
        assert!(!unblock_in(dir.path(), Radio::Wifi).unwrap());
        assert_eq!(fs::read_to_string(locked).unwrap(), "1\n");
    }

    #[test]
    fn missing_rfkill_support_leaves_detection_to_iwd() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!unblock_in(&dir.path().join("absent"), Radio::Wifi).unwrap());
        assert!(!unblock_in(dir.path(), Radio::Wifi).unwrap());
    }
}
