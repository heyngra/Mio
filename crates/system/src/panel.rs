use std::fs;
use std::path::Path;

const CONNECTORS: &str = "/sys/class/drm";
const SAMSUNG_DISPLAY: [u8; 2] = [0x4c, 0x83];
const SAMSUNG_OLED_PART: &str = "ATNA";
const DESCRIPTORS: [usize; 4] = [54, 72, 90, 108];
const NAME_TAG: u8 = 0xfc;
const TEXT_TAG: u8 = 0xfe;

pub fn oled_panel() -> bool {
    samsung_oled_in(Path::new(CONNECTORS)) || kernel_says_oled()
}

fn samsung_oled_in(connectors: &Path) -> bool {
    let Ok(entries) = fs::read_dir(connectors) else {
        return false;
    };
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("-eDP-"))
        .any(|e| fs::read(e.path().join("edid")).is_ok_and(|edid| samsung_oled(&edid)))
}

fn samsung_oled(edid: &[u8]) -> bool {
    edid.len() >= 128
        && edid[8..10] == SAMSUNG_DISPLAY
        && DESCRIPTORS.iter().any(|&at| {
            let block = &edid[at..at + 18];
            block[..3] == [0, 0, 0]
                && matches!(block[3], NAME_TAG | TEXT_TAG)
                && block[5..].starts_with(SAMSUNG_OLED_PART.as_bytes())
        })
}

#[cfg(target_os = "linux")]
fn kernel_says_oled() -> bool {
    use std::os::fd::{AsFd, BorrowedFd};

    use drm::control::{Device, connector, property};

    struct Card(fs::File);

    impl AsFd for Card {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.0.as_fd()
        }
    }

    impl drm::Device for Card {}
    impl Device for Card {}

    fn oled(card: &Card, handle: connector::Handle) -> Option<bool> {
        let info = card.get_connector(handle, false).ok()?;
        if info.interface() != connector::Interface::EmbeddedDisplayPort {
            return Some(false);
        }
        let properties = card.get_properties(handle).ok()?;
        Some(properties.iter().any(|(&id, &value)| {
            let Ok(property) = card.get_property(id) else {
                return false;
            };
            if property.name().to_bytes() != b"panel_type" {
                return false;
            }
            let property::ValueType::Enum(values) = property.value_type() else {
                return false;
            };
            values
                .values()
                .1
                .iter()
                .any(|e| e.value() == value && e.name().to_bytes() == b"OLED")
        }))
    }

    let Ok(entries) = fs::read_dir("/dev/dri") else {
        return false;
    };
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("card"))
        .filter_map(|e| {
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(e.path())
                .ok()
        })
        .map(Card)
        .any(|card| {
            card.resource_handles().is_ok_and(|resources| {
                resources
                    .connectors()
                    .iter()
                    .any(|&handle| oled(&card, handle) == Some(true))
            })
        })
}

#[cfg(not(target_os = "linux"))]
fn kernel_says_oled() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edid(maker: [u8; 2], tag: u8, text: &str) -> Vec<u8> {
        let mut edid = vec![0u8; 128];
        edid[8..10].copy_from_slice(&maker);
        let block = &mut edid[72..90];
        block[3] = tag;
        block[5..].fill(b' ');
        block[5..5 + text.len()].copy_from_slice(text.as_bytes());
        edid
    }

    #[test]
    fn only_samsung_oled_part_numbers_count() {
        assert!(samsung_oled(&edid(
            SAMSUNG_DISPLAY,
            TEXT_TAG,
            "ATNA40CU05-0"
        )));
        assert!(samsung_oled(&edid(
            SAMSUNG_DISPLAY,
            NAME_TAG,
            "ATNA33AA02-0"
        )));
        assert!(!samsung_oled(&edid(
            SAMSUNG_DISPLAY,
            TEXT_TAG,
            "LTN156AT02"
        )));
        assert!(!samsung_oled(&edid([0x06, 0xaf], TEXT_TAG, "ATNA40CU05-0")));
        assert!(!samsung_oled(&[0; 16]));
    }

    #[test]
    fn only_the_built_in_panel_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let oled = edid(SAMSUNG_DISPLAY, TEXT_TAG, "ATNA40CU05-0");
        let external = dir.path().join("card0-HDMI-A-1");
        fs::create_dir_all(&external).unwrap();
        fs::write(external.join("edid"), &oled).unwrap();
        assert!(!samsung_oled_in(dir.path()));
        let internal = dir.path().join("card0-eDP-1");
        fs::create_dir_all(&internal).unwrap();
        fs::write(internal.join("edid"), &oled).unwrap();
        assert!(samsung_oled_in(dir.path()));
    }
}
