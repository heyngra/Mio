use std::sync::atomic::Ordering;

use mio_system::timezone;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, TimerMode, VecModel};

use super::{App, with_app};
use crate::icons;
use crate::input::{Input, Key};
use crate::screen::{Action, Screen};
use crate::settings::{Adjusted, Category, PageGroup, PageRow, SettingsView};
use crate::theme::Theme;
use crate::wifi_screen::{Adapter, NetAction};
use crate::{Settings, SettingsGroupData, SettingsPageKind, SettingsRowData};

impl App {
    pub(super) fn settings_slider(&mut self, id: usize, fraction: f32) {
        match self.settings.item_at(id) {
            Some(crate::settings::Item::Volume) => {
                self.set_volume_fraction(fraction);
            }
            Some(crate::settings::Item::Brightness) => self.set_brightness_fraction(fraction),
            _ => {}
        }
    }

    pub(super) fn apply_look(&mut self) {
        mio_anilist::set_title_language(self.prefs.titles);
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
        let hz = f64::from_bits(self.live.display_hz.load(Ordering::Acquire));
        let panel = self.panel_info();
        if hz.is_nan() {
            panel
        } else {
            format!("{panel} · {hz:.0} Hz")
        }
    }

    pub(super) fn panel_info(&self) -> String {
        let Some(ui) = self.ui() else {
            return String::new();
        };
        let size = ui.window().size();
        format!("{} × {}", size.width, size.height)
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
            Key::Enter | Key::Space => {
                let action = self.activate(index);
                if action.is_some() {
                    return action;
                }
                None
            }
            Key::Left | Key::Right => {
                let delta = if input.key == Key::Right { 1 } else { -1 };
                match self.settings.adjust(index, delta, &mut self.prefs) {
                    Adjusted::Prefs => {
                        self.apply_prefs_to_player();
                        self.apply_look();
                        self.save_prefs();
                    }
                    Adjusted::Brightness(step) => self.step_brightness(step),
                    Adjusted::Nothing => {
                        if input.key == Key::Left {
                            self.settings.in_page = false;
                        }
                    }
                }
                None
            }
            Key::Escape | Key::Backspace => {
                self.settings.in_page = false;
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
        let panel_info = self.panel_info();
        let wifi_note = if self.net.off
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
        let bluetooth = self.bt_view();
        let dev_paired: Vec<String> = self.devlink.paired.iter().map(|p| p.name.clone()).collect();
        let view = SettingsView {
            prefs: &self.prefs,
            folders,
            data: self.data,
            brightness: self.brightness_now(),
            confirm_forget: self.settings.confirm_forget,
            layout: &layout,
            timezone: &timezone::current(),
            screen: &screen_info,
            panel: &panel_info,
            scale: self.scale.effective(),
            networks: &self.net.list.networks,
            wifi_note: &wifi_note,
            wired: self.net.wired,
            extensions: &self.ext.sources,
            repositories: &self.ext.repositories,
            checking: self.ext.checking,
            torrents: self.torrents_view(),
            outputs: &outputs,
            output_extra: &output_extra,
            bluetooth: &bluetooth,
            wifi_radio: (cfg!(target_os = "linux") && self.net.status != "No Wi-Fi")
                .then_some(!self.net.off),
            pause_on_disconnect: self.sound.pause_on_disconnect(),
            developer: self.developer,
            dev_paired: &dev_paired,
            remote_control: self.devlink.control,
            primary: &self.accounts_primary_name(),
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
        settings.set_cards(page.cards);
        settings.set_note(page.note.as_str().into());
        let wifi = page
            .groups
            .iter()
            .find_map(|g| g.switch.filter(|_| g.title.is_empty()));
        settings.set_wifi_switch(wifi.map_or(0, |(_, on)| if on { 2 } else { 1 }));
        settings.set_wifi_id(wifi.map_or(-1, |(id, _)| id as i32));
        let groups: Vec<SettingsGroupData> = page.groups.iter().map(to_group).collect();
        if !update_groups(&settings.get_groups(), &groups) {
            settings.set_groups(ModelRc::new(VecModel::from(groups)));
        }
        settings.set_key_stop(key_stop);
        settings.set_nav_focused(!self.settings.in_page);
        settings.set_checking(page.checking);
        settings.set_anilist(self.account_data(mio_accounts::Provider::Anilist));
        settings.set_mal(self.account_data(mio_accounts::Provider::Mal));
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
            Some(NetAction::AskPassword(network)) => {
                self.screen = Screen::Wifi;
                self.net.password_for = Some(network);
                self.net.show_password = false;
                self.net.list.error = None;
                self.search.query.clear();
                self.search.typing = true;
                self.search.osk = true;
                self.choices.osk_kept = true;
                self.show_screen();
            }
            None => {}
        }
    }
}

pub(super) fn to_group(group: &PageGroup) -> SettingsGroupData {
    let rows: Vec<SettingsRowData> = group.rows.iter().map(to_row).collect();
    SettingsGroupData {
        title: group.title.as_str().into(),
        big: group.title.chars().any(char::is_lowercase),
        detail: group.detail.as_str().into(),
        switch_state: match group.switch {
            None => 0,
            Some((_, false)) => 1,
            Some((_, true)) => 2,
        },
        switch_id: group.switch.map_or(-1, |(id, _)| id as i32),
        rows: ModelRc::new(VecModel::from(rows)),
    }
}

fn page_kind(cat: Category) -> SettingsPageKind {
    match cat {
        Category::Appearance => SettingsPageKind::Appearance,
        Category::Network => SettingsPageKind::Network,
        Category::Torrents => SettingsPageKind::Torrents,
        Category::Extensions => SettingsPageKind::Extensions,
        Category::Accounts => SettingsPageKind::Accounts,
        Category::Updates => SettingsPageKind::Updates,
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
        tag: SharedString::new(),
        tag_kind: SharedString::new(),
        value: SharedString::new(),
        trailing_icon: if lock {
            icons::icon("lock")
        } else {
            Image::default()
        },
        trailing_icon_spin: false,
        chevron: false,
        checked: chosen,
        action_icon: Image::default(),
        button_text: SharedString::new(),
        button_opacity: 1.0,
        switch_state: 0,
        slider_on: false,
        slider: 0.0,
        divider: true,
        danger: false,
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
        checked: false,
        action_icon: icons::icon(row.action_icon),
        button_text: SharedString::new(),
        button_opacity: 1.0,
        slider_on: row.slider.is_some(),
        slider: row.slider.unwrap_or(0.0),
        switch_state: match row.switch {
            None => 0,
            Some(_) if row.locked => 3,
            Some(false) => 1,
            Some(true) => 2,
        },
        divider: row.divider,
        danger: row.danger,
    }
}

fn update_groups(old: &ModelRc<SettingsGroupData>, new: &[SettingsGroupData]) -> bool {
    let same_shape = old.row_count() == new.len()
        && old.iter().zip(new).all(|(o, n)| {
            o.title == n.title
                && o.detail == n.detail
                && o.switch_state == n.switch_state
                && o.rows.row_count() == n.rows.row_count()
        });
    if !same_shape {
        return false;
    }
    for (o, n) in old.iter().zip(new) {
        for (i, row) in n.rows.iter().enumerate() {
            if o.rows.row_data(i).as_ref() != Some(&row) {
                o.rows.set_row_data(i, row);
            }
        }
    }
    true
}
