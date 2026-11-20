use sha2::{Digest, Sha256};

const PLACEHOLDERS: &[&str] = &[
    "",
    "none",
    "null",
    "not specified",
    "not settable",
    "not present",
    "default string",
    "system serial number",
    "to be filled by o.e.m.",
    "base board serial number",
    "chassis serial number",
    "system product name",
    "system version",
    "baseboard serial number",
    "0123456789",
    "123456789",
    "1234567890",
    "03000200-0400-0500-0006-000700080009",
];

pub fn clean_uuid(raw: &str) -> Option<String> {
    let value = raw.trim().to_ascii_lowercase();
    if is_placeholder(&value) {
        return None;
    }
    let well_formed = value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        });
    let all_same = value
        .bytes()
        .filter(|b| *b != b'-')
        .collect::<std::collections::BTreeSet<u8>>()
        .len()
        == 1;
    (well_formed && !all_same).then_some(value)
}

pub fn clean_serial(raw: &str) -> Option<String> {
    let value = raw.trim();
    if is_placeholder(&value.to_ascii_lowercase()) {
        return None;
    }
    let distinct = value
        .bytes()
        .collect::<std::collections::BTreeSet<u8>>()
        .len();
    (distinct > 1).then(|| value.to_string())
}

pub fn clean_mac(raw: &str, usb_nic: bool) -> Option<[u8; 6]> {
    if usb_nic {
        return None;
    }
    let parts: Vec<&str> = raw.trim().split(':').collect();
    if parts.len() != 6 || parts.iter().any(|p| p.len() != 2) {
        return None;
    }
    let mut mac = [0u8; 6];
    for (slot, part) in mac.iter_mut().zip(parts) {
        *slot = u8::from_str_radix(part, 16).ok()?;
    }
    let locally_administered = mac[0] & 0x02 != 0;
    let multicast = mac[0] & 0x01 != 0;
    let zero_or_broadcast = mac.iter().all(|b| *b == 0) || mac.iter().all(|b| *b == 0xff);
    (!locally_administered && !multicast && !zero_or_broadcast).then_some(mac)
}

fn is_placeholder(lowercase: &str) -> bool {
    PLACEHOLDERS.contains(&lowercase)
}

pub const HARDWARE_IDS: &str = "machine.ids";

#[derive(Debug, Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HardwareIds {
    pub product_uuid: Option<String>,
    pub board_serial: Option<String>,
    pub nics: Vec<(String, bool)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineId {
    pub digest: [u8; 32],
    pub sources: Vec<&'static str>,
}

pub fn machine_id(ids: &HardwareIds) -> Option<MachineId> {
    identity(ids, false)
}

pub fn legacy_machine_id(ids: &HardwareIds) -> Option<MachineId> {
    let legacy = identity(ids, true)?;
    (machine_id(ids).as_ref() != Some(&legacy)).then_some(legacy)
}

fn identity(ids: &HardwareIds, always_mac: bool) -> Option<MachineId> {
    let mut hasher = Sha256::new();
    let mut sources = Vec::new();
    if let Some(uuid) = ids.product_uuid.as_deref().and_then(clean_uuid) {
        hasher.update(b"product_uuid=");
        hasher.update(uuid.as_bytes());
        hasher.update(b"\n");
        sources.push("product_uuid");
    }
    if let Some(serial) = ids.board_serial.as_deref().and_then(clean_serial) {
        hasher.update(b"board_serial=");
        hasher.update(serial.as_bytes());
        hasher.update(b"\n");
        sources.push("board_serial");
    }
    if let Some(mac) = ids
        .nics
        .iter()
        .find_map(|(address, usb)| clean_mac(address, *usb))
        .filter(|_| always_mac || sources.is_empty())
    {
        hasher.update(b"nic_mac=");
        hasher.update(mac);
        hasher.update(b"\n");
        sources.push("nic_mac");
    }
    if sources.is_empty() {
        return None;
    }
    Some(MachineId {
        digest: hasher.finalize().into(),
        sources,
    })
}

pub fn read_hardware_ids() -> HardwareIds {
    if mio_helper::remote() {
        return mio_helper::call(HARDWARE_IDS, &()).unwrap_or_else(|e| {
            eprintln!("mio-store: cannot read the machine's ids: {e:#}");
            HardwareIds::default()
        });
    }
    read_hardware_ids_here()
}

pub fn serve(op: &str) -> Option<anyhow::Result<serde_json::Value>> {
    (op == HARDWARE_IDS).then(|| mio_helper::reply(read_hardware_ids_here()))
}

#[cfg(target_os = "linux")]
pub fn read_hardware_ids_here() -> HardwareIds {
    use std::fs;
    let read = |path: &str| fs::read_to_string(path).ok();
    let mut names: Vec<String> = fs::read_dir("/sys/class/net")
        .map(|entries| {
            entries
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    let nics = names
        .into_iter()
        .filter_map(|name| {
            let base = format!("/sys/class/net/{name}");
            let device = fs::canonicalize(format!("{base}/device")).ok()?;
            let usb = device.to_string_lossy().contains("/usb");
            let address = read(&format!("{base}/address"))?;
            Some((address.trim().to_string(), usb))
        })
        .collect();
    HardwareIds {
        product_uuid: read("/sys/class/dmi/id/product_uuid"),
        board_serial: read("/sys/class/dmi/id/board_serial"),
        nics,
    }
}

#[cfg(not(target_os = "linux"))]
pub fn read_hardware_ids_here() -> HardwareIds {
    HardwareIds::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_placeholders_are_dropped() {
        for garbage in [
            "00000000-0000-0000-0000-000000000000",
            "FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF",
            "03000200-0400-0500-0006-000700080009",
            "Not Settable",
            "Not Present",
            "To be filled by O.E.M.",
            "Default string",
            "",
        ] {
            assert_eq!(clean_uuid(garbage), None, "accepted {garbage:?}");
        }
    }

    #[test]
    fn uuid_valid_value_is_kept_and_normalised() {
        assert_eq!(
            clean_uuid(" 4C4C4544-0056-4A10-8038-B6C04F4D5832\n"),
            Some("4c4c4544-0056-4a10-8038-b6c04f4d5832".to_string())
        );
    }

    #[test]
    fn serial_placeholders_are_dropped() {
        for garbage in [
            "To be filled by O.E.M.",
            "Default string",
            "System Serial Number",
            "None",
            "0123456789",
            "  ",
            "00000000",
            "FFFFFFFF",
        ] {
            assert_eq!(clean_serial(garbage), None, "accepted {garbage:?}");
        }
    }

    #[test]
    fn serial_valid_value_is_kept_trimmed() {
        assert_eq!(
            clean_serial("  L1HF6AC0ABC  "),
            Some("L1HF6AC0ABC".to_string())
        );
    }

    #[test]
    fn mac_random_and_placeholder_values_are_dropped() {
        assert_eq!(clean_mac("00:00:00:00:00:00", false), None);
        assert_eq!(clean_mac("ff:ff:ff:ff:ff:ff", false), None);
        assert_eq!(clean_mac("02:11:22:33:44:55", false), None);
        assert_eq!(clean_mac("da:a1:19:00:00:01", false), None);
        assert_eq!(clean_mac("01:00:5e:00:00:01", false), None);
        assert_eq!(clean_mac("not a mac", false), None);
        assert_eq!(clean_mac("00:1a:2b:3c:4d", false), None);
    }

    #[test]
    fn mac_usb_nic_is_dropped_even_when_valid() {
        assert_eq!(clean_mac("00:1a:2b:3c:4d:5e", true), None);
        assert_eq!(
            clean_mac("00:1a:2b:3c:4d:5e", false),
            Some([0x00, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e])
        );
    }

    #[test]
    fn no_valid_part_means_no_identity() {
        let ids = HardwareIds {
            product_uuid: Some("00000000-0000-0000-0000-000000000000".into()),
            board_serial: Some("To be filled by O.E.M.".into()),
            nics: vec![("02:00:00:00:00:01".into(), false)],
        };
        assert_eq!(machine_id(&ids), None);
    }

    #[test]
    fn identity_uses_remaining_parts_and_names_them() {
        let ids = HardwareIds {
            product_uuid: Some("FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF".into()),
            board_serial: Some("L1HF6AC0ABC".into()),
            nics: vec![("00:1a:2b:3c:4d:5e".into(), false)],
        };
        let id = machine_id(&ids).expect("a valid serial");
        assert_eq!(id.sources, vec!["board_serial"]);
        let legacy = legacy_machine_id(&ids).expect("the MAC used to count");
        assert_eq!(legacy.sources, vec!["board_serial", "nic_mac"]);
    }

    #[test]
    fn the_mac_counts_only_without_a_uuid_or_serial() {
        let with_card = HardwareIds {
            product_uuid: Some("4c4c4544-0056-4a10-8038-b6c04f4d5832".into()),
            nics: vec![("00:1a:2b:3c:4d:5e".into(), false)],
            ..Default::default()
        };
        let without = HardwareIds {
            nics: Vec::new(),
            ..with_card.clone()
        };
        assert_eq!(machine_id(&with_card), machine_id(&without));
        assert_eq!(legacy_machine_id(&without), None);
        let only_mac = HardwareIds {
            nics: vec![("00:1a:2b:3c:4d:5e".into(), false)],
            ..Default::default()
        };
        assert_eq!(machine_id(&only_mac).unwrap().sources, vec!["nic_mac"]);
        assert_eq!(legacy_machine_id(&only_mac), None);
    }

    #[test]
    fn identity_is_stable_when_a_usb_dongle_is_added() {
        let base = HardwareIds {
            product_uuid: Some("4c4c4544-0056-4a10-8038-b6c04f4d5832".into()),
            board_serial: Some("L1HF6AC0ABC".into()),
            nics: vec![("00:1a:2b:3c:4d:5e".into(), false)],
        };
        let with_dongle = HardwareIds {
            nics: vec![
                ("00:e0:4c:99:88:77".into(), true),
                ("00:1a:2b:3c:4d:5e".into(), false),
            ],
            ..base.clone()
        };
        assert_eq!(machine_id(&base), machine_id(&with_dongle));
    }

    #[test]
    fn identity_differs_between_machines() {
        let a = HardwareIds {
            product_uuid: Some("4c4c4544-0056-4a10-8038-b6c04f4d5832".into()),
            ..Default::default()
        };
        let b = HardwareIds {
            product_uuid: Some("4c4c4544-0056-4a10-8038-b6c04f4d5833".into()),
            ..Default::default()
        };
        assert_ne!(
            machine_id(&a).unwrap().digest,
            machine_id(&b).unwrap().digest
        );
    }

    #[test]
    fn uuid_and_serial_with_the_same_text_do_not_collide() {
        let as_uuid = HardwareIds {
            product_uuid: Some("4c4c4544-0056-4a10-8038-b6c04f4d5832".into()),
            ..Default::default()
        };
        let as_serial = HardwareIds {
            board_serial: Some("4c4c4544-0056-4a10-8038-b6c04f4d5832".into()),
            ..Default::default()
        };
        assert_ne!(
            machine_id(&as_uuid).unwrap().digest,
            machine_id(&as_serial).unwrap().digest
        );
    }
}
