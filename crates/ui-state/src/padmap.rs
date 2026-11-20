use mio_store::Store;
use mio_system::pad::{PadButton, PadInfo};

const PREFIX: &str = "pad_map.";

pub const BUTTONS: [PadButton; 14] = [
    PadButton::South,
    PadButton::East,
    PadButton::West,
    PadButton::North,
    PadButton::Lb,
    PadButton::Rb,
    PadButton::Lt,
    PadButton::Rt,
    PadButton::Start,
    PadButton::Select,
    PadButton::Up,
    PadButton::Down,
    PadButton::Left,
    PadButton::Right,
];

pub fn index(button: PadButton) -> usize {
    BUTTONS.iter().position(|b| *b == button).unwrap_or(0)
}

fn id(button: PadButton) -> &'static str {
    match button {
        PadButton::South => "south",
        PadButton::East => "east",
        PadButton::West => "west",
        PadButton::North => "north",
        PadButton::Lb => "lb",
        PadButton::Rb => "rb",
        PadButton::Lt => "lt",
        PadButton::Rt => "rt",
        PadButton::Start => "start",
        PadButton::Select => "select",
        PadButton::Up => "up",
        PadButton::Down => "down",
        PadButton::Left => "left",
        PadButton::Right => "right",
    }
}

fn from_id(text: &str) -> Option<PadButton> {
    BUTTONS.into_iter().find(|b| id(*b) == text)
}

pub fn key_of(pad: &PadInfo) -> String {
    match &pad.address {
        Some(address) => address.to_ascii_uppercase(),
        None => pad
            .name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PadMap {
    logical: [PadButton; 14],
}

impl Default for PadMap {
    fn default() -> Self {
        Self { logical: BUTTONS }
    }
}

impl PadMap {
    pub fn logical(&self, physical: PadButton) -> PadButton {
        self.logical[index(physical)]
    }

    pub fn physical(&self, logical: PadButton) -> PadButton {
        BUTTONS
            .into_iter()
            .find(|p| self.logical(*p) == logical)
            .unwrap_or(logical)
    }

    pub fn assign(&mut self, logical: PadButton, physical: PadButton) {
        let old = self.physical(logical);
        let displaced = self.logical(physical);
        self.logical[index(physical)] = logical;
        self.logical[index(old)] = displaced;
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    fn encode(&self) -> String {
        BUTTONS
            .into_iter()
            .filter(|p| self.logical(*p) != *p)
            .map(|p| format!("{}={}", id(p), id(self.logical(p))))
            .collect::<Vec<_>>()
            .join(",")
    }

    fn decode(text: &str) -> Self {
        let mut map = Self::default();
        for pair in text.split(',') {
            let Some((p, l)) = pair.split_once('=') else {
                continue;
            };
            if let (Some(p), Some(l)) = (from_id(p.trim()), from_id(l.trim())) {
                map.logical[index(p)] = l;
            }
        }
        let mut seen = [false; 14];
        for l in map.logical {
            seen[index(l)] = true;
        }
        if seen.iter().all(|s| *s) {
            map
        } else {
            Self::default()
        }
    }
}

pub fn load(store: &dyn Store, key: &str) -> PadMap {
    store
        .setting(&format!("{PREFIX}{key}"))
        .ok()
        .flatten()
        .map_or_else(PadMap::default, |text| PadMap::decode(&text))
}

pub fn save(store: &dyn Store, key: &str, map: &PadMap) {
    let name = format!("{PREFIX}{key}");
    let result = if map.is_default() {
        store.remove_setting(&name)
    } else {
        store.set_setting(&name, &map.encode())
    };
    if let Err(e) = result {
        eprintln!("mio: cannot save the gamepad buttons: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_store::MemoryStore;
    use mio_system::pad::Family;

    #[test]
    fn assigning_swaps_so_every_button_keeps_a_place() {
        let mut map = PadMap::default();
        map.assign(PadButton::South, PadButton::East);
        assert_eq!(map.logical(PadButton::East), PadButton::South);
        assert_eq!(map.logical(PadButton::South), PadButton::East);
        assert_eq!(map.physical(PadButton::South), PadButton::East);
        map.assign(PadButton::Start, PadButton::South);
        assert_eq!(map.logical(PadButton::South), PadButton::Start);
        assert_eq!(map.logical(PadButton::Start), PadButton::East);
        let mut seen: Vec<PadButton> = BUTTONS.iter().map(|b| map.logical(*b)).collect();
        seen.sort_by_key(|b| index(*b));
        assert_eq!(seen, BUTTONS);
        map.assign(PadButton::South, PadButton::East);
        assert_eq!(map.logical(PadButton::East), PadButton::South);
    }

    #[test]
    fn a_map_is_kept_per_pad_and_the_default_is_not_stored() {
        let store = MemoryStore::new();
        let mut map = PadMap::default();
        map.assign(PadButton::North, PadButton::West);
        save(&store, "AA:BB", &map);
        assert_eq!(load(&store, "AA:BB"), map);
        assert_eq!(load(&store, "other"), PadMap::default());
        save(&store, "AA:BB", &PadMap::default());
        assert_eq!(store.setting("pad_map.AA:BB").unwrap(), None);
    }

    #[test]
    fn a_broken_stored_map_falls_back_to_the_default() {
        assert_eq!(PadMap::decode("south=east"), PadMap::default());
        assert_eq!(PadMap::decode("nonsense"), PadMap::default());
        let swapped = PadMap::decode("south=east,east=south");
        assert_eq!(swapped.logical(PadButton::South), PadButton::East);
    }

    #[test]
    fn pads_are_keyed_by_address_or_name() {
        let usb = PadInfo {
            id: 3,
            name: "Xbox Wireless Controller".into(),
            family: Family::Xbox,
            address: None,
        };
        assert_eq!(key_of(&usb), "xbox_wireless_controller");
        let bt = PadInfo {
            address: Some("aa:bb:cc:dd:ee:ff".into()),
            ..usb
        };
        assert_eq!(key_of(&bt), "AA:BB:CC:DD:EE:FF");
    }
}
