use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mio_flash::gpt::{SECTOR, Table};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel, Weak};

use crate::elevate::Elevation;
use crate::github::{ListError, Release};
use crate::job::{Event, Failure, Stage};
use crate::layout::{Fit, Note, Preview};
use crate::source::Image;
use crate::sticks::StickInfo;
use crate::trust::Trust;
use crate::{AppWindow, Row, Seg, Step, elevate, github, job, layout, pick, source, sticks, text};

const STICK_POLL: Duration = Duration::from_secs(2);
const CONFIRM_SECONDS: i32 = 5;
const WRITE_SHARE: f32 = 0.85;

#[derive(Default)]
struct Run {
    steps: Vec<(Stage, &'static str)>,
    stage: Option<Stage>,
    write: f32,
    read: f32,
    last: Option<(Instant, f32, u64)>,
    speed: f64,
    pace: f64,
    raw_total: u64,
    raw_done: u64,
    read_done: u64,
    read_total: u64,
}

#[derive(Default)]
struct App {
    releases: Vec<Release>,
    release_images: Vec<Option<Image>>,
    files: Vec<Image>,
    sticks: Vec<StickInfo>,
    tab: i32,
    image: Option<Image>,
    table: Option<Table>,
    inspecting: u64,
    stick: Option<String>,
    erase: bool,
    guid: [u8; 16],
    preview: Option<Preview>,
    cancel: Arc<AtomicBool>,
    scanning: bool,
    fetched: bool,
    run: Run,
}

type Shared = Rc<RefCell<App>>;

thread_local! {
    static STATE: RefCell<Option<(Weak<AppWindow>, Shared)>> = const { RefCell::new(None) };
    static POLL: RefCell<Option<Timer>> = const { RefCell::new(None) };
}

fn later(f: impl FnOnce(&AppWindow, &mut App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        STATE.with(|s| {
            if let Some((ui, app)) = s.borrow().as_ref()
                && let Some(ui) = ui.upgrade()
            {
                f(&ui, &mut app.borrow_mut());
            }
        });
    });
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

pub fn main() {
    elevate::pick_display();
    #[cfg(feature = "shots")]
    if let Some(dir) = std::env::args().skip_while(|a| a != "--shots").nth(1) {
        crate::shots::run(PathBuf::from(dir));
        return;
    }
    #[cfg(feature = "shots")]
    if let Some(dir) = std::env::args().skip_while(|a| a != "--drive").nth(1) {
        let image = std::env::args().skip_while(|a| a != "--drive").nth(2);
        crate::shots::drive(PathBuf::from(dir), image.unwrap_or_default());
        return;
    }
    let elevation = elevate::ensure();
    if let Elevation::Exited(code) = elevation {
        std::process::exit(code);
    }
    let ui = build();
    match std::env::var(elevate::THEME).as_deref() {
        Ok("dark") => ui.global::<crate::Theme>().set_forced(1),
        Ok("light") => ui.global::<crate::Theme>().set_forced(2),
        _ => {}
    }
    if matches!(elevation, Elevation::Denied) {
        show_denied(&ui);
    }
    ui.run().expect("the window runs");
}

pub fn build() -> AppWindow {
    let ui = AppWindow::new().unwrap_or_else(|e| {
        eprintln!("Mio Flasher cannot open its window: {e}");
        if cfg!(target_os = "linux") {
            eprintln!(
                "Start it without sudo from your desktop session; it asks for the password itself."
            );
        }
        std::process::exit(1);
    });
    let app: Shared = Rc::new(RefCell::new(App {
        guid: mio_flash::random_guid().unwrap_or([0x4d; 16]),
        ..App::default()
    }));
    STATE.with(|s| *s.borrow_mut() = Some((ui.as_weak(), app.clone())));
    wire(&ui, &app);
    let poll = Timer::default();
    let weak = ui.as_weak();
    poll.start(TimerMode::Repeated, STICK_POLL, move || {
        if let Some(ui) = weak.upgrade()
            && ui.get_page() == 1
        {
            scan(&mut app.borrow_mut());
        }
    });
    POLL.with(|p| *p.borrow_mut() = Some(poll));
    ui
}

fn show_denied(ui: &AppWindow) {
    ui.set_page(5);
    ui.set_result_kind(1);
    ui.set_result_icon("shield".into());
    ui.set_result_title("Administrator rights needed".into());
    ui.set_result_sub("".into());
    ui.set_result_ring("".into());
    ui.set_result_left("Close".into());
    ui.set_result_right("Retry".into());
    ui.set_result_right_icon("retry".into());
}

fn wire(ui: &AppWindow, app: &Shared) {
    let countdown = Rc::new(Timer::default());

    let a = app.clone();
    ui.on_start(move || {
        let Some(ui) = ui_handle() else { return };
        ui.set_page(1);
        enter_sources(&ui, &mut a.borrow_mut());
    });

    let a = app.clone();
    let c = countdown.clone();
    ui.on_go_back(move || {
        let Some(ui) = ui_handle() else { return };
        c.stop();
        let page = ui.get_page();
        ui.set_page((page - 1).max(0));
        if page == 2 {
            refresh_sources(&ui, &a.borrow());
        }
    });

    let a = app.clone();
    let c = countdown.clone();
    ui.on_go_next(move || {
        let Some(ui) = ui_handle() else { return };
        match ui.get_page() {
            1 => {
                ui.set_page(2);
                show_preview(&ui, &mut a.borrow_mut());
            }
            2 => {
                show_flash(&ui, &a.borrow());
                start_countdown(&c);
            }
            _ => {}
        }
    });

    let a = app.clone();
    ui.on_pick_tab(move |tab| {
        let Some(ui) = ui_handle() else { return };
        let mut app = a.borrow_mut();
        app.tab = tab;
        ui.set_tab(tab);
        if tab == 1 {
            app.files = pick::found()
                .iter()
                .filter_map(|p| Image::from_file(p).ok())
                .collect();
        }
        reselect(&ui, &mut app);
    });

    let a = app.clone();
    ui.on_pick_release(move |i| {
        let Some(ui) = ui_handle() else { return };
        ui.set_release_selected(i);
        let mut app = a.borrow_mut();
        reselect(&ui, &mut app);
    });

    let a = app.clone();
    ui.on_pick_file(move |i| {
        let Some(ui) = ui_handle() else { return };
        ui.set_file_selected(i);
        reselect(&ui, &mut a.borrow_mut());
    });

    ui.on_choose_file(move || {
        std::thread::spawn(|| {
            let Some(path) = pick::choose() else { return };
            later(move |ui, app| add_file(ui, app, path));
        });
    });

    let a = app.clone();
    ui.on_retry_releases(move || {
        let Some(ui) = ui_handle() else { return };
        fetch_releases(&ui, &mut a.borrow_mut());
    });

    let a = app.clone();
    ui.on_pick_stick(move |i| {
        let Some(ui) = ui_handle() else { return };
        let mut app = a.borrow_mut();
        app.stick = app.sticks.get(i as usize).map(|s| s.id.clone());
        app.erase = false;
        refresh_sources(&ui, &app);
    });

    let a = app.clone();
    ui.on_toggle_erase(move || {
        let Some(ui) = ui_handle() else { return };
        let mut app = a.borrow_mut();
        app.erase = !app.erase;
        show_preview(&ui, &mut app);
    });

    let a = app.clone();
    let c = countdown.clone();
    ui.on_flash(move || {
        let Some(ui) = ui_handle() else { return };
        c.stop();
        start_job(&ui, &mut a.borrow_mut());
    });

    let a = app.clone();
    ui.on_cancel(move || {
        a.borrow().cancel.store(true, Ordering::Relaxed);
    });

    let a = app.clone();
    ui.on_result_left_clicked(move || {
        let Some(ui) = ui_handle() else { return };
        if ui.get_result_kind() == 0 {
            ui.set_page(1);
            enter_sources(&ui, &mut a.borrow_mut());
        } else {
            let _ = slint::quit_event_loop();
        }
    });

    let a = app.clone();
    let c = countdown.clone();
    ui.on_result_right_clicked(move || {
        let Some(ui) = ui_handle() else { return };
        if ui.get_result_kind() == 0 {
            let _ = slint::quit_event_loop();
            return;
        }
        if ui.get_result_title() == "Administrator rights needed" {
            match elevate::ensure() {
                Elevation::Exited(code) => std::process::exit(code),
                Elevation::Ready => {
                    ui.set_page(0);
                }
                Elevation::Denied => {}
            }
            return;
        }
        let app = a.borrow();
        if app.image.is_some() && app.stick.is_some() {
            show_flash(&ui, &app);
            start_countdown(&c);
        } else {
            ui.set_page(1);
        }
    });
}

fn ui_handle() -> Option<AppWindow> {
    STATE.with(|s| s.borrow().as_ref().and_then(|(ui, _)| ui.upgrade()))
}

fn enter_sources(ui: &AppWindow, app: &mut App) {
    if !app.fetched {
        fetch_releases(ui, app);
    }
    if app.tab == 1 {
        app.files = pick::found()
            .iter()
            .filter_map(|p| Image::from_file(p).ok())
            .collect();
    }
    scan(app);
    refresh_sources(ui, app);
}

fn fetch_releases(ui: &AppWindow, app: &mut App) {
    app.fetched = true;
    ui.set_releases_state(0);
    app.releases.clear();
    app.release_images.clear();
    std::thread::spawn(|| {
        let result = github::list();
        later(move |ui, app| match result {
            Ok(releases) => {
                let pick = github::latest(&releases).map_or(-1, |i| i as i32);
                app.release_images = vec![None; releases.len()];
                app.releases = releases;
                ui.set_releases_state(1);
                if ui.get_release_selected() < 0 || app.tab == 0 {
                    ui.set_release_selected(pick);
                }
                reselect(ui, app);
            }
            Err(ListError::Offline) => {
                ui.set_releases_state(2);
                refresh_sources(ui, app);
            }
            Err(ListError::Missing) => {
                ui.set_releases_state(3);
                refresh_sources(ui, app);
            }
        });
    });
}

fn add_file(ui: &AppWindow, app: &mut App, path: PathBuf) {
    let Ok(image) = Image::from_file(&path) else {
        return;
    };
    app.files
        .retain(|f| !matches!(&f.origin, source::Origin::File(p) if *p == path));
    app.files.insert(0, image);
    app.tab = 1;
    ui.set_tab(1);
    ui.set_file_selected(0);
    reselect(ui, app);
}

fn selected_image(ui: &AppWindow, app: &App) -> Option<Image> {
    if app.tab == 0 {
        let i = usize::try_from(ui.get_release_selected()).ok()?;
        if ui.get_releases_state() != 1 {
            return None;
        }
        app.releases.get(i).map(|r| {
            app.release_images
                .get(i)
                .cloned()
                .flatten()
                .unwrap_or(Image {
                    origin: source::Origin::Release(r.image.clone()),
                    title: format!("Mio {}", r.version),
                    bytes: r.image.size,
                    xz: true,
                    trust: Trust::Unknown,
                })
        })
    } else {
        let i = usize::try_from(ui.get_file_selected()).ok()?;
        app.files.get(i).cloned()
    }
}

fn same_origin(a: &Image, b: &Image) -> bool {
    match (&a.origin, &b.origin) {
        (source::Origin::File(x), source::Origin::File(y)) => x == y,
        (source::Origin::Release(x), source::Origin::Release(y)) => x.name == y.name,
        _ => false,
    }
}

fn reselect(ui: &AppWindow, app: &mut App) {
    let chosen = selected_image(ui, app);
    let unchanged = match (&chosen, &app.image) {
        (Some(a), Some(b)) => same_origin(a, b),
        (None, None) => true,
        _ => false,
    };
    if !unchanged {
        app.image = chosen.clone();
        app.table = None;
        app.inspecting += 1;
        if let Some(image) = chosen {
            let generation = app.inspecting;
            let release = (app.tab == 0)
                .then(|| usize::try_from(ui.get_release_selected()).ok())
                .flatten()
                .and_then(|i| app.releases.get(i).cloned().map(|r| (i, r)));
            std::thread::spawn(move || {
                let image = match &release {
                    Some((_, r)) => Image::from_release(r),
                    None => image,
                };
                let table = image.read_table();
                later(move |ui, app| {
                    if app.inspecting != generation {
                        return;
                    }
                    if let Some((i, _)) = release
                        && let Some(slot) = app.release_images.get_mut(i)
                    {
                        *slot = Some(image.clone());
                    }
                    app.table = table.ok();
                    app.image = Some(image);
                    refresh_sources(ui, app);
                    if ui.get_page() == 2 {
                        show_preview(ui, app);
                    }
                });
            });
        }
    }
    refresh_sources(ui, app);
}

fn trust_tag(trust: &Trust) -> (&'static str, i32) {
    match trust {
        Trust::Verified(_) => ("Verified", 1),
        Trust::Bad => ("Bad signature", 3),
        Trust::Listed(_) | Trust::Unknown => ("Not verified", 2),
    }
}

fn refresh_sources(ui: &AppWindow, app: &App) {
    let latest = github::latest(&app.releases);
    let releases = app
        .releases
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let bad = app
                .release_images
                .get(i)
                .cloned()
                .flatten()
                .is_some_and(|img| img.trust == Trust::Bad);
            let (tag, kind) = if bad {
                ("Bad signature", 3)
            } else if Some(i) == latest {
                ("Latest", 1)
            } else if r.prerelease {
                ("Pre-release", 4)
            } else {
                ("", 0)
            };
            Row {
                title: format!("Mio {}", r.version).into(),
                sub: [text::binary(r.image.size), r.date.clone()]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
                    .into(),
                tag: tag.into(),
                tag_kind: kind,
                enabled: !bad,
            }
        })
        .collect();
    ui.set_releases(model(releases));
    let files = app
        .files
        .iter()
        .map(|f| {
            let (tag, kind) = trust_tag(&f.trust);
            Row {
                title: f.title.clone().into(),
                sub: text::binary(f.bytes).into(),
                tag: tag.into(),
                tag_kind: kind,
                enabled: f.trust != Trust::Bad,
            }
        })
        .collect();
    ui.set_files(model(files));

    let sticks: Vec<Row> = app
        .sticks
        .iter()
        .map(|s| {
            let fit = app.table.as_ref().map(|t| layout::fit(t, s.sectors));
            let (tag, kind) = match fit {
                Some(Fit::Fits) => ("Fits", 1),
                Some(Fit::SingleSlot) => ("Single slot", 2),
                Some(Fit::TooSmall) => ("Too small", 3),
                None => ("", 0),
            };
            let mut sub = text::marketed(s.bytes());
            if let Some(contents) = s.contents() {
                sub = format!("{sub}, {contents}");
            }
            Row {
                title: s.model.clone().into(),
                sub: sub.into(),
                tag: tag.into(),
                tag_kind: kind,
                enabled: fit != Some(Fit::TooSmall),
            }
        })
        .collect();
    let selected = app
        .stick
        .as_ref()
        .and_then(|id| app.sticks.iter().position(|s| &s.id == id));
    let stick_ok = selected.is_some_and(|i| sticks[i].enabled);
    ui.set_sticks(model(sticks));
    ui.set_stick_selected(selected.map_or(-1, |i| i as i32));
    let image_ok = app.image.as_ref().is_some_and(|i| i.trust != Trust::Bad) && app.table.is_some();
    ui.set_can_next(image_ok && stick_ok);
}

fn scan(app: &mut App) {
    if app.scanning {
        return;
    }
    app.scanning = true;
    std::thread::spawn(|| {
        let found = sticks::scan().unwrap_or_default();
        later(move |ui, app| {
            app.scanning = false;
            app.sticks = found;
            if app.stick.is_none() && app.sticks.len() == 1 {
                app.stick = Some(app.sticks[0].id.clone());
            }
            refresh_sources(ui, app);
        });
    });
}

fn current_stick(app: &App) -> Option<&StickInfo> {
    let id = app.stick.as_ref()?;
    app.sticks.iter().find(|s| &s.id == id)
}

fn seg(s: &layout::Seg) -> Seg {
    Seg {
        name: s.name.clone().into(),
        detail: s.detail.clone().into(),
        action: s.action.into(),
        kind: s.kind as i32,
        weight: s.sectors as f32,
    }
}

fn show_preview(ui: &AppWindow, app: &mut App) {
    let (Some(table), Some(stick)) = (app.table.clone(), current_stick(app).cloned()) else {
        ui.set_preview_ready(false);
        return;
    };
    let preview = layout::preview(&table, &stick, app.erase, app.guid);
    ui.set_stick_size(text::binary(stick.bytes()).into());
    ui.set_before(model(preview.before.iter().map(seg).collect()));
    ui.set_after(model(preview.after.iter().map(seg).collect()));
    ui.set_erase(preview.erase());
    ui.set_erase_shown(preview.erase_shown);
    ui.set_preview_error(
        preview
            .choice
            .as_ref()
            .err()
            .cloned()
            .unwrap_or_default()
            .into(),
    );
    ui.set_preview_ready(true);
    app.preview = Some(preview);
}

fn show_flash(ui: &AppWindow, app: &App) {
    let (Some(image), Some(stick), Some(preview)) =
        (app.image.as_ref(), current_stick(app), app.preview.as_ref())
    else {
        return;
    };
    let Ok(choice) = &preview.choice else { return };
    ui.set_page(3);
    ui.set_image_title(image.title.clone().into());
    ui.set_image_sub(text::binary(image.bytes).into());
    ui.set_image_trust(if image.trust.verified() { 1 } else { 2 });
    ui.set_stick_title(stick.model.clone().into());
    ui.set_stick_sub(text::marketed(stick.bytes()).into());
    ui.set_erase(choice.erase);
    let (kind, note) = match layout::note(choice, stick, &stick.model) {
        Some(Note::Kept(t)) => (1, t),
        Some(Note::Erased(t)) => (2, t),
        Some(Note::Shrinks(t)) => (3, t),
        None => (0, String::new()),
    };
    ui.set_note_kind(kind);
    ui.set_note(note.into());
    ui.set_countdown(CONFIRM_SECONDS);
}

fn start_countdown(timer: &Rc<Timer>) {
    timer.start(TimerMode::Repeated, Duration::from_secs(1), || {
        if let Some(ui) = ui_handle() {
            let left = (ui.get_countdown() - 1).max(0);
            ui.set_countdown(left);
        }
    });
}

fn start_job(ui: &AppWindow, app: &mut App) {
    let (Some(image), Some(table), Some(stick), Some(preview)) = (
        app.image.clone(),
        app.table.clone(),
        current_stick(app).cloned(),
        app.preview.as_ref(),
    ) else {
        return;
    };
    let erase = preview.erase();
    let mut steps = vec![(
        Stage::Write,
        if matches!(image.origin, source::Origin::Release(_)) {
            "Download and write"
        } else {
            "Write"
        },
    )];
    if image.trust.expected().is_some() {
        steps.push((
            Stage::Check,
            if matches!(image.origin, source::Origin::Release(_)) {
                "Verify download"
            } else {
                "Verify image"
            },
        ));
    }
    steps.extend([
        (Stage::Table, "Write partition table"),
        (Stage::ReadBack, "Read back"),
        (Stage::Eject, "Eject"),
    ]);
    app.run = Run {
        steps,
        raw_total: image.bytes,
        ..Run::default()
    };
    app.cancel = Arc::new(AtomicBool::new(false));
    ui.set_page(4);
    ui.set_can_cancel(true);
    ui.set_run_title(format!("Flashing {}", stick.model).into());
    render_run(ui, app);
    let cancel = app.cancel.clone();
    let model_name = stick.model.clone();
    let job = job::Job {
        image,
        table,
        stick,
        erase,
        guid: app.guid,
    };
    std::thread::spawn(move || {
        job::run(job, &cancel, &mut |event| {
            let name = model_name.clone();
            later(move |ui, app| on_event(ui, app, event, &name));
        });
    });
}

fn on_event(ui: &AppWindow, app: &mut App, event: Event, model_name: &str) {
    match event {
        Event::Stage(stage) => {
            let run = &mut app.run;
            if matches!(stage, Stage::Table | Stage::ReadBack | Stage::Eject) {
                run.write = 1.0;
                ui.set_can_cancel(false);
            }
            if stage == Stage::Eject {
                run.read = 1.0;
            }
            run.stage = Some(stage);
            run.last = None;
            render_run(ui, app);
        }
        Event::Progress {
            stage,
            done,
            total,
            bytes,
        } => {
            let run = &mut app.run;
            let fraction = if total == 0 {
                1.0
            } else {
                done as f32 / total as f32
            };
            let moved = match stage {
                Stage::Write => {
                    run.write = fraction;
                    run.raw_done = bytes;
                    bytes
                }
                _ => {
                    run.read = fraction;
                    run.read_done = done * SECTOR;
                    run.read_total = total * SECTOR;
                    done * SECTOR
                }
            };
            let now = Instant::now();
            let overall = overall(run);
            if let Some((then, was, moved_then)) = run.last {
                let dt = now.duration_since(then).as_secs_f64();
                if dt > 0.0 {
                    let speed = moved.saturating_sub(moved_then) as f64 / dt;
                    let pace = f64::from(overall - was) / dt;
                    run.speed = if run.speed == 0.0 {
                        speed
                    } else {
                        run.speed * 0.8 + speed * 0.2
                    };
                    run.pace = if run.pace == 0.0 {
                        pace
                    } else {
                        run.pace * 0.8 + pace * 0.2
                    };
                }
            }
            run.last = Some((now, overall, moved));
            render_run(ui, app);
        }
        Event::Done { ejected } => {
            ui.set_page(5);
            ui.set_result_kind(0);
            ui.set_result_icon("check".into());
            ui.set_result_title("Done".into());
            ui.set_result_sub(
                if ejected {
                    format!("{model_name} is safe to remove")
                } else {
                    format!("Eject {model_name} before removing it")
                }
                .into(),
            );
            ui.set_result_ring("".into());
            ui.set_result_left("Flash another".into());
            ui.set_result_right("Close".into());
            ui.set_result_right_icon("".into());
        }
        Event::Failed(failure) => {
            let progress = overall(&app.run);
            let (icon, title, sub, ring) = match failure {
                Failure::Cancelled => ("x", "Cancelled".to_string(), String::new(), None),
                Failure::Mismatch => ("alert", "Checksum mismatch".into(), String::new(), None),
                Failure::Removed => ("usb", "Stick removed".into(), String::new(), Some(progress)),
                Failure::Download(e) => ("wifioff", "Download failed".into(), e, None),
                Failure::Other(e) => ("alert", "Flash failed".into(), e, None),
            };
            ui.set_page(5);
            ui.set_result_kind(1);
            ui.set_result_icon(icon.into());
            ui.set_result_title(title.into());
            ui.set_result_sub(sub.into());
            ui.set_result_ring(ring.map(arc).unwrap_or_default().into());
            ui.set_result_left("Close".into());
            ui.set_result_right("Retry".into());
            ui.set_result_right_icon("retry".into());
            app.scanning = false;
        }
    }
}

fn overall(run: &Run) -> f32 {
    WRITE_SHARE * run.write + (1.0 - WRITE_SHARE) * run.read
}

pub fn arc(progress: f32) -> String {
    let p = progress.clamp(0.001, 0.999);
    let angle = std::f32::consts::TAU * p;
    let x = 60.0 + 56.0 * angle.sin();
    let y = 60.0 - 56.0 * angle.cos();
    let large = i32::from(p > 0.5);
    format!("M 60 4 A 56 56 0 {large} 1 {x:.2} {y:.2}")
}

fn render_run(ui: &AppWindow, app: &App) {
    let run = &app.run;
    let current = run
        .stage
        .and_then(|s| run.steps.iter().position(|(st, _)| *st == s));
    let steps = run
        .steps
        .iter()
        .enumerate()
        .map(|(i, (stage, title))| {
            let state = match current {
                Some(c) if i < c => 2,
                Some(c) if i == c => 1,
                _ => 0,
            };
            let value = match (stage, state) {
                (Stage::Write, 1) => format!(
                    "{} / {}",
                    text::binary(run.raw_done),
                    text::binary(run.raw_total)
                ),
                (Stage::Write, 2) => text::binary(run.raw_total),
                (Stage::ReadBack, 1) if run.read_total > 0 => format!(
                    "{} / {}",
                    text::binary(run.read_done),
                    text::binary(run.read_total)
                ),
                (Stage::ReadBack, 2) => text::binary(run.read_total),
                _ => String::new(),
            };
            Step {
                title: SharedString::from(*title),
                value: value.into(),
                state,
            }
        })
        .collect();
    ui.set_steps(model(steps));
    let progress = overall(run);
    ui.set_progress(progress);
    let mut stats = vec![SharedString::from(format!(
        "{}%",
        (progress * 100.0).floor() as i32
    ))];
    if run.speed > 0.0 {
        stats.push(text::rate(run.speed).into());
    }
    if run.pace > 0.0 {
        let left = f64::from(1.0 - progress) / run.pace;
        stats.push(format!("{} left", text::duration(left)).into());
    }
    ui.set_stats(model(stats));
}
