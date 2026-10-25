use std::path::PathBuf;
use std::time::Duration;

use animeos_core::library::{Library, build_library};
use animeos_core::media::FileEntry;
use animeos_sources::drives::Place;
use egui::{Event, Key, Modifiers, RawInput, Rect, pos2, vec2};

use crate::action::{Action, BrowseMode};
use crate::browser::{self, BrowserState};
use crate::home::{self, HomeState};
use crate::nav::Keys;
use crate::series::{self, SeriesState};

fn library() -> Library {
    build_library(
        ["[G] Show A - 01.mkv", "[G] Show A - 02.mkv", "[G] Show B - 01.mkv"]
            .into_iter()
            .map(|n| FileEntry { path: PathBuf::from(format!("D:/anime/{n}")), size: 1 }),
    )
}

fn input(keys: &[Key]) -> RawInput {
    let mut raw =
        RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0))), ..Default::default() };
    for key in keys {
        raw.events.push(Event::Key {
            key: *key,
            physical_key: Some(*key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
    }
    raw
}

fn frame<T>(ctx: &egui::Context, keys: &[Key], mut f: impl FnMut(&mut egui::Ui, &Keys) -> T) -> (T, Duration) {
    let mut result = None;
    let mut output = ctx.run_ui(input(keys), |ui| {
        let k = ui.input(Keys::read);
        result = Some(f(ui, &k));
    });
    output.textures_delta.clear();
    let delay = output.viewport_output.values().map(|v| v.repaint_delay).min().unwrap_or(Duration::MAX);
    (result.unwrap(), delay)
}

fn settle(ctx: &egui::Context, mut f: impl FnMut(&mut egui::Ui, &Keys)) {
    for _ in 0..3 {
        frame(ctx, &[], |ui, k| f(ui, k));
    }
}

#[test]
fn home_arrows_move_and_enter_opens_the_series() {
    let ctx = egui::Context::default();
    let lib = library();
    let mut state = HomeState::build(&[], &lib, None, false);
    let show = |keys: &[Key], state: &mut HomeState| frame(&ctx, keys, |ui, k| home::show(ui, state, k, &lib, false)).0;

    assert_eq!(show(&[], &mut state), None);
    assert_eq!(show(&[Key::ArrowDown], &mut state), None);
    assert_eq!(show(&[Key::ArrowDown], &mut state), None);
    assert_eq!(state.nav.index(), 2);
    assert_eq!(show(&[Key::Enter], &mut state), Some(Action::OpenSeries(0)));
    show(&[Key::ArrowUp], &mut state);
    show(&[Key::ArrowUp], &mut state);
    assert_eq!(show(&[Key::Enter], &mut state), Some(Action::OpenBrowser(BrowseMode::PickFolder)));
}

#[test]
fn series_enter_plays_and_escape_goes_back() {
    let ctx = egui::Context::default();
    let lib = library();
    let store = animeos_store::MemoryStore::new();
    let mut state = SeriesState::open(0, &lib.series[0], &store);
    let show =
        |keys: &[Key], state: &mut SeriesState| frame(&ctx, keys, |ui, k| series::show(ui, state, k, &lib.series[0])).0;

    show(&[], &mut state);
    let second = show(&[Key::ArrowDown, Key::Enter], &mut state);
    assert_eq!(second, Some(Action::Play { path: PathBuf::from("D:/anime/[G] Show A - 02.mkv"), series: Some(0) }));
    assert_eq!(show(&[Key::Escape], &mut state), Some(Action::Back));
}

#[test]
fn browser_is_usable_without_a_mouse() {
    let ctx = egui::Context::default();
    let dir = std::env::temp_dir().join(format!("animeos-ui-headless-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("season 1")).unwrap();
    std::fs::write(dir.join("season 1").join("[G] Show - 01.mkv"), b"x").unwrap();
    let mut state = BrowserState::new(BrowseMode::PickFolder, vec![Place { name: "Test".into(), path: dir.clone() }]);
    let show = |keys: &[Key], add: bool, state: &mut BrowserState| {
        frame(&ctx, keys, |ui, k| browser::show(ui, state, k, add)).0
    };

    show(&[], false, &mut state);
    assert_eq!(show(&[Key::Enter], false, &mut state), None);
    assert_eq!(state.current_dir(), Some(dir.as_path()));
    assert_eq!(show(&[Key::ArrowDown, Key::Enter], false, &mut state), None);
    assert_eq!(state.current_dir(), Some(dir.join("season 1").as_path()));
    assert_eq!(show(&[], true, &mut state), Some(Action::AddFolder(dir.join("season 1"))));
    assert_eq!(show(&[Key::Backspace], false, &mut state), None);
    assert_eq!(state.current_dir(), Some(dir.as_path()));
    assert_eq!(show(&[Key::Backspace], false, &mut state), None);
    assert_eq!(state.current_dir(), None);
    assert_eq!(show(&[Key::Escape], false, &mut state), Some(Action::Back));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn static_screens_ask_for_no_repaint() {
    let ctx = egui::Context::default();
    let lib = library();
    let mut home_state = HomeState::build(&[], &lib, None, false);
    settle(&ctx, |ui, k| {
        home::show(ui, &mut home_state, k, &lib, false);
    });
    let (_, delay) = frame(&ctx, &[], |ui, k| {
        home::show(ui, &mut home_state, k, &lib, false);
    });
    assert!(delay >= Duration::from_secs(3600), "home asked for a repaint after {delay:?}");

    let store = animeos_store::MemoryStore::new();
    let mut series_state = SeriesState::open(0, &lib.series[0], &store);
    settle(&ctx, |ui, k| {
        series::show(ui, &mut series_state, k, &lib.series[0]);
    });
    let (_, delay) = frame(&ctx, &[], |ui, k| {
        series::show(ui, &mut series_state, k, &lib.series[0]);
    });
    assert!(delay >= Duration::from_secs(3600), "series asked for a repaint after {delay:?}");
}

#[test]
fn escape_on_home_quits_only_when_allowed() {
    let ctx = egui::Context::default();
    let lib = library();
    for (allow, expected) in [(false, None), (true, Some(Action::Quit))] {
        let mut state = HomeState::build(&[], &lib, None, allow);
        let (action, _) = frame(&ctx, &[Key::Escape], |ui, k| home::show(ui, &mut state, k, &lib, false));
        assert_eq!(action, expected, "allow_quit = {allow}");
    }
}
