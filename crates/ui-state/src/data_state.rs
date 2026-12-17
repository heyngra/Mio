#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataState {
    Desktop,
    Stick,
    Ventoy,
    NoRoom,
    Full,
    Removed,
    Ejected,
    Failed,
}

impl DataState {
    pub fn on_stick(self) -> bool {
        matches!(self, DataState::Stick | DataState::Full)
    }

    pub fn saving(self) -> bool {
        matches!(self, DataState::Desktop | DataState::Stick)
    }

    pub fn notice(self) -> &'static str {
        match self {
            DataState::Desktop | DataState::Stick => "",
            DataState::Ventoy => "Running from Ventoy without saving.",
            DataState::NoRoom => "No room on the stick. Nothing is saved.",
            DataState::Full => "The stick is full. Nothing new is saved.",
            DataState::Removed => "Stick removed. Nothing is saved.",
            DataState::Ejected => "Stick ejected. Nothing is saved.",
            DataState::Failed => "Could not open the saved data. Nothing is saved.",
        }
    }

    pub(super) fn summary(self) -> &'static str {
        match self {
            DataState::Desktop | DataState::Stick => "",
            DataState::Ventoy => "Not saved (Ventoy)",
            DataState::NoRoom => "Not saved (no room on the stick)",
            DataState::Full => "Not saved (the stick is full)",
            DataState::Removed => "Not saved (stick removed)",
            DataState::Ejected => "Not saved (stick ejected)",
            DataState::Failed => "Not saved (could not open the data)",
        }
    }
}
