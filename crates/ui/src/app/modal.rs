use super::App;
use super::{cardmenu, libmenu, picker};
use crate::input::Input;

#[derive(Default)]
pub(super) struct Modals {
    pub(super) card_menu: Option<cardmenu::MenuState>,
    pub(super) library_menu: Option<libmenu::MenuState>,
    pub(super) picker: Option<picker::PickerState>,
    pub(super) status_facet: Option<usize>,
    pub(super) sheet_focus: usize,
}

#[derive(Clone, Copy)]
enum Layer {
    Dialog,
    Picker,
    StatusFacet,
    ListMenu,
    Edit,
    CardMenu,
    LibraryMenu,
    Sheet,
}

const PRIORITY: [Layer; 8] = [
    Layer::Dialog,
    Layer::Picker,
    Layer::StatusFacet,
    Layer::ListMenu,
    Layer::Edit,
    Layer::CardMenu,
    Layer::LibraryMenu,
    Layer::Sheet,
];

impl App {
    pub(super) fn input_modals(&mut self, input: Input) -> bool {
        PRIORITY.into_iter().any(|layer| match layer {
            Layer::Dialog => self.input_modal(input),
            Layer::Picker => self.input_picker(input),
            Layer::StatusFacet => self.input_status_facet(input),
            Layer::ListMenu => self.input_list_menu(input),
            Layer::Edit => self.input_edit(input),
            Layer::CardMenu => self.input_card_menu(input),
            Layer::LibraryMenu => self.input_library_menu(input),
            Layer::Sheet => self.input_sheet(input),
        })
    }
}
