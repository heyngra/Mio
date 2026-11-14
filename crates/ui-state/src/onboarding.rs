use crate::input::Key;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Welcome,
    Layout,
    Wifi,
    Time,
    Theme,
    Accounts,
    Sources,
    Library,
    Player,
}

const ORDER: [Step; 9] = [
    Step::Welcome,
    Step::Layout,
    Step::Wifi,
    Step::Time,
    Step::Theme,
    Step::Accounts,
    Step::Sources,
    Step::Library,
    Step::Player,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Start,
    Layout,
    Zone,
    Titles(usize),
    Field,
    Add,
    Repo(usize),
    Everything,
    Chosen,
    Row(usize),
    Option(usize),
    Back,
    Skip,
    Next,
}

impl Stop {
    pub fn is_nav(self) -> bool {
        matches!(self, Stop::Back | Stop::Skip | Stop::Next)
    }
}

pub const PLAYER_OPTIONS: usize = 4;

pub const ONBOARDED: &str = "onboarded";
pub const STEP: &str = "onboarding_step";

pub fn start_step(onboarded: bool, saved: Option<&str>) -> Option<Step> {
    if onboarded {
        return None;
    }
    Some(
        ORDER
            .into_iter()
            .find(|s| Some(saved_name(*s)) == saved)
            .unwrap_or(Step::Welcome),
    )
}

fn shown(step: Step, wifi_needed: bool) -> bool {
    step != Step::Wifi || wifi_needed
}

pub fn steps(wifi_needed: bool) -> Vec<Step> {
    ORDER
        .into_iter()
        .filter(|s| *s != Step::Welcome && shown(*s, wifi_needed))
        .collect()
}

pub fn next(step: Step, wifi_needed: bool) -> Option<Step> {
    ORDER
        .into_iter()
        .skip_while(|s| *s != step)
        .skip(1)
        .find(|s| shown(*s, wifi_needed))
}

pub fn previous(step: Step, wifi_needed: bool) -> Option<Step> {
    ORDER
        .into_iter()
        .rev()
        .skip_while(|s| *s != step)
        .skip(1)
        .find(|s| shown(*s, wifi_needed))
}

pub fn is_last(step: Step) -> bool {
    ORDER.last() == Some(&step)
}

pub fn stops(step: Step, items: usize) -> Vec<Stop> {
    let mut stops = match step {
        Step::Welcome => return vec![Stop::Start, Stop::Layout],
        Step::Layout | Step::Wifi | Step::Theme | Step::Accounts => return Vec::new(),
        Step::Time => vec![
            Stop::Zone,
            Stop::Titles(0),
            Stop::Titles(1),
            Stop::Titles(2),
        ],
        Step::Sources => [Stop::Field, Stop::Add]
            .into_iter()
            .chain((0..items).map(Stop::Repo))
            .collect(),
        Step::Library => [Stop::Everything, Stop::Chosen]
            .into_iter()
            .chain((0..items).map(Stop::Row))
            .collect(),
        Step::Player => (0..PLAYER_OPTIONS).map(Stop::Option).collect(),
    };
    stops.push(Stop::Back);
    if !is_last(step) {
        stops.push(Stop::Skip);
    }
    stops.push(Stop::Next);
    stops
}

pub fn first_stop(step: Step) -> Option<Stop> {
    match step {
        Step::Welcome => Some(Stop::Start),
        Step::Layout | Step::Wifi | Step::Theme | Step::Accounts => None,
        _ => Some(Stop::Next),
    }
}

pub fn move_focus(stops: &[Stop], at: Option<Stop>, delta: isize) -> Option<Stop> {
    let from = at.and_then(|s| stops.iter().position(|x| *x == s))?;
    let to = (from as isize + delta).clamp(0, stops.len() as isize - 1) as usize;
    stops.get(to).copied()
}

pub fn move_sources(stops: &[Stop], at: Option<Stop>, key: Key) -> Option<Stop> {
    let repos = stops.iter().filter(|s| matches!(s, Stop::Repo(_))).count();
    let below_field = if repos > 0 { Stop::Repo(0) } else { Stop::Next };
    let above_nav = repos.checked_sub(1).map_or(Stop::Field, Stop::Repo);
    let to = match (at?, key) {
        (Stop::Field, Key::Right) => Stop::Add,
        (Stop::Add, Key::Left) => Stop::Field,
        (Stop::Field | Stop::Add, Key::Down) => below_field,
        (Stop::Repo(0), Key::Up) => Stop::Field,
        (Stop::Repo(i), Key::Up) => Stop::Repo(i - 1),
        (Stop::Repo(i), Key::Down) if i + 1 < repos => Stop::Repo(i + 1),
        (Stop::Repo(_), Key::Down) => Stop::Next,
        (nav, Key::Up) if nav.is_nav() => above_nav,
        (nav, Key::Left | Key::Right) if nav.is_nav() => {
            let row: Vec<Stop> = stops.iter().copied().filter(|s| s.is_nav()).collect();
            let delta = if key == Key::Left { -1 } else { 1 };
            return move_focus(&row, Some(nav), delta);
        }
        (stay, _) => stay,
    };
    Some(to)
}

pub fn label(step: Step) -> &'static str {
    match step {
        Step::Welcome => "Welcome",
        Step::Layout => "Keyboard",
        Step::Wifi => "Wi-Fi",
        Step::Time => "Time and titles",
        Step::Theme => "Theme",
        Step::Accounts => "Accounts",
        Step::Sources => "Sources",
        Step::Library => "Library",
        Step::Player => "Player",
    }
}

pub fn saved_name(step: Step) -> &'static str {
    match step {
        Step::Welcome => "welcome",
        Step::Layout => "layout",
        Step::Wifi => "wifi",
        Step::Time => "time",
        Step::Theme => "theme",
        Step::Accounts => "accounts",
        Step::Sources => "sources",
        Step::Library => "library",
        Step::Player => "player",
    }
}

pub const LANGUAGES: [(&str, &str); 12] = [
    ("ja", "Japanese"),
    ("en", "English"),
    ("es", "Spanish"),
    ("pt", "Portuguese"),
    ("fr", "French"),
    ("de", "German"),
    ("it", "Italian"),
    ("ru", "Russian"),
    ("ko", "Korean"),
    ("zh", "Chinese"),
    ("ar", "Arabic"),
    ("pl", "Polish"),
];

pub fn language_name(code: Option<&str>) -> &'static str {
    LANGUAGES
        .iter()
        .find(|(c, _)| Some(*c) == code)
        .map_or("File default", |(_, name)| name)
}

pub fn next_language(code: Option<&str>) -> Option<String> {
    let at = LANGUAGES.iter().position(|(c, _)| Some(*c) == code);
    let next = at.map_or(0, |i| i + 1);
    LANGUAGES.get(next).map(|(c, _)| (*c).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_machine_starts_with_the_welcome() {
        assert_eq!(start_step(false, None), Some(Step::Welcome));
        assert_eq!(start_step(false, Some("garbage")), Some(Step::Welcome));
    }

    #[test]
    fn a_restart_resumes_where_it_stopped() {
        assert_eq!(start_step(false, Some("wifi")), Some(Step::Wifi));
        assert_eq!(start_step(false, Some("layout")), Some(Step::Layout));
        assert_eq!(start_step(false, Some("library")), Some(Step::Library));
    }

    #[test]
    fn a_finished_machine_skips_it() {
        assert_eq!(start_step(true, None), None);
        assert_eq!(start_step(true, Some("wifi")), None);
    }

    #[test]
    fn the_steps_come_in_the_agreed_order() {
        assert_eq!(
            steps(true),
            [
                Step::Layout,
                Step::Wifi,
                Step::Time,
                Step::Theme,
                Step::Accounts,
                Step::Sources,
                Step::Library,
                Step::Player
            ]
        );
        assert_eq!(steps(false).len(), 7);
        assert!(!steps(false).contains(&Step::Wifi));
    }

    #[test]
    fn next_walks_the_steps_and_skips_wifi_when_wired() {
        assert_eq!(next(Step::Welcome, true), Some(Step::Layout));
        assert_eq!(next(Step::Layout, true), Some(Step::Wifi));
        assert_eq!(next(Step::Layout, false), Some(Step::Time));
        assert_eq!(next(Step::Wifi, true), Some(Step::Time));
        assert_eq!(next(Step::Accounts, true), Some(Step::Sources));
        assert_eq!(next(Step::Player, true), None);
    }

    #[test]
    fn back_undoes_next() {
        for wifi in [true, false] {
            for step in ORDER.into_iter().filter(|s| shown(*s, wifi)) {
                if let Some(after) = next(step, wifi) {
                    assert_eq!(previous(after, wifi), Some(step));
                }
            }
        }
        assert_eq!(previous(Step::Time, false), Some(Step::Layout));
        assert_eq!(previous(Step::Welcome, true), None);
    }

    #[test]
    fn every_step_but_the_last_can_be_skipped() {
        for step in [Step::Time, Step::Sources, Step::Library] {
            assert!(stops(step, 0).contains(&Stop::Skip));
        }
        let last = stops(Step::Player, 0);
        assert!(!last.contains(&Stop::Skip));
        assert_eq!(last[last.len() - 2..], [Stop::Back, Stop::Next]);
    }

    #[test]
    fn a_new_step_starts_on_next_and_focus_moves_through_its_stops() {
        let stops = stops(Step::Library, 2);
        assert_eq!(first_stop(Step::Library), Some(Stop::Next));
        assert_eq!(move_focus(&stops, Some(Stop::Next), -1), Some(Stop::Skip));
        assert_eq!(move_focus(&stops, Some(Stop::Next), 1), Some(Stop::Next));
        assert_eq!(
            move_focus(&stops, Some(Stop::Chosen), 1),
            Some(Stop::Row(0))
        );
        assert_eq!(
            move_focus(&stops, Some(Stop::Everything), -1),
            Some(Stop::Everything)
        );
        assert_eq!(first_stop(Step::Welcome), Some(Stop::Start));
        assert_eq!(move_focus(&[], Some(Stop::Start), 1), None);
    }

    #[test]
    fn languages_cycle_through_the_list_and_back_to_the_file_default() {
        assert_eq!(next_language(None).as_deref(), Some("ja"));
        assert_eq!(next_language(Some("ja")).as_deref(), Some("en"));
        assert_eq!(next_language(Some("pl")), None);
        assert_eq!(language_name(None), "File default");
        assert_eq!(language_name(Some("en")), "English");
    }

    #[test]
    fn sources_arrows_follow_the_layout() {
        let two = stops(Step::Sources, 2);
        let go = |at, key| move_sources(&two, Some(at), key);
        assert_eq!(go(Stop::Field, Key::Left), Some(Stop::Field));
        assert_eq!(go(Stop::Field, Key::Right), Some(Stop::Add));
        assert_eq!(go(Stop::Field, Key::Down), Some(Stop::Repo(0)));
        assert_eq!(go(Stop::Add, Key::Left), Some(Stop::Field));
        assert_eq!(go(Stop::Add, Key::Down), Some(Stop::Repo(0)));
        assert_eq!(go(Stop::Repo(0), Key::Up), Some(Stop::Field));
        assert_eq!(go(Stop::Repo(0), Key::Down), Some(Stop::Repo(1)));
        assert_eq!(go(Stop::Repo(1), Key::Down), Some(Stop::Next));
        assert_eq!(go(Stop::Next, Key::Up), Some(Stop::Repo(1)));
        assert_eq!(go(Stop::Next, Key::Left), Some(Stop::Skip));
        assert_eq!(go(Stop::Back, Key::Left), Some(Stop::Back));
        assert_eq!(go(Stop::Back, Key::Down), Some(Stop::Back));
        let empty = stops(Step::Sources, 0);
        assert_eq!(
            move_sources(&empty, Some(Stop::Field), Key::Down),
            Some(Stop::Next)
        );
        assert_eq!(
            move_sources(&empty, Some(Stop::Skip), Key::Up),
            Some(Stop::Field)
        );
    }
}
