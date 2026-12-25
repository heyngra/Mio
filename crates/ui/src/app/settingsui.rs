use std::sync::atomic::Ordering;

use mio_anilist::ArtKind;
use mio_system::timezone;
use slint::{ComponentHandle, Image, Model, ModelRc, TimerMode, VecModel};

use super::picker::Pick;
use super::{App, with_app};
use crate::icons;
use crate::input::{Input, Key};
use crate::screen::{Action, Screen};
use crate::settings::{Adjusted, Category, Item, PageGroup, PageRow, SettingsView};
use crate::theme::Theme;
use crate::tune::{SUB_COLORS, SubBack};
use crate::wifi_screen::{Adapter, NetAction};
use crate::{Settings, SettingsGroupData, SettingsPageKind, SettingsRowData};

impl App {
    pub(super) fn prefs_changed(&mut self) {
        let titles_changed = mio_anilist::title_language() != self.prefs.titles;
        self.apply_prefs_to_player();
        self.apply_look();
        self.apply_night_light(true);
        if let Err(e) = mio_system::set_natural_scroll(self.prefs.natural_scroll) {
            eprintln!("mio: cannot apply touchpad natural scrolling: {e:#}");
        }
        self.store.set_sharing(self.prefs.share_cache);
        self.save_prefs();
        if titles_changed {
            self.rebuild_library();
            self.rebuild_home();
        }
    }

    pub(super) fn settings_slider(&mut self, id: usize, fraction: f32) {
        match self.settings.item_at(id) {
            Some(crate::settings::Item::Volume) => {
                self.set_volume_fraction(fraction);
            }
            Some(crate::settings::Item::Brightness) => self.set_brightness_fraction(fraction),
            Some(Item::DevVolume) => self.set_bt_device_volume(fraction),
            Some(Item::SubSize) => {
                self.prefs.set_sub_size_fraction(fraction);
                self.sub_defaults_changed();
            }
            Some(Item::SubPosition) => {
                self.prefs.set_sub_pos_fraction(fraction);
                self.sub_defaults_changed();
            }
            Some(Item::NightWarmth) => {
                self.prefs.night.set_warmth_fraction(fraction);
                self.night_light_changed(false);
            }
            _ => {}
        }
    }

    fn leave_settings_page(&mut self) {
        if self.pad_listening() {
            self.stop_pad_listening();
        } else if self.settings.pad.is_some() {
            self.close_pad_page();
        } else if self.settings.device.is_some() {
            self.close_bt_device();
        } else {
            self.settings.in_page = false;
        }
    }

    pub(super) fn settings_swatch(&mut self, id: usize, index: usize) {
        if self.settings.item_at(id) == Some(Item::SubColor) && index < SUB_COLORS.len() {
            self.select(id);
            self.prefs.sub_color = index;
            self.sub_defaults_changed();
        }
    }

    fn sub_defaults_changed(&mut self) {
        self.save_prefs_soon();
        self.sync_settings();
    }

    pub(super) fn open_setting_choices(&mut self, item: Item) {
        if let Some(c) = crate::settings::choices(item, &self.prefs) {
            self.open_picker_at(Pick::Setting(item), c.title, c.labels, c.current);
        }
    }

    pub(super) fn setting_chosen(&mut self, item: Item, index: usize) {
        let channel = self.prefs.update_channel;
        crate::settings::choose(item, index, &mut self.prefs);
        self.apply_prefs_to_player();
        self.apply_night_light(true);
        if let Err(e) = mio_system::set_natural_scroll(self.prefs.natural_scroll) {
            eprintln!("mio: cannot apply touchpad natural scrolling: {e:#}");
        }
        self.save_prefs();
        if item == Item::HiddenShows {
            self.rebuild_library();
        }
        if self.prefs.update_channel != channel {
            self.update_channel_changed();
        }
        self.sync_settings();
    }

    pub(super) fn apply_look(&mut self) {
        mio_anilist::set_title_language(self.prefs.titles);
        if mio_ui_state::fmt::clock_24h() != self.prefs.clock_24h {
            mio_ui_state::fmt::set_clock_24h(self.prefs.clock_24h);
            self.sync_status();
        }
        let Some(ui) = self.ui() else { return };
        let theme = ui.global::<crate::Theme>();
        theme.set_palette(crate::theme::palette(self.prefs.theme));
        theme.set_reduce_motion(self.prefs.reduce_motion);
        let swatches: Vec<crate::ThemeSwatch> = Theme::ALL
            .iter()
            .map(|t| {
                let p = crate::theme::palette(*t);
                crate::ThemeSwatch {
                    name: t.name().into(),
                    bg: p.bg,
                    surface: p.surface,
                    surface_2: p.surface_2,
                    accent: p.accent,
                    on_accent: p.on_accent,
                    on: *t == self.prefs.theme,
                }
            })
            .collect();
        theme.set_swatches(slint::ModelRc::new(slint::VecModel::from(swatches)));
        if !self.scale.env_forced() {
            self.scale.set_pick(self.prefs.scale);
            super::set_scale(&ui.as_weak(), self.scale.effective());
        }
    }

    pub(super) fn screen_info(&self) -> String {
        let hz = self
            .main_screen_hz()
            .unwrap_or_else(|| f64::from_bits(self.live.display_hz.load(Ordering::Acquire)));
        let panel = self.panel_info();
        if hz.is_nan() {
            panel
        } else {
            format!("{panel}, {hz:.0} Hz")
        }
    }

    pub(super) fn panel_info(&self) -> String {
        if let Some((width, height)) = self.main_screen_size() {
            return format!("{width} × {height}");
        }
        let Some(ui) = self.ui() else {
            return String::new();
        };
        let size = ui.window().size();
        format!("{} × {}", size.width, size.height)
    }

    fn load_system_info(&mut self) {
        let category = self.settings.category();
        if !matches!(category, Category::About | Category::Storage) {
            self.system_info.0 = None;
            return;
        }
        if self.system_info.0 == Some(category) {
            return;
        }
        self.system_info.0 = Some(category);
        let data = self.store.data_dir();
        let stick = self.stick.as_ref().map(|s| s.mount.clone());
        std::thread::spawn(move || {
            let info = read_system_info(data.as_deref(), stick.as_deref());
            super::post(move |app| {
                if app.system_info.0 == Some(category) && app.system_info.1 != info {
                    app.system_info.1 = info;
                    app.show_screen();
                }
            });
        });
    }

    pub(super) fn clear_cache(&mut self) {
        if self.meta.cache_clearing {
            return;
        }
        let previous = self.meta.data.take_service();
        let epoch = self.meta.cache_epoch.wrapping_add(1);
        self.meta = super::metaui::MetaUi::new(crate::meta::Meta::default());
        self.meta.cache_epoch = epoch;
        self.meta.cache_clearing = true;
        self.search_timer.stop();
        self.search.anilist = Default::default();
        self.schedule.clear_metadata();
        self.clear_show_metadata();
        self.resplit();
        self.rebuild_home();
        self.show_screen();
        let store = self.store.clone();
        std::thread::spawn(move || {
            if let Some(previous) = previous {
                previous.retire_cache();
            }
            let cleared = mio_anilist::clear_cache(store.as_ref());
            let service = super::metaui::MetaUi::start_service(store, epoch);
            super::post(move |app| {
                if app.meta.cache_epoch != epoch {
                    return;
                }
                app.meta.cache_clearing = false;
                app.meta.data = crate::meta::Meta::new(service);
                app.meta.data.set_overrides(crate::rematch::overrides(
                    app.store
                        .settings_with_prefix(crate::rematch::PREFIX)
                        .unwrap_or_default(),
                ));
                app.meta.data.lookup(&app.scanned);
                app.resplit();
                app.keep_meta_fresh();
                app.meta.lists_token = 0;
                app.search.anilist = Default::default();
                app.schedule.clear_metadata();
                app.system_info.0 = None;
                if let Err(error) = cleared {
                    eprintln!("mio: cannot clear the metadata cache: {error:#}");
                    app.push_toast(crate::overlays::Toast::new(
                        crate::overlays::Kind::Warn,
                        "database",
                        "Couldn't clear all saved metadata",
                    ));
                }
                app.rebuild_home();
                app.show_screen();
            });
        });
    }

    pub(super) fn input_settings(&mut self, input: Input) -> Option<Action> {
        if !self.settings.in_page {
            return match input.key {
                Key::Up | Key::Down | Key::Home | Key::End | Key::PageUp | Key::PageDown => {
                    if self.settings.cat.apply(input) {
                        let at = self.settings.cat.index();
                        self.settings.select_category(at);
                    }
                    None
                }
                Key::Right | Key::Enter | Key::Space => {
                    self.settings.in_page = true;
                    None
                }
                Key::Escape | Key::Backspace | Key::Left => Some(Action::Back),
                _ => None,
            };
        }
        if matches!(input.key, Key::Escape | Key::Backspace | Key::Left)
            && (self.settings.close_licences() || self.close_partitions())
        {
            return None;
        }
        if self.settings.pad_step(input.key) || self.input_screen_map(input) {
            return None;
        }
        if self.settings.nav.apply(input) {
            self.settings.confirm_forget = false;
            return None;
        }
        let index = self.settings.nav.index();
        match input.key {
            Key::Space
                if matches!(
                    self.settings.item_at(index),
                    Some(crate::settings::Item::Extension(_))
                ) =>
            {
                self.toggle_extension_row(index);
                None
            }
            Key::Enter | Key::Space => self.activate(index),
            Key::Left | Key::Right => {
                let delta = if input.key == Key::Right { 1 } else { -1 };
                match self.settings.adjust(index, delta, &mut self.prefs) {
                    Adjusted::Prefs => self.prefs_changed(),
                    Adjusted::Brightness(step) => self.step_brightness(step),
                    Adjusted::Device(pick, delta) => self.bt_device_adjust(pick, delta),
                    Adjusted::Toggle => return self.activate(index),
                    Adjusted::Kept => {}
                    Adjusted::Nothing => {
                        if input.key == Key::Left {
                            self.leave_settings_page();
                        }
                    }
                }
                None
            }
            Key::Escape | Key::Backspace => {
                self.leave_settings_page();
                None
            }
            _ => None,
        }
    }

    pub(super) fn theme_rows(&self) -> Vec<crate::rows::Row> {
        Theme::ALL
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let row = crate::rows::Row::new(i, t.name()).icon("palette");
                if *t == self.prefs.theme {
                    row.marker(crate::rows::Marker::Accent).trailing("Current")
                } else {
                    row
                }
            })
            .collect()
    }

    pub(super) fn pick_theme(&mut self, index: usize) {
        if let Some(theme) = Theme::ALL.get(index) {
            self.prefs.theme = *theme;
            self.apply_look();
            self.save_prefs();
        }
    }

    pub(super) fn input_theme(&mut self, input: Input) -> Option<Action> {
        if self.choices.theme_nav.apply(input) {
            let at = self.choices.theme_nav.index();
            self.pick_theme(at);
            return None;
        }
        match input.key {
            Key::Enter | Key::Space | Key::Escape | Key::Backspace => {
                Some(if self.onboarding.is_some() {
                    Action::OnboardingNext
                } else {
                    Action::Back
                })
            }
            _ => None,
        }
    }

    pub(super) fn cat_clicked(&mut self, index: usize) {
        if self.ignore_input || self.screen != crate::screen::Screen::Settings {
            return;
        }
        self.settings.select_category(index);
        self.settings.in_page = true;
        self.show_screen();
    }

    pub(super) fn sync_settings(&mut self) {
        let Some(ui) = self.ui() else { return };
        let layout = self.layout_name();
        let screen_info = self.screen_info();
        let wifi_note = if let Some(error) = &self.net.list.error {
            error.clone()
        } else if self.net.off
            || (self.net.list.adapter == Adapter::Ready
                && self.net.list.busy.is_none()
                && !self.net.list.networks.is_empty())
        {
            String::new()
        } else {
            self.net.list.note()
        };
        let folders = self.store.folders().map_or(0, |f| f.len());
        let outputs: Vec<mio_system::audio::Output> =
            self.sound.visible().into_iter().cloned().collect();
        let output_extra: Vec<crate::settings::OutputExtra> = outputs
            .iter()
            .map(|o| {
                let address = super::bluetooth::address_of_output(&o.id);
                crate::settings::OutputExtra {
                    icon: super::sound::output_icon(o),
                    value: address
                        .as_deref()
                        .and_then(|a| self.bt_battery(a))
                        .map_or_else(String::new, |b| format!("{b}%")),
                    forget: address.is_some(),
                }
            })
            .collect();
        if matches!(self.settings.category(), Category::Sound | Category::Input) {
            self.check_bt_firmware();
        }
        if self.settings.category() == Category::Updates {
            self.releases_viewed();
        }
        self.bt_discovery();
        let bluetooth = self.bt_view();
        let pads = self.pads_view();
        let dev_paired: Vec<String> = self.devlink.paired.iter().map(|p| p.name.clone()).collect();
        let updates = self.updates_view();
        let vpn = self.vpn_view();
        let pppoe = self.pppoe_view();
        let gamepads = self.gamepad_rows();
        let pad_page = self.pad_page();
        let screens = self.screens_view();
        let partitions = self.partitions_view();
        let view = SettingsView {
            prefs: &self.prefs,
            folders,
            data: self.data,
            brightness: self.brightness_now(),
            layout: &layout,
            timezone: &timezone::current(),
            screen: &screen_info,
            scale: self.scale.effective(),
            scale_cap: self.scale.cap(),
            networks: &self.net.list.networks,
            link: self.net.link,
            wired: self.net.wired,
            extensions: &self.ext.sources,
            repositories: &self.ext.repositories,
            checking: self.ext.checking,
            torrents: self.torrents_view(),
            outputs: &outputs,
            output_extra: &output_extra,
            bluetooth: &bluetooth,
            wifi_radio: (cfg!(target_os = "linux")
                && self.net.status != super::system::NetStatus::NoWifi)
                .then_some(!self.net.off),
            pause_on_disconnect: self.sound.pause_on_disconnect(),
            developer: self.developer,
            developer_pending: self.developer_pending,
            dev_paired: &dev_paired,
            remote_control: self.devlink.control,
            primary: &self.accounts_primary_name(),
            system: &self.system_info.1,
            updates: &updates,
            vpn: &vpn,
            pppoe: &pppoe,
            gamepads: &gamepads,
            pads: &pads,
            pad_page: pad_page.as_ref(),
            mal: self
                .accounts
                .list
                .get(mio_accounts::Provider::Mal)
                .is_some(),
            screens: screens.as_ref(),
            partitions_allowed: self.partitions_allowed,
            partitions: partitions.as_ref(),
        };
        let page = self.settings.page(&view);
        let key_stop = if self.settings.in_page {
            self.settings.nav.index() as i32
        } else {
            -1
        };
        let settings = ui.global::<Settings>();
        settings.set_page(self.settings.cat.index() as i32);
        settings.set_kind(page_kind(self.settings.category()));
        settings.set_heading(self.settings.category().title().into());
        let device = page.device.as_ref();
        settings.set_device_name(device.map_or_else(Default::default, |d| d.name.as_str().into()));
        settings.set_device_connected(device.is_some_and(|d| d.connected));
        settings.set_device_battery(
            device
                .and_then(|d| d.battery)
                .map_or_else(Default::default, |b| format!("{b}%").into()),
        );
        sync_pad(&settings, page.pad.as_ref());
        settings.set_cards(page.cards);
        self.sync_partitions(&page);
        settings.set_theme_id(page.theme as i32);
        let rows = page.screens.as_ref().zip(screens.as_ref());
        settings.set_screens(rows.is_some());
        if let Some((rows, view)) = rows {
            settings.set_screen_map_id(rows.map as i32);
            settings.set_screen_identify_id(rows.identify as i32);
            settings.set_screen_name(view.name.as_str().into());
            settings.set_screen_mode(view.mode.as_str().into());
            let list = close(rows.rows.iter().map(to_row).collect());
            settings.set_screen_rows(crate::models::reuse(&settings.get_screen_rows(), list));
            self.sync_screen_map(&settings);
        }
        settings.set_note(wifi_note.into());
        let wifi = page
            .groups
            .iter()
            .find_map(|g| g.switch.filter(|_| g.title.is_empty()));
        settings.set_wifi_switch(wifi.map_or(0, |(_, on)| if on { 2 } else { 1 }));
        settings.set_wifi_id(wifi.map_or(-1, |(id, _)| id as i32));
        sync_groups(
            settings.get_groups(),
            &page.groups,
            &self.meta.data,
            |groups| {
                settings.set_groups(groups);
            },
        );
        settings.set_key_stop(key_stop);
        settings.set_nav_focused(!self.settings.in_page);
        settings.set_checking(page.checking);
        self.set_update_card(page.update.as_ref());
        self.sync_update_badge();
        let still = if self.settings.category() == Category::Subtitles {
            self.sub_still()
        } else {
            Image::default()
        };
        settings.set_sub_look(sub_look(&self.prefs, still));
        settings.set_anilist(self.account_data(mio_accounts::Provider::Anilist));
        settings.set_mal(self.account_data(mio_accounts::Provider::Mal));
        self.load_system_info();
        if self.wifi_live() && !self.net.timer.running() {
            self.wifi_refresh();
            self.net
                .timer
                .start(TimerMode::Repeated, super::system::WIFI_REFRESH, || {
                    with_app(App::wifi_refresh);
                });
        }
    }

    pub(super) fn settings_row(&mut self, id: usize) {
        if self.ignore_input || !matches!(self.screen, Screen::Settings | Screen::ExtensionSource) {
            return;
        }
        if matches!(
            self.settings.item_at(id),
            Some(crate::settings::Item::Repository(_))
        ) {
            return;
        }
        self.select(id);
        let action = self.activate(id);
        self.after_action(action);
    }

    pub(super) fn settings_network(&mut self, index: usize) {
        match self.net.list.activate(index) {
            Some(NetAction::Connect(network)) => self.connect_network(network, None),
            Some(NetAction::Disconnect) => self.disconnect_network(),
            Some(NetAction::Enterprise(network)) => self.open_eap_form(network, None),
            Some(NetAction::AskPassword(network)) => {
                self.screen = Screen::Wifi;
                self.ask_wifi_password(network);
                self.show_screen();
            }
            None => {}
        }
    }
}

fn read_system_info(
    data: Option<&std::path::Path>,
    stick: Option<&std::path::Path>,
) -> crate::settings::SystemInfo {
    use mio_system::machine;
    use mio_util::fmt::human_size;
    let m = machine::machine();
    let space = stick.and_then(machine::space).filter(|s| s.total > 0);
    let saved = data.map(|d| machine::dir_size(d, ""));
    let other = space
        .map(|s| s.used)
        .zip(saved)
        .map_or(0, |(used, saved)| used.saturating_sub(saved));
    crate::settings::SystemInfo {
        model: m.model.unwrap_or_default(),
        processor: m.processor.unwrap_or_default(),
        memory: m.memory.map_or_else(String::new, human_size),
        graphics: m.graphics.unwrap_or_default(),
        stick_other: if other >= 1 << 20 {
            format!("Other data {}", human_size(other))
        } else {
            String::new()
        },
        stick: space.map(|s| {
            (
                format!("{} free of {}", human_size(s.free), human_size(s.total)),
                1.0 - s.free as f32 / s.total as f32,
            )
        }),
        saved: saved.map_or_else(String::new, human_size),
        cache: data.map_or_else(String::new, |d| {
            human_size(machine::dir_size(&d.join("cache"), "al-"))
        }),
    }
}

pub(super) fn sync_groups(
    current: ModelRc<SettingsGroupData>,
    groups: &[PageGroup],
    meta: &crate::meta::Meta,
    set: impl FnOnce(ModelRc<SettingsGroupData>),
) {
    let groups = groups
        .iter()
        .enumerate()
        .map(|(i, group)| {
            let old_rows = current
                .row_data(i)
                .filter(|old| old.title.as_str() == group.title)
                .map_or_else(ModelRc::default, |old| old.rows);
            let rows = group
                .rows
                .iter()
                .map(|row| SettingsRowData {
                    picture: meta.image(&row.picture, ArtKind::Icon),
                    ..to_row(row)
                })
                .collect();
            SettingsGroupData {
                title: group.title.as_str().into(),
                big: group.title.chars().any(char::is_lowercase),
                detail: group.detail.as_str().into(),
                switch_state: group.switch.map_or(0, |(_, on)| if on { 2 } else { 1 }),
                switch_id: group.switch.map_or(-1, |(id, _)| id as i32),
                rows: crate::models::reuse(&old_rows, rows),
            }
        })
        .collect();
    crate::models::sync(current, groups, set);
}

fn sync_pad(settings: &Settings, diagram: Option<&crate::settings::PadDiagram>) {
    let Some(d) = diagram else {
        if settings.get_pad_family() >= 0 {
            settings.set_pad_family(-1);
            settings.set_pad_callouts(ModelRc::default());
            settings.set_pad_shapes(ModelRc::default());
            settings.set_pad_marks(ModelRc::default());
            settings.set_pad_listening(false);
            settings.set_pad_held(-1);
        }
        return;
    };
    let family = match d.family {
        mio_system::pad::Family::Xbox => 0,
        mio_system::pad::Family::PlayStation => 1,
        mio_system::pad::Family::Nintendo => 2,
    };
    if settings.get_pad_family() != family {
        let art = crate::pad_art::art(d.family);
        let shapes: Vec<crate::PadShape> = art
            .shapes
            .into_iter()
            .map(|s| crate::PadShape {
                commands: s.commands.into(),
                ink: s.ink.code(),
                slot: s.slot.map_or(-1, |i| i as i32),
            })
            .collect();
        let marks: Vec<crate::PadMark> = art
            .labels
            .into_iter()
            .map(|l| crate::PadMark {
                x: l.x,
                y: l.y,
                text: l.text.into(),
                size: l.size,
                slot: l.slot as i32,
            })
            .collect();
        settings.set_pad_shapes(ModelRc::new(VecModel::from(shapes)));
        settings.set_pad_marks(ModelRc::new(VecModel::from(marks)));
        settings.set_pad_family(family);
    }
    let callouts: Vec<crate::PadCallout> = d
        .callouts
        .iter()
        .map(|c| crate::PadCallout {
            glyph: super::gamepad::pad_glyph(c.glyph),
            label: c.label.into(),
            sub: c.sub.into(),
            moved: c.moved,
            listening: c.listening,
            id: c.id as i32,
        })
        .collect();
    let old = settings.get_pad_callouts();
    if old.row_count() != callouts.len() || old.iter().zip(&callouts).any(|(a, b)| a != *b) {
        settings.set_pad_callouts(ModelRc::new(VecModel::from(callouts)));
    }
    settings.set_pad_listening(d.listening);
}

fn page_kind(cat: Category) -> SettingsPageKind {
    match cat {
        Category::Appearance => SettingsPageKind::Appearance,
        Category::Network => SettingsPageKind::Network,
        Category::Torrents => SettingsPageKind::Torrents,
        Category::Extensions => SettingsPageKind::Extensions,
        Category::Accounts => SettingsPageKind::Accounts,
        Category::Updates => SettingsPageKind::Updates,
        Category::Subtitles => SettingsPageKind::Subtitles,
        _ => SettingsPageKind::Generic,
    }
}

pub(super) fn choice(
    index: usize,
    icon: &str,
    title: &str,
    sub: &str,
    chosen: bool,
    lock: bool,
) -> SettingsRowData {
    SettingsRowData {
        id: index as i32,
        icon: icons::icon(icon),
        accent: chosen,
        title: title.into(),
        sub: sub.into(),
        trailing_icon: if lock {
            icons::icon("lock")
        } else {
            Image::default()
        },
        checked: chosen,
        button_opacity: 1.0,
        divider: true,
        ..SettingsRowData::default()
    }
}

pub(super) fn close(mut rows: Vec<SettingsRowData>) -> Vec<SettingsRowData> {
    if let Some(last) = rows.last_mut() {
        last.divider = false;
    }
    rows
}

pub(super) fn to_row(row: &PageRow) -> SettingsRowData {
    SettingsRowData {
        id: row.id as i32,
        icon: icons::icon(row.icon),
        accent: row.accent,
        title: row.title.as_str().into(),
        sub: row.sub.as_str().into(),
        tag: row.tag.as_str().into(),
        tag_kind: row.tag_kind.into(),
        value: row.value.as_str().into(),
        trailing_icon: icons::icon(row.trailing_icon),
        trailing_icon_spin: icons::spins(row.trailing_icon),
        chevron: row.chevron,
        action_icon: icons::icon(row.action_icon),
        button_text: row.button.into(),
        button_icon: icons::icon(row.button_icon),
        button_opacity: 1.0,
        slider_on: row.slider.is_some(),
        slider: row.slider.unwrap_or(0.0),
        swatches: if row.swatches {
            SUBTITLE_SWATCHES.with(Clone::clone)
        } else {
            ModelRc::default()
        },
        swatch: row.swatch as i32,
        bar_on: row.bar.is_some(),
        bar: row.bar.unwrap_or(0.0),
        switch_state: match row.switch {
            None => 0,
            Some(_) if row.locked => 3,
            Some(false) => 1,
            Some(true) => 2,
        },
        divider: row.divider,
        danger: row.danger,
        disabled: row.locked && row.switch.is_none(),
        ..SettingsRowData::default()
    }
}

thread_local! {
    static SUBTITLE_SWATCHES: ModelRc<slint::Color> =
        ModelRc::new(VecModel::from(SUB_COLORS.map(rgb).to_vec()));
}

fn rgb(c: u32) -> slint::Color {
    slint::Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn sub_look(prefs: &crate::settings::Prefs, still: Image) -> crate::SubtitleLook {
    crate::SubtitleLook {
        still,
        color: rgb(SUB_COLORS[prefs.sub_color]),
        size: prefs.sub_size_fraction(),
        raise: prefs.sub_pos_fraction(),
        back: SubBack::ALL
            .iter()
            .position(|b| *b == prefs.sub_back)
            .unwrap_or(0) as i32,
    }
}
