use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bluetooth;
use crate::partitions;
use crate::power::{self, Inhibit, Power};
use crate::pppoe;
use crate::stick::{self, STICK_MOUNT, Stick};
use crate::wifi;

pub const POWER: &str = "system.power";
pub const INHIBIT: &str = "system.inhibit";
pub const DEVELOPER: &str = "system.developer";
pub const DEVELOPER_MODE: &str = "system.developer_mode";
pub const WIFI_SAVE: &str = "wifi.save";
pub const WIFI_FORGET: &str = "wifi.forget";
#[cfg(target_os = "linux")]
pub const WIFI_UNBLOCK: &str = "wifi.unblock";
pub const WIFI_SAVE_EAP: &str = "wifi.save_eap";
pub const PPPOE_CONNECT: &str = "pppoe.connect";
pub const PPPOE_DISCONNECT: &str = "pppoe.disconnect";
pub const PPPOE_STATUS: &str = "pppoe.status";
pub const BT_RESTORE: &str = "bluetooth.restore";
pub const BT_READ: &str = "bluetooth.read";
#[cfg(target_os = "linux")]
pub const BT_UNBLOCK: &str = "bluetooth.unblock";
pub const STICK_EJECT: &str = "stick.eject";
pub const STICK_CLEANUP: &str = "stick.cleanup";
pub const STICK_REMOUNT: &str = "stick.remount";
pub const PARTITIONS_INSPECT: &str = "stick.partitions.inspect";
pub const PARTITIONS_CREATE: &str = "stick.partitions.create_media";
pub const PARTITIONS_DELETE: &str = "stick.partitions.delete_media";
pub const PARTITIONS_RENAME: &str = "stick.partitions.rename_media";
pub const PARTITIONS_RESIZE_DATA: &str = "stick.partitions.resize_data";
pub const PARTITIONS_LIMITS: &str = "stick.partitions.shrink_limits";
pub const PARTITIONS_SHRINK: &str = "stick.partitions.shrink_external";
pub const VENTOY_SETUP: &str = "ventoy.setup";
pub const GPU_BOOST: &str = "system.gpu_boost";

#[derive(Serialize, Deserialize)]
pub(crate) struct WifiProfile {
    pub ssid: String,
    pub passphrase: String,
    pub hidden: bool,
    pub only_missing: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct EnterpriseProfile {
    pub ssid: String,
    pub enterprise: crate::eap::Enterprise,
    pub only_missing: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Remount {
    pub name: String,
    pub mount: PathBuf,
    pub salt: Vec<u8>,
}

static STICK_SALT: std::sync::Mutex<Option<Vec<u8>>> = std::sync::Mutex::new(None);

fn stick_salt() -> std::sync::MutexGuard<'static, Option<Vec<u8>>> {
    STICK_SALT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn known_salt() -> Result<Vec<u8>> {
    if let Some(salt) = stick_salt().clone() {
        return Ok(salt);
    }
    Ok(std::fs::read(
        Path::new(STICK_MOUNT).join("mio/install-salt"),
    )?)
}

pub fn remember_stick_salt() {
    if let Ok(salt) = std::fs::read(Path::new(STICK_MOUNT).join("mio/install-salt")) {
        *stick_salt() = Some(salt);
    }
}

fn the_stick(mount: &Path) -> Result<()> {
    if mount != Path::new(STICK_MOUNT) {
        bail!("{} is not the stick", mount.display());
    }
    Ok(())
}

fn valid_ssid(ssid: &str) -> Result<()> {
    if ssid.is_empty() || ssid.len() > 32 {
        bail!("{ssid:?} is not a network name");
    }
    Ok(())
}

fn valid_profile(p: &WifiProfile) -> Result<()> {
    valid_ssid(&p.ssid)?;
    if !p.passphrase.is_empty() && !wifi::valid_passphrase(&p.passphrase) {
        bail!("not a Wi-Fi passphrase");
    }
    Ok(())
}

fn address(part: &str) -> bool {
    part.len() == 17
        && part
            .split(':')
            .all(|byte| byte.len() == 2 && byte.chars().all(|c| c.is_ascii_hexdigit()))
}

fn valid_key_name(name: &str) -> bool {
    bluetooth::key_parts(name).is_some_and(|(adapter, device)| address(adapter) && address(device))
}

pub(crate) fn bluetooth_keys(saved: Vec<(String, String)>) -> Vec<(String, String)> {
    saved
        .into_iter()
        .filter(|(name, _)| valid_key_name(name))
        .collect()
}

pub fn serve(op: &str, args: Value, ctx: &mut mio_helper::Ctx) -> Option<Result<Value>> {
    Some(match op {
        POWER => mio_helper::args(args)
            .and_then(|action: Power| power::power_here(action))
            .and_then(mio_helper::reply),
        INHIBIT => mio_helper::args(args).and_then(|kind: Inhibit| {
            let _held = power::inhibit_here(kind)?;
            ctx.event("held");
            ctx.wait_closed();
            mio_helper::reply(())
        }),
        DEVELOPER => mio_helper::args(args)
            .and_then(crate::developer_request_here)
            .and_then(mio_helper::reply),
        DEVELOPER_MODE => mio_helper::reply(mio_store::devmode::mode_here()),
        #[cfg(target_os = "linux")]
        WIFI_UNBLOCK => crate::rfkill::unblock_here().and_then(mio_helper::reply),
        #[cfg(target_os = "linux")]
        BT_UNBLOCK => crate::rfkill::unblock_bluetooth_here().and_then(mio_helper::reply),
        WIFI_SAVE => mio_helper::args(args).and_then(|p: WifiProfile| {
            valid_profile(&p)?;
            wifi::save_profile_here(&p.ssid, &p.passphrase, p.hidden, p.only_missing)?;
            mio_helper::reply(())
        }),
        WIFI_SAVE_EAP => mio_helper::args(args).and_then(|p: EnterpriseProfile| {
            valid_ssid(&p.ssid)?;
            wifi::save_enterprise_here(&p.ssid, &p.enterprise, p.only_missing)?;
            mio_helper::reply(())
        }),
        WIFI_FORGET => mio_helper::args(args).and_then(|ssid: String| {
            valid_ssid(&ssid)?;
            wifi::forget_profile_here(&ssid);
            mio_helper::reply(())
        }),
        PPPOE_CONNECT => mio_helper::args(args)
            .and_then(|cfg: pppoe::Config| pppoe::connect_here(&cfg))
            .and_then(mio_helper::reply),
        PPPOE_DISCONNECT => pppoe::disconnect_here().and_then(mio_helper::reply),
        PPPOE_STATUS => mio_helper::reply(pppoe::status_here()),
        BT_READ => mio_helper::args(args).and_then(|(adapter, devices): (String, Vec<String>)| {
            if !address(&adapter) || !devices.iter().all(|d| address(d)) {
                bail!("not a Bluetooth address");
            }
            mio_helper::reply(bluetooth::read_keys_here(&adapter, devices))
        }),
        BT_RESTORE => mio_helper::args(args)
            .map(|saved| bluetooth::restore_keys_here(bluetooth_keys(saved)))
            .and_then(mio_helper::reply),
        STICK_EJECT => mio_helper::args(args).and_then(|s: Stick| {
            the_stick(&s.mount)?;
            s.eject_here()?;
            mio_helper::reply(())
        }),
        STICK_CLEANUP => mio_helper::args(args).and_then(|s: Stick| {
            the_stick(&s.mount)?;
            s.cleanup_here();
            mio_helper::reply(())
        }),
        STICK_REMOUNT => mio_helper::args(args).and_then(|r: Remount| {
            the_stick(&r.mount)?;
            let salt = stick_salt().clone().unwrap_or(r.salt);
            let stick = stick::remount_here(&r.name, &r.mount, &salt)?;
            remember_stick_salt();
            mio_helper::reply(stick)
        }),
        PARTITIONS_INSPECT => partitions::inspect_here().and_then(mio_helper::reply),
        PARTITIONS_CREATE => mio_helper::args(args)
            .and_then(|c: partitions::Create| {
                partitions::create_media_here(c.start_lba, c.sectors, &c.label)
            })
            .and_then(mio_helper::reply),
        PARTITIONS_DELETE => mio_helper::args(args)
            .and_then(|partuuid: String| partitions::delete_media_here(&partuuid))
            .and_then(mio_helper::reply),
        PARTITIONS_RENAME => mio_helper::args(args)
            .and_then(|r: partitions::Rename| partitions::rename_media_here(&r.partuuid, &r.label))
            .and_then(mio_helper::reply),
        PARTITIONS_LIMITS => mio_helper::args(args)
            .and_then(|partuuid: String| partitions::shrink_limits_here(&partuuid))
            .and_then(mio_helper::reply),
        PARTITIONS_SHRINK => mio_helper::args(args)
            .and_then(|s: partitions::Shrink| {
                partitions::shrink_external_here(&s.partuuid, s.new_sectors)
            })
            .and_then(mio_helper::reply),
        PARTITIONS_RESIZE_DATA => mio_helper::args(args)
            .and_then(|sectors: u64| partitions::resize_data_here(sectors, &known_salt()?))
            .and_then(mio_helper::reply),
        VENTOY_SETUP => stick::setup_ventoy_data_here().and_then(|()| {
            remember_stick_salt();
            mio_helper::reply(())
        }),
        GPU_BOOST => crate::gpu::boost_here().and_then(|_held| {
            ctx.event("held");
            ctx.wait_closed();
            mio_helper::reply(())
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_stick_mount_is_handled() {
        assert!(the_stick(Path::new(STICK_MOUNT)).is_ok());
        assert!(the_stick(Path::new("/")).is_err());
        assert!(the_stick(Path::new("/run/mio/stick/../..")).is_err());
    }

    #[test]
    fn bluetooth_keys_name_two_addresses() {
        let saved = vec![
            (
                "bt.AA:BB:CC:DD:EE:FF/11:22:33:44:55:66".to_owned(),
                "x".to_owned(),
            ),
            ("bt.AA:BB:CC:DD:EE:FF/../../etc".to_owned(), "x".to_owned()),
            ("bt.../11:22:33:44:55:66".to_owned(), "x".to_owned()),
        ];
        let kept = bluetooth_keys(saved);
        assert_eq!(kept.len(), 1);
        assert!(kept[0].0.ends_with("55:66"));
    }

    #[test]
    fn a_passphrase_cannot_add_profile_lines() {
        let profile = WifiProfile {
            ssid: "home".into(),
            passphrase: "password
[IPv4]
DNS=1.2.3.4"
                .into(),
            hidden: false,
            only_missing: false,
        };
        assert!(valid_profile(&profile).is_err());
        let open = WifiProfile {
            passphrase: String::new(),
            ..profile
        };
        assert!(valid_profile(&open).is_ok());
    }

    #[test]
    fn network_names_are_bounded() {
        assert!(valid_ssid("home").is_ok());
        assert!(valid_ssid("").is_err());
        assert!(valid_ssid(&"x".repeat(33)).is_err());
    }
}
