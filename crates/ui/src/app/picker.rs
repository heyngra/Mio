use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{App, with_app};
use crate::Picker;
use crate::input::{Input, Key};
use crate::nav::ListNav;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pick {
    Search(usize),
    LibraryGenre,
    ScheduleSort,
    TorrentMemory,
    TorrentKeepBack,
    TorrentUploadLimit,
    TorrentMagnet,
    DeviceButton(usize),
    DeviceDelay,
    Setting(crate::settings::Item),
    VpnProfile(usize),
    VpnScope,
    BtPad(usize),
    ScreenRole,
    ScreenSize,
    ScreenRate,
    RemoteSpeed,
    RemoteSleep,
}

pub(super) struct PickerState {
    pick: Pick,
    items: Vec<String>,
    nav: ListNav,
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Picker>();
    g.on_picked(|i| {
        with_app(move |app| app.picker_picked(i as usize));
    });
    g.on_close(|| {
        with_app(App::close_picker);
    });
}

impl App {
    pub(super) fn open_picker(
        &mut self,
        pick: Pick,
        title: &str,
        items: Vec<String>,
        start: usize,
    ) {
        let mut nav = ListNav::new(items.len());
        nav.select(start);
        self.modals.picker = Some(PickerState { pick, items, nav });
        if let Some(ui) = self.ui() {
            let g = ui.global::<Picker>();
            g.set_title(title.into());
            g.set_current(-1);
            g.set_anchor(-1);
            g.set_anchor_w(0.0);
        }
        self.sync_picker();
    }

    pub(super) fn open_picker_at(
        &mut self,
        pick: Pick,
        title: &str,
        items: Vec<String>,
        current: usize,
    ) {
        self.open_picker(pick, title, items, current);
        if let Some(ui) = self.ui() {
            let g = ui.global::<Picker>();
            g.set_current(current as i32);
            if self.screen == super::Screen::Settings && self.settings.in_page {
                g.set_anchor(self.settings.nav.index() as i32);
            }
        }
    }

    fn sync_picker(&self) {
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<Picker>();
        let Some(picker) = &self.modals.picker else {
            g.set_open(false);
            return;
        };
        g.set_items(ModelRc::new(VecModel::from(
            picker
                .items
                .iter()
                .map(|i| SharedString::from(i.as_str()))
                .collect::<Vec<_>>(),
        )));
        g.set_focused(picker.nav.index() as i32);
        g.set_open(true);
    }

    pub(super) fn close_picker(&mut self) {
        self.modals.picker = None;
        self.sync_picker();
    }

    fn picker_picked(&mut self, index: usize) {
        let Some(picker) = self.modals.picker.take() else {
            return;
        };
        self.sync_picker();
        let Some(value) = picker.items.get(index) else {
            return;
        };
        match picker.pick {
            Pick::Search(chip) => self.search_facet_picked(chip, value),
            Pick::LibraryGenre => self.library_genre_picked(value),
            Pick::ScheduleSort => self.schedule_sort_picked(index),
            Pick::TorrentMemory | Pick::TorrentKeepBack | Pick::TorrentUploadLimit => {
                self.torrent_setting_picked(picker.pick, index);
            }
            Pick::TorrentMagnet => self.torrent_magnet_picked(index),
            Pick::Setting(item) => self.setting_chosen(item, index),
            Pick::DeviceButton(button) => self.bt_device_button_chosen(button, index),
            Pick::DeviceDelay => self.bt_device_delay_chosen(index),
            Pick::VpnProfile(profile) => self.vpn_profile_picked(profile, index),
            Pick::VpnScope => self.vpn_scope_picked(index),
            Pick::BtPad(pad) => self.bt_pad_picked(pad, index),
            Pick::ScreenRole => self.screen_role_chosen(index),
            Pick::ScreenSize => self.screen_size_chosen(index),
            Pick::ScreenRate => self.screen_rate_chosen(index),
            Pick::RemoteSpeed => self.speed_pick(index),
            Pick::RemoteSleep => self.sleep_pick(index),
        }
    }

    pub(super) fn input_picker(&mut self, input: Input) -> bool {
        let Some(picker) = &mut self.modals.picker else {
            return false;
        };
        match input.key {
            Key::Enter | Key::Space => {
                let index = picker.nav.index();
                self.picker_picked(index);
            }
            Key::Escape | Key::Backspace => self.close_picker(),
            _ => {
                if picker.nav.apply(input) {
                    self.sync_picker();
                }
            }
        }
        true
    }
}
