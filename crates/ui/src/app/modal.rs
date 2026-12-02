use slint::ComponentHandle;

use super::App;
use super::{cardmenu, fixmatch, libmenu, picker};
use crate::input::Input;

#[derive(Default)]
pub(super) struct Modals {
    pub(super) card_menu: Option<cardmenu::MenuState>,
    pub(super) library_menu: Option<libmenu::MenuState>,
    pub(super) picker: Option<picker::PickerState>,
    pub(super) status_facet: Option<usize>,
    pub(super) sheet_focus: usize,
    pub(super) fix: Option<fixmatch::FixState>,
    pub(super) fix_timer: slint::Timer,
}

#[derive(Clone, Copy)]
pub(super) enum Layer {
    Dialog,
    Picker,
    Notes,
    StatusFacet,
    ListMenu,
    Edit,
    CardMenu,
    LibraryMenu,
    Fix,
    Sheet(crate::OverlayKind),
}

impl App {
    pub(super) fn modal_layer(&self) -> Option<Layer> {
        Some(if self.overlays.has_modal() {
            Layer::Dialog
        } else if self.modals.picker.is_some() {
            Layer::Picker
        } else if self
            .ui()
            .is_some_and(|ui| ui.global::<crate::Notes>().get_open())
        {
            Layer::Notes
        } else if self.modals.status_facet.is_some() {
            Layer::StatusFacet
        } else if self.accounts.menu.is_some() {
            Layer::ListMenu
        } else if self.accounts.edit.is_some() {
            Layer::Edit
        } else if self.modals.card_menu.is_some() {
            Layer::CardMenu
        } else if self.modals.library_menu.is_some() {
            Layer::LibraryMenu
        } else if self.modals.fix.is_some() {
            Layer::Fix
        } else {
            let sheet = self.sheet();
            if sheet == crate::OverlayKind::None {
                return None;
            }
            Layer::Sheet(sheet)
        })
    }

    pub(super) fn modal_open(&self) -> bool {
        self.modal_layer().is_some()
    }

    pub(super) fn input_modals(&mut self, input: Input) -> bool {
        match self.modal_layer() {
            Some(Layer::Dialog) => self.input_modal(input),
            Some(Layer::Picker) => self.input_picker(input),
            Some(Layer::Notes) => self.input_release_notes(input),
            Some(Layer::StatusFacet) => self.input_status_facet(input),
            Some(Layer::ListMenu) => self.input_list_menu(input),
            Some(Layer::Edit) => self.input_edit(input),
            Some(Layer::CardMenu) => self.input_card_menu(input),
            Some(Layer::LibraryMenu) => self.input_library_menu(input),
            Some(Layer::Fix) => self.input_fix(input),
            Some(Layer::Sheet(_)) => self.input_sheet(input),
            None => false,
        }
    }
}
