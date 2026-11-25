use std::borrow::Cow;

use mio_system::pad::{Family, PadButton};

use crate::input::{Input, Key};
use crate::screen::Screen;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadAction {
    Key(Input),
    Search,
    Section(bool),
    Quick,
    Home,
    Episode(bool),
    Subtitles,
    Episodes,
    HideOrBack,
}

fn key(key: Key) -> Option<PadAction> {
    Some(PadAction::Key(Input::plain(key)))
}

fn direction(button: PadButton) -> Option<Key> {
    match button {
        PadButton::Up => Some(Key::Up),
        PadButton::Down => Some(Key::Down),
        PadButton::Left => Some(Key::Left),
        PadButton::Right => Some(Key::Right),
        _ => None,
    }
}

pub fn browse_action(button: PadButton) -> Option<PadAction> {
    if let Some(dir) = direction(button) {
        return key(dir);
    }
    match button {
        PadButton::South => key(Key::Enter),
        PadButton::East => key(Key::Escape),
        PadButton::West => key(Key::Menu),
        PadButton::North => Some(PadAction::Search),
        PadButton::Lb => Some(PadAction::Section(false)),
        PadButton::Rb => Some(PadAction::Section(true)),
        PadButton::Lt => key(Key::PageUp),
        PadButton::Rt => key(Key::PageDown),
        PadButton::Start => Some(PadAction::Quick),
        PadButton::Select => Some(PadAction::Home),
        _ => None,
    }
}

pub fn player_action(button: PadButton) -> Option<PadAction> {
    if let Some(dir) = direction(button) {
        return key(dir);
    }
    match button {
        PadButton::South => key(Key::Enter),
        PadButton::East => Some(PadAction::HideOrBack),
        PadButton::West => Some(PadAction::Subtitles),
        PadButton::North => Some(PadAction::Episodes),
        PadButton::Lb => Some(PadAction::Episode(false)),
        PadButton::Rb => Some(PadAction::Episode(true)),
        PadButton::Lt => key(Key::Down),
        PadButton::Rt => key(Key::Up),
        PadButton::Start => Some(PadAction::Quick),
        PadButton::Select => Some(PadAction::Home),
        _ => None,
    }
}

pub fn action_names(button: PadButton) -> (&'static str, &'static str) {
    match button {
        PadButton::South => ("Select", "Play or pause"),
        PadButton::East => ("Back", "Hide"),
        PadButton::West => ("More", "Subtitles"),
        PadButton::North => ("Search", "Episodes"),
        PadButton::Lb => ("Previous section", "Previous episode"),
        PadButton::Rb => ("Next section", "Next episode"),
        PadButton::Lt => ("Page up", "Volume down"),
        PadButton::Rt => ("Page down", "Volume up"),
        PadButton::Start => ("Quick settings", ""),
        PadButton::Select => ("Home", ""),
        PadButton::Up => ("Up", "Volume up"),
        PadButton::Down => ("Down", "Volume down"),
        PadButton::Left => ("Left", "Back 5 s"),
        PadButton::Right => ("Right", "Forward 5 s"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarButton {
    Play,
    Next,
    Volume,
    Speed,
    Sleep,
    Subtitles,
    Audio,
    Episodes,
    Settings,
}

impl BarButton {
    pub fn code(self) -> i32 {
        self as i32
    }
}

pub fn bar_buttons(has_next: bool, has_subs: bool, has_episodes: bool) -> Vec<BarButton> {
    use BarButton as B;
    [
        (B::Play, true),
        (B::Next, has_next),
        (B::Volume, true),
        (B::Speed, true),
        (B::Sleep, true),
        (B::Subtitles, has_subs),
        (B::Audio, true),
        (B::Episodes, has_episodes),
        (B::Settings, true),
    ]
    .into_iter()
    .filter_map(|(b, shown)| shown.then_some(b))
    .collect()
}

pub fn bar_step(buttons: &[BarButton], at: BarButton, right: bool) -> BarButton {
    let Some(i) = buttons.iter().position(|b| *b == at) else {
        return buttons.first().copied().unwrap_or(at);
    };
    let to = if right {
        (i + 1).min(buttons.len() - 1)
    } else {
        i.saturating_sub(1)
    };
    buttons[to]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OskPress {
    Key,
    Backspace,
    Space,
    Close,
    Enter,
}

impl OskPress {
    pub fn code(self) -> i32 {
        self as i32
    }
}

const OSK_ROWS: [usize; 5] = [10, 11, 12, 12, 1];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OskCursor {
    pub row: usize,
    pub col: usize,
    wanted: usize,
    suggestions: usize,
}

impl OskCursor {
    pub fn set_suggestions(&mut self, count: usize) {
        self.suggestions = count;
        if self.row == OSK_ROWS.len() {
            self.go_row(if count == 0 { 0 } else { OSK_ROWS.len() });
        }
    }

    pub fn press(&mut self, button: PadButton) -> Option<OskPress> {
        match button {
            PadButton::Up if self.row == 0 && self.suggestions > 0 => self.go_row(OSK_ROWS.len()),
            PadButton::Up if self.row == OSK_ROWS.len() => {}
            PadButton::Up if self.row > 0 => self.go_row(self.row - 1),
            PadButton::Down if self.row == OSK_ROWS.len() => self.go_row(0),
            PadButton::Down if self.row + 1 < OSK_ROWS.len() => self.go_row(self.row + 1),
            PadButton::Left => self.go_col(self.col.saturating_sub(1)),
            PadButton::Right => self.go_col((self.col + 1).min(self.row_len(self.row) - 1)),
            PadButton::South => return Some(OskPress::Key),
            PadButton::East => return Some(OskPress::Close),
            PadButton::West => return Some(OskPress::Backspace),
            PadButton::North => return Some(OskPress::Space),
            PadButton::Start => return Some(OskPress::Enter),
            _ => {}
        }
        None
    }

    fn go_row(&mut self, row: usize) {
        self.row = row;
        self.col = self.wanted.min(self.row_len(row) - 1);
    }

    fn row_len(&self, row: usize) -> usize {
        OSK_ROWS
            .get(row)
            .copied()
            .unwrap_or(self.suggestions)
            .max(1)
    }

    fn go_col(&mut self, col: usize) {
        self.col = col;
        self.wanted = col;
    }
}

pub const TOAST_BUTTON: PadButton = PadButton::Select;

pub fn toast_shortcut(input: Input, ctrl: bool) -> bool {
    ctrl && input.key == Key::Enter
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HintScene {
    pub screen: Screen,
    pub modal: bool,
    pub keyboard: bool,
    pub player_menu: bool,
    pub toast: Option<String>,
    pub select: &'static str,
    pub options: bool,
    pub back: bool,
    pub paused: bool,
    pub skip: bool,
    pub play_skipped: Option<String>,
    pub bar: bool,
    pub settings: bool,
    pub mapping: bool,
    pub listening: bool,
}

impl HintScene {
    pub fn new(screen: Screen) -> HintScene {
        HintScene {
            screen,
            modal: false,
            keyboard: false,
            player_menu: false,
            toast: None,
            select: "Select",
            options: false,
            back: true,
            paused: false,
            skip: false,
            play_skipped: None,
            bar: false,
            settings: false,
            mapping: false,
            listening: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub buttons: &'static [PadButton],
    pub label: Cow<'static, str>,
}

const fn hint(buttons: &'static [PadButton], label: &'static str) -> Hint {
    Hint {
        buttons,
        label: Cow::Borrowed(label),
    }
}

pub fn hints(scene: &HintScene) -> Vec<Hint> {
    let mut list = scene_hints(scene);
    if let Some(label) = &scene.toast {
        list.retain(|h| !h.buttons.contains(&TOAST_BUTTON));
        list.push(Hint {
            buttons: &[TOAST_BUTTON],
            label: Cow::Owned(label.clone()),
        });
    }
    list
}

fn scene_hints(scene: &HintScene) -> Vec<Hint> {
    if scene.keyboard {
        return vec![
            hint(&[PadButton::South], "Type"),
            hint(&[PadButton::East], "Close"),
            hint(&[PadButton::West], "Delete"),
            hint(&[PadButton::North], "Space"),
        ];
    }
    if scene.modal {
        let mut list = vec![
            hint(&[PadButton::South], "Select"),
            hint(&[PadButton::East], "Cancel"),
        ];
        if scene.settings {
            list.push(hint(&[PadButton::West], "Settings"));
        }
        return list;
    }
    if scene.mapping && scene.listening {
        return Vec::new();
    }
    if scene.mapping {
        return vec![
            hint(&[PadButton::South], "Select"),
            hint(&[PadButton::East], "Back"),
        ];
    }
    match scene.screen {
        Screen::Player if scene.player_menu => vec![
            hint(&[PadButton::South], "Select"),
            hint(&[PadButton::East], "Close"),
        ],
        Screen::Player => player_hints(scene),
        Screen::Onboarding => vec![
            hint(&[PadButton::South], "Select"),
            hint(&[PadButton::East], "Back"),
        ],
        _ => browse_hints(scene),
    }
}

fn player_hints(scene: &HintScene) -> Vec<Hint> {
    let select = if scene.bar {
        "Select"
    } else if scene.skip {
        "Skip"
    } else if scene.paused {
        "Play"
    } else {
        "Pause"
    };
    let west = match &scene.play_skipped {
        Some(label) => Hint {
            buttons: &[PadButton::West],
            label: Cow::Owned(label.clone()),
        },
        None => hint(&[PadButton::West], "Subtitles"),
    };
    vec![
        hint(&[PadButton::South], select),
        hint(&[PadButton::East], "Hide"),
        west,
        hint(&[PadButton::North], "Episodes"),
        hint(&[PadButton::Lb, PadButton::Rb], "Episode"),
        hint(&[PadButton::Lt, PadButton::Rt], "Volume"),
        hint(&[PadButton::Select], "Home"),
    ]
}

fn browse_hints(scene: &HintScene) -> Vec<Hint> {
    let mut list = vec![hint(&[PadButton::South], scene.select)];
    if scene.back {
        list.push(hint(&[PadButton::East], "Back"));
    }
    if scene.options {
        list.push(hint(&[PadButton::West], "More"));
    }
    list.push(hint(&[PadButton::North], "Search"));
    list.push(hint(&[PadButton::Lb, PadButton::Rb], "Switch section"));
    list.push(hint(&[PadButton::Start], "Quick settings"));
    if scene.screen != Screen::Home {
        list.push(hint(&[PadButton::Select], "Home"));
    }
    list
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Text,
    Cross,
    Circle,
    Square,
    Triangle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Green,
    Red,
    Blue,
    Yellow,
    Pink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Glyph {
    pub text: &'static str,
    pub shape: Shape,
    pub tone: Tone,
    pub face: bool,
}

const fn face(text: &'static str, shape: Shape, tone: Tone) -> Glyph {
    Glyph {
        text,
        shape,
        tone,
        face: true,
    }
}

const fn cap(text: &'static str) -> Glyph {
    Glyph {
        text,
        shape: Shape::Text,
        tone: Tone::Plain,
        face: false,
    }
}

pub fn glyph(family: Family, button: PadButton) -> Glyph {
    use PadButton as B;
    match (family, button) {
        (Family::Xbox, B::South) => face("A", Shape::Text, Tone::Green),
        (Family::Xbox, B::East) => face("B", Shape::Text, Tone::Red),
        (Family::Xbox, B::West) => face("X", Shape::Text, Tone::Blue),
        (Family::Xbox, B::North) => face("Y", Shape::Text, Tone::Yellow),
        (Family::PlayStation, B::South) => face("", Shape::Cross, Tone::Blue),
        (Family::PlayStation, B::East) => face("", Shape::Circle, Tone::Red),
        (Family::PlayStation, B::West) => face("", Shape::Square, Tone::Pink),
        (Family::PlayStation, B::North) => face("", Shape::Triangle, Tone::Green),
        (Family::Nintendo, B::South) => face("B", Shape::Text, Tone::Plain),
        (Family::Nintendo, B::East) => face("A", Shape::Text, Tone::Plain),
        (Family::Nintendo, B::West) => face("Y", Shape::Text, Tone::Plain),
        (Family::Nintendo, B::North) => face("X", Shape::Text, Tone::Plain),
        (Family::Xbox, B::Lb) => cap("LB"),
        (Family::Xbox, B::Rb) => cap("RB"),
        (Family::Xbox, B::Lt) => cap("LT"),
        (Family::Xbox, B::Rt) => cap("RT"),
        (Family::Xbox, B::Start) => cap("Menu"),
        (Family::Xbox, B::Select) => cap("View"),
        (Family::PlayStation, B::Lb) => cap("L1"),
        (Family::PlayStation, B::Rb) => cap("R1"),
        (Family::PlayStation, B::Lt) => cap("L2"),
        (Family::PlayStation, B::Rt) => cap("R2"),
        (Family::PlayStation, B::Start) => cap("Options"),
        (Family::PlayStation, B::Select) => cap("Create"),
        (Family::Nintendo, B::Lb) => cap("L"),
        (Family::Nintendo, B::Rb) => cap("R"),
        (Family::Nintendo, B::Lt) => cap("ZL"),
        (Family::Nintendo, B::Rt) => cap("ZR"),
        (Family::Nintendo, B::Start) => cap("+"),
        (Family::Nintendo, B::Select) => cap("\u{2212}"),
        (_, B::Up) => cap("\u{2191}"),
        (_, B::Down) => cap("\u{2193}"),
        (_, B::Left) => cap("\u{2190}"),
        (_, B::Right) => cap("\u{2192}"),
    }
}

pub fn family_name(family: Family) -> &'static str {
    match family {
        Family::Xbox => "Xbox controller",
        Family::PlayStation => "PlayStation controller",
        Family::Nintendo => "Nintendo controller",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn face_buttons_match_the_keyboard_outside_the_player() {
        assert_eq!(browse_action(PadButton::South), key(Key::Enter));
        assert_eq!(browse_action(PadButton::East), key(Key::Escape));
        assert_eq!(browse_action(PadButton::West), key(Key::Menu));
        assert_eq!(browse_action(PadButton::Down), key(Key::Down));
        assert_eq!(browse_action(PadButton::North), Some(PadAction::Search));
        assert_eq!(browse_action(PadButton::Rb), Some(PadAction::Section(true)));
        assert_eq!(browse_action(PadButton::Start), Some(PadAction::Quick));
        assert_eq!(browse_action(PadButton::Select), Some(PadAction::Home));
    }

    #[test]
    fn player_triggers_change_volume_and_view_goes_home() {
        assert_eq!(player_action(PadButton::South), key(Key::Enter));
        assert_eq!(player_action(PadButton::East), Some(PadAction::HideOrBack));
        assert_eq!(player_action(PadButton::Lt), key(Key::Down));
        assert_eq!(player_action(PadButton::Rt), key(Key::Up));
        assert_eq!(
            player_action(PadButton::Lb),
            Some(PadAction::Episode(false))
        );
        assert_eq!(player_action(PadButton::North), Some(PadAction::Episodes));
        assert_eq!(player_action(PadButton::Select), Some(PadAction::Home));
    }

    #[test]
    fn the_control_bar_skips_hidden_buttons_and_stops_at_the_ends() {
        assert_eq!(bar_buttons(true, true, true).len(), 9);
        let some = bar_buttons(false, false, false);
        assert!(!some.contains(&BarButton::Next));
        assert_eq!(bar_step(&some, BarButton::Play, true), BarButton::Volume);
        assert_eq!(bar_step(&some, BarButton::Play, false), BarButton::Play);
        assert_eq!(
            bar_step(&some, BarButton::Settings, true),
            BarButton::Settings
        );
        assert_eq!(bar_step(&some, BarButton::Next, true), BarButton::Play);
    }

    #[test]
    fn osk_cursor_stays_on_the_keys_and_remembers_its_column() {
        let mut c = OskCursor::default();
        c.press(PadButton::Left);
        c.press(PadButton::Up);
        assert_eq!((c.row, c.col), (0, 0));
        for _ in 0..12 {
            c.press(PadButton::Right);
        }
        assert_eq!((c.row, c.col), (0, 9));
        c.press(PadButton::Down);
        c.press(PadButton::Right);
        assert_eq!((c.row, c.col), (1, 10));
        c.press(PadButton::Down);
        c.press(PadButton::Right);
        assert_eq!((c.row, c.col), (2, 11));
        for _ in 0..5 {
            c.press(PadButton::Down);
        }
        assert_eq!((c.row, c.col), (4, 0));
        c.press(PadButton::Up);
        assert_eq!((c.row, c.col), (3, 11));
    }

    #[test]
    fn osk_face_buttons_type_delete_space_and_close() {
        let mut c = OskCursor::default();
        assert_eq!(c.press(PadButton::South), Some(OskPress::Key));
        assert_eq!(c.press(PadButton::West), Some(OskPress::Backspace));
        assert_eq!(c.press(PadButton::North), Some(OskPress::Space));
        assert_eq!(c.press(PadButton::East), Some(OskPress::Close));
        assert_eq!(c.press(PadButton::Down), None);
    }

    #[test]
    fn osk_suggestion_row_is_reachable_and_keeps_focus_in_range() {
        let mut cursor = OskCursor::default();
        cursor.set_suggestions(2);
        cursor.press(PadButton::Up);
        cursor.press(PadButton::Right);
        assert_eq!((cursor.row, cursor.col), (OSK_ROWS.len(), 1));
        cursor.set_suggestions(1);
        assert_eq!((cursor.row, cursor.col), (OSK_ROWS.len(), 0));
        cursor.set_suggestions(0);
        assert_eq!((cursor.row, cursor.col), (0, 1));
    }

    fn labels(scene: &HintScene) -> Vec<String> {
        hints(scene)
            .into_iter()
            .map(|h| h.label.into_owned())
            .collect()
    }

    #[test]
    fn home_hints_follow_the_focused_card() {
        let card = HintScene {
            select: "Play",
            options: true,
            back: false,
            ..HintScene::new(Screen::Home)
        };
        assert_eq!(
            labels(&card),
            ["Play", "More", "Search", "Switch section", "Quick settings"]
        );
        let series = HintScene {
            select: "Open",
            options: false,
            ..card
        };
        assert_eq!(labels(&series)[0], "Open");
        assert!(!labels(&series).iter().any(|l| l == "More"));
    }

    #[test]
    fn other_sections_offer_back_and_home() {
        assert_eq!(
            labels(&HintScene::new(Screen::Settings)),
            [
                "Select",
                "Back",
                "Search",
                "Switch section",
                "Quick settings",
                "Home"
            ]
        );
    }

    #[test]
    fn overlays_take_over_the_hints() {
        let modal = HintScene {
            modal: true,
            ..HintScene::new(Screen::Home)
        };
        assert_eq!(labels(&modal), ["Select", "Cancel"]);
        let tile = HintScene {
            settings: true,
            ..modal.clone()
        };
        assert_eq!(labels(&tile), ["Select", "Cancel", "Settings"]);
        let keyboard = HintScene {
            keyboard: true,
            ..modal
        };
        assert_eq!(labels(&keyboard), ["Type", "Close", "Delete", "Space"]);
        let mapping = HintScene {
            mapping: true,
            ..HintScene::new(Screen::Settings)
        };
        assert_eq!(labels(&mapping), ["Select", "Back"]);
        let listening = HintScene {
            listening: true,
            ..mapping
        };
        assert!(labels(&listening).is_empty());
        let menu = HintScene {
            player_menu: true,
            ..HintScene::new(Screen::Player)
        };
        assert_eq!(labels(&menu), ["Select", "Close"]);
    }

    #[test]
    fn player_hints_follow_pause_skip_and_the_bar() {
        let playing = labels(&HintScene::new(Screen::Player));
        assert_eq!(playing[0], "Pause");
        assert_eq!(playing[1], "Hide");
        assert!(playing.iter().any(|l| l == "Volume"));
        let paused = HintScene {
            paused: true,
            ..HintScene::new(Screen::Player)
        };
        assert_eq!(labels(&paused)[..2], ["Play", "Hide"]);
        let skipped = HintScene {
            play_skipped: Some("Play 6".into()),
            ..HintScene::new(Screen::Player)
        };
        assert_eq!(labels(&skipped)[2], "Play 6");
        assert_eq!(labels(&HintScene::new(Screen::Player))[2], "Subtitles");
        let skip = HintScene {
            skip: true,
            ..HintScene::new(Screen::Player)
        };
        assert_eq!(labels(&skip)[0], "Skip");
        let bar = HintScene { bar: true, ..skip };
        assert_eq!(labels(&bar)[0], "Select");
    }

    #[test]
    fn a_toast_action_takes_the_view_button_and_names_itself() {
        let undo = HintScene {
            toast: Some("Undo".into()),
            ..HintScene::new(Screen::Player)
        };
        let shown = hints(&undo);
        assert_eq!(shown.last().unwrap().label, "Undo");
        assert_eq!(shown.last().unwrap().buttons, [TOAST_BUTTON]);
        assert_eq!(
            shown
                .iter()
                .filter(|h| h.buttons.contains(&TOAST_BUTTON))
                .count(),
            1
        );
        assert!(!labels(&undo).iter().any(|l| l == "Home"));
        let typing = HintScene {
            keyboard: true,
            toast: Some("Yes".into()),
            ..HintScene::new(Screen::Search)
        };
        assert_eq!(labels(&typing), ["Type", "Close", "Delete", "Space", "Yes"]);
    }

    #[test]
    fn ctrl_enter_is_the_toast_shortcut_and_plain_enter_is_not() {
        assert!(toast_shortcut(Input::plain(Key::Enter), true));
        assert!(!toast_shortcut(Input::plain(Key::Enter), false));
        assert!(!toast_shortcut(Input::plain(Key::Char('z')), true));
    }

    #[test]
    fn glyphs_follow_the_pad_family() {
        assert_eq!(glyph(Family::Xbox, PadButton::South).text, "A");
        assert_eq!(
            glyph(Family::PlayStation, PadButton::South).shape,
            Shape::Cross
        );
        assert_eq!(glyph(Family::Nintendo, PadButton::South).text, "B");
        assert_eq!(glyph(Family::Nintendo, PadButton::East).text, "A");
        assert!(!glyph(Family::PlayStation, PadButton::Rb).face);
        assert_eq!(glyph(Family::PlayStation, PadButton::Rb).text, "R1");
    }
}
