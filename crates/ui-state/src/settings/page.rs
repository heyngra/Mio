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
use crate::tune::SUB_COLORS;
use crate::updates::{Button as UpdateButton, Header, Shape};

type Devices = (
    usize,
    Option<(usize, usize)>,
    bool,
    Option<usize>,
    usize,
    (usize, usize),
);

pub(super) fn groups_of(
    category: Category,
    (has_backlight, night_hours): (bool, bool),
    stick_attached: bool,
    (networks, wifi, vpn): (usize, Option<bool>, usize),
    has_ethernet: bool,
    extensions: (usize, usize),
    (outputs, bt, bt_missing, dev, gamepads, pads): Devices,
) -> Vec<(&'static str, Vec<Item>)> {
    let bt_header = match (bt, bt_missing) {
        (Some(_), _) => vec![Item::BtRadio],
        (None, true) => vec![Item::BtMissing],
        (None, false) => Vec::new(),
    };
    match category {
        Category::Appearance => {
            let mut display = vec![Item::Scale];
            if has_backlight {
                display.push(Item::Brightness);
            }
            display.push(Item::ReduceMotion);
            display.push(Item::TitleLanguage);
            display.push(Item::DimFiller);
            if has_backlight {
                display.push(Item::DimIdle);
            }
            let mut night = vec![Item::NightLight, Item::NightWarmth, Item::NightSchedule];
            if night_hours {
                night.extend([Item::NightFrom, Item::NightTo]);
            }
            vec![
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
            ("Output", (0..outputs).map(Item::Output).collect()),
            ("Bluetooth", bt_header),
            (
                "Paired",
                bt.map_or_else(Vec::new, |(p, _)| (0..p).map(Item::BtPaired).collect()),
            ),
            (
                "Available",
                bt.map_or_else(Vec::new, |(_, f)| (0..f).map(Item::BtFound).collect()),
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
                    .chain((0..networks).map(Item::Network))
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
                if has_ethernet {
                    vec![Item::Wired]
                } else {
                    Vec::new()
                },
            ),
        ],
        Category::Storage => {
            let mut rows = Vec::new();
            if stick_attached {
                rows.push(Item::StickSpace);
            }
            rows.extend([
                Item::Folders,
                Item::HiddenShows,
                Item::Data,
                Item::ClearCache,
                Item::ShareCache,
            ]);
            if stick_attached {
                rows.push(Item::Eject);
            }
            rows.push(Item::Forget);
            vec![("", rows)]
        }
        Category::Input => vec![
            ("", vec![Item::Keyboard, Item::TouchGestures]),
            (
                "Gamepads",
                if gamepads == 0 {
                    vec![Item::NoGamepad]
                } else {
                    (0..gamepads).map(Item::Gamepad).collect()
                },
            ),
            (
                "Bluetooth input",
                bt_header
                    .into_iter()
                    .chain((0..pads.0).map(Item::PadPaired))
                    .chain((bt.is_some() || !bt_missing).then_some(Item::PadScan))
                    .collect(),
            ),
            ("Available", (0..pads.1).map(Item::PadFound).collect()),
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
                if dev.is_some() {
                    vec![Item::Developer, Item::DevControl]
                } else {
                    vec![Item::Developer]
                },
            ),
            (
                "Paired",
                (0..dev.unwrap_or(0)).map(Item::DevPaired).collect(),
            ),
        ],
        Category::Extensions => vec![
            ("", vec![Item::CheckUpdates, Item::AddRepository]),
            (
                "Torrent sources",
                (0..extensions.0).map(Item::Extension).collect(),
            ),
            (
                "Repositories",
                (0..extensions.1).map(Item::Repository).collect(),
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
                vec![
                    Item::SyncPrimary,
                    Item::MarkWatched,
                    Item::PrivateMode,
                    Item::MalAdult,
                    Item::EpisodeAlerts,
                ],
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
        Category::Updates => Vec::new(),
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
        let mut state = Self {
            nav: ListNav::default(),
            cat: ListNav::new(Category::ALL.len()),
            in_page: false,
            items: Vec::new(),
            confirm_forget: false,
            device: None,
            pad: None,
            pad_right: false,
            has_backlight,
            night_hours: false,
            stick_attached,
            forget_available: true,
            networks: 0,
            wifi_radio: None,
            vpn: 0,
            has_ethernet: mio_system::wired_present(),
            extensions: 0,
            repositories: 0,
            outputs: 0,
            bt: None,
            bt_missing: false,
            dev: None,
            gamepads: 0,
            pads: (0, 0),
            pads_scan: PadScan::NoAdapter,
            updates: Shape::default(),
            licences: false,
            want: None,
            switches: Vec::new(),
            scale_cap: 0.0,
            mal: false,
        };
        state.lay_out();
        state.nav = ListNav::new(state.items.len());
        state
    }

    pub fn category(&self) -> Category {
        Category::ALL[self.cat.index()]
    }

    pub fn select_category(&mut self, index: usize) {
        self.cat.select(index);
        self.confirm_forget = false;
        self.licences = false;
        self.device = None;
        self.pad = None;
        self.lay_out();
        self.nav = ListNav::new(self.items.len());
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
        self.lay_out();
        self.nav = ListNav::new(self.items.len());
    }

    pub fn open_pad(&mut self, pad: Option<usize>) {
        let back = self.pad.map(Item::Gamepad);
        self.pad = pad;
        self.lay_out();
        self.nav = ListNav::new(self.items.len());
        if let Some(at) = back.and_then(|b| self.items.iter().position(|i| *i == b)) {
            self.nav.select(at);
        }
    }

    pub fn open_licences(&mut self) {
        self.licences = true;
        self.lay_out();
        self.nav = ListNav::new(self.items.len());
    }

    pub fn close_licences(&mut self) -> bool {
        if !self.licences {
            return false;
        }
        self.licences = false;
        self.lay_out();
        self.nav = ListNav::new(self.items.len());
        if let Some(at) = self.items.iter().position(|i| *i == Item::Licences) {
            self.nav.select(at);
        }
        true
    }

    pub(super) fn groups(&self) -> Vec<(&'static str, Vec<Item>)> {
        if self.licences && self.category() == Category::About {
            return vec![("Licences", (0..LICENCES.len()).map(Item::Licence).collect())];
        }
        if self.category() == Category::Updates {
            return self.update_groups();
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
        groups_of(
            self.category(),
            (self.has_backlight, self.night_hours),
            self.stick_attached,
            (self.networks, self.wifi_radio, self.vpn),
            self.has_ethernet,
            (self.extensions, self.repositories),
            (
                self.outputs,
                self.bt,
                self.bt_missing,
                self.dev,
                self.gamepads,
                self.pads,
            ),
        )
        .into_iter()
        .map(|(title, mut items)| {
            if !self.forget_available {
                items.retain(|item| *item != Item::Forget);
            }
            if !self.mal {
                items.retain(|item| *item != Item::MalAdult);
            }
            (title, items)
        })
        .filter(|(_, items)| !items.is_empty())
        .collect()
    }

    fn update_groups(&self) -> Vec<(&'static str, Vec<Item>)> {
        let mut stick = vec![Item::UpdateVersion];
        if self.updates.updatable {
            stick.extend([Item::UpdateCheck, Item::UpdateDownload]);
        }
        if self.updates.previous {
            stick.push(Item::UpdatePrevious);
        }
        if self.dev.is_some() {
            stick.push(Item::UpdateFeed);
        }
        let buttons: Vec<Item> = self
            .updates
            .buttons
            .iter()
            .copied()
            .map(Item::Update)
            .collect();
        if buttons.is_empty() {
            vec![("This stick", stick)]
        } else {
            vec![("", buttons), ("This stick", stick)]
        }
    }

    pub(super) fn lay_out(&mut self) {
        self.items = self
            .groups()
            .into_iter()
            .flat_map(|(_, items)| items)
            .collect();
    }

    pub fn page(&mut self, view: &SettingsView) -> Page {
        self.forget_available = matches!(
            view.data,
            crate::data_state::DataState::Desktop
                | crate::data_state::DataState::Stick
                | crate::data_state::DataState::Full
        );
        self.night_hours = view.prefs.night.schedule == Schedule::Hours;
        self.networks = view.networks.len();
        self.wifi_radio = view.wifi_radio;
        self.vpn = view.vpn.names.len();
        self.extensions = view.extensions.len();
        self.repositories = view.repositories.len();
        self.outputs = view.outputs.len();
        self.bt = view
            .bluetooth
            .present
            .then_some((view.bluetooth.paired.len(), view.bluetooth.found.len()));
        self.bt_missing = !view.bluetooth.firmware_missing.is_empty();
        self.dev = view.developer.then_some(view.dev_paired.len());
        self.mal = view.mal;
        self.gamepads = view.gamepads.len();
        self.pads = (view.pads.paired.len(), view.pads.found.len());
        self.pads_scan = view.pads.scan;
        self.updates = Shape {
            buttons: view.updates.card.buttons(),
            updatable: view.updates.updatable,
            previous: view.updates.previous.is_some(),
        };
        let focused = self
            .want
            .take()
            .or_else(|| self.items.get(self.nav.index()).copied());
        self.lay_out();
        self.nav.resize(self.items.len());
        if let Some(at) = focused.and_then(|f| self.items.iter().position(|i| *i == f)) {
            self.nav.select(at);
        }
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
            note: view.wifi_note.to_owned(),
            checking: view.checking,
            update: (self.category() == Category::Updates).then(|| Header {
                card: view.updates.card.clone(),
                ..Header::default()
            }),
            ..Page::default()
        };
        let mut id = 0;
        for (title, items) in self.groups() {
            let mut rows = Vec::new();
            let mut header = None;
            for item in items {
                match item {
                    Item::Theme => page.cards = true,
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
                    Item::BtRadio | Item::WifiRadio => header = Some(self.row(id, item, view)),
                    _ => rows.push(self.row(id, item, view)),
                }
                id += 1;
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
        self.scale_cap = view.scale_cap;
        self.switches = page
            .groups
            .iter()
            .flat_map(|g| {
                g.switch.into_iter().chain(
                    g.rows
                        .iter()
                        .filter(|r| !r.locked)
                        .filter_map(|r| Some((r.id, r.switch?))),
                )
            })
            .collect();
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
            Item::Theme | Item::Account(_) | Item::PadButton(_) => row,
            Item::Scale => PageRow {
                icon: "scaling",
                title: "Interface size".into(),
                value: scale_text(view.prefs.scale, view.scale),
                chevron: true,
                ..row
            },
            Item::Brightness => PageRow {
                icon: "sun",
                title: "Screen brightness".into(),
                value: view.brightness.map_or(String::new(), |b| format!("{b}%")),
                slider: view.brightness.map(|b| f32::from(b) / 100.0),
                ..row
            },
            Item::NightLight => PageRow {
                icon: "sun-moon",
                title: "Night light".into(),
                switch: Some(view.prefs.night.on),
                ..row
            },
            Item::NightWarmth => PageRow {
                icon: "thermometer",
                title: "Warmth".into(),
                value: format!("{}%", view.prefs.night.warmth),
                slider: Some(view.prefs.night.warmth_fraction()),
                ..row
            },
            Item::NightSchedule => PageRow {
                icon: "clock",
                title: "Schedule".into(),
                value: view.prefs.night.schedule.label().into(),
                chevron: true,
                ..row
            },
            Item::NightFrom => PageRow {
                icon: "moon",
                title: "From".into(),
                value: hours_text(view.prefs.night.start),
                chevron: true,
                ..row
            },
            Item::NightTo => PageRow {
                icon: "sun",
                title: "To".into(),
                value: hours_text(view.prefs.night.end),
                chevron: true,
                ..row
            },
            Item::Timezone => PageRow {
                icon: "globe",
                title: "Time zone".into(),
                value: view.timezone.into(),
                chevron: true,
                ..row
            },
            Item::TitleLanguage => PageRow {
                icon: "languages",
                title: "Show titles in".into(),
                value: view.prefs.titles.name().into(),
                chevron: true,
                ..row
            },
            Item::DimFiller => PageRow {
                icon: "eye-off",
                title: "Dim filler episodes".into(),
                switch: Some(view.prefs.dim_filler),
                ..row
            },
            Item::SkipFiller => PageRow {
                icon: "skip-forward",
                title: "Skip filler episodes".into(),
                switch: Some(view.prefs.skip_filler),
                ..row
            },
            Item::DimIdle => PageRow {
                icon: "moon",
                title: "Dim when idle".into(),
                switch: Some(view.prefs.dim_idle),
                ..row
            },
            Item::Clock24h => PageRow {
                icon: "clock",
                title: "24-hour clock".into(),
                switch: Some(view.prefs.clock_24h),
                ..row
            },
            Item::ReduceMotion => PageRow {
                icon: "sparkles",
                title: "Reduce motion".into(),
                switch: Some(view.prefs.reduce_motion),
                ..row
            },
            Item::Subtitles => PageRow {
                icon: "captions",
                title: "Show subtitles by default".into(),
                switch: Some(view.prefs.subtitles),
                ..row
            },
            Item::SubSize => PageRow {
                icon: "scaling",
                title: "Size".into(),
                slider: Some(view.prefs.sub_size_fraction()),
                ..row
            },
            Item::SubPosition => PageRow {
                icon: "move-vertical",
                title: "Position".into(),
                slider: Some(view.prefs.sub_pos_fraction()),
                ..row
            },
            Item::SubColor => PageRow {
                icon: "palette",
                title: "Colour".into(),
                swatches: &SUB_COLORS,
                swatch: view.prefs.sub_color,
                ..row
            },
            Item::SubBackground => PageRow {
                icon: "layers",
                title: "Background".into(),
                value: view.prefs.sub_back.label().into(),
                chevron: true,
                ..row
            },
            Item::AniSkip => PageRow {
                icon: "download",
                title: "Skip times from AniSkip".into(),
                switch: Some(view.prefs.aniskip),
                ..row
            },
            Item::GuessChapters => PageRow {
                icon: "sparkles",
                title: "Guess from unnamed chapters".into(),
                switch: Some(view.prefs.guess_chapters),
                ..row
            },
            Item::KeepStyling => PageRow {
                icon: "sparkles",
                title: "Keep the release's own styling".into(),
                switch: Some(view.prefs.sub_keep_styling),
                ..row
            },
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
            Item::BtRadio => PageRow {
                icon: "bluetooth",
                title: "Bluetooth".into(),
                switch: Some(view.bluetooth.powered),
                ..row
            },
            Item::BtMissing => PageRow {
                icon: "bluetooth-off",
                title: "Bluetooth firmware missing for this adapter".into(),
                ..row
            },
            Item::DevButtons
            | Item::DevButton(_)
            | Item::DevDelay
            | Item::DevVolume
            | Item::DevConnect
            | Item::DevForget => match &view.bluetooth.device {
                Some(device) => device_row(row, item, device, view.confirm_forget),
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
            Item::SyncPrimary => PageRow {
                icon: "list",
                title: "Lists and scores from".into(),
                value: view.primary.to_owned(),
                chevron: true,
                ..row
            },
            Item::MarkWatched => PageRow {
                icon: "list-checks",
                title: "Mark watched at".into(),
                value: format!("{}%", view.prefs.mark_watched),
                chevron: true,
                ..row
            },
            Item::PrivateMode => PageRow {
                icon: "eye-off",
                title: "Private mode".into(),
                switch: Some(view.prefs.private_mode),
                ..row
            },
            Item::MalAdult => PageRow {
                icon: "eye",
                title: "MyAnimeList adult entries".into(),
                switch: Some(view.prefs.mal_adult),
                ..row
            },
            Item::EpisodeAlerts => PageRow {
                icon: "bell",
                title: "New episode notifications".into(),
                switch: Some(view.prefs.episode_alerts),
                ..row
            },
            Item::PauseOnDisconnect => PageRow {
                icon: "circle-pause",
                title: "Pause when output disconnects".into(),
                switch: Some(view.pause_on_disconnect),
                ..row
            },
            Item::VolumeStep => PageRow {
                icon: "volume-1",
                title: "Volume step".into(),
                value: format!("{}%", view.prefs.volume_step),
                chevron: true,
                ..row
            },
            Item::VolumeBoost => PageRow {
                icon: "volume-x",
                title: "Volume boost".into(),
                value: crate::tune::boost_text(view.prefs.boost),
                chevron: true,
                ..row
            },
            Item::AudioEvener => PageRow {
                icon: "audio-waveform",
                title: "Audio evener".into(),
                switch: Some(view.prefs.evener),
                ..row
            },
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
            Item::DevControl => PageRow {
                icon: "code",
                title: "Remote control".into(),
                switch: Some(view.remote_control),
                ..row
            },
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
            Item::JoinHidden => PageRow {
                icon: "plus",
                title: "Join hidden network".into(),
                chevron: true,
                ..row
            },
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
            Item::VpnScope => PageRow {
                icon: "route",
                title: "Use VPN for".into(),
                value: view.vpn.scope.into(),
                chevron: true,
                ..row
            },
            Item::VpnKillSwitch => PageRow {
                icon: "octagon-pause",
                title: "Kill switch".into(),
                switch: Some(view.vpn.kill_switch),
                ..row
            },
            Item::VpnImport => PageRow {
                icon: "file-plus",
                title: "Import configuration".into(),
                chevron: true,
                ..row
            },
            Item::Wired => PageRow {
                icon: "cable",
                title: "Wired".into(),
                sub: if view.wired {
                    "Connected"
                } else {
                    "Cable not connected"
                }
                .into(),
                ..row
            },
            Item::Keyboard => PageRow {
                icon: "keyboard",
                title: "Keyboard layout".into(),
                value: view.layout.into(),
                chevron: true,
                ..row
            },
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
            Item::NoGamepad => PageRow {
                icon: "gamepad-2",
                title: "No gamepad connected".into(),
                ..row
            },
            Item::Folders => PageRow {
                icon: "folder",
                title: "Library folders".into(),
                value: view.folders.to_string(),
                chevron: true,
                ..row
            },
            Item::Data => PageRow {
                icon: "hard-drive",
                title: "Saved data".into(),
                sub: view.data.summary().into(),
                value: view.system.saved.clone(),
                ..row
            },
            Item::StickSpace => PageRow {
                icon: "usb",
                title: "Mio stick".into(),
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
            Item::ClearCache => PageRow {
                icon: "trash-2",
                title: "Clear cache".into(),
                value: view.system.cache.clone(),
                ..row
            },
            Item::ShareCache => PageRow {
                icon: "monitor",
                title: "Share show info with other PCs".into(),
                switch: Some(view.prefs.share_cache),
                ..row
            },
            Item::Model => PageRow {
                icon: "laptop",
                title: "Model".into(),
                value: view.system.model.clone(),
                ..row
            },
            Item::Processor => PageRow {
                icon: "cpu",
                title: "Processor".into(),
                value: view.system.processor.clone(),
                ..row
            },
            Item::Memory => PageRow {
                icon: "memory-stick",
                title: "Memory".into(),
                value: view.system.memory.clone(),
                ..row
            },
            Item::Graphics => PageRow {
                icon: "monitor",
                title: "Graphics".into(),
                value: view.system.graphics.clone(),
                ..row
            },
            Item::Licences => PageRow {
                icon: "scroll",
                title: "Licences".into(),
                chevron: true,
                ..row
            },
            Item::Licence(i) => PageRow {
                icon: "scroll",
                title: LICENCES[i].0.into(),
                value: LICENCES[i].1.into(),
                ..row
            },
            Item::Eject => PageRow {
                icon: "usb",
                title: "Eject the stick".into(),
                chevron: true,
                ..row
            },
            Item::Forget => {
                if view.confirm_forget {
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
            Item::Version => PageRow {
                icon: "info",
                title: "Mio".into(),
                value: view.updates.running.clone(),
                ..row
            },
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
            Item::UpdateCheck => PageRow {
                icon: "refresh-cw",
                title: "Check automatically".into(),
                switch: Some(view.prefs.update_check),
                ..row
            },
            Item::UpdateDownload => PageRow {
                icon: "download",
                title: "Download automatically".into(),
                switch: Some(view.prefs.update_download),
                ..row
            },
            Item::UpdatePrevious => PageRow {
                icon: "history",
                title: "Previous version".into(),
                sub: view.updates.previous.clone().unwrap_or_default(),
                button: "Roll back",
                ..row
            },
            Item::UpdateFeed => PageRow {
                icon: "server",
                title: "Update feed".into(),
                value: view.updates.feed.clone(),
                chevron: true,
                ..row
            },
            Item::Update(_) => row,
            Item::DefaultSpeed => PageRow {
                icon: "gauge",
                title: "Default speed".into(),
                value: crate::tune::speed_text(crate::tune::SPEEDS[view.prefs.default_speed]),
                chevron: true,
                ..row
            },
            Item::OpenEpisode => PageRow {
                icon: "history",
                title: "When opening an episode".into(),
                value: view.prefs.open_episode.label().into(),
                chevron: true,
                ..row
            },
            Item::FrameSync => PageRow {
                icon: "film",
                title: "Frame sync".into(),
                value: view.prefs.smoothing.label().into(),
                chevron: true,
                ..row
            },
            Item::Countdown => PageRow {
                icon: "timer",
                title: "Up next countdown".into(),
                value: countdown_text(view.prefs.countdown),
                chevron: true,
                ..row
            },
            Item::AudioLanguage => PageRow {
                icon: "audio-lines",
                title: "Audio language".into(),
                value: language_name(view.prefs.audio_language.as_deref()).into(),
                chevron: true,
                ..row
            },
            Item::SubtitleLanguage => PageRow {
                icon: "captions",
                title: "Subtitle language".into(),
                value: language_name(view.prefs.subtitle_language.as_deref()).into(),
                chevron: true,
                ..row
            },
            Item::LowBatteryThumbs => PageRow {
                icon: "battery-low",
                title: "Seek previews on low battery".into(),
                switch: Some(view.prefs.thumbs_on_low_battery),
                ..row
            },
            Item::AutoSkip => PageRow {
                icon: "chevrons-right",
                title: "Skip openings and endings".into(),
                switch: Some(view.prefs.auto_skip),
                ..row
            },
            Item::AutoplayNext => PageRow {
                icon: "skip-forward",
                title: "Play next episode automatically".into(),
                switch: Some(view.prefs.autoplay_next),
                ..row
            },
            Item::Screen => PageRow {
                icon: "tv",
                title: "Screen".into(),
                value: view.screen.into(),
                ..row
            },
            Item::CheckUpdates | Item::AddRepository => row,
            Item::Extension(i) => match view.extensions.get(i) {
                Some(source) => ext_page::source_row(id, source),
                None => row,
            },
            Item::Repository(i) => match view.repositories.get(i) {
                Some(repo) => ext_page::repository_row(id, repo),
                None => row,
            },
            Item::TorrentMemory => PageRow {
                icon: "memory-stick",
                title: "Memory for torrents".into(),
                value: view.torrents.memory.clone(),
                chevron: true,
                ..row
            },
            Item::TorrentKeepBack => PageRow {
                icon: "rewind",
                title: "Keep for seeking back".into(),
                value: view.torrents.keep_back.clone(),
                chevron: true,
                ..row
            },
            Item::TorrentUpload => PageRow {
                icon: "upload",
                title: "Upload while watching".into(),
                switch: Some(view.torrents.upload),
                ..row
            },
            Item::TorrentUploadLimit => PageRow {
                icon: "gauge",
                title: "Upload limit".into(),
                value: view.torrents.upload_limit.clone(),
                chevron: true,
                ..row
            },
            Item::TorrentHistory => PageRow {
                icon: "history",
                title: "Torrent history".into(),
                value: format!("Last {} shows", mio_store::torrent_history::MAX_SHOWS),
                chevron: true,
                ..row
            },
            Item::TorrentClear => PageRow {
                icon: "trash-2",
                title: "Clear torrent history".into(),
                danger: true,
                ..row
            },
        }
    }
}
