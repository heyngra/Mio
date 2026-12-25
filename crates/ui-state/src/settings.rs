use crate::nav::ListNav;

mod activate;
mod choose;
mod items;
mod page;
pub use self::choose::{Choices, choices, choose};
pub use self::items::{
    Adjusted, BtDevice, BtPick, BtRow, BtView, Category, DevicePick, Item, LICENCES, Outcome,
    OutputExtra, PadCallout, PadDiagram, PadPage, PadPick, Page, PageGroup, PageRow, ScreenRows,
    ScreensView, SettingsView, SystemInfo, TorrentsView,
};
pub use crate::data_state::DataState;
pub use crate::folders::FoldersState;
pub use crate::prefs::Prefs;

pub struct SettingsState {
    pub nav: ListNav,
    pub cat: ListNav,
    pub in_page: bool,
    items: Vec<Item>,
    pub confirm_forget: bool,
    pub device: Option<String>,
    pub pad: Option<usize>,
    pad_right: bool,
    has_backlight: bool,
    stick_attached: bool,
    has_ethernet: bool,
    pads_scan: crate::bluetooth::PadScan,
    pub licences: bool,
    pub partitions: bool,
    want: Option<Item>,
    switches: Vec<Option<bool>>,
    scale_cap: f32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::GamepadRow;
    use crate::ext_page;
    use crate::screen::Action;
    use crate::theme::Theme;
    use mio_extensions::RepositoryInfo;
    use mio_store::MemoryStore;
    use mio_store::Store;
    use mio_system::wifi::Network;
    use std::path::PathBuf;

    fn network(ssid: &str) -> Network {
        Network {
            ssid: ssid.into(),
            secured: true,
            enterprise: false,
            bars: 3,
            known: false,
            connected: false,
            path: String::new(),
        }
    }

    static NO_BT: BtView = BtView {
        present: false,
        powered: false,
        searching: false,
        busy: false,
        paired: Vec::new(),
        found: Vec::new(),
        firmware_missing: String::new(),
        device: None,
    };

    static NO_SYSTEM: SystemInfo = SystemInfo {
        model: String::new(),
        processor: String::new(),
        memory: String::new(),
        graphics: String::new(),
        stick: None,
        stick_other: String::new(),
        saved: String::new(),
        cache: String::new(),
    };

    static NO_PADS: std::sync::LazyLock<crate::bluetooth::PadsView> =
        std::sync::LazyLock::new(Default::default);
    static NO_UPDATES: std::sync::LazyLock<crate::updates::UpdatesView> =
        std::sync::LazyLock::new(Default::default);
    static NO_VPN: std::sync::LazyLock<crate::vpn::VpnView> =
        std::sync::LazyLock::new(Default::default);
    static NO_PPPOE: std::sync::LazyLock<crate::pppoe_form::PppoeView> =
        std::sync::LazyLock::new(Default::default);

    fn view<'a>(prefs: &'a Prefs, networks: &'a [Network]) -> SettingsView<'a> {
        SettingsView {
            prefs,
            folders: 2,
            data: DataState::Stick,
            brightness: Some(70),
            layout: "German",
            screen: "1920 × 1080, 60 Hz",
            scale: 1.25,
            scale_cap: 0.0,
            networks,
            link: mio_system::wifi::Link::default(),
            wired: false,
            timezone: "UTC",
            extensions: &[],
            repositories: &[],
            checking: false,
            torrents: TorrentsView::default(),
            outputs: &[],
            output_extra: &[],
            bluetooth: &NO_BT,
            wifi_radio: None,
            pause_on_disconnect: true,
            developer: false,
            developer_pending: false,
            dev_paired: &[],
            remote_control: false,
            primary: "AniList",
            system: &NO_SYSTEM,
            updates: &NO_UPDATES,
            vpn: &NO_VPN,
            pppoe: &NO_PPPOE,
            gamepads: &[],
            pads: &NO_PADS,
            pad_page: None,
            mal: true,
            screens: None,
            partitions_allowed: false,
            partitions: None,
        }
    }

    #[test]
    fn a_gamepad_opens_its_button_page_and_goes_back_to_its_row() {
        use crate::padmap::{BUTTONS, PadMap};
        use mio_system::pad::{Family, PadButton};
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let input = Category::ALL
            .iter()
            .position(|c| *c == Category::Input)
            .unwrap();
        state.select_category(input);
        let pads = [GamepadRow {
            name: "DualSense".into(),
            family: "PlayStation controller",
            sub: String::new(),
        }];
        let mut map = PadMap::default();
        map.assign(PadButton::South, PadButton::East);
        let mut pad = PadPage {
            name: "DualSense".into(),
            family: Family::PlayStation,
            map,
            listening: None,
        };
        let page = state.page(&SettingsView {
            gamepads: &pads,
            ..view(&prefs, &[])
        });
        let row = page.groups[1].rows[0].clone();
        assert!(row.chevron);
        let at = state
            .items
            .iter()
            .position(|i| *i == Item::Gamepad(0))
            .unwrap();
        let mut p = Prefs::default();
        assert_eq!(
            state.activate(at, &mut p),
            Some(Outcome::Pad(PadPick::Open(0)))
        );
        state.open_pad(Some(0));
        let page = state.page(&SettingsView {
            gamepads: &pads,
            pad_page: Some(&pad),
            ..view(&prefs, &[])
        });
        assert_eq!(
            page.device.as_ref().map(|d| d.name.as_str()),
            Some("DualSense")
        );
        assert_eq!(state.items.len(), BUTTONS.len() + 1);
        let diagram = page.pad.as_ref().unwrap();
        assert_eq!(diagram.family, Family::PlayStation);
        let labels: Vec<_> = diagram
            .callouts
            .iter()
            .map(|c| (c.label, c.moved))
            .collect();
        assert_eq!(labels[0], ("Page up", false));
        assert_eq!(labels[12], ("Select", true));
        assert_eq!(labels[13], ("Back", true));
        assert_eq!(diagram.callouts[13].id, 13);
        assert_eq!(page.groups.len(), 1);
        assert!(!page.groups[0].rows[0].locked);
        pad.listening = Some(0);
        let page = state.page(&SettingsView {
            gamepads: &pads,
            pad_page: Some(&pad),
            ..view(&prefs, &[])
        });
        let diagram = page.pad.unwrap();
        assert!(diagram.listening);
        assert_eq!(diagram.callouts[12].label, "Press a button");
        assert!(diagram.callouts[12].listening);
        assert_eq!(
            state.activate(3, &mut p),
            Some(Outcome::Pad(PadPick::Button(10)))
        );
        assert_eq!(
            state.activate(BUTTONS.len(), &mut p),
            Some(Outcome::Pad(PadPick::Reset))
        );
        use crate::input::Key;
        state.nav.select(13);
        assert!(state.pad_step(Key::Down));
        assert_eq!(state.nav.index(), 14);
        assert!(state.pad_step(Key::Left));
        assert!(state.pad_step(Key::Right));
        assert_eq!(state.nav.index(), 14);
        assert!(state.pad_step(Key::Up));
        assert_eq!(state.nav.index(), 13);
        assert!(state.pad_step(Key::Left));
        assert_eq!(state.nav.index(), 6);
        assert!(!state.pad_step(Key::Left));
        assert!(state.pad_step(Key::Down));
        assert!(state.pad_step(Key::Up));
        assert_eq!(state.nav.index(), 6);
        state.nav.select(0);
        assert!(state.pad_step(Key::Up));
        assert_eq!(state.nav.index(), 0);
        assert!(state.pad_step(Key::Right));
        assert_eq!(state.nav.index(), 7);
        state.focus_pad_button(crate::padmap::index(PadButton::West));
        assert_eq!(state.nav.index(), 11);
        state.open_pad(None);
        state.page(&SettingsView {
            gamepads: &pads,
            ..view(&prefs, &[])
        });
        assert_eq!(state.items[state.nav.index()], Item::Gamepad(0));
    }

    #[test]
    fn touch_gestures_switch_from_the_input_page() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let input = Category::ALL
            .iter()
            .position(|c| *c == Category::Input)
            .unwrap();
        state.select_category(input);
        let page = state.page(&view(&prefs, &[]));
        let row = &page.groups[0].rows[1];
        assert_eq!(
            (row.title.as_str(), row.switch),
            ("Touch gestures", Some(true))
        );
        let mut p = Prefs::default();
        assert_eq!(state.activate(1, &mut p), Some(Outcome::PrefsChanged));
        assert!(!p.touch_gestures);
        let scroll = &page.groups[0].rows[2];
        assert_eq!(
            (
                scroll.title.as_str(),
                scroll.sub.as_str(),
                scroll.value.as_str(),
                scroll.chevron
            ),
            ("Scroll orientation", "", "Natural", true)
        );
        assert_eq!(
            state.activate(2, &mut p),
            Some(Outcome::Choose(Item::ScrollOrientation))
        );
    }

    #[test]
    fn opening_at_an_item_focuses_it_once_the_page_lists_it() {
        let prefs = Prefs::default();
        let networks = [network("a"), network("b"), network("c")];
        let mut state = SettingsState::new(false, false);
        state.open_at(Category::Network, Some(Item::Network(1)));
        assert!(state.in_page);
        assert_eq!(state.category(), Category::Network);
        assert!(!state.items.contains(&Item::Network(1)));
        state.page(&view(&prefs, &networks));
        assert_eq!(state.item_at(state.nav.index()), Some(Item::Network(1)));
        state.nav.select(0);
        state.page(&view(&prefs, &networks));
        assert_eq!(state.nav.index(), 0);
    }

    #[test]
    fn the_vpn_group_lists_profiles_then_its_options() {
        use crate::vpn::{VpnAction, VpnView};
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.select_category(4);
        let page = state.page(&view(&prefs, &[]));
        let vpn = page.groups.iter().find(|g| g.title == "VPN").unwrap();
        let titles: Vec<&str> = vpn.rows.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["Import configuration"]);
        let live = VpnView {
            names: vec!["Mullvad NL".into(), "home".into()],
            active: 0,
            on: true,
            status: "Connected".into(),
            scope: "Torrents only",
            kill_switch: true,
        };
        let page = state.page(&SettingsView {
            vpn: &live,
            ..view(&prefs, &[])
        });
        let vpn = page.groups.iter().find(|g| g.title == "VPN").unwrap();
        let rows: Vec<(&str, &str, &str, Option<bool>)> = vpn
            .rows
            .iter()
            .map(|r| (r.title.as_str(), r.sub.as_str(), r.value.as_str(), r.switch))
            .collect();
        assert_eq!(
            rows,
            [
                ("WireGuard, Mullvad NL", "Connected", "", Some(true)),
                ("WireGuard, home", "", "", None),
                ("Use VPN for", "", "Torrents only", None),
                ("Kill switch", "", "", Some(true)),
                ("Import configuration", "", "", None),
            ]
        );
        for (item, action) in [
            (Item::VpnProfile(1), VpnAction::Profile(1)),
            (Item::VpnScope, VpnAction::Scope),
            (Item::VpnKillSwitch, VpnAction::KillSwitch),
            (Item::VpnImport, VpnAction::Import),
        ] {
            let at = state.items.iter().position(|i| *i == item).unwrap();
            assert_eq!(
                state.activate(at, &mut Prefs::default()),
                Some(Outcome::Action(Action::Vpn(action)))
            );
        }
    }

    #[test]
    fn updates_has_the_card_buttons_then_the_stick_rows() {
        use crate::updates::{Button, Card, UpdateAction, UpdatesView};
        let mut prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.select_category(10);
        let updates = UpdatesView {
            card: Card {
                main: "Restart to update",
                notes: true,
                ..Card::default()
            },
            running: "0.4.2".into(),
            checked: "Checked just now".into(),
            updatable: true,
            previous: None,
            ..UpdatesView::default()
        };
        let page = state.page(&SettingsView {
            updates: &updates,
            developer: true,
            ..view(&prefs, &[])
        });
        assert_eq!(
            state.items,
            [
                Item::Update(Button::Main),
                Item::Update(Button::Notes),
                Item::UpdateVersion,
                Item::UpdateCheck,
                Item::UpdateDownload,
                Item::UpdateChannel,
                Item::UpdateFeed,
            ]
        );
        let header = page.update.unwrap();
        assert_eq!((header.main, header.notes), (Some(0), Some(1)));
        let rows = &page.groups[0].rows;
        assert_eq!(rows[0].title, "Mio version");
        assert_eq!(rows[0].value, "0.4.2");
        assert_eq!(rows[0].button, "Check now");
        assert_eq!(rows[3].title, "Update channel");
        assert_eq!(rows[3].value, "Stable");
        assert_eq!(
            state.activate(0, &mut prefs),
            Some(Outcome::Action(Action::Update(UpdateAction::Button(
                Button::Main
            ))))
        );
        assert_eq!(state.activate(3, &mut prefs), Some(Outcome::PrefsChanged));
        assert!(!prefs.update_check);
        assert_eq!(
            state.activate(5, &mut prefs),
            Some(Outcome::Choose(Item::UpdateChannel))
        );

        let single = UpdatesView {
            running: "0.4.2".into(),
            ..UpdatesView::default()
        };
        state.page(&SettingsView {
            updates: &single,
            ..view(&prefs, &[])
        });
        assert_eq!(state.items, [Item::UpdateVersion]);
    }

    #[test]
    fn focus_stays_on_its_row_when_the_update_card_gains_buttons() {
        use crate::updates::{Card, UpdatesView};
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.select_category(10);
        let idle = UpdatesView {
            updatable: true,
            ..UpdatesView::default()
        };
        state.page(&SettingsView {
            updates: &idle,
            developer: true,
            ..view(&prefs, &[])
        });
        state.nav.select(4);
        assert_eq!(state.items[state.nav.index()], Item::UpdateFeed);
        let found = UpdatesView {
            card: Card {
                main: "Download",
                notes: true,
                ..Card::default()
            },
            updatable: true,
            ..UpdatesView::default()
        };
        state.page(&SettingsView {
            updates: &found,
            developer: true,
            ..view(&prefs, &[])
        });
        assert_eq!(state.items[state.nav.index()], Item::UpdateFeed);
    }

    #[test]
    fn extensions_has_its_header_stops_then_the_sources_then_the_repositories() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.select_category(6);
        let link = "https://example.org/Hayase-Extensions/raw/branch/main/index.json";
        let sources = [
            ext_page::tests::source("a", link),
            ext_page::tests::source("b", link),
        ];
        let repos = [RepositoryInfo {
            link: link.into(),
            name: "Hayase-Extensions".into(),
            address: "example.org/Hayase-Extensions/raw/branch/main".into(),
            sources: 2,
        }];
        let page = state.page(&SettingsView {
            extensions: &sources,
            repositories: &repos,
            checking: true,
            ..view(&prefs, &[])
        });
        assert!(page.checking);
        assert_eq!(
            state.items,
            [
                Item::CheckUpdates,
                Item::AddRepository,
                Item::Extension(0),
                Item::Extension(1),
                Item::Repository(0)
            ]
        );
        let titles: Vec<&str> = page.groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["Torrent sources", "Repositories"]);
        let rows: Vec<&PageRow> = page.groups.iter().flat_map(|g| &g.rows).collect();
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!(rows[1].sub, "");
        assert_eq!(
            state.activate(0, &mut Prefs::default()),
            Some(Outcome::Action(Action::CheckExtensionUpdates))
        );
        assert_eq!(
            state.activate(2, &mut Prefs::default()),
            Some(Outcome::Action(Action::OpenExtension(0)))
        );
        assert_eq!(
            state.activate(4, &mut Prefs::default()),
            Some(Outcome::Action(Action::RemoveRepository(0)))
        );
    }

    #[test]
    fn extensions_without_a_repository_has_only_the_header_buttons() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.select_category(6);
        let page = state.page(&view(&prefs, &[]));
        assert!(page.groups.is_empty());
        assert_eq!(state.items, [Item::CheckUpdates, Item::AddRepository]);
    }

    #[test]
    fn the_player_page_has_four_untitled_groups() {
        let mut prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.select_category(1);
        let page = state.page(&view(&prefs, &[]));
        let titles: Vec<&str> = page.groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["", "", "", ""]);
        let rows: Vec<&PageRow> = page.groups.iter().flat_map(|g| &g.rows).collect();
        assert_eq!(rows[1].value, "Resume where I stopped");
        assert_eq!(rows[3].title, "Skip filler episodes");
        assert_eq!(rows[3].switch, Some(false));
        assert_eq!(rows[4].value, "10 seconds");
        assert_eq!(rows[5].value, "File default");
        let skip = state
            .items
            .iter()
            .position(|i| *i == Item::SkipFiller)
            .unwrap();
        assert_eq!(
            state.activate(skip, &mut prefs),
            Some(Outcome::PrefsChanged)
        );
        assert!(prefs.skip_filler);
        let speed = state
            .items
            .iter()
            .position(|i| *i == Item::DefaultSpeed)
            .unwrap();
        assert_eq!(
            state.activate(speed, &mut prefs),
            Some(Outcome::Choose(Item::DefaultSpeed))
        );
        let battery = state
            .items
            .iter()
            .position(|i| *i == Item::LowBatteryThumbs)
            .unwrap();
        assert_eq!(
            state.activate(battery, &mut prefs),
            Some(Outcome::PrefsChanged)
        );
        assert!(prefs.thumbs_on_low_battery);
    }

    #[test]
    fn the_subtitle_defaults_move_with_sliders_keys_and_swatches() {
        let mut prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.select_category(2);
        let page = state.page(&view(&prefs, &[]));
        assert_eq!(page.groups[0].title, "Defaults");
        let index = |item| state.items.iter().position(|i| *i == item).unwrap();
        let (size, position, colour) = (
            index(Item::SubSize),
            index(Item::SubPosition),
            index(Item::SubColor),
        );
        assert_eq!(state.adjust(size, 1, &mut prefs), Adjusted::Prefs);
        assert_eq!(prefs.sub_size, 110);
        prefs.set_sub_size_fraction(1.0);
        assert_eq!(prefs.sub_size, 200);
        state.adjust(position, 1, &mut prefs);
        assert_eq!(prefs.sub_pos, 98);
        prefs.set_sub_pos_fraction(1.0);
        assert_eq!((prefs.sub_pos, prefs.sub_pos_fraction()), (70, 1.0));
        state.adjust(colour, -1, &mut prefs);
        assert_eq!(prefs.sub_color, 3);
        let page = state.page(&view(&prefs, &[]));
        assert_eq!(page.groups[0].rows[colour].swatch, 3);
        let tune = prefs.tune();
        assert_eq!((tune.sub_size, tune.sub_base), (200, 70));
        assert!(!tune.override_styling);
    }

    fn at(state: &mut SettingsState, item: Item, networks: &[Network]) -> usize {
        let prefs = Prefs::default();
        for c in 0..Category::ALL.len() {
            state.select_category(c);
            state.page(&view(&prefs, networks));
            if let Some(i) = state.items.iter().position(|i| *i == item) {
                return i;
            }
        }
        panic!("no page has {item:?}");
    }

    #[test]
    fn an_adapter_without_firmware_keeps_the_bluetooth_group() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let sound = Category::ALL
            .iter()
            .position(|c| *c == Category::Sound)
            .unwrap();
        state.select_category(sound);
        let bluetooth = BtView {
            firmware_missing: "BCM4350, 0a5c:6412".into(),
            ..NO_BT.clone()
        };
        let page = state.page(&SettingsView {
            bluetooth: &bluetooth,
            ..view(&prefs, &[])
        });
        let group = page.groups.iter().find(|g| g.title == "Bluetooth").unwrap();
        assert_eq!(group.rows[0].sub, "");
        assert!(state.items.contains(&Item::BtMissing));
        let page = state.page(&view(&prefs, &[]));
        assert!(page.groups.iter().all(|g| g.title != "Bluetooth"));
    }

    #[test]
    fn sound_refresh_is_available_with_a_powered_bluetooth_adapter() {
        let mut prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.select_category(
            Category::ALL
                .iter()
                .position(|c| *c == Category::Sound)
                .unwrap(),
        );
        let mut bluetooth = BtView {
            present: true,
            ..NO_BT.clone()
        };
        state.page(&SettingsView {
            bluetooth: &bluetooth,
            ..view(&prefs, &[])
        });
        assert!(!state.items.contains(&Item::BtRefresh));

        bluetooth.powered = true;
        let page = state.page(&SettingsView {
            bluetooth: &bluetooth,
            ..view(&prefs, &[])
        });
        let group = page.groups.iter().find(|g| g.title == "Bluetooth").unwrap();
        let refresh = &group.rows[0];
        assert_eq!(refresh.button, "Refresh");
        assert_eq!(
            state.activate(refresh.id, &mut prefs),
            Some(Outcome::Bluetooth(BtPick::Refresh))
        );
    }

    #[test]
    fn a_paired_device_page_lists_its_buttons_sound_and_actions() {
        let mut prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let sound = Category::ALL
            .iter()
            .position(|c| *c == Category::Sound)
            .unwrap();
        state.select_category(sound);
        state.open_device(Some("AA:BB:CC:DD:EE:FF".into()));
        let bluetooth = BtView {
            present: true,
            device: Some(BtDevice {
                name: "Buds".into(),
                connected: true,
                buttons: crate::buttons::DeviceButtons {
                    enabled: false,
                    ..Default::default()
                },
                delay_ms: 180,
                latency_ms: Some(150),
                volume: 55,
                ..BtDevice::default()
            }),
            ..NO_BT.clone()
        };
        let page = state.page(&SettingsView {
            bluetooth: &bluetooth,
            ..view(&prefs, &[])
        });
        assert_eq!(page.device.as_ref().map(|d| d.name.as_str()), Some("Buds"));
        let titles: Vec<&str> = page.groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["Buttons", "Sound", "Device"]);
        let buttons = &page.groups[0].rows;
        assert_eq!(buttons[3].value, "Back 10 seconds");
        assert!(buttons[1].locked && !buttons[0].locked);
        assert_eq!(page.groups[1].rows[0].value, "180 ms");
        assert_eq!(page.groups[1].rows[0].sub, "Detected 150 ms");
        assert_eq!(page.groups[2].rows[0].title, "Disconnect");
        assert_eq!(
            state.adjust(5, 1, &mut prefs),
            Adjusted::Device(DevicePick::Volume, 1)
        );
        assert_eq!(state.activate(7, &mut prefs), None);
        assert!(state.confirm_forget);
        assert_eq!(
            state.activate(7, &mut prefs),
            Some(Outcome::Device(DevicePick::Forget))
        );
        state.select_category(sound);
        assert_eq!(state.device, None);
    }

    #[test]
    fn prefs_round_trip_through_the_store() {
        let store = MemoryStore::new();
        assert_eq!(Prefs::load(&store), Prefs::default());
        let prefs = Prefs {
            subtitles: false,
            volume: 35,
            muted: true,
            boost: 250,
            evener: true,
            volume_step: 2,
            brightness: Some(60),
            theme: Theme::Sakura,
            scale: Some(1.5),
            reduce_motion: true,
            touch_gestures: false,
            natural_scroll: false,
            share_cache: true,
            mark_watched: 95,
            private_mode: true,
            episode_alerts: false,
            default_speed: 0,
            auto_skip: false,
            autoplay_next: true,
            titles: mio_anilist::TitleLanguage::Native,
            dim_idle: true,
            open_episode: crate::prefs::OpenEpisode::Ask,
            smoothing: crate::prefs::Smoothing::Smooth,
            skip_filler: true,
            dim_filler: true,
            mal_adult: false,
            files_sort: crate::browser::Sort::Size,
            files_hidden: true,
            hidden: vec![("frieren".into(), "Frieren".into())],
            countdown: None,
            thumbs_on_low_battery: true,
            audio_language: Some("ja".into()),
            subtitle_language: None,
            sub_size: 140,
            sub_pos: 84,
            sub_color: 2,
            sub_back: crate::tune::SubBack::Box,
            sub_keep_styling: false,
            aniskip: false,
            guess_chapters: true,
            update_check: false,
            update_download: false,
            update_channel: mio_update::feed::Channel::Candidate,
            night: crate::nightlight::NightLight {
                on: true,
                warmth: 70,
                schedule: crate::nightlight::Schedule::Hours,
                start: 20 * 60,
                end: 6 * 60 + 30,
            },
            clock_24h: false,
        };
        prefs.save(&store);
        assert_eq!(Prefs::load(&store), prefs);
    }

    #[test]
    fn garbage_settings_fall_back_to_defaults() {
        let store = MemoryStore::new();
        store.set_setting("volume", "loud").unwrap();
        store.set_setting("brightness", "bright").unwrap();
        assert_eq!(Prefs::load(&store), Prefs::default());
        store.set_setting("volume", "250").unwrap();
        store.set_setting("brightness", "0").unwrap();
        store.set_setting("boost", "900").unwrap();
        let prefs = Prefs::load(&store);
        assert_eq!((prefs.volume, prefs.brightness), (100, Some(5)));
        assert_eq!(prefs.boost, crate::tune::BOOST_MAX);
        store.set_setting("upnext_countdown", "7").unwrap();
        store.set_setting("open_episode", "later").unwrap();
        store.set_setting("update_channel", "nightly").unwrap();
        let prefs = Prefs::load(&store);
        assert_eq!(prefs.countdown, Prefs::default().countdown);
        assert_eq!(prefs.open_episode, crate::prefs::OpenEpisode::Resume);
        assert_eq!(prefs.update_channel, mio_update::feed::Channel::Stable);
    }

    #[test]
    fn there_are_twelve_pages_in_the_order_of_the_list() {
        assert_eq!(Category::ALL.len(), 12);
        assert_eq!(Category::ALL[4].title(), "Network");
        assert_eq!(Category::ALL[11].title(), "About this PC");
    }

    #[test]
    fn the_torrents_page_has_the_rows_of_the_design_word_for_word() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.select_category(5);
        let page = state.page(&SettingsView {
            torrents: TorrentsView {
                memory: "Automatic (3.4 GB)".into(),
                keep_back: "10%".into(),
                upload: true,
                upload_limit: "No limit".into(),
            },
            ..view(&prefs, &[])
        });
        let titles: Vec<&str> = page.groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["", "", ""]);
        let rows: Vec<(&str, &str, Option<bool>, bool, bool)> = page
            .groups
            .iter()
            .flat_map(|g| &g.rows)
            .map(|r| {
                (
                    r.title.as_str(),
                    r.value.as_str(),
                    r.switch,
                    r.chevron,
                    r.danger,
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "Memory for torrents",
                    "Automatic (3.4 GB)",
                    None,
                    true,
                    false
                ),
                ("Keep for seeking back", "10%", None, true, false),
                ("Upload while watching", "", Some(true), false, false),
                ("Upload limit", "No limit", None, true, false),
                ("Torrent history", "Last 50 shows", None, true, false),
                ("Clear torrent history", "", None, false, true),
            ]
        );
        assert_eq!(state.items.len(), 6);
    }

    #[test]
    fn each_torrents_row_asks_for_its_own_action() {
        let mut state = SettingsState::new(false, false);
        state.select_category(5);
        state.page(&view(&Prefs::default(), &[]));
        let mut prefs = Prefs::default();
        let actions: Vec<Option<Outcome>> = (0..6).map(|i| state.activate(i, &mut prefs)).collect();
        assert_eq!(
            actions,
            [
                Some(Outcome::Action(Action::TorrentMemory)),
                Some(Outcome::Action(Action::TorrentKeepBack)),
                Some(Outcome::Action(Action::TorrentUpload)),
                Some(Outcome::Action(Action::TorrentUploadLimit)),
                Some(Outcome::Action(Action::OpenTorrentHistory)),
                Some(Outcome::Action(Action::ClearTorrentHistory)),
            ]
        );
    }

    #[test]
    fn a_page_without_rows_shows_no_groups() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let category = Category::Extensions;
        let at = Category::ALL.iter().position(|c| *c == category).unwrap();
        state.select_category(at);
        let page = state.page(&view(&prefs, &[]));
        assert!(page.groups.is_empty(), "{category:?} shows rows");
        assert!(!page.cards);
        assert_eq!(state.nav.index(), 0);
    }

    #[test]
    fn accounts_has_the_sync_rows_and_they_change_prefs() {
        let mut prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let at = Category::ALL
            .iter()
            .position(|c| *c == Category::Accounts)
            .unwrap();
        state.select_category(at);
        let page = state.page(&view(&prefs, &[]));
        assert_eq!(page.groups.len(), 1);
        assert_eq!(page.groups[0].title, "Sync");
        let titles: Vec<&str> = page.groups[0]
            .rows
            .iter()
            .map(|r| r.title.as_str())
            .collect();
        assert_eq!(
            titles,
            [
                "Lists and scores from",
                "Mark watched at",
                "Private mode",
                "MyAnimeList adult entries",
                "New episode notifications"
            ]
        );
        assert_eq!(page.groups[0].rows[0].value, "AniList");
        assert_eq!(page.groups[0].rows[1].value, "80%");
        let ids: Vec<usize> = page.groups[0].rows.iter().map(|r| r.id).collect();
        assert_eq!(ids, [2, 3, 4, 5, 6]);
        assert_eq!(
            state.activate(0, &mut prefs),
            Some(Outcome::Action(Action::AccountButton(0)))
        );
        assert_eq!(
            state.activate(1, &mut prefs),
            Some(Outcome::Action(Action::AccountButton(1)))
        );
        assert_eq!(
            state.activate(2, &mut prefs),
            Some(Outcome::Action(Action::SwitchPrimary))
        );
        assert_eq!(state.activate(3, &mut prefs), Some(Outcome::PrefsChanged));
        assert_eq!(prefs.mark_watched, 85);
        state.adjust(3, -1, &mut prefs);
        state.adjust(3, -1, &mut prefs);
        assert_eq!(prefs.mark_watched, 75);
        state.activate(4, &mut prefs);
        assert!(prefs.private_mode);
        state.activate(5, &mut prefs);
        assert!(!prefs.mal_adult);
        state.adjust(5, 1, &mut prefs);
        assert!(prefs.mal_adult);
        state.activate(6, &mut prefs);
        assert!(!prefs.episode_alerts);
    }

    #[test]
    fn sync_prefs_survive_the_store() {
        let store = MemoryStore::new();
        let prefs = Prefs {
            mark_watched: 90,
            private_mode: true,
            episode_alerts: false,
            ..Prefs::default()
        };
        prefs.save(&store);
        let back = Prefs::load(&store);
        assert_eq!(
            (back.mark_watched, back.private_mode, back.episode_alerts),
            (90, true, false)
        );
        store.set_setting("mark_watched", "42").unwrap();
        assert_eq!(Prefs::load(&store).mark_watched, 80);
    }

    #[test]
    fn appearance_has_the_cards_then_the_display_group() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let page = state.page(&view(&prefs, &[]));
        assert!(page.cards);
        assert_eq!(page.groups.len(), 3);
        assert_eq!(page.groups[0].title, "Display");
        let ids: Vec<usize> = page.groups[0].rows.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4]);
        assert_eq!(
            page.groups[0]
                .rows
                .iter()
                .map(|r| r.divider)
                .collect::<Vec<_>>(),
            vec![true, true, true, false]
        );
        assert_eq!(page.groups[1].title, "Night light");
        assert_eq!(page.groups[2].title, "Date and time");
        assert_eq!(page.groups[2].rows[0].id, 8);
        assert_eq!(state.nav.index(), 0);
    }

    #[test]
    fn night_light_shows_its_hours_only_on_a_custom_schedule() {
        let mut prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let page = state.page(&view(&prefs, &[]));
        let night = &page.groups[1];
        let titles: Vec<&str> = night.rows.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["Night light", "Warmth", "Schedule"]);
        assert_eq!(night.rows[0].switch, Some(false));
        assert_eq!(night.rows[1].value, "50%");
        assert_eq!(night.rows[2].value, "Off");
        let schedule = at(&mut state, Item::NightSchedule, &[]);
        assert_eq!(
            state.activate(schedule, &mut prefs),
            Some(Outcome::Choose(Item::NightSchedule))
        );
        choose(Item::NightSchedule, 1, &mut prefs);
        let page = state.page(&view(&prefs, &[]));
        let rows = &page.groups[1].rows;
        assert_eq!(rows[2].value, "Custom hours");
        assert_eq!(
            rows[3..]
                .iter()
                .map(|r| (r.title.as_str(), r.value.as_str()))
                .collect::<Vec<_>>(),
            [("From", "21:00"), ("To", "07:00")]
        );
        assert_eq!(state.items.len(), 12);
        assert_eq!(state.nav.len(), 12);
        let from = state
            .items
            .iter()
            .position(|i| *i == Item::NightFrom)
            .unwrap();
        assert_eq!(
            state.activate(from, &mut prefs),
            Some(Outcome::Choose(Item::NightFrom))
        );
        choose(Item::NightFrom, 45, &mut prefs);
        assert_eq!(prefs.night.start, 22 * 60 + 30);
    }

    #[test]
    fn night_light_switches_and_warms_from_the_keys() {
        let mut prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.page(&view(&prefs, &[]));
        let switch = at(&mut state, Item::NightLight, &[]);
        assert_eq!(
            state.activate(switch, &mut prefs),
            Some(Outcome::PrefsChanged)
        );
        assert!(prefs.night.on);
        assert_eq!(state.adjust(switch, -1, &mut prefs), Adjusted::Prefs);
        assert!(!prefs.night.on);
        let warmth = at(&mut state, Item::NightWarmth, &[]);
        assert_eq!(state.activate(warmth, &mut prefs), None);
        assert_eq!(state.adjust(warmth, 1, &mut prefs), Adjusted::Prefs);
        assert_eq!(prefs.night.warmth, 60);
        assert_eq!(
            state.page(&view(&prefs, &[])).groups[1].rows[1].slider,
            Some(0.6)
        );
    }

    #[test]
    fn brightness_is_a_stop_only_with_a_backlight() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(true, false);
        state.page(&view(&prefs, &[]));
        assert!(state.items.contains(&Item::Brightness));
        let mut state = SettingsState::new(false, false);
        state.page(&view(&prefs, &[]));
        assert!(!state.items.contains(&Item::Brightness));
    }

    #[test]
    fn the_network_page_lists_the_scan_and_the_cable() {
        let prefs = Prefs::default();
        let mut networks = vec![network("HomeNet"), network("UPC Wi-Free")];
        networks[0].connected = true;
        networks[1].secured = false;
        let mut state = SettingsState::new(false, false);
        state.has_ethernet = true;
        state.select_category(4);
        let page = state.page(&view(&prefs, &networks));
        assert_eq!(page.groups.len(), 3);
        let first = &page.groups[0].rows;
        assert_eq!(first[0].title, "HomeNet");
        assert!(first[0].accent && first[0].tag == "Connected" && first[0].trailing_icon == "lock");
        assert_eq!(first[1].sub, "Open network");
        assert!(first[1].trailing_icon.is_empty());
        assert_eq!(page.groups[1].title, "VPN");
        assert_eq!(page.groups[2].title, "Ethernet");
        assert_eq!(page.groups[2].rows[0].sub, "Cable not connected");
        assert_eq!(page.groups[2].rows[1].title, "PPPoE");
        assert_eq!(state.items.len(), 5);
        assert_eq!(
            state.activate(1, &mut Prefs::default()),
            Some(Outcome::Network(1))
        );
        assert_eq!(state.activate(3, &mut Prefs::default()), None);
        assert_eq!(
            state.activate(4, &mut Prefs::default()),
            Some(Outcome::Action(Action::OpenPppoe))
        );
    }

    #[test]
    fn the_connected_network_shows_a_tag_and_hidden_networks_can_be_joined() {
        let prefs = Prefs::default();
        let mut networks = vec![network("HomeNet"), network("Office")];
        networks[0].connected = true;
        networks[1].enterprise = true;
        let mut state = SettingsState::new(false, false);
        state.has_ethernet = false;
        state.select_category(4);
        let page = state.page(&SettingsView {
            wifi_radio: Some(true),
            ..view(&prefs, &networks)
        });
        let rows = &page.groups[0].rows;
        assert_eq!(rows[0].sub, "");
        assert_eq!(rows[0].tag, "Connected");
        assert_eq!(rows[1].sub, "Enterprise");
        assert_eq!(rows[2].title, "Join hidden network");
        assert_eq!(
            state.activate(3, &mut Prefs::default()),
            Some(Outcome::Action(Action::JoinHiddenNetwork))
        );
        let page = state.page(&SettingsView {
            wifi_radio: Some(false),
            ..view(&prefs, &[])
        });
        assert!(page.groups[0].rows.is_empty());
    }

    #[test]
    fn about_lists_the_hardware_and_opens_the_licences() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.select_category(11);
        let info = SystemInfo {
            model: "LENOVO ThinkPad T14".into(),
            memory: "15.4 GB".into(),
            ..SystemInfo::default()
        };
        let page = state.page(&SettingsView {
            system: &info,
            updates: &NO_UPDATES,
            ..view(&prefs, &[])
        });
        let rows: Vec<(&str, &str)> = page.groups[0]
            .rows
            .iter()
            .map(|r| (r.title.as_str(), r.value.as_str()))
            .collect();
        assert!(rows.contains(&("Model", "LENOVO ThinkPad T14")));
        assert!(rows.contains(&("Memory", "15.4 GB")));
        let licences = state
            .items
            .iter()
            .position(|i| *i == Item::Licences)
            .unwrap();
        assert_eq!(
            state.activate(licences, &mut Prefs::default()),
            Some(Outcome::Action(Action::OpenLicences))
        );
        state.open_licences();
        let page = state.page(&view(&prefs, &[]));
        assert_eq!(page.groups[0].rows.len(), LICENCES.len());
        assert_eq!(page.groups[0].rows[0].value, "GPL-3.0");
        assert!(state.close_licences());
        assert!(!state.close_licences());
    }

    #[test]
    fn storage_shows_the_stick_space_and_clears_the_cache() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, true);
        state.select_category(8);
        let info = SystemInfo {
            stick: Some(("3.1 GB free of 7.2 GB".into(), 0.57)),
            stick_other: "Other data 71.0 MB".into(),
            saved: "42.0 MB".into(),
            cache: "38.5 MB".into(),
            ..SystemInfo::default()
        };
        let page = state.page(&SettingsView {
            system: &info,
            updates: &NO_UPDATES,
            ..view(&prefs, &[])
        });
        let rows = &page.groups[0].rows;
        assert_eq!(rows[0].value, "3.1 GB free of 7.2 GB");
        assert_eq!(rows[0].bar, Some(0.57));
        assert_eq!(rows[0].sub, "Other data 71.0 MB");
        assert!(!rows.iter().any(|r| r.title == "Manage partitions"));
        assert!(
            page.groups[2]
                .rows
                .iter()
                .any(|r| r.title == "Saved data" && r.value == "42.0 MB")
        );
        let clear = state
            .items
            .iter()
            .position(|i| *i == Item::ClearCache)
            .unwrap();
        assert_eq!(
            state.activate(clear, &mut Prefs::default()),
            Some(Outcome::Action(Action::ClearCache))
        );
    }

    #[test]
    fn the_partition_page_lists_only_its_buttons_and_closes_with_the_category() {
        use crate::partitions::{Look, PartAction, PartRow, PartitionsView};
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, true);
        state.select_category(8);
        let with = |partitions| SettingsView {
            partitions_allowed: true,
            partitions,
            ..view(&prefs, &[])
        };
        let page = state.page(&with(None));
        let titles: Vec<_> = page.groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["Mio stick", "Library", "Data"]);
        assert_eq!(page.groups[0].rows[1].title, "Manage partitions");
        assert_eq!(
            state.activate(1, &mut Prefs::default()),
            Some(Outcome::Action(Action::OpenPartitions))
        );
        let row = |buttons| PartRow {
            look: Look::Anime,
            title: "Anime".into(),
            sub: String::new(),
            size: String::new(),
            sectors: 1,
            buttons,
        };
        let parts = PartitionsView {
            rows: vec![
                row(vec![]),
                row(vec![PartAction::Rename(1), PartAction::Delete(1)]),
                row(vec![PartAction::Create(0)]),
            ],
            ..PartitionsView::default()
        };
        state.open_partitions();
        let page = state.page(&with(Some(&parts)));
        assert!(page.groups.is_empty());
        assert_eq!(page.part_ids, [vec![], vec![0, 1], vec![2]]);
        assert_eq!(
            state.activate(1, &mut Prefs::default()),
            Some(Outcome::Action(Action::Partition(PartAction::Delete(1))))
        );
        assert!(state.close_partitions());
        state.page(&with(None));
        assert_eq!(
            state.item_at(state.nav.index()),
            Some(Item::StickPartitions)
        );
        state.open_partitions();
        state.select_category(3);
        assert!(!state.partitions);
    }

    #[test]
    fn a_machine_without_a_port_has_no_ethernet_group() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.has_ethernet = false;
        state.select_category(4);
        let page = state.page(&view(&prefs, &[network("HomeNet")]));
        assert_eq!(page.groups.len(), 2);
        assert_eq!(page.groups[1].title, "VPN");
        assert_eq!(page.groups[0].rows[0].title, "HomeNet");
    }

    #[test]
    fn an_empty_scan_leaves_the_vpn_and_the_cable() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.has_ethernet = true;
        state.select_category(4);
        let page = state.page(&view(&prefs, &[]));
        assert_eq!(page.groups.len(), 2);
        assert_eq!(page.groups[0].title, "VPN");
        assert_eq!(page.groups[1].title, "Ethernet");
    }

    #[test]
    fn the_stops_follow_the_rows_when_the_scan_changes() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        state.has_ethernet = true;
        state.select_category(4);
        let many = vec![network("a"), network("b"), network("c")];
        state.page(&view(&prefs, &many));
        state.nav.end();
        assert_eq!(state.nav.index(), 5);
        state.page(&view(&prefs, &many[..1]));
        assert_eq!(state.nav.index(), 3);
        assert_eq!(state.items.len(), 4);
    }

    #[test]
    fn look_rows_cycle_and_wrap() {
        let mut state = SettingsState::new(false, false);
        let mut prefs = Prefs::default();
        let theme = at(&mut state, Item::Theme, &[]);
        state.activate(theme, &mut prefs);
        assert_eq!(prefs.theme, Theme::Midnight);
        state.adjust(theme, -1, &mut prefs);
        state.adjust(theme, -1, &mut prefs);
        assert_eq!(prefs.theme, Theme::Pastel);
        let scale = at(&mut state, Item::Scale, &[]);
        assert_eq!(prefs.scale, None);
        state.adjust(scale, -1, &mut prefs);
        assert_eq!(prefs.scale, Some(2.0));
        state.activate(scale, &mut prefs);
        assert_eq!(prefs.scale, None);
        let motion = at(&mut state, Item::ReduceMotion, &[]);
        state.activate(motion, &mut prefs);
        assert!(prefs.reduce_motion);
    }

    #[test]
    fn rows_open_screens_or_change_in_place() {
        let mut state = SettingsState::new(true, true);
        let mut prefs = Prefs::default();
        let i = at(&mut state, Item::Keyboard, &[]);
        assert_eq!(
            state.activate(i, &mut prefs),
            Some(Outcome::Action(Action::OpenKeyboard))
        );
        let i = at(&mut state, Item::Subtitles, &[]);
        assert_eq!(state.activate(i, &mut prefs), Some(Outcome::PrefsChanged));
        assert!(!prefs.subtitles);
        let i = at(&mut state, Item::Eject, &[]);
        assert_eq!(
            state.activate(i, &mut prefs),
            Some(Outcome::Action(Action::EjectStick))
        );
        let i = at(&mut state, Item::Data, &[]);
        assert_eq!(state.activate(i, &mut prefs), None);
        assert_eq!(state.activate(99, &mut prefs), None);
    }

    #[test]
    fn forgetting_needs_two_presses_and_any_other_row_cancels_it() {
        let mut state = SettingsState::new(false, true);
        let mut prefs = Prefs::default();
        let forget = at(&mut state, Item::Forget, &[]);
        assert_eq!(state.activate(forget, &mut prefs), None);
        assert!(state.confirm_forget);
        let page = state.page(&view(&prefs, &[]));
        let row = page
            .groups
            .iter()
            .flat_map(|g| &g.rows)
            .find(|r| r.id == forget)
            .unwrap();
        assert!(row.title.starts_with("Press again"));
        state.activate(0, &mut prefs);
        assert!(!state.confirm_forget);
        let forget = at(&mut state, Item::Forget, &[]);
        state.confirm_forget = false;
        assert_eq!(state.activate(forget, &mut prefs), None);
        assert_eq!(
            state.activate(forget, &mut prefs),
            Some(Outcome::Action(Action::ForgetDevice))
        );
        assert!(!state.confirm_forget);
    }

    #[test]
    fn left_and_right_adjust_values() {
        let mut state = SettingsState::new(true, false);
        let mut prefs = Prefs {
            muted: true,
            volume: 98,
            ..Prefs::default()
        };
        let i = at(&mut state, Item::Volume, &[]);
        assert_eq!(state.adjust(i, 1, &mut prefs), Adjusted::Prefs);
        assert_eq!((prefs.volume, prefs.muted), (100, false));
        let i = at(&mut state, Item::Brightness, &[]);
        assert_eq!(state.adjust(i, -1, &mut prefs), Adjusted::Brightness(-10));
        let i = at(&mut state, Item::Folders, &[]);
        assert_eq!(state.adjust(i, 1, &mut prefs), Adjusted::Nothing);
        let i = at(&mut state, Item::TouchGestures, &[]);
        let on = Prefs::default().touch_gestures;
        let (same, other) = if on { (1, -1) } else { (-1, 1) };
        assert_eq!(state.adjust(i, same, &mut prefs), Adjusted::Kept);
        assert_eq!(state.adjust(i, other, &mut prefs), Adjusted::Toggle);
        prefs.aniskip = true;
        let i = at(&mut state, Item::AniSkip, &[]);
        assert_eq!(state.adjust(i, -1, &mut prefs), Adjusted::Prefs);
        assert!(!prefs.aniskip);
        assert_eq!(state.adjust(i, 1, &mut prefs), Adjusted::Prefs);
        assert!(prefs.aniskip);
    }

    #[test]
    fn data_notices_say_what_happened() {
        assert_eq!(DataState::Stick.notice(), "");
        assert_eq!(DataState::Desktop.notice(), "");
        assert!(DataState::Removed.notice().contains("removed"));
        assert!(DataState::Ejected.notice().contains("ejected"));
        assert!(DataState::NoRoom.notice().contains("No room"));
        assert!(DataState::Failed.notice().contains("Could not open"));
        assert!(DataState::Stick.saving() && !DataState::Removed.saving());
    }

    #[test]
    fn folder_rows_remove_on_activation() {
        let state = FoldersState::new(vec![PathBuf::from("/mnt/a")]);
        assert_eq!(state.rows()[0].trailing, "Remove");
        assert_eq!(
            state.activate(0),
            Some(Action::RemoveFolder(PathBuf::from("/mnt/a")))
        );
        assert_eq!(state.activate(1), None);
    }

    #[test]
    fn about_lists_the_paired_pcs_only_while_developer_mode_is_on() {
        let mut prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let about = Category::ALL
            .iter()
            .position(|c| *c == Category::About)
            .unwrap();
        state.select_category(about);
        let names = ["desk".to_owned(), "laptop".to_owned()];
        let mut v = view(&prefs, &[]);
        v.dev_paired = &names;
        state.page(&v);
        assert!(!state.items.contains(&Item::DevPaired(0)));
        v.developer = true;
        let page = state.page(&v);
        let group = page.groups.iter().find(|g| g.title == "Paired").unwrap();
        let titles: Vec<&str> = group.rows.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["desk", "laptop"]);
        assert_eq!(group.rows[1].action_icon, "trash-2");
        let second = state
            .items
            .iter()
            .position(|i| *i == Item::DevPaired(1))
            .unwrap();
        assert_eq!(
            state.activate(second, &mut prefs),
            Some(Outcome::Action(Action::ForgetPairing(1)))
        );
    }

    #[test]
    fn input_page_lists_connected_gamepads() {
        let prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        let input = Category::ALL
            .iter()
            .position(|c| *c == Category::Input)
            .unwrap();
        state.select_category(input);
        let page = state.page(&view(&prefs, &[]));
        assert_eq!(
            state.items,
            [
                Item::Keyboard,
                Item::TouchGestures,
                Item::ScrollOrientation,
                Item::NoGamepad,
                Item::PadScan
            ]
        );
        assert_eq!(page.groups[1].title, "Gamepads");
        assert_eq!(page.groups[1].rows[0].title, "No gamepad connected");
        let pads = [
            GamepadRow {
                name: "Xbox Wireless Controller".into(),
                family: "Xbox controller",
                sub: "Bluetooth, 60%".into(),
            },
            GamepadRow {
                name: "DualSense".into(),
                family: "PlayStation controller",
                sub: String::new(),
            },
        ];
        let page = state.page(&SettingsView {
            gamepads: &pads,
            ..view(&prefs, &[])
        });
        assert_eq!(
            state.items,
            [
                Item::Keyboard,
                Item::TouchGestures,
                Item::ScrollOrientation,
                Item::Gamepad(0),
                Item::Gamepad(1),
                Item::PadScan
            ]
        );
        let row = &page.groups[1].rows[0];
        assert_eq!(
            (row.title.as_str(), row.sub.as_str(), row.value.as_str()),
            (
                "Xbox Wireless Controller",
                "Bluetooth, 60%",
                "Xbox controller"
            )
        );
    }

    fn input_page(state: &mut SettingsState) {
        let input = Category::ALL
            .iter()
            .position(|c| *c == Category::Input)
            .unwrap();
        state.select_category(input);
    }

    #[test]
    fn without_an_adapter_the_controller_group_shows_a_locked_scan_row() {
        let mut prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        input_page(&mut state);
        let page = state.page(&view(&prefs, &[]));
        let group = &page.groups[2];
        assert_eq!(group.title, "Bluetooth input");
        assert_eq!(group.switch, None);
        let scan = &group.rows[0];
        assert_eq!(
            (scan.title.as_str(), scan.sub.as_str(), scan.locked),
            ("Pair a device", "No Bluetooth adapter", true)
        );
        assert_eq!(state.activate(scan.id, &mut prefs), None);
        let missing = BtView {
            firmware_missing: "BCM4350, 0a5c:6412".into(),
            ..NO_BT.clone()
        };
        state.page(&SettingsView {
            bluetooth: &missing,
            ..view(&prefs, &[])
        });
        assert_eq!(
            state.items,
            [
                Item::Keyboard,
                Item::TouchGestures,
                Item::ScrollOrientation,
                Item::NoGamepad,
                Item::BtMissing
            ]
        );
    }

    #[test]
    fn the_controller_group_lists_paired_pads_scan_and_found_pads() {
        use crate::bluetooth::{PadScan, PadsView};
        let mut prefs = Prefs::default();
        let mut state = SettingsState::new(false, false);
        input_page(&mut state);
        let bluetooth = BtView {
            present: true,
            powered: true,
            ..NO_BT.clone()
        };
        let pads = PadsView {
            scan: PadScan::Searching,
            paired: vec![BtRow {
                icon: "gamepad-2",
                name: "DualSense".into(),
                sub: "Connected".into(),
                value: "80%".into(),
                busy: false,
            }],
            found: vec![BtRow {
                icon: "gamepad-2",
                name: "Xbox Wireless Controller".into(),
                sub: "Pairing".into(),
                busy: true,
                ..BtRow::default()
            }],
        };
        let page = state.page(&SettingsView {
            bluetooth: &bluetooth,
            pads: &pads,
            ..view(&prefs, &[])
        });
        assert_eq!(
            state.items,
            [
                Item::Keyboard,
                Item::TouchGestures,
                Item::ScrollOrientation,
                Item::NoGamepad,
                Item::BtRadio,
                Item::PadPaired(0),
                Item::PadScan,
                Item::BtRefresh,
                Item::PadFound(0)
            ]
        );
        let titles: Vec<&str> = page.groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["", "Gamepads", "Bluetooth input", "Available"]);
        let group = &page.groups[2];
        assert_eq!(group.switch, Some((4, true)));
        let paired = &group.rows[0];
        assert_eq!(
            (
                paired.sub.as_str(),
                paired.value.as_str(),
                paired.action_icon
            ),
            ("Connected", "80%", "trash-2")
        );
        assert_eq!(group.rows[1].title, "Searching for devices");
        assert_eq!(group.rows[2].button, "Refresh");
        assert_eq!(page.groups[3].rows[0].trailing_icon, "loader-circle");
        assert_eq!(
            state.activate(4, &mut prefs),
            Some(Outcome::Bluetooth(BtPick::Radio))
        );
        assert_eq!(
            state.activate(5, &mut prefs),
            Some(Outcome::Bluetooth(BtPick::Pad(0)))
        );
        assert_eq!(
            state.activate(6, &mut prefs),
            Some(Outcome::Bluetooth(BtPick::Scan))
        );
        assert_eq!(
            state.activate(7, &mut prefs),
            Some(Outcome::Bluetooth(BtPick::Refresh))
        );
        assert_eq!(
            state.activate(8, &mut prefs),
            Some(Outcome::Bluetooth(BtPick::PadFound(0)))
        );
    }
}
