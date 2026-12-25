use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::lsblk::BlockDev;
use super::{Encryption, IMG_MOUNT, MOUNT_ROOT, Place, UnlockError};
use mio_util::fmt::human_size;
use mio_util::mountinfo::Mount;

fn boot_disk() -> Option<String> {
    let partition = mio_util::block::boot_partition()?;
    mio_util::block::parent_disk(partition.file_name()?.to_str()?)
}

pub(super) fn stick_data_uuid() -> Option<String> {
    let record = std::fs::read_to_string("/run/mio/data-uuid").ok()?;
    let uuid = record.trim();
    (!uuid.is_empty()).then(|| uuid.to_owned())
}

pub(super) fn is_stick_data(dev: &BlockDev, data_uuid: Option<&str>) -> bool {
    dev.uuid
        .as_deref()
        .zip(data_uuid)
        .is_some_and(|(actual, expected)| actual.eq_ignore_ascii_case(expected))
}

fn ventoy_disk() -> Option<(String, String)> {
    let text = std::fs::read_to_string("/run/mio/ventoy").ok()?;
    let mut disk = None;
    let mut part = None;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "DISK" => disk = Some(v.trim().to_owned()),
                "PART" => part = Some(v.trim().to_owned()),
                _ => {}
            }
        }
    }
    Some((disk?, part?))
}

fn is_app_partition(dev: &BlockDev, boot_disk: Option<&str>, data_uuid: Option<&str>) -> bool {
    if is_stick_data(dev, data_uuid) || dev.mountpoints.iter().any(|m| m == IMG_MOUNT) {
        return true;
    }
    if let Some((vdisk, vpart)) = ventoy_disk()
        && vdisk == dev.disk
    {
        if dev
            .label
            .as_deref()
            .is_some_and(|l| l.eq_ignore_ascii_case("VTOYEFI"))
        {
            return true;
        }
        if dev.name == vpart && Path::new("/run/mio/ventoy-setup").exists() {
            return true;
        }
    }
    if boot_disk != Some(dev.disk.as_str()) {
        return false;
    }
    let root_slot = dev
        .partlabel
        .as_deref()
        .is_some_and(|l| l.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("root-")));
    let data = dev
        .partlabel
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case("data"));
    let esp = dev
        .label
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case("ESP"))
        && dev
            .partlabel
            .as_deref()
            .is_some_and(|l| l.eq_ignore_ascii_case("ESP"));
    root_slot || data || esp
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct MountSpec {
    pub fs_type: &'static str,
    pub option_sets: Vec<String>,
    pub fallback: Option<(&'static str, String)>,
}

pub(super) const BASE_OPTIONS: &str = "ro,nosuid,nodev,noexec,noatime";

pub(super) fn mount_spec(fstype: &str) -> Option<MountSpec> {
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
        "btrfs" => ("btrfs", vec![with("rescue=nologreplay")]),
        "f2fs" => ("f2fs", vec![with("norecovery")]),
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

pub(super) fn looped(spec: MountSpec) -> MountSpec {
    let with_loop = |options: String| format!("{options},loop");
    MountSpec {
        fs_type: spec.fs_type,
        option_sets: spec.option_sets.into_iter().map(with_loop).collect(),
        fallback: spec.fallback.map(|(fs_type, o)| (fs_type, with_loop(o))),
    }
}

pub(super) fn is_virtual_dev(dev: &BlockDev) -> bool {
    matches!(dev.kind.as_str(), "loop" | "ram")
        || ["loop", "ram", "zram"]
            .iter()
            .any(|p| dev.name.starts_with(p))
}

const EFI_PARTITION_TYPE: &str = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b";

const WINDOWS_RECOVERY_TYPE: &str = "de94bba4-06d1-4d40-a16a-bfd50179d6ac";

pub(super) fn is_recovery_partition(dev: &BlockDev) -> bool {
    dev.parttype
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case(WINDOWS_RECOVERY_TYPE))
}

pub(super) fn holds_windows(dev: &BlockDev, devs: &[BlockDev]) -> bool {
    !dev.removable
        && devs
            .iter()
            .any(|d| d.disk == dev.disk && is_host_efi_partition(d))
        && !select_locked(devs).iter().any(|d| {
            encryption(d) == Some(Encryption::BitLocker) && d.disk == dev.disk && d.size > dev.size
        })
}

pub(super) fn is_host_efi_partition(dev: &BlockDev) -> bool {
    dev.partlabel
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case("EFI system partition"))
        || dev
            .parttype
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case(EFI_PARTITION_TYPE))
}

pub(super) fn select_mountable(devs: &[BlockDev]) -> Vec<(&BlockDev, MountSpec)> {
    mountable(devs, boot_disk().as_deref(), stick_data_uuid().as_deref())
}

fn mountable<'a>(
    devs: &'a [BlockDev],
    boot_disk: Option<&str>,
    data_uuid: Option<&str>,
) -> Vec<(&'a BlockDev, MountSpec)> {
    devs.iter()
        .filter(|d| !is_app_partition(d, boot_disk, data_uuid))
        .filter(|d| !is_virtual_dev(d) && !d.has_children && d.mountpoints.is_empty())
        .filter(|d| !is_host_efi_partition(d) && !is_recovery_partition(d))
        .filter_map(|d| {
            let spec = mount_spec(d.fstype.as_deref()?)?;
            Some((d, spec))
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BootSector {
    Ntfs,
    BitLocker,
    Other,
}

pub(super) fn boot_sector(sector: &[u8]) -> BootSector {
    match sector.get(3..11) {
        Some(b"NTFS    ") => BootSector::Ntfs,
        Some(b"-FVE-FS-") => BootSector::BitLocker,
        _ => BootSector::Other,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Protectors {
    pub clear_key: bool,
    pub takes_key: bool,
}

pub(super) fn protectors(dump: &str) -> Option<Protectors> {
    let kinds: Vec<&str> = dump
        .lines()
        .filter_map(|l| l.trim().strip_prefix("Protection:"))
        .map(str::trim)
        .collect();
    (!kinds.is_empty()).then(|| Protectors {
        clear_key: kinds.iter().any(|k| k.ends_with("clear key")),
        takes_key: kinds.iter().any(|k| k.ends_with("passphrase")),
    })
}

const CANNOT_ACTIVATE: &[&str] = &[
    "cannot be activated",
    "is not supported",
    "currently not supported",
    "unsupported",
];

pub(super) fn open_failure(
    code: Option<i32>,
    stderr: &str,
    is_bitlocker: impl FnOnce() -> bool,
) -> UnlockError {
    if CANNOT_ACTIVATE.iter().any(|m| stderr.contains(m)) {
        return UnlockError::Unsupported;
    }
    if stderr.contains("No key available") {
        return UnlockError::WrongKey;
    }
    match code {
        Some(2) => UnlockError::WrongKey,
        Some(1) if is_bitlocker() => UnlockError::WrongKey,
        _ => UnlockError::Unreadable,
    }
}

pub(super) fn encryption(dev: &BlockDev) -> Option<Encryption> {
    let fstype = dev.fstype.as_deref()?;
    if fstype.eq_ignore_ascii_case("BitLocker") {
        Some(Encryption::BitLocker)
    } else if fstype.eq_ignore_ascii_case("crypto_LUKS") {
        Some(Encryption::Luks)
    } else {
        None
    }
}

pub(super) fn select_locked(devs: &[BlockDev]) -> Vec<&BlockDev> {
    let boot = boot_disk();
    let data_uuid = stick_data_uuid();
    devs.iter()
        .filter(|d| !is_app_partition(d, boot.as_deref(), data_uuid.as_deref()))
        .filter(|d| !is_virtual_dev(d) && !d.has_children)
        .filter(|d| encryption(d).is_some())
        .collect()
}

pub(super) fn locked_place(
    dev: &BlockDev,
    format: Encryption,
    windows: bool,
    unsupported: bool,
) -> Place {
    let name = match (dev.label.as_deref().filter(|l| !l.is_empty()), &dev.model) {
        _ if windows => "Windows (C:)".to_string(),
        (Some(label), _) => label.to_string(),
        (None, Some(model)) => model.clone(),
        (None, None) => format!("{} GB drive", (dev.size + 500_000_000) / 1_000_000_000),
    };
    let label = match format {
        Encryption::BitLocker => "BitLocker",
        Encryption::Luks => "LUKS",
    };
    let detail = if dev.size > 0 {
        format!("{}, {label}", human_size(dev.size))
    } else {
        label.to_owned()
    };
    Place {
        name,
        path: PathBuf::from(&dev.path),
        locked: true,
        encryption: Some(format),
        unsupported,
        detail,
        used: None,
    }
}

pub(super) fn sanitize_dir_name(raw: &str) -> String {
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

pub(super) fn legacy_dir_name(dev: &BlockDev) -> Option<String> {
    [dev.label.as_deref().unwrap_or(""), dev.name.as_str()]
        .iter()
        .map(|s| sanitize_dir_name(s))
        .find(|s| !s.is_empty())
}

pub(super) fn migrated_name(dev: &BlockDev) -> Option<String> {
    dev.label
        .as_deref()
        .map(sanitize_dir_name)
        .filter(|s| !s.is_empty())
}

pub(super) fn unique_dir_name(dev: &BlockDev, used: &HashSet<String>) -> String {
    let base = dev
        .uuid
        .as_deref()
        .map(sanitize_dir_name)
        .filter(|s| !s.is_empty())
        .or_else(|| legacy_dir_name(dev))
        .unwrap_or_else(|| "drive".to_string());
    let mut candidate = base.clone();
    let mut n = 2;
    while used.contains(&candidate.to_lowercase()) {
        candidate = format!("{base}-{n}");
        n += 1;
    }
    candidate
}

pub(super) fn in_naming_order<T>(devs: &mut [(&BlockDev, T)]) {
    devs.sort_by(|(a, _), (b, _)| {
        (a.uuid.as_deref(), a.partuuid.as_deref()).cmp(&(b.uuid.as_deref(), b.partuuid.as_deref()))
    });
}

pub(super) const MAPPER_DIR: &str = "/dev/mapper/";
impl Encryption {
    pub(super) fn mapper_prefix(self) -> &'static str {
        match self {
            Self::BitLocker => "mio-bitlk-",
            Self::Luks => "mio-luks-",
        }
    }
}

pub(super) fn mapped_volume(mapper: &str) -> Option<(PathBuf, Encryption)> {
    [Encryption::BitLocker, Encryption::Luks]
        .into_iter()
        .find_map(|format| {
            let device = mapper.strip_prefix(format.mapper_prefix())?;
            (!device.is_empty() && !device.contains('/'))
                .then(|| (Path::new("/dev").join(device), format))
        })
}

pub(super) fn mapper_in(source: &str) -> Option<&str> {
    source
        .strip_prefix(MAPPER_DIR)
        .filter(|name| mapped_volume(name).is_some())
}

pub(super) fn backing_device(source: &str) -> Option<PathBuf> {
    match mapper_in(source) {
        Some(mapper) => mapped_volume(mapper).map(|(device, _)| device),
        None if source.starts_with("/dev/") && !source.starts_with(MAPPER_DIR) => {
            Some(PathBuf::from(source))
        }
        None => None,
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct Gone {
    pub point: PathBuf,
    pub mapper: Option<String>,
}

pub(super) fn gone_mounts(mounts: &[Mount], alive: impl Fn(&Path, &Path) -> bool) -> Vec<Gone> {
    mounts
        .iter()
        .filter(|m| Path::new(&m.point).starts_with(MOUNT_ROOT))
        .filter_map(|m| {
            let device = backing_device(&m.source)?;
            (!alive(Path::new(&m.point), &device)).then(|| Gone {
                point: PathBuf::from(&m.point),
                mapper: mapper_in(&m.source).map(str::to_owned),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drives::lsblk;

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
    fn selects_only_safe_host_filesystems() {
        let devs = lsblk::parse(lsblk::SAMPLE).unwrap();
        let picked: Vec<_> = mountable(&devs, Some("sdb"), None)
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
        let devs = [esp, data];
        assert!(mountable(&devs, Some("sdx"), None).is_empty());
        assert_eq!(mountable(&devs, Some("sdy"), None).len(), 2);

        let mut root = dev("sdy2", Some("ext4"), "sdy");
        root.partlabel = Some("Root-B".into());
        let mut data = dev("sdy3", Some("ext4"), "sdy");
        data.partlabel = Some("data".into());
        let other = dev("sdz1", Some("ext4"), "sdz");
        let devs = [root, data, other];
        let picked: Vec<_> = mountable(&devs, Some("sdy"), None)
            .into_iter()
            .map(|(d, _)| d.name.as_str())
            .collect();
        assert_eq!(picked, ["sdz1"]);
    }

    #[test]
    fn an_anime_partition_on_the_stick_is_listed_with_the_drives() {
        let mut data = dev("sdx3", Some("ext4"), "sdx");
        data.partlabel = Some("data".into());
        let mut media = dev("sdx4", Some("exfat"), "sdx");
        media.partlabel = Some("mio-media".into());
        let mut second = dev("sdx5", Some("exfat"), "sdx");
        second.partlabel = Some("mio-media-2".into());
        let devs = [data, media, second];
        let picked: Vec<_> = mountable(&devs, Some("sdx"), None)
            .into_iter()
            .map(|(d, _)| d.name.as_str())
            .collect();
        assert_eq!(picked, ["sdx4", "sdx5"]);
    }

    #[test]
    fn reinserted_data_is_reserved_without_the_boot_disk_sequence() {
        let mut own = dev("sdc3", Some("ext4"), "sdc");
        own.partlabel = Some("data".into());
        own.uuid = Some("c2d1f87b-ec3a-48da-8e08-fdeeca052ee1".into());
        let mut other = own.clone();
        other.name = "sdd3".into();
        other.disk = "sdd".into();
        other.uuid = Some("87c2a513-b52c-493e-afbb-4c3b9c9b8829".into());
        let uuid = own.uuid.clone();
        let devs = [own, other];
        let picked: Vec<_> = mountable(&devs, None, uuid.as_deref())
            .into_iter()
            .map(|(d, _)| d.name.as_str())
            .collect();
        assert_eq!(picked, ["sdd3"]);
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
    fn cryptsetup_exit_codes_tell_a_wrong_key_from_an_unreadable_drive() {
        assert_eq!(open_failure(Some(2), "", || false), UnlockError::WrongKey);
        assert_eq!(open_failure(Some(1), "", || true), UnlockError::WrongKey);
        assert_eq!(open_failure(Some(1), "", || false), UnlockError::Unreadable);
        assert_eq!(open_failure(Some(4), "", || true), UnlockError::Unreadable);
        assert_eq!(open_failure(None, "", || true), UnlockError::Unreadable);
    }

    #[test]
    fn cryptsetup_messages_name_the_real_reason() {
        let fails = |stderr| open_failure(Some(1), stderr, || true);
        assert_eq!(
            fails(include_str!("fixtures/open-encrypt-on-write.txt")),
            UnlockError::Unsupported
        );
        assert_eq!(
            fails(include_str!("fixtures/open-partially-decrypted.txt")),
            UnlockError::Unsupported
        );
        assert_eq!(
            open_failure(Some(1), include_str!("fixtures/open-wrong-key.txt"), || {
                false
            }),
            UnlockError::WrongKey
        );
        assert_eq!(
            open_failure(Some(5), include_str!("fixtures/open-exists.txt"), || true),
            UnlockError::Unreadable
        );
    }

    #[test]
    fn bitlk_dumps_tell_which_keys_open_a_drive() {
        assert_eq!(
            protectors(include_str!("fixtures/bitlk-clear-key.txt")),
            Some(Protectors {
                clear_key: true,
                takes_key: false
            })
        );
        assert_eq!(
            protectors(include_str!("fixtures/bitlk-password.txt")),
            Some(Protectors {
                clear_key: false,
                takes_key: true
            })
        );
        assert_eq!(
            protectors(include_str!("fixtures/bitlk-tpm-only.txt")),
            Some(Protectors {
                clear_key: false,
                takes_key: false
            })
        );
        assert_eq!(protectors(""), None);
        assert_eq!(
            protectors("Device /dev/sdb1 is not a valid BITLK device."),
            None
        );
    }

    #[test]
    fn luks_drives_are_listed_until_mapped() {
        let devs = lsblk::parse(
            r#"{"blockdevices":[
            {"name":"sda","fstype":"crypto_LUKS","type":"disk"},
            {"name":"sdb","type":"disk","children":[
                {"name":"sdb1","fstype":"crypto_LUKS","type":"part","label":"Archive"},
                {"name":"sdb2","fstype":"crypto_LUKS","type":"part","children":[
                    {"name":"mio-luks-sdb2","fstype":"ext4","type":"crypt"}
                ]}
            ]}
        ]}"#,
        )
        .unwrap();
        let locked = select_locked(&devs);
        assert_eq!(
            locked.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
            ["sda", "sdb1"]
        );
        let place = locked_place(locked[1], Encryption::Luks, false, false);
        assert_eq!(place.name, "Archive");
        assert_eq!(place.detail, "LUKS");
        assert_eq!(place.encryption, Some(Encryption::Luks));
        assert_eq!(select_mountable(&devs)[0].0.name, "mio-luks-sdb2");
        assert_eq!(
            backing_device("/dev/mapper/mio-luks-sdb2"),
            Some(PathBuf::from("/dev/sdb2"))
        );
    }

    #[test]
    fn bitlocker_drives_are_listed_as_locked() {
        let devs = lsblk::parse(lsblk::SAMPLE).unwrap();
        let locked: Vec<_> = select_locked(&devs)
            .into_iter()
            .map(|d| locked_place(d, Encryption::BitLocker, false, false))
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
        assert_eq!(btrfs.option_sets.len(), 1);
        assert_eq!(
            mount_spec("f2fs").unwrap().option_sets,
            [format!("{BASE_OPTIONS},norecovery")]
        );
    }

    #[test]
    fn decrypted_images_mount_read_only_through_a_loop_device() {
        for fs in ["ntfs", "exfat", "vfat"] {
            let spec = looped(mount_spec(fs).unwrap());
            let fallback = spec.fallback.iter().map(|(_, o)| o);
            for opts in spec.option_sets.iter().chain(fallback) {
                let parts: Vec<_> = opts.split(',').collect();
                assert_eq!(parts[0], "ro", "{fs}");
                assert!(parts.contains(&"loop"), "{fs}");
                assert!(!parts.contains(&"rw"), "{fs}");
            }
        }
        assert_eq!(looped(mount_spec("ntfs").unwrap()).fs_type, "ntfs3");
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
    fn a_volume_with_a_uuid_is_named_by_it_and_remembers_its_old_name() {
        let mut d = dev("sda2", Some("ntfs"), "sda");
        d.label = Some("Anime".into());
        d.uuid = Some("01D9F00A5C3B1E20".into());
        let used = HashSet::from(["anime".to_string()]);
        assert_eq!(unique_dir_name(&d, &used), "01D9F00A5C3B1E20");
        assert_eq!(migrated_name(&d).as_deref(), Some("Anime"));
        d.label = None;
        assert_eq!(migrated_name(&d), None);
    }

    #[test]
    fn cloned_drives_are_named_in_the_same_order_every_time() {
        let mut a = dev("sdb1", Some("ntfs"), "sdb");
        a.uuid = Some("01D9F00A5C3B1E20".into());
        a.partuuid = Some("bbbb".into());
        let mut b = a.clone();
        b.name = "sdc1".into();
        b.partuuid = Some("aaaa".into());
        for order in [[&a, &b], [&b, &a]] {
            let mut devs: Vec<(&BlockDev, ())> = order.iter().map(|d| (*d, ())).collect();
            in_naming_order(&mut devs);
            let mut used = HashSet::new();
            let names: Vec<String> = devs
                .iter()
                .map(|(d, _)| {
                    let name = unique_dir_name(d, &used);
                    used.insert(name.to_lowercase());
                    format!("{}={name}", d.partuuid.as_deref().unwrap_or(""))
                })
                .collect();
            assert_eq!(names, ["aaaa=01D9F00A5C3B1E20", "bbbb=01D9F00A5C3B1E20-2"]);
        }
    }

    #[test]
    fn mounts_whose_drive_is_gone_are_found() {
        let mount = |point: &str, source: &str| Mount {
            point: point.into(),
            fstype: "ntfs3".into(),
            source: source.into(),
        };
        let mounts = [
            mount("/run/mio/mnt/444_mega", "/dev/sda5"),
            mount("/run/mio/mnt/444_mega-2", "/dev/sdb5"),
            mount(
                "/run/mio/mnt/C",
                "/run/mio/bitlk/clear/nvme0n1p3/dislocker-file",
            ),
            mount("/run/mio/stick", "/dev/sda2"),
        ];
        let gone = gone_mounts(&mounts, |_, p| {
            p != Path::new("/dev/sda5") && p != Path::new("/dev/sda2")
        });
        assert_eq!(
            gone,
            [Gone {
                point: PathBuf::from("/run/mio/mnt/444_mega"),
                mapper: None,
            }]
        );
    }

    #[test]
    fn a_bitlocker_mapper_is_gone_with_its_drive_and_a_replugged_drive_is_not_the_old_one() {
        let mount = |point: &str, source: &str| Mount {
            point: point.into(),
            fstype: "ntfs3".into(),
            source: source.into(),
        };
        let mounts = [
            mount("/run/mio/mnt/C", "/dev/mapper/mio-bitlk-nvme0n1p3"),
            mount("/run/mio/mnt/D", "/dev/mapper/other"),
            mount("/run/mio/mnt/E", "/dev/sdc1"),
        ];
        let gone = gone_mounts(&mounts, |point, device| {
            device != Path::new("/dev/nvme0n1p3") && point != Path::new("/run/mio/mnt/E")
        });
        assert_eq!(
            gone,
            [
                Gone {
                    point: PathBuf::from("/run/mio/mnt/C"),
                    mapper: Some("mio-bitlk-nvme0n1p3".into()),
                },
                Gone {
                    point: PathBuf::from("/run/mio/mnt/E"),
                    mapper: None,
                },
            ]
        );
    }
}
