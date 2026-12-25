use super::SettingsState;
use super::items::BtDevice;
use super::items::Category;
use super::items::Item;
use super::items::LICENCES;
use super::items::Page;
use super::items::PageGroup;
use super::items::PageRow;
use super::items::SettingsView;
use super::items::{PadCallout, PadDiagram, PadPage};
use crate::bluetooth::PadScan;
use crate::buttons::Button;
use crate::ext_page;
use crate::nav::ListNav;
use crate::nightlight::{Schedule, hours_text};
use crate::prefs::{countdown_text, scale_text};
use crate::tracks::language_name;
use crate::updates::{Button as UpdateButton, Header};

fn groups_of(state: &SettingsState, view: &SettingsView) -> Vec<(&'static str, Vec<Item>)> {
    let bluetooth = &view.bluetooth;
    let bt_missing = !bluetooth.firmware_missing.is_empty();
    let bt_header = if bluetooth.present {
        vec![Item::BtRadio]
    } else if bt_missing {
        vec![Item::BtMissing]
    } else {
        Vec::new()
    };
    let bt_refresh = (bluetooth.present && bluetooth.powered).then_some(Item::BtRefresh);
    let wifi = view.wifi_radio;
    let vpn = view.vpn.names.len();
    match state.category() {
        Category::Appearance => {
            let mut display = vec![Item::Scale];
            if state.has_backlight {
                display.push(Item::Brightness);
            }
            display.push(Item::ReduceMotion);
            display.push(Item::TitleLanguage);
            display.push(Item::DimFiller);
            if state.has_backlight {
                display.push(Item::DimIdle);
            }
            let mut night = vec![Item::NightLight, Item::NightWarmth, Item::NightSchedule];
            if view.prefs.night.schedule == Schedule::Hours {
                night.extend([Item::NightFrom, Item::NightTo]);
            }
            let mut screens = Vec::new();
            if let Some(view) = view.screens {
                screens.extend([Item::ScreenMap, Item::ScreenIdentify]);
                if !view.main {
                    screens.push(Item::ScreenRole);
                }
                if view.size.is_some() {
                    screens.push(Item::ScreenSize);
                }
                if view.rate.is_some() {
                    screens.push(Item::ScreenRate);
                }
                screens.push(Item::ScreenMain);
            }
            vec![
                ("", screens),
                ("", vec![Item::Theme]),
                ("Display", display),
                ("Night light", night),
                ("Date and time", vec![Item::Timezone, Item::Clock24h]),
            ]
        }
        Category::Subtitles => vec![(
            "Defaults",
            vec![
                Item::Subtitles,
                Item::SubSize,
                Item::SubPosition,
                Item::SubColor,
                Item::SubBackground,
                Item::KeepStyling,
            ],
        )],
        Category::Sound => vec![
            ("", vec![Item::Volume]),
            (
                "Output",
                (0..view.outputs.len()).map(Item::Output).collect(),
            ),
            (
                "Bluetooth",
                bt_header.into_iter().chain(bt_refresh).collect(),
            ),
            (
                "Paired",
                (0..bluetooth.paired.len())
                    .filter(|_| bluetooth.present)
                    .map(Item::BtPaired)
                    .collect(),
            ),
            (
                "Available",
                (0..bluetooth.found.len())
                    .filter(|_| bluetooth.present)
                    .map(Item::BtFound)
                    .collect(),
            ),
            (
                "Playback",
                vec![
                    Item::PauseOnDisconnect,
                    Item::VolumeStep,
                    Item::VolumeBoost,
                    Item::AudioEvener,
                ],
            ),
        ],
        Category::Network => vec![
            (
                "",
                wifi.map(|_| Item::WifiRadio)
                    .into_iter()
                    .chain((0..view.networks.len()).map(Item::Network))
                    .chain((wifi == Some(true)).then_some(Item::JoinHidden))
                    .collect(),
            ),
            (
                "VPN",
                (0..vpn)
                    .map(Item::VpnProfile)
                    .chain(
                        [Item::VpnScope, Item::VpnKillSwitch]
                            .into_iter()
                            .filter(|_| vpn > 0),
                    )
                    .chain([Item::VpnImport])
                    .collect(),
            ),
            (
                "Ethernet",
                if state.has_ethernet {
                    vec![Item::Wired, Item::Pppoe]
                } else {
                    Vec::new()
                },
            ),
        ],
        Category::Storage => {
            let mut stick = Vec::new();
            if state.stick_attached {
                stick.push(Item::StickSpace);
                if view.partitions_allowed {
                    stick.push(Item::StickPartitions);
                }
                stick.push(Item::Eject);
            }
            let mut data = vec![Item::Data, Item::ClearCache, Item::ShareCache];
            if matches!(
                view.data,
                crate::data_state::DataState::Desktop
                    | crate::data_state::DataState::Stick
                    | crate::data_state::DataState::Full
            ) {
                data.push(Item::Forget);
            }
            vec![
                ("Mio stick", stick),
                ("Library", vec![Item::Folders, Item::HiddenShows]),
                ("Data", data),
            ]
        }
        Category::Input => vec![
            (
                "",
                vec![Item::Keyboard, Item::TouchGestures, Item::ScrollOrientation],
            ),
            (
                "Gamepads",
                if view.gamepads.is_empty() {
                    vec![Item::NoGamepad]
                } else {
                    (0..view.gamepads.len()).map(Item::Gamepad).collect()
                },
            ),
            (
                "Bluetooth input",
                bt_header
                    .into_iter()
                    .chain((0..view.pads.paired.len()).map(Item::PadPaired))
                    .chain((bluetooth.present || !bt_missing).then_some(Item::PadScan))
                    .chain(bt_refresh)
                    .collect(),
            ),
            (
                "Available",
                (0..view.pads.found.len()).map(Item::PadFound).collect(),
            ),
        ],
        Category::About => vec![
            (
                "",
                vec![
                    Item::Version,
                    Item::Model,
                    Item::Processor,
                    Item::Memory,
                    Item::Graphics,
                    Item::Screen,
                ],
            ),
            ("", vec![Item::Licences]),
            (
                "",
                if view.developer {
                    vec![Item::Developer, Item::DevControl]
                } else {
                    vec![Item::Developer]
                },
            ),
            (
                "Paired",
                (0..view.dev_paired.len())
                    .filter(|_| view.developer)
                    .map(Item::DevPaired)
                    .collect(),
            ),
        ],
        Category::Extensions => vec![
            ("", vec![Item::CheckUpdates, Item::AddRepository]),
            (
                "Torrent sources",
                (0..view.extensions.len()).map(Item::Extension).collect(),
            ),
            (
                "Repositories",
                (0..view.repositories.len()).map(Item::Repository).collect(),
            ),
        ],
        Category::Torrents => vec![
            ("", vec![Item::TorrentMemory, Item::TorrentKeepBack]),
            ("", vec![Item::TorrentUpload, Item::TorrentUploadLimit]),
            ("", vec![Item::TorrentHistory, Item::TorrentClear]),
        ],
        Category::Accounts => vec![
            ("", vec![Item::Account(0), Item::Account(1)]),
            (
                "Sync",
                vec![Item::SyncPrimary, Item::MarkWatched, Item::PrivateMode]
                    .into_iter()
                    .chain(view.mal.then_some(Item::MalAdult))
                    .chain([Item::EpisodeAlerts])
                    .collect(),
            ),
        ],
        Category::Player => vec![
            (
                "",
                vec![
                    Item::DefaultSpeed,
                    Item::OpenEpisode,
                    Item::AutoplayNext,
                    Item::SkipFiller,
                    Item::Countdown,
                ],
            ),
            ("", vec![Item::AudioLanguage, Item::SubtitleLanguage]),
            ("", vec![Item::AutoSkip, Item::AniSkip, Item::GuessChapters]),
            ("", vec![Item::FrameSync, Item::LowBatteryThumbs]),
        ],
        Category::Updates => update_groups(view),
    }
}

fn device_row(row: PageRow, item: Item, device: &BtDevice, confirm: bool) -> PageRow {
    match item {
        Item::DevButtons => PageRow {
            icon: "mouse-pointer-click",
            accent: true,
            title: "Use its buttons".into(),
            switch: Some(device.buttons.enabled),
            ..row
        },
        Item::DevButton(i) => {
            let button = Button::ALL[i];
            PageRow {
                icon: button.icon(),
                title: button.title().into(),
                value: device.buttons.actions[i].title().into(),
                chevron: true,
                locked: !device.buttons.enabled,
                ..row
            }
        }
        Item::DevDelay => PageRow {
            icon: "timer",
            title: "Audio delay".into(),
            sub: device
                .latency_ms
                .map_or_else(String::new, |ms| format!("Detected {ms} ms")),
            value: format!("{} ms", device.delay_ms),
            chevron: true,
            ..row
        },
        Item::DevVolume => PageRow {
            icon: "volume-2",
            title: "Volume".into(),
            slider: Some(f32::from(device.volume) / 100.0),
            ..row
        },
        Item::DevConnect => PageRow {
            icon: if device.connected { "unplug" } else { "plug" },
            title: if device.connected {
                "Disconnect"
            } else {
                "Connect"
            }
            .into(),
            trailing_icon: if device.busy { "loader-circle" } else { "" },
            ..row
        },
        Item::DevForget => PageRow {
            icon: "trash-2",
            title: if confirm {
                "Press again to forget this device"
            } else {
                "Forget device"
            }
            .into(),
            danger: true,
            ..row
        },
        _ => row,
    }
}

fn pad_callout(id: usize, index: usize, page: &PadPage) -> PadCallout {
    let physical = crate::padmap::BUTTONS[index];
    let logical = page.map.logical(physical);
    let listening = page.listening == Some(crate::padmap::index(logical));
    let (label, sub) = crate::pad::action_names(logical);
    PadCallout {
        id,
        glyph: crate::pad::glyph(page.family, physical),
        label: if listening { "Press a button" } else { label },
        sub: if listening { "" } else { sub },
        moved: logical != physical,
        listening,
    }
}

fn update_groups(view: &SettingsView) -> Vec<(&'static str, Vec<Item>)> {
    let mut stick = vec![Item::UpdateVersion];
    if view.updates.updatable {
        stick.extend([Item::UpdateCheck, Item::UpdateDownload, Item::UpdateChannel]);
    }
    if view.updates.previous.is_some() {
        stick.push(Item::UpdatePrevious);
    }
    if view.developer {
        stick.push(Item::UpdateFeed);
    }
    let buttons: Vec<Item> = view
        .updates
        .card
        .buttons()
        .into_iter()
        .map(Item::Update)
        .collect();
    if buttons.is_empty() {
        vec![("This stick", stick)]
    } else {
        vec![("", buttons), ("This stick", stick)]
    }
}

impl SettingsState {
    pub fn pad_step(&mut self, key: crate::input::Key) -> bool {
        use crate::input::Key;
        if self.pad.is_none() || self.category() != Category::Input {
            return false;
        }
        let rows = crate::pad_art::SLOTS.len() / 2;
        let reset = rows * 2;
        let at = self.nav.index();
        let to = match key {
            Key::Up if at == reset => Some(if self.pad_right { reset - 1 } else { rows - 1 }),
            Key::Up if at.is_multiple_of(rows) => Some(at),
            Key::Up => Some(at - 1),
            Key::Down if at == reset => Some(at),
            Key::Down if at % rows == rows - 1 => Some(reset),
            Key::Down => Some(at + 1),
            Key::Left | Key::Right if at == reset => Some(at),
            Key::Right if at < rows => Some(at + rows),
            Key::Right => Some(at),
            Key::Left if (rows..reset).contains(&at) => Some(at - rows),
            _ => None,
        };
        let Some(to) = to.filter(|t| *t < self.items.len()) else {
            return false;
        };
        if to < reset {
            self.pad_right = to >= rows;
        } else if at < reset {
            self.pad_right = at >= rows;
        }
        self.nav.select(to);
        true
    }

    pub fn focus_pad_button(&mut self, index: usize) {
        if let Some(at) = self.items.iter().position(|i| *i == Item::PadButton(index)) {
            self.nav.select(at);
            self.pad_right = at >= crate::pad_art::SLOTS.len() / 2;
        }
    }

    pub fn new(has_backlight: bool, stick_attached: bool) -> Self {
        Self {
            nav: ListNav::default(),
            cat: ListNav::new(Category::ALL.len()),
            in_page: false,
            items: Vec::new(),
            confirm_forget: false,
            device: None,
            pad: None,
            pad_right: false,
            has_backlight,
            stick_attached,
            has_ethernet: mio_system::wired_present(),
            pads_scan: PadScan::NoAdapter,
            licences: false,
            partitions: false,
            want: None,
            switches: Vec::new(),
            scale_cap: 0.0,
        }
    }

    pub fn reset_hardware(&mut self, has_backlight: bool, stick_attached: bool) {
        let nav = std::mem::take(&mut self.nav);
        *self = Self::new(has_backlight, stick_attached);
        self.nav = nav;
    }

    pub fn focus_item(&mut self, item: Item) {
        self.want = Some(item);
    }

    fn reset_rows(&mut self) {
        self.items.clear();
        self.switches.clear();
        self.nav = ListNav::default();
        self.want = None;
    }

    pub fn category(&self) -> Category {
        Category::ALL[self.cat.index()]
    }

    pub fn select_category(&mut self, index: usize) {
        self.cat.select(index);
        self.confirm_forget = false;
        self.licences = false;
        self.partitions = false;
        self.device = None;
        self.pad = None;
        self.reset_rows();
    }

    pub fn open_at(&mut self, category: Category, item: Option<Item>) {
        if let Some(at) = Category::ALL.iter().position(|c| *c == category) {
            self.select_category(at);
        }
        self.in_page = true;
        self.want = item;
    }

    pub fn open_device(&mut self, address: Option<String>) {
        self.device = address;
        self.confirm_forget = false;
        self.reset_rows();
    }

    pub fn open_pad(&mut self, pad: Option<usize>) {
        let back = self.pad.map(Item::Gamepad);
        self.pad = pad;
        self.reset_rows();
        self.want = back;
    }

    pub fn open_licences(&mut self) {
        self.licences = true;
        self.reset_rows();
    }

    pub fn close_licences(&mut self) -> bool {
        if !self.licences {
            return false;
        }
        self.licences = false;
        self.reset_rows();
        self.focus_item(Item::Licences);
        true
    }

    pub fn open_partitions(&mut self) {
        self.partitions = true;
        self.reset_rows();
    }

    pub fn close_partitions(&mut self) -> bool {
        if !self.partitions {
            return false;
        }
        self.partitions = false;
        self.reset_rows();
        self.focus_item(Item::StickPartitions);
        true
    }

    fn groups(&self, view: &SettingsView) -> Vec<(&'static str, Vec<Item>)> {
        if self.licences && self.category() == Category::About {
            return vec![("Licences", (0..LICENCES.len()).map(Item::Licence).collect())];
        }
        if self.partitions && self.category() == Category::Storage {
            let rows = view.partitions.map_or(&[][..], |p| &p.rows);
            return rows
                .iter()
                .map(|row| {
                    let buttons = row.buttons.iter().copied();
                    ("", buttons.map(Item::Partition).collect())
                })
                .collect();
        }
        if self.pad.is_some() && self.category() == Category::Input {
            return vec![
                (
                    "Buttons",
                    crate::pad_art::SLOTS
                        .into_iter()
                        .map(|b| Item::PadButton(crate::padmap::index(b)))
                        .collect(),
                ),
                ("", vec![Item::PadReset]),
            ];
        }
        if self.device.is_some() && self.category() == Category::Sound {
            return vec![
                (
                    "Buttons",
                    std::iter::once(Item::DevButtons)
                        .chain((0..3).map(Item::DevButton))
                        .collect(),
                ),
                ("Sound", vec![Item::DevDelay, Item::DevVolume]),
                ("Device", vec![Item::DevConnect, Item::DevForget]),
            ];
        }
        groups_of(self, view)
    }

    pub fn page(&mut self, view: &SettingsView) -> Page {
        let focused = self.want.take().or_else(|| self.item_at(self.nav.index()));
        self.items.clear();
        self.switches.clear();
        self.pads_scan = view.pads.scan;
        let mut page = Page {
            device: view
                .bluetooth
                .device
                .clone()
                .filter(|_| self.device.is_some())
                .or_else(|| {
                    view.pad_page
                        .filter(|_| self.pad.is_some())
                        .map(|p| BtDevice {
                            name: p.name.clone(),
                            connected: true,
                            ..BtDevice::default()
                        })
                }),
            checking: view.checking,
            update: (self.category() == Category::Updates).then(|| Header {
                card: view.updates.card.clone(),
                ..Header::default()
            }),
            ..Page::default()
        };
        for (title, items) in self.groups(view) {
            if self.partitions {
                let ids = items.into_iter().map(|item| {
                    self.items.push(item);
                    self.switches.push(None);
                    self.items.len() - 1
                });
                page.part_ids.push(ids.collect());
                continue;
            }
            let mut rows = Vec::new();
            let mut header = None;
            for item in items {
                let id = self.items.len();
                self.items.push(item);
                self.switches.push(None);
                match item {
                    Item::Theme => {
                        page.cards = true;
                        page.theme = id;
                    }
                    Item::ScreenMap => page.screens.get_or_insert_default().map = id,
                    Item::ScreenIdentify => page.screens.get_or_insert_default().identify = id,
                    Item::ScreenRole | Item::ScreenSize | Item::ScreenRate | Item::ScreenMain => {
                        let row = self.row(id, item, view);
                        if !row.locked {
                            self.switches[id] = row.switch;
                        }
                        page.screens.get_or_insert_default().rows.push(row);
                    }
                    Item::CheckUpdates | Item::AddRepository | Item::Account(_) => {}
                    Item::Update(button) => {
                        if let Some(header) = page.update.as_mut() {
                            *match button {
                                UpdateButton::Main => &mut header.main,
                                UpdateButton::Notes => &mut header.notes,
                            } = Some(id);
                        }
                    }
                    Item::PadButton(i) => {
                        if let Some(p) = view.pad_page {
                            page.pad
                                .get_or_insert_with(|| PadDiagram {
                                    family: p.family,
                                    callouts: Vec::new(),
                                    listening: p.listening.is_some(),
                                })
                                .callouts
                                .push(pad_callout(id, i, p));
                        }
                    }
                    _ => {
                        let row = self.row(id, item, view);
                        if !row.locked {
                            self.switches[id] = row.switch;
                        }
                        if matches!(item, Item::BtRadio | Item::WifiRadio) {
                            header = Some(row);
                        } else {
                            rows.push(row);
                        }
                    }
                }
            }
            let last = rows.len().saturating_sub(1);
            for (i, row) in rows.iter_mut().enumerate() {
                row.divider = i < last;
            }
            if !rows.is_empty() || header.is_some() {
                page.groups.push(PageGroup {
                    title: title.to_owned(),
                    detail: header.as_ref().map_or_else(String::new, |r| r.sub.clone()),
                    switch: header.and_then(|r| Some((r.id, r.switch?))),
                    rows,
                });
            }
        }
        self.nav.resize(self.items.len());
        if let Some(at) = focused.and_then(|f| self.items.iter().position(|i| *i == f)) {
            self.nav.select(at);
        }
        self.scale_cap = view.scale_cap;
        page
    }

    pub fn item_at(&self, id: usize) -> Option<Item> {
        self.items.get(id).copied()
    }

    pub(super) fn row(&self, id: usize, item: Item, view: &SettingsView) -> PageRow {
        let row = PageRow {
            id,
            ..PageRow::default()
        };
        match item {
            Item::Theme
            | Item::ScreenMap
            | Item::ScreenIdentify
            | Item::Account(_)
            | Item::PadButton(_) => row,
            Item::ScreenRole => row.link(
                "layout-panel-left",
                "Use this screen as",
                view.screens.map_or("", |s| s.role),
            ),
            Item::ScreenSize => row.link(
                "maximize",
                "Resolution",
                view.screens.and_then(|s| s.size.as_deref()).unwrap_or(""),
            ),
            Item::ScreenRate => row.link(
                "gauge",
                "Refresh rate",
                view.screens.and_then(|s| s.rate.as_deref()).unwrap_or(""),
            ),
            Item::ScreenMain => {
                let main = view.screens.is_some_and(|s| s.main);
                PageRow {
                    locked: main,
                    ..row.toggle("star", "Main screen", main)
                }
            }
            Item::Scale => row.link(
                "scaling",
                "Interface size",
                scale_text(view.prefs.scale, view.scale),
            ),
            Item::Brightness => PageRow {
                icon: "sun",
                title: "Screen brightness".into(),
                value: view.brightness.map_or(String::new(), |b| format!("{b}%")),
                slider: view.brightness.map(|b| f32::from(b) / 100.0),
                ..row
            },
            Item::NightLight => row.toggle("sun-moon", "Night light", view.prefs.night.on),
            Item::NightWarmth => PageRow {
                icon: "thermometer",
                title: "Warmth".into(),
                value: format!("{}%", view.prefs.night.warmth),
                slider: Some(view.prefs.night.warmth_fraction()),
                ..row
            },
            Item::NightSchedule => row.link("clock", "Schedule", view.prefs.night.schedule.label()),
            Item::NightFrom => row.link("moon", "From", hours_text(view.prefs.night.start)),
            Item::NightTo => row.link("sun", "To", hours_text(view.prefs.night.end)),
            Item::Timezone => row.link("globe", "Time zone", view.timezone),
            Item::TitleLanguage => {
                row.link("languages", "Show titles in", view.prefs.titles.name())
            }
            Item::DimFiller => row.toggle("eye-off", "Dim filler episodes", view.prefs.dim_filler),
            Item::SkipFiller => row.toggle(
                "skip-forward",
                "Skip filler episodes",
                view.prefs.skip_filler,
            ),
            Item::DimIdle => row.toggle("moon", "Dim when idle", view.prefs.dim_idle),
            Item::Clock24h => row.toggle("clock", "24-hour clock", view.prefs.clock_24h),
            Item::ReduceMotion => row.toggle("sparkles", "Reduce motion", view.prefs.reduce_motion),
            Item::Subtitles => row.toggle(
                "captions",
                "Show subtitles by default",
                view.prefs.subtitles,
            ),
            Item::SubSize => row.slider("scaling", "Size", view.prefs.sub_size_fraction()),
            Item::SubPosition => {
                row.slider("move-vertical", "Position", view.prefs.sub_pos_fraction())
            }
            Item::SubColor => PageRow {
                icon: "palette",
                title: "Colour".into(),
                swatches: true,
                swatch: view.prefs.sub_color,
                ..row
            },
            Item::SubBackground => row.link("layers", "Background", view.prefs.sub_back.label()),
            Item::AniSkip => row.toggle("download", "Skip times from AniSkip", view.prefs.aniskip),
            Item::GuessChapters => row.toggle(
                "sparkles",
                "Guess from unnamed chapters",
                view.prefs.guess_chapters,
            ),
            Item::KeepStyling => row.toggle(
                "sparkles",
                "Keep the release's own styling",
                view.prefs.sub_keep_styling,
            ),
            Item::Volume => {
                let value = if view.prefs.muted {
                    "Muted".to_string()
                } else {
                    format!("{}%", view.prefs.volume)
                };
                PageRow {
                    icon: "volume-2",
                    title: "Volume".into(),
                    value,
                    slider: Some(if view.prefs.muted {
                        0.0
                    } else {
                        f32::from(view.prefs.volume) / 100.0
                    }),
                    ..row
                }
            }
            Item::Output(i) => {
                let Some(o) = view.outputs.get(i) else {
                    return row;
                };
                PageRow {
                    icon: view.output_extra.get(i).map_or("speaker", |e| e.icon),
                    accent: o.selected,
                    title: o.title.clone(),
                    sub: o.sub.clone(),
                    value: view
                        .output_extra
                        .get(i)
                        .map_or_else(String::new, |e| e.value.clone()),
                    action_icon: if view.output_extra.get(i).is_some_and(|e| e.forget) {
                        "trash-2"
                    } else {
                        ""
                    },
                    trailing_icon: if o.selected { "circle-check" } else { "" },
                    ..row
                }
            }
            Item::BtRadio => row.toggle("bluetooth", "Bluetooth", view.bluetooth.powered),
            Item::BtRefresh => PageRow {
                icon: "bluetooth",
                title: "Nearby devices".into(),
                button: "Refresh",
                button_icon: "refresh-cw",
                locked: view.bluetooth.busy,
                ..row
            },
            Item::BtMissing => row.label(
                "bluetooth-off",
                "Bluetooth firmware missing for this adapter",
            ),
            Item::DevButtons
            | Item::DevButton(_)
            | Item::DevDelay
            | Item::DevVolume
            | Item::DevConnect
            | Item::DevForget => match &view.bluetooth.device {
                Some(device) => device_row(row, item, device, self.confirm_forget),
                None => row,
            },
            Item::WifiRadio => PageRow {
                icon: "wifi",
                title: "Wi-Fi".into(),
                switch: view.wifi_radio,
                ..row
            },
            Item::BtPaired(i) => {
                let Some(d) = view.bluetooth.paired.get(i) else {
                    return row;
                };
                PageRow {
                    icon: d.icon,
                    title: d.name.clone(),
                    sub: d.sub.clone(),
                    trailing_icon: if d.busy { "loader-circle" } else { "" },
                    action_icon: "trash-2",
                    ..row
                }
            }
            Item::BtFound(i) => {
                let Some(d) = view.bluetooth.found.get(i) else {
                    return row;
                };
                PageRow {
                    icon: d.icon,
                    accent: d.busy,
                    title: d.name.clone(),
                    sub: d.sub.clone(),
                    trailing_icon: if d.busy { "loader-circle" } else { "" },
                    chevron: !d.busy,
                    ..row
                }
            }
            Item::SyncPrimary => row.link("list", "Lists and scores from", view.primary.to_owned()),
            Item::MarkWatched => row.link(
                "list-checks",
                "Mark watched at",
                format!("{}%", view.prefs.mark_watched),
            ),
            Item::PrivateMode => row.toggle("eye-off", "Private mode", view.prefs.private_mode),
            Item::MalAdult => row.toggle("eye", "MyAnimeList adult entries", view.prefs.mal_adult),
            Item::EpisodeAlerts => row.toggle(
                "bell",
                "New episode notifications",
                view.prefs.episode_alerts,
            ),
            Item::PauseOnDisconnect => row.toggle(
                "circle-pause",
                "Pause when output disconnects",
                view.pause_on_disconnect,
            ),
            Item::VolumeStep => row.link(
                "volume-1",
                "Volume step",
                format!("{}%", view.prefs.volume_step),
            ),
            Item::VolumeBoost => row.link(
                "volume-x",
                "Volume boost",
                crate::tune::boost_text(view.prefs.boost),
            ),
            Item::AudioEvener => row.toggle("audio-waveform", "Audio evener", view.prefs.evener),
            Item::Developer => PageRow {
                icon: "code",
                title: "Developer mode".into(),
                sub: if view.developer {
                    "mio.local:7878".into()
                } else if view.developer_pending {
                    "On after restart".into()
                } else {
                    String::new()
                },
                switch: Some(view.developer || view.developer_pending),
                ..row
            },
            Item::DevControl => row.toggle("code", "Remote control", view.remote_control),
            Item::DevPaired(i) => PageRow {
                icon: "link",
                title: view.dev_paired.get(i).cloned().unwrap_or_default(),
                action_icon: "trash-2",
                ..row
            },
            Item::Network(i) => {
                let Some(network) = view.networks.get(i) else {
                    return row;
                };
                let sub = if network.connected {
                    crate::wifi_screen::link_detail(&view.link)
                } else if network.known {
                    "Saved".into()
                } else if network.enterprise {
                    crate::wifi_screen::ENTERPRISE.into()
                } else if network.secured {
                    "Secured".into()
                } else {
                    "Open network".into()
                };
                PageRow {
                    icon: if network.bars < 2 { "wifi-low" } else { "wifi" },
                    accent: network.connected,
                    title: network.ssid.clone(),
                    sub,
                    tag: if network.connected { "Connected" } else { "" }.into(),
                    tag_kind: "ok",
                    trailing_icon: if network.secured { "lock" } else { "" },
                    ..row
                }
            }
            Item::JoinHidden => row.link("plus", "Join hidden network", ""),
            Item::VpnProfile(i) => {
                let active = i == view.vpn.active;
                PageRow {
                    icon: "shield-check",
                    accent: active,
                    title: format!(
                        "WireGuard, {}",
                        view.vpn.names.get(i).map_or("", String::as_str)
                    ),
                    sub: if active {
                        view.vpn.status.clone()
                    } else {
                        String::new()
                    },
                    switch: active.then_some(view.vpn.on),
                    ..row
                }
            }
            Item::VpnScope => row.link("route", "Use VPN for", view.vpn.scope),
            Item::VpnKillSwitch => row.toggle("octagon-pause", "Kill switch", view.vpn.kill_switch),
            Item::VpnImport => row.link("file-plus", "Import configuration", ""),
            Item::Wired => PageRow {
                icon: "cable",
                title: "Wired".into(),
                sub: if view.pppoe.connected {
                    "Connected via PPPoE"
                } else if view.wired {
                    "Connected"
                } else {
                    "Cable not connected"
                }
                .into(),
                ..row
            },
            Item::Pppoe => {
                let p = view.pppoe;
                let sub = if p.busy {
                    "Connecting...".into()
                } else if p.connected {
                    match &p.ipv4 {
                        Some(ip) => format!("Connected · {ip}"),
                        None => "Connected".into(),
                    }
                } else if let Some(user) = &p.username {
                    format!("Saved · {user}")
                } else {
                    "Direct ISP login".into()
                };
                PageRow {
                    icon: "globe",
                    accent: p.connected,
                    title: "PPPoE".into(),
                    sub,
                    tag: if p.connected {
                        "Connected".into()
                    } else {
                        String::new()
                    },
                    tag_kind: if p.connected { "ok" } else { "normal" },
                    chevron: true,
                    ..row
                }
            }
            Item::Keyboard => row.link("keyboard", "Keyboard layout", view.layout),
            Item::Gamepad(i) => PageRow {
                icon: "gamepad-2",
                title: view.gamepads[i].name.clone(),
                sub: view.gamepads[i].sub.clone(),
                value: view.gamepads[i].family.into(),
                chevron: true,
                ..row
            },
            Item::TouchGestures => PageRow {
                icon: "smartphone",
                accent: view.prefs.touch_gestures,
                title: "Touch gestures".into(),
                switch: Some(view.prefs.touch_gestures),
                ..row
            },
            Item::ScrollOrientation => row.link(
                "arrow-up-down",
                "Scroll orientation",
                if view.prefs.natural_scroll {
                    "Natural"
                } else {
                    "Traditional"
                },
            ),
            Item::PadReset => PageRow {
                icon: "rotate-ccw",
                title: "Reset to default".into(),
                locked: view.pad_page.is_none_or(|p| p.map.is_default()),
                ..row
            },
            Item::PadPaired(i) => {
                let Some(d) = view.pads.paired.get(i) else {
                    return row;
                };
                PageRow {
                    icon: d.icon,
                    title: d.name.clone(),
                    sub: d.sub.clone(),
                    value: d.value.clone(),
                    trailing_icon: if d.busy { "loader-circle" } else { "" },
                    action_icon: "trash-2",
                    ..row
                }
            }
            Item::PadFound(i) => {
                let Some(d) = view.pads.found.get(i) else {
                    return row;
                };
                PageRow {
                    icon: d.icon,
                    accent: d.busy,
                    title: d.name.clone(),
                    sub: d.sub.clone(),
                    trailing_icon: if d.busy { "loader-circle" } else { "" },
                    chevron: !d.busy,
                    ..row
                }
            }
            Item::PadScan => match view.pads.scan {
                PadScan::NoAdapter => PageRow {
                    icon: "bluetooth-off",
                    title: "Pair a device".into(),
                    sub: "No Bluetooth adapter".into(),
                    locked: true,
                    ..row
                },
                PadScan::Off => PageRow {
                    icon: "plus",
                    title: "Pair a device".into(),
                    sub: "Bluetooth is off".into(),
                    chevron: true,
                    ..row
                },
                PadScan::Ready => PageRow {
                    icon: "plus",
                    title: "Pair a device".into(),
                    chevron: true,
                    ..row
                },
                PadScan::Searching => PageRow {
                    icon: "bluetooth",
                    accent: true,
                    title: "Searching for devices".into(),
                    value: "Stop".into(),
                    trailing_icon: "loader-circle",
                    ..row
                },
            },
            Item::NoGamepad => row.label("gamepad-2", "No gamepad connected"),
            Item::Folders => row.link("folder", "Library folders", view.folders.to_string()),
            Item::Data => PageRow {
                icon: "hard-drive",
                title: "Saved data".into(),
                sub: view.data.summary().into(),
                value: view.system.saved.clone(),
                ..row
            },
            Item::StickSpace => PageRow {
                icon: "usb",
                title: "Space".into(),
                value: view
                    .system
                    .stick
                    .as_ref()
                    .map_or_else(String::new, |s| s.0.clone()),
                bar: view.system.stick.as_ref().map(|s| s.1),
                sub: view.system.stick_other.clone(),
                ..row
            },
            Item::HiddenShows => PageRow {
                icon: "eye-off",
                title: "Hidden shows".into(),
                value: view.prefs.hidden.len().to_string(),
                chevron: !view.prefs.hidden.is_empty(),
                ..row
            },
            Item::ClearCache => row.value("trash-2", "Clear cache", view.system.cache.clone()),
            Item::ShareCache => row.toggle(
                "monitor",
                "Share show info with other PCs",
                view.prefs.share_cache,
            ),
            Item::Model => row.value("laptop", "Model", view.system.model.clone()),
            Item::Processor => row.value("cpu", "Processor", view.system.processor.clone()),
            Item::Memory => row.value("memory-stick", "Memory", view.system.memory.clone()),
            Item::Graphics => row.value("monitor", "Graphics", view.system.graphics.clone()),
            Item::Licences => row.link("scroll", "Licences", ""),
            Item::Licence(i) => PageRow {
                icon: "scroll",
                title: LICENCES[i].0.into(),
                value: LICENCES[i].1.into(),
                ..row
            },
            Item::Partition(_) => row,
            Item::StickPartitions => row.link("layers", "Manage partitions", ""),
            Item::Eject => row.link("log-out", "Eject the stick", ""),
            Item::Forget => {
                if self.confirm_forget {
                    PageRow {
                        icon: "trash-2",
                        accent: true,
                        title: "Press again to forget this device".into(),
                        sub: "History, settings and Wi-Fi passwords".into(),
                        ..row
                    }
                } else {
                    PageRow {
                        icon: "trash-2",
                        title: "Forget this device".into(),
                        ..row
                    }
                }
            }
            Item::Version => row.value("info", "Mio", view.updates.running.clone()),
            Item::UpdateVersion => PageRow {
                icon: "info",
                title: "Mio version".into(),
                sub: view.updates.checked.clone(),
                value: view.updates.running.clone(),
                button: if view.updates.updatable {
                    "Check now"
                } else {
                    ""
                },
                button_icon: if view.updates.checking {
                    "loader-circle"
                } else {
                    "refresh-cw"
                },
                ..row
            },
            Item::UpdateCheck => {
                row.toggle("refresh-cw", "Check automatically", view.prefs.update_check)
            }
            Item::UpdateDownload => row.toggle(
                "download",
                "Download automatically",
                view.prefs.update_download,
            ),
            Item::UpdateChannel => row.link(
                "layers",
                "Update channel",
                view.prefs.update_channel.label(),
            ),
            Item::UpdatePrevious => PageRow {
                icon: "history",
                title: "Previous version".into(),
                sub: view.updates.previous.clone().unwrap_or_default(),
                button: "Roll back",
                ..row
            },
            Item::UpdateFeed => row.link("server", "Update feed", view.updates.feed.clone()),
            Item::Update(_) => row,
            Item::DefaultSpeed => row.link(
                "gauge",
                "Default speed",
                crate::tune::speed_text(crate::tune::SPEEDS[view.prefs.default_speed]),
            ),
            Item::OpenEpisode => row.link(
                "history",
                "When opening an episode",
                view.prefs.open_episode.label(),
            ),
            Item::FrameSync => row.link("film", "Frame sync", view.prefs.smoothing.label()),
            Item::Countdown => row.link(
                "timer",
                "Up next countdown",
                countdown_text(view.prefs.countdown),
            ),
            Item::AudioLanguage => row.link(
                "audio-lines",
                "Audio language",
                language_name(view.prefs.audio_language.as_deref()),
            ),
            Item::SubtitleLanguage => row.link(
                "captions",
                "Subtitle language",
                language_name(view.prefs.subtitle_language.as_deref()),
            ),
            Item::LowBatteryThumbs => row.toggle(
                "battery-low",
                "Seek previews on low battery",
                view.prefs.thumbs_on_low_battery,
            ),
            Item::AutoSkip => row.toggle(
                "chevrons-right",
                "Skip openings and endings",
                view.prefs.auto_skip,
            ),
            Item::AutoplayNext => row.toggle(
                "skip-forward",
                "Play next episode automatically",
                view.prefs.autoplay_next,
            ),
            Item::Screen => row.value("tv", "Screen", view.screen),
            Item::CheckUpdates | Item::AddRepository => row,
            Item::Extension(i) => match view.extensions.get(i) {
                Some(source) => ext_page::source_row(id, source),
                None => row,
            },
            Item::Repository(i) => match view.repositories.get(i) {
                Some(repo) => ext_page::repository_row(id, repo),
                None => row,
            },
            Item::TorrentMemory => row.link(
                "memory-stick",
                "Memory for torrents",
                view.torrents.memory.clone(),
            ),
            Item::TorrentKeepBack => row.link(
                "rewind",
                "Keep for seeking back",
                view.torrents.keep_back.clone(),
            ),
            Item::TorrentUpload => {
                row.toggle("upload", "Upload while watching", view.torrents.upload)
            }
            Item::TorrentUploadLimit => {
                row.link("gauge", "Upload limit", view.torrents.upload_limit.clone())
            }
            Item::TorrentHistory => row.link(
                "history",
                "Torrent history",
                format!("Last {} shows", mio_store::torrent_history::MAX_SHOWS),
            ),
            Item::TorrentClear => PageRow {
                icon: "trash-2",
                title: "Clear torrent history".into(),
                danger: true,
                ..row
            },
        }
    }
}
