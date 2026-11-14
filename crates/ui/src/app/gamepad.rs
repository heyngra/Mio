use mio_system::pad::{Family, PadButton, PadEvent, PadInfo};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{App, playerui};
use crate::pad::{
    BarPopup, HintScene, OskCursor, PadAction, browse_action, family_name, glyph, hints,
    player_action, view_cycle,
};
use crate::screen::Screen;
use crate::tracks::Menu;
use crate::{
    EditSheet, FixMatch, Focus, Overlay, OverlayKind, Pad, PadGlyph, PadHint, Player, RailItem,
};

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

    pub(super) fn gamepad_rows(&self) -> Vec<(String, &'static str)> {
        self.pads
            .connected
            .iter()
            .map(|p| (p.name.clone(), family_name(p.family)))
            .collect()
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
        self.show_focus(true);
        self.pad_act(button);
        self.sync_hints();
    }

    pub(super) fn sync_hints(&mut self) {
        if !self.pads.active {
            return;
        }
        let scene = HintScene {
            screen: self.screen,
            modal: self.modal_open(),
            keyboard: self.osk_open(),
            player_menu: self.view.menu.is_some()
                || self.view.popup.is_some()
                || self.live.sleep.card_open(),
            speed_menu: matches!(self.view.popup, Some(playerui::Popup::Speed(_))),
        };
        let family = self.pads.family;
        if self.pads.shown == Some((scene, family)) {
            return;
        }
        self.pads.shown = Some((scene, family));
        let Some(ui) = self.ui() else { return };
        let rows: Vec<PadHint> = hints(scene)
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
                label: hint.label.into(),
            })
            .collect();
        let pad = ui.global::<Pad>();
        pad.set_hints(ModelRc::new(VecModel::from(rows)));
        pad.set_keyboard(scene.keyboard);
        pad.set_controller(family_name(family).into());
    }

    fn pad_act(&mut self, button: PadButton) {
        if self.osk_open() {
            self.pad_osk(button);
            return;
        }
        if button == PadButton::South && self.pad_field_osk() {
            return;
        }
        let modal = self.modal_open();
        if self.screen == Screen::Player
            && !modal
            && button == PadButton::South
            && self.skip_shown()
        {
            self.skip();
            return;
        }
        let action = if self.screen == Screen::Player && !modal {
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
            Some(PadAction::Speed) => {
                self.poke_overlay(false);
                let open = match self.view.popup {
                    Some(playerui::Popup::Speed(_)) => Some(BarPopup::Speed),
                    Some(playerui::Popup::Sleep(_)) => Some(BarPopup::Sleep),
                    None => None,
                };
                match view_cycle(open) {
                    Some(BarPopup::Speed) => self.toggle_speed_menu(),
                    Some(BarPopup::Sleep) => self.toggle_sleep_menu(),
                    None => self.close_popup(),
                }
            }
        }
    }

    fn skip_shown(&self) -> bool {
        self.view.menu.is_none()
            && self.view.popup.is_none()
            && !self.live.sleep.card_open()
            && self
                .ui()
                .is_some_and(|ui| ui.global::<Player>().get_skip_visible())
    }

    fn pad_field_osk(&mut self) -> bool {
        match self.sheet() {
            OverlayKind::NetworkShare => self.share_pad_osk(),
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
        let Some(ui) = self.ui() else { return false };
        let overlay = ui.global::<Overlay>();
        let edit = ui.global::<EditSheet>();
        let fix = ui.global::<FixMatch>();
        ui.get_osk_visible()
            || overlay.get_open() == OverlayKind::AddTorrent && overlay.get_link_osk()
            || overlay.get_open() == OverlayKind::Repository && overlay.get_repo_osk()
            || overlay.get_open() == OverlayKind::NetworkShare
                && overlay.get_share_osk()
                && !overlay.get_share_trust()
            || edit.get_open() && edit.get_osk()
            || fix.get_open() && fix.get_osk()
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
