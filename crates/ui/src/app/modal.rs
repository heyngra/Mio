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
enum Layer {
    Dialog,
    Picker,
    Notes,
    StatusFacet,
    ListMenu,
    Edit,
    CardMenu,
    LibraryMenu,
    Fix,
    Sheet,
}

const PRIORITY: [Layer; 10] = [
    Layer::Dialog,
    Layer::Picker,
    Layer::Notes,
    Layer::StatusFacet,
    Layer::ListMenu,
    Layer::Edit,
    Layer::CardMenu,
    Layer::LibraryMenu,
    Layer::Fix,
    Layer::Sheet,
];

impl App {
    pub(super) fn input_modals(&mut self, input: Input) -> bool {
        PRIORITY.into_iter().any(|layer| match layer {
            Layer::Dialog => self.input_modal(input),
            Layer::Picker => self.input_picker(input),
            Layer::Notes => self.input_release_notes(input),
            Layer::StatusFacet => self.input_status_facet(input),
            Layer::ListMenu => self.input_list_menu(input),
            Layer::Edit => self.input_edit(input),
            Layer::CardMenu => self.input_card_menu(input),
            Layer::LibraryMenu => self.input_library_menu(input),
            Layer::Fix => self.input_fix(input),
            Layer::Sheet => self.input_sheet(input),
        })
    }
}
