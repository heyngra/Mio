use std::collections::HashMap;

use mio_store::Store;

const PREFIX: &str = "bt_buttons.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    PlayPause,
    Next,
    Previous,
}

impl Button {
    pub const ALL: [Button; 3] = [Button::PlayPause, Button::Next, Button::Previous];

    pub fn title(self) -> &'static str {
        match self {
            Button::PlayPause => "Play / pause",
            Button::Next => "Next",
            Button::Previous => "Previous",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Button::PlayPause => "play",
            Button::Next => "skip-forward",
            Button::Previous => "skip-back",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonAction {
    PlayPause,
    NextEpisode,
    PreviousEpisode,
    Forward,
    Back,
    SkipOpening,
    Nothing,
}

impl ButtonAction {
    pub const ALL: [ButtonAction; 7] = [
        ButtonAction::PlayPause,
        ButtonAction::NextEpisode,
        ButtonAction::PreviousEpisode,
        ButtonAction::Forward,
        ButtonAction::Back,
        ButtonAction::SkipOpening,
        ButtonAction::Nothing,
    ];

    pub fn title(self) -> &'static str {
        match self {
            ButtonAction::PlayPause => "Play / pause",
            ButtonAction::NextEpisode => "Next episode",
            ButtonAction::PreviousEpisode => "Previous episode",
            ButtonAction::Forward => "Forward 10 seconds",
            ButtonAction::Back => "Back 10 seconds",
            ButtonAction::SkipOpening => "Skip opening",
            ButtonAction::Nothing => "Nothing",
        }
    }

    fn id(self) -> &'static str {
        match self {
            ButtonAction::PlayPause => "play_pause",
            ButtonAction::NextEpisode => "next_episode",
            ButtonAction::PreviousEpisode => "previous_episode",
            ButtonAction::Forward => "forward_10",
            ButtonAction::Back => "back_10",
            ButtonAction::SkipOpening => "skip_opening",
            ButtonAction::Nothing => "nothing",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.id() == id)
    }
}

pub const KEYBOARD: [ButtonAction; 3] = [
    ButtonAction::PlayPause,
    ButtonAction::NextEpisode,
    ButtonAction::PreviousEpisode,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceButtons {
    pub enabled: bool,
    pub actions: [ButtonAction; 3],
}

impl Default for DeviceButtons {
    fn default() -> Self {
        Self {
            enabled: true,
            actions: [
                ButtonAction::PlayPause,
                ButtonAction::NextEpisode,
                ButtonAction::Back,
            ],
        }
    }
}

impl DeviceButtons {
    pub fn action(&self, button: Button) -> ButtonAction {
        if self.enabled {
            self.actions[button as usize]
        } else {
            ButtonAction::Nothing
        }
    }

    fn encode(&self) -> String {
        let mut parts = vec![if self.enabled { "on" } else { "off" }];
        parts.extend(self.actions.iter().map(|a| a.id()));
        parts.join(" ")
    }

    fn decode(text: &str) -> Self {
        let mut out = Self::default();
        let mut parts = text.split_whitespace();
        out.enabled = parts.next() != Some("off");
        for (slot, part) in out.actions.iter_mut().zip(parts) {
            if let Some(action) = ButtonAction::from_id(part) {
                *slot = action;
            }
        }
        out
    }
}

pub fn action_for(device: Option<&DeviceButtons>, button: Button) -> ButtonAction {
    match device {
        Some(d) => d.action(button),
        None => KEYBOARD[button as usize],
    }
}

pub fn load(store: &dyn Store) -> HashMap<String, DeviceButtons> {
    store
        .settings_with_prefix(PREFIX)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(key, value)| {
            let address = key.strip_prefix(PREFIX)?.to_ascii_uppercase();
            Some((address, DeviceButtons::decode(&value)))
        })
        .collect()
}

pub fn save(store: &dyn Store, address: &str, buttons: &DeviceButtons) -> bool {
    let key = format!("{PREFIX}{}", address.to_ascii_uppercase());
    if *buttons == DeviceButtons::default() {
        store.remove_setting(&key).is_ok()
    } else {
        store.set_setting(&key, &buttons.encode()).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_store::MemoryStore;

    #[test]
    fn devices_start_with_the_mockup_defaults() {
        let d = DeviceButtons::default();
        assert_eq!(d.action(Button::PlayPause), ButtonAction::PlayPause);
        assert_eq!(d.action(Button::Next), ButtonAction::NextEpisode);
        assert_eq!(d.action(Button::Previous), ButtonAction::Back);
    }

    #[test]
    fn switched_off_buttons_do_nothing_but_keyboards_always_work() {
        let off = DeviceButtons {
            enabled: false,
            ..DeviceButtons::default()
        };
        assert_eq!(
            action_for(Some(&off), Button::PlayPause),
            ButtonAction::Nothing
        );
        assert_eq!(
            action_for(None, Button::Previous),
            ButtonAction::PreviousEpisode
        );
    }

    #[test]
    fn choices_are_kept_per_address() {
        let store = MemoryStore::new();
        let mine = DeviceButtons {
            enabled: false,
            actions: [
                ButtonAction::SkipOpening,
                ButtonAction::Forward,
                ButtonAction::Nothing,
            ],
        };
        assert!(save(&store, "aa:bb:cc:dd:ee:ff", &mine));
        assert!(save(&store, "11:22:33:44:55:66", &DeviceButtons::default()));
        let back = load(&store);
        assert_eq!(back.get("AA:BB:CC:DD:EE:FF"), Some(&mine));
        assert_eq!(back.len(), 1);
        assert!(save(&store, "AA:BB:CC:DD:EE:FF", &DeviceButtons::default()));
        assert!(load(&store).is_empty());
    }

    #[test]
    fn unknown_words_fall_back_to_defaults() {
        let d = DeviceButtons::decode("on dance next_episode");
        assert_eq!(d, DeviceButtons::default());
        assert!(DeviceButtons::decode("").enabled);
    }
}
