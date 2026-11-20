use mio_system::pad::{Family, PadButton, PadEvent, PadInfo};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::App;
use crate::bluetooth::{GamepadRow, gamepad_rows};
use crate::input::{Input, Key};
use crate::pad::{
    BarButton, HintScene, OskCursor, PadAction, TOAST_BUTTON, bar_buttons, bar_step, browse_action,
    glyph, hints, player_action,
};
use crate::screen::Screen;
use crate::tracks::Menu;
use crate::{Focus, OverlayKind, Pad, PadGlyph, PadHint, Player, RailItem};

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
    shown: Option<(HintScene, Family)>,
    family: Family,
    osk: OskCursor,
    fire: i32,
    bar: Option<BarButton>,
}

impl App {
    pub(super) fn pad_event(&mut self, event: PadEvent) {
        match event {
            PadEvent::Connected(info) => {
                self.pads.connected.push(info);
                self.pads_changed();
            }
            PadEvent::Disconnected(id) => {
                self.pads.connected.retain(|p| p.id != id);
                self.pads_changed();
            }
            PadEvent::Button {
                family,
                button,
                pressed: true,
                ..
            } => self.pad_press(family, button),
            PadEvent::Button { .. } => {}
        }
    }

    fn pads_changed(&mut self) {
        if self.screen == Screen::Settings {
            self.sync_settings();
        }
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
        if self.pads.shown.as_ref() == Some(&(scene.clone(), family)) {
            return;
        }
        let Some(ui) = self.ui() else { return };
        let rows: Vec<PadHint> = hints(&scene)
            .into_iter()
            .map(|hint| PadHint {
                glyphs: ModelRc::new(VecModel::from(
                    hint.buttons
                        .iter()
                        .map(|&b| {
                            let g = glyph(family, b);
                            PadGlyph {
                                text: g.text.into(),
                                shape: g.shape as i32,
                                tone: g.tone as i32,
                                face: g.face,
                            }
                        })
                        .collect::<Vec<_>>(),
                )),
                label: hint.label.as_ref().into(),
            })
            .collect();
        let pad = ui.global::<Pad>();
        pad.set_hints(ModelRc::new(VecModel::from(rows)));
        self.pads.shown = Some((scene, family));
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
        let player = self.screen == Screen::Player && !modal;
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
            Some(PadAction::Home) => self.navigate(RailItem::Home),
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
        self.screen == Screen::Player
            && self.player_bare()
            && self
                .ui()
                .is_some_and(|ui| ui.global::<Player>().get_skip_visible())
    }

    fn pad_field_osk(&mut self) -> bool {
        match self.sheet() {
            OverlayKind::NetworkShare => self.share_pad_osk(),
            OverlayKind::WifiEnterprise => self.eap_pad_osk(),
            OverlayKind::BtPasskey => self.bt_entry_pad_osk(),
            OverlayKind::AddTorrent => self.torrent_pad_osk(),
            OverlayKind::Repository => self.extension_pad_osk(),
            _ => false,
        }
    }

    fn pad_search(&mut self) {
        let typing = match self.screen {
            Screen::Search | Screen::Timezone => true,
            Screen::Wifi => self.net.password_for.is_some(),
            _ => false,
        };
        if !typing {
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
        if let Some(press) = self.pads.osk.press(button) {
            self.pads.fire = self.pads.fire.wrapping_add(1);
            pad.set_osk_press(press.code());
            pad.set_osk_fire(self.pads.fire);
            return;
        }
        pad.set_osk_row(self.pads.osk.row as i32);
        pad.set_osk_col(self.pads.osk.col as i32);
    }
}
