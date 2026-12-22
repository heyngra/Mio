use std::collections::HashMap;

use mio_system::pad::{Family, PadButton, PadEvent, PadInfo};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::App;
use crate::bluetooth::{GamepadRow, gamepad_rows};
use crate::input::{Input, Key};
use crate::pad::{
    BarButton, HintScene, OskCursor, PadAction, TOAST_BUTTON, bar_buttons, bar_step, browse_action,
    glyph, hints, player_action,
};
use crate::padmap::{self, BUTTONS, PadMap};
use crate::screen::Screen;
use crate::settings::{PadPage, PadPick};
use crate::tracks::Menu;
use crate::{Focus, OverlayKind, Pad, PadGlyph, PadHint, Player, RailItem, Settings};
use mio_ui_state::screens::Direction;

const SECTIONS: [RailItem; 7] = [
    RailItem::Home,
    RailItem::Search,
    RailItem::Library,
    RailItem::Schedule,
    RailItem::Files,
    RailItem::Torrents,
    RailItem::Settings,
];

#[derive(Default)]
pub(super) struct Gamepads {
    connected: Vec<PadInfo>,
    active: bool,
    shown: Option<(HintScene, Family, PadMap)>,
    family: Family,
    osk: OskCursor,
    fire: i32,
    bar: Option<BarButton>,
    maps: HashMap<String, PadMap>,
    last: Option<u32>,
    listening: Option<usize>,
    held: Vec<PadButton>,
    reset: [bool; 2],
    select: Option<bool>,
    start: Option<bool>,
}

pub(super) fn pad_glyph(g: crate::pad::Glyph) -> PadGlyph {
    PadGlyph {
        text: g.text.into(),
        shape: g.shape as i32,
        tone: g.tone as i32,
        face: g.face,
    }
}

impl App {
    pub(super) fn pad_event(&mut self, event: PadEvent) {
        if self.pads.listening.is_some()
            && (self.screen != Screen::Settings || self.open_pad().is_none())
        {
            self.pads.listening = None;
        }
        if let PadEvent::Button {
            pad,
            button,
            pressed,
            repeat: false,
            ..
        } = event
            && self.screen == Screen::Settings
            && self.open_pad().is_some_and(|p| p.id == pad)
        {
            self.pads.held.retain(|b| *b != button);
            if pressed {
                self.pads.held.push(button);
            }
            self.show_held(self.pads.held.last().copied());
        }
        if let PadEvent::Button {
            pad,
            button,
            pressed,
            ..
        } = event
            && let button @ (PadButton::Start | PadButton::Select) =
                self.pad_map(pad).logical(button)
        {
            self.pads.reset[usize::from(button == PadButton::Select)] = pressed;
            self.reset_screens_held(self.pads.reset == [true; 2]);
        }
        let both = self.pads.reset == [true; 2] && self.screens.heads.len() > 1;
        match event {
            PadEvent::Connected(info) => {
                let key = padmap::key_of(&info);
                let map = padmap::load(&*self.store, &key);
                self.pads.maps.insert(key, map);
                self.pads.connected.push(info);
                self.pads_changed();
            }
            PadEvent::Disconnected(id) => {
                if self.open_pad().is_some_and(|p| p.id == id) {
                    self.close_pad_page();
                }
                let gone = self.pads.connected.iter().position(|p| p.id == id);
                if let (Some(gone), Some(open)) = (gone, self.settings.pad)
                    && gone < open
                {
                    self.settings.pad = Some(open - 1);
                }
                self.pads.connected.retain(|p| p.id != id);
                self.pads.reset = [false; 2];
                self.pads.start = None;
                self.reset_screens_held(false);
                self.pads_changed();
            }
            PadEvent::Button {
                pad,
                family,
                button,
                pressed: true,
                repeat,
            } => {
                if self.pads.listening.is_some() && self.open_pad().is_some_and(|p| p.id == pad) {
                    if !repeat {
                        self.pad_assigned(button);
                    }
                    return;
                }
                let logical = self.pad_map(pad).logical(button);
                if repeat && !logical.repeats() {
                    return;
                }
                self.pads.last = Some(pad);
                if logical == PadButton::Start && self.screens.heads.len() > 1 {
                    self.pads.start = Some(both);
                    if both {
                        self.pads.select = Some(true);
                    }
                    return;
                }
                if self.pad_focus_chord(logical) {
                    if both {
                        self.pads.select = Some(true);
                        self.pads.start = Some(true);
                    }
                    return;
                }
                if false {
                    return;
                }
                if self.screen == Screen::Settings
                    && self.open_pad().is_some_and(|p| p.id == pad)
                    && !matches!(
                        logical,
                        PadButton::Up
                            | PadButton::Down
                            | PadButton::Left
                            | PadButton::Right
                            | PadButton::South
                            | PadButton::East
                    )
                {
                    self.user_active();
                    return;
                }
                self.pad_press(family, logical);
            }
            PadEvent::Button {
                pad,
                family,
                button,
                pressed: false,
                ..
            } => {
                let logical = self.pad_map(pad).logical(button);
                let held = match logical {
                    PadButton::Select => self.pads.select.take(),
                    PadButton::Start => self.pads.start.take(),
                    _ => None,
                };
                if held == Some(false) {
                    self.pad_press(family, logical);
                }
            }
        }
    }

    fn pad_focus_chord(&mut self, button: PadButton) -> bool {
        if self.screens.heads.len() < 2 {
            self.pads.select = None;
            return false;
        }
        if button == PadButton::Select {
            self.pads.select = Some(false);
            return true;
        }
        let direction = match button {
            PadButton::Left => Direction::Left,
            PadButton::Right => Direction::Right,
            PadButton::Up => Direction::Up,
            PadButton::Down => Direction::Down,
            _ => return false,
        };
        if self.screens.areas.others.is_empty() {
            return false;
        }
        let Some(used) = &mut self.pads.select else {
            return false;
        };
        *used = true;
        self.move_focus(direction);
        true
    }

    fn pads_changed(&mut self) {
        if self.screen == Screen::Settings {
            self.sync_settings();
        }
    }

    fn pad_map(&self, id: u32) -> PadMap {
        self.pads
            .connected
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| self.pads.maps.get(&padmap::key_of(p)).copied())
            .unwrap_or_default()
    }

    fn open_pad(&self) -> Option<&PadInfo> {
        self.pads.connected.get(self.settings.pad?)
    }

    pub(super) fn pad_page(&self) -> Option<PadPage> {
        let index = self.settings.pad?;
        let info = self.pads.connected.get(index)?;
        let name = self
            .gamepad_rows()
            .get(index)
            .map_or_else(|| info.name.clone(), |r| r.name.clone());
        Some(PadPage {
            name,
            family: info.family,
            map: self.pad_map(info.id),
            listening: self.pads.listening,
        })
    }

    pub(super) fn pad_pick(&mut self, pick: PadPick) {
        match pick {
            PadPick::Open(index) => {
                self.pads.listening = None;
                self.settings.open_pad(Some(index));
            }
            PadPick::Button(index) => {
                let logical = self
                    .open_pad()
                    .map(|p| self.pad_map(p.id).logical(BUTTONS[index]))
                    .map(padmap::index);
                self.pads.listening = logical.filter(|l| self.pads.listening != Some(*l));
            }
            PadPick::Reset => {
                self.pads.listening = None;
                self.save_pad_map(PadMap::default());
            }
        }
        self.sync_settings();
        self.sync_hints();
    }

    fn pad_assigned(&mut self, physical: PadButton) {
        let Some(index) = self.pads.listening.take() else {
            return;
        };
        let Some(id) = self.open_pad().map(|p| p.id) else {
            return;
        };
        let mut map = self.pad_map(id);
        map.assign(BUTTONS[index], physical);
        self.save_pad_map(map);
        self.settings.focus_pad_button(padmap::index(physical));
        self.user_active();
        self.sync_settings();
        self.sync_hints();
    }

    fn save_pad_map(&mut self, map: PadMap) {
        let Some(key) = self.open_pad().map(padmap::key_of) else {
            return;
        };
        padmap::save(&*self.store, &key, &map);
        self.pads.maps.insert(key, map);
        self.pads.shown = None;
    }

    pub(super) fn pad_listening(&self) -> bool {
        self.pads.listening.is_some()
    }

    pub(super) fn stop_pad_listening(&mut self) {
        self.pads.listening = None;
        self.sync_settings();
        self.sync_hints();
    }

    fn show_held(&self, button: Option<PadButton>) {
        if let Some(ui) = self.ui() {
            ui.global::<Settings>()
                .set_pad_held(button.map_or(-1, |b| crate::pad_art::slot(b) as i32));
        }
    }

    pub(super) fn close_pad_page(&mut self) {
        self.pads.held.clear();
        self.show_held(None);
        self.pads.listening = None;
        self.settings.open_pad(None);
        self.sync_settings();
    }

    pub(super) fn gamepad_rows(&self) -> Vec<GamepadRow> {
        gamepad_rows(&self.pads.connected, self.bt_snapshot())
    }

    pub(super) fn show_focus(&mut self, pad: bool) {
        self.pads.active = pad;
        if let Some(ui) = self.ui() {
            ui.global::<Focus>().set_visible(true);
            ui.global::<Pad>().set_active(pad);
        }
    }

    pub(super) fn hide_focus(&mut self) {
        self.pads.active = false;
        if let Some(ui) = self.ui() {
            ui.global::<Focus>().set_visible(false);
            ui.global::<Pad>().set_active(false);
        }
    }

    fn pad_press(&mut self, family: Family, button: PadButton) {
        self.user_active();
        if self.ignore_input {
            return;
        }
        self.pads.family = family;
        self.hide_cursor();
        self.show_focus(true);
        self.pad_act(button);
        self.sync_hints();
    }

    fn hide_cursor(&self) {
        use slint::winit_030::WinitWindowAccessor;
        let Some(ui) = self.ui() else { return };
        let window = ui.window();
        window.with_winit_window(|w| w.set_cursor_visible(false));
        window.dispatch_event(slint::platform::WindowEvent::PointerExited);
    }

    pub(super) fn sync_hints(&mut self) {
        if !self.pads.active {
            return;
        }
        let scene = self.hint_scene();
        let family = self.pads.family;
        let map = self
            .pads
            .last
            .map(|id| self.pad_map(id))
            .unwrap_or_default();
        if self.pads.shown.as_ref() == Some(&(scene.clone(), family, map)) {
            return;
        }
        let Some(ui) = self.ui() else { return };
        let rows: Vec<PadHint> = hints(&scene)
            .into_iter()
            .map(|hint| PadHint {
                glyphs: ModelRc::new(VecModel::from(
                    hint.buttons
                        .iter()
                        .map(|&b| pad_glyph(glyph(family, map.physical(b))))
                        .collect::<Vec<_>>(),
                )),
                label: hint.label.as_ref().into(),
            })
            .collect();
        let pad = ui.global::<Pad>();
        pad.set_hints(ModelRc::new(VecModel::from(rows)));
        self.pads.shown = Some((scene, family, map));
    }

    fn hint_scene(&self) -> HintScene {
        let mut scene = HintScene::new(self.screen);
        scene.modal = self.modal_open();
        scene.settings = self.focused_tile_has_page();
        scene.keyboard = self.osk_open();
        scene.player_menu = !self.player_bare();
        scene.toast = self
            .overlays
            .action_toast()
            .and_then(|s| s.toast.action.as_ref())
            .map(|(label, _)| label.clone());
        scene.paused = self.live.state.paused;
        scene.skip = self.skip_shown();
        scene.play_skipped = self.skipped_label();
        scene.bar = self.pads.bar.is_some();
        scene.mapping = self.screen == Screen::Settings && self.open_pad().is_some();
        scene.listening = scene.mapping && self.pads.listening.is_some();
        match self.screen {
            Screen::Home => {
                let (row, col) = (self.home.nav.row(), self.home.nav.col());
                scene.select = self.home.select_label(row, col);
                scene.options = self.home.has_options(row, col);
                scene.back = self.home.history || !self.search.query.is_empty() || self.esc_quits;
            }
            Screen::Library => {
                let view = &self.library_view;
                let grid = view.focus == crate::library::Focus::Grid
                    && view.selected() < view.visible.len();
                scene.select = if grid { "Open" } else { "Select" };
                scene.options = grid;
            }
            Screen::Browser => scene.options = self.files_has_options(),
            _ => {}
        }
        scene
    }

    fn player_bare(&self) -> bool {
        self.view.menu.is_none() && self.view.popup.is_none() && !self.live.sleep.card_open()
    }

    fn pad_act(&mut self, button: PadButton) {
        if button == TOAST_BUTTON && self.toast_shortcut() {
            return;
        }
        if self.osk_open() {
            self.pad_osk(button);
            return;
        }
        if button == PadButton::South && self.pad_field_osk() {
            return;
        }
        let modal = self.modal_open();
        let player = self.player_input() && !modal;
        if player && self.player_bare() {
            if self.pad_bar(button) {
                return;
            }
            if button == PadButton::South && self.skip_shown() {
                self.skip();
                return;
            }
            if button == PadButton::West && self.skipped_label().is_some() {
                self.play_skipped();
                return;
            }
        }
        let action = if player {
            player_action(button)
        } else {
            browse_action(button)
        };
        match action {
            None => {}
            Some(PadAction::Key(input)) => self.dispatch(input),
            Some(PadAction::Quick) if modal => {
                if self.sheet() == OverlayKind::Quick {
                    self.close_sheet();
                }
            }
            Some(_) if modal => {}
            Some(PadAction::Quick) => self.open_status_sheet(OverlayKind::Quick),
            Some(PadAction::Search) => self.pad_search(),
            Some(PadAction::Section(next)) => self.step_section(next),
            Some(PadAction::Home) => {
                if !self.pad_opens_remote() {
                    self.navigate(RailItem::Home);
                }
            }
            Some(PadAction::Episode(next)) => {
                self.poke_overlay(false);
                if next {
                    self.play_next();
                } else {
                    self.play_previous();
                }
            }
            Some(PadAction::Subtitles) => {
                self.poke_overlay(false);
                self.toggle_menu(Menu::Subs);
            }
            Some(PadAction::Episodes) => {
                self.poke_overlay(false);
                self.toggle_menu(Menu::Episodes);
            }
            Some(PadAction::HideOrBack) => {
                if self.player_bare() && self.view.overlay_shown {
                    self.hide_overlay();
                } else {
                    self.dispatch(Input::plain(Key::Escape));
                }
            }
        }
    }

    fn bar_list(&self) -> Vec<BarButton> {
        let Some(ui) = self.ui() else {
            return Vec::new();
        };
        let p = ui.global::<Player>();
        bar_buttons(p.get_has_next(), p.get_has_subs(), p.get_has_episodes())
    }

    fn pad_bar(&mut self, button: PadButton) -> bool {
        let shown = self.view.overlay_shown;
        if !shown {
            self.pads.bar = None;
        }
        match (self.pads.bar, button) {
            (Some(at), PadButton::South) => {
                self.press_bar(at);
                return true;
            }
            (Some(at), PadButton::Left | PadButton::Right) => {
                let list = self.bar_list();
                self.pads.bar = Some(bar_step(&list, at, button == PadButton::Right));
            }
            (Some(_), PadButton::Up) => self.pads.bar = None,
            (Some(_), PadButton::Down) => {}
            (None, PadButton::Down) if shown => self.pads.bar = self.bar_list().first().copied(),
            (None, PadButton::Up | PadButton::Down) => {}
            _ => return false,
        }
        self.poke_overlay(true);
        self.sync_bar();
        true
    }

    fn press_bar(&mut self, at: BarButton) {
        if !self.bar_list().contains(&at) {
            self.pads.bar = None;
            self.sync_bar();
            return;
        }
        self.poke_overlay(true);
        match at {
            BarButton::Play => self.toggle_pause(),
            BarButton::Next => self.play_next(),
            BarButton::Volume => self.open_status_sheet(OverlayKind::Sound),
            BarButton::Speed => self.toggle_speed_menu(),
            BarButton::Sleep => self.toggle_sleep_menu(),
            BarButton::Subtitles => self.toggle_menu(Menu::Subs),
            BarButton::Audio => self.toggle_menu(Menu::Audio),
            BarButton::Episodes => self.toggle_menu(Menu::Episodes),
            BarButton::Settings => self.toggle_menu(Menu::Video),
        }
    }

    pub(super) fn reset_bar(&mut self) {
        if self.pads.bar.take().is_some() {
            self.sync_bar();
        }
    }

    fn sync_bar(&self) {
        if let Some(ui) = self.ui() {
            ui.global::<Player>()
                .set_bar_focus(self.pads.bar.map_or(-1, BarButton::code));
        }
    }

    fn skip_shown(&self) -> bool {
        self.watching()
            && self.player_bare()
            && self
                .ui()
                .is_some_and(|ui| ui.global::<Player>().get_skip_visible())
    }

    fn pad_field_osk(&mut self) -> bool {
        match self.sheet() {
            OverlayKind::NetworkShare => self.share_pad_osk(),
            OverlayKind::WifiEnterprise => self.eap_pad_osk(),
            OverlayKind::Pppoe => self.pppoe_pad_osk(),
            OverlayKind::BtPasskey => self.bt_entry_pad_osk(),
            OverlayKind::AddTorrent => self.torrent_pad_osk(),
            OverlayKind::Repository => self.extension_pad_osk(),
            _ => false,
        }
    }

    fn pad_search(&mut self) {
        if self.password_card() {
            self.net.pw_typing = true;
            self.net.pw_osk = true;
            self.show_screen();
            return;
        }
        if !matches!(self.screen, Screen::Search | Screen::Timezone) {
            self.navigate(RailItem::Search);
            if self.screen != Screen::Search {
                return;
            }
        }
        self.search.typing = true;
        self.search.osk = true;
        self.show_screen();
    }

    fn step_section(&mut self, next: bool) {
        let at = SECTIONS
            .iter()
            .position(|s| *s == self.rail_item())
            .unwrap_or(0);
        let n = SECTIONS.len();
        let to = if next { at + 1 } else { at + n - 1 } % n;
        self.navigate(SECTIONS[to]);
    }

    fn osk_open(&self) -> bool {
        self.ui()
            .is_some_and(|ui| ui.get_osk_visible() || ui.get_sheet_keyboard())
    }

    fn pad_osk(&mut self, button: PadButton) {
        let Some(ui) = self.ui() else { return };
        let pad = ui.global::<Pad>();
        let suggestions = if self.screen == Screen::Search && !ui.get_sheet_keyboard() {
            ui.global::<crate::Browse>()
                .get_search_suggestions()
                .row_count()
        } else {
            0
        };
        self.pads.osk.set_suggestions(suggestions);
        let press = self.pads.osk.press(button);
        pad.set_osk_row(self.pads.osk.row as i32);
        pad.set_osk_col(self.pads.osk.col as i32);
        if let Some(press) = press {
            self.pads.fire = self.pads.fire.wrapping_add(1);
            pad.set_osk_press(press.code());
            pad.set_osk_fire(self.pads.fire);
        }
    }
}
