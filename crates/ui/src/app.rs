use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use animeos_core::library::{Library, build_library};
use animeos_core::media::MediaKey;
use animeos_core::resume::{Progress, resume_position, worth_saving};
use animeos_player::{NativeDisplay, Player, PlayerConfig, State};
use animeos_sources::drives::{self, Place};
use animeos_sources::local;
use animeos_store::{Store, WatchRecord};
use anyhow::Result;
use egui::Key;
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

use crate::action::Action;
use crate::browser::{self, BrowserState};
use crate::display;
use crate::fmt;
use crate::home::{self, HomeState};
use crate::metrics::Counters;
use crate::nav::Keys;
use crate::player_view::{NEXT_PROMPT, PlayCtx, PlayerView};
use crate::screen::Screen;
use crate::series::{self, SeriesState};
use crate::theme;
use crate::widgets;

const ONE_PASS: Duration = Duration::from_nanos(1);
const SCAN_DEPTH: usize = 8;
const HISTORY_LIMIT: usize = 50;

pub struct Deps {
    pub store: Arc<dyn Store>,
    pub player_config: PlayerConfig,
    pub open: Option<PathBuf>,
    pub show_stats: bool,
    pub esc_quits: bool,
    pub ignore_input: bool,
}

enum Command {
    Open(PathBuf),
}

#[derive(Clone)]
pub struct Remote {
    tx: Sender<Command>,
    ctx: egui::Context,
    pub player: Player,
    pub counters: Arc<Counters>,
    pub state: Arc<Mutex<State>>,
    display_hz: Arc<AtomicU64>,
}

impl Remote {
    pub fn open(&self, path: PathBuf) {
        let _ = self.tx.send(Command::Open(path));
        self.ctx.request_repaint_after(ONE_PASS);
    }

    pub fn display_hz(&self) -> Option<f64> {
        Some(f64::from_bits(self.display_hz.load(Ordering::Acquire))).filter(|v| !v.is_nan())
    }

    pub fn close(&self) {
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

struct Playing {
    key: MediaKey,
    title: String,
    next: Option<PathBuf>,
    last_save: Instant,
    ended_handled: bool,
    was_paused: bool,
}

pub struct App {
    store: Arc<dyn Store>,
    player: Player,
    counters: Arc<Counters>,
    shared: Arc<Mutex<State>>,
    commands: Receiver<Command>,
    library: Library,
    scan_rx: Option<Receiver<Library>>,
    places_rx: Option<Receiver<Vec<Place>>>,
    screen: Screen,
    home: HomeState,
    series: Option<SeriesState>,
    browser: Option<BrowserState>,
    view: PlayerView,
    playing: Option<Playing>,
    pstate: State,
    save_failed: bool,
    esc_quits: bool,
    display_hz: Arc<AtomicU64>,
    ignore_input: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, deps: Deps) -> Result<(Self, Remote)> {
        theme::apply(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let player = Player::new(deps.player_config, move || ctx.request_repaint_after(ONE_PASS))?;
        let get_proc = cc.get_proc_address.clone().ok_or_else(|| anyhow::anyhow!("no GL get_proc_address"))?;
        let display = native_display(cc);
        player.create_render_context(get_proc, display)?;
        let display_hz = Arc::new(AtomicU64::new(f64::NAN.to_bits()));
        let forced = std::env::var("ANIMEOS_DISPLAY_HZ").ok().and_then(|v| v.parse::<f64>().ok());
        match (forced, display) {
            (Some(hz), _) => {
                player.set_display_fps(hz);
                display_hz.store(hz.to_bits(), Ordering::Release);
            }
            (None, NativeDisplay::Wayland(_)) => {
                let (player, shared, ctx) = (player.clone(), display_hz.clone(), cc.egui_ctx.clone());
                display::watch_wayland(move |hz| {
                    player.set_display_fps(hz);
                    shared.store(hz.to_bits(), Ordering::Release);
                    ctx.request_repaint_after(ONE_PASS);
                });
            }
            _ => {}
        }

        let counters = Arc::new(Counters::default());
        let shared = Arc::new(Mutex::new(State::default()));
        let (tx, commands) = mpsc::channel();
        let remote = Remote {
            tx,
            ctx: cc.egui_ctx.clone(),
            player: player.clone(),
            counters: counters.clone(),
            state: shared.clone(),
            display_hz: display_hz.clone(),
        };

        let mut app = Self {
            store: deps.store,
            player,
            counters,
            shared,
            commands,
            library: Library::default(),
            scan_rx: None,
            places_rx: None,
            screen: Screen::Home,
            home: HomeState::default(),
            series: None,
            browser: None,
            view: PlayerView::new(deps.show_stats),
            playing: None,
            pstate: State::default(),
            save_failed: false,
            esc_quits: deps.esc_quits,
            display_hz,
            ignore_input: deps.ignore_input,
        };
        app.rebuild_home();
        app.start_scan(&cc.egui_ctx);
        if std::env::var_os("ANIMEOS_AUTOMOUNT").is_some() {
            app.refresh_drives(&cc.egui_ctx);
        }
        if let Some(path) = deps.open {
            app.start(path, None);
        }
        Ok((app, remote))
    }

    pub fn counters(&self) -> Arc<Counters> {
        self.counters.clone()
    }

    fn rebuild_home(&mut self) {
        let history = self.store.history(HISTORY_LIMIT).unwrap_or_default();
        self.home = HomeState::build(&history, &self.library, Some(&self.home), self.esc_quits);
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        let roots = self.store.folders().unwrap_or_default();
        if roots.is_empty() {
            self.library = Library::default();
            self.scan_rx = None;
            self.rebuild_home();
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let files = roots.iter().flat_map(|root| local::scan_videos(root, SCAN_DEPTH));
            let _ = tx.send(build_library(files));
            ctx.request_repaint();
        });
        self.scan_rx = Some(rx);
    }

    fn refresh_drives(&mut self, ctx: &egui::Context) {
        if let Some(b) = &mut self.browser {
            b.mounting = true;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Err(e) = drives::mount_host_drives_readonly() {
                eprintln!("animeos: mounting drives failed: {e:#}");
            }
            let _ = tx.send(drives::places());
            ctx.request_repaint();
        });
        self.places_rx = Some(rx);
    }

    fn poll_background(&mut self) {
        if let Some(rx) = &self.scan_rx
            && let Ok(library) = rx.try_recv()
        {
            self.library = library;
            self.scan_rx = None;
            self.series = None;
            if self.screen == Screen::Series {
                self.screen = Screen::Home;
            }
            self.rebuild_home();
        }
        if let Some(rx) = &self.places_rx
            && let Ok(places) = rx.try_recv()
        {
            self.places_rx = None;
            if let Some(b) = &mut self.browser {
                b.mounting = false;
                b.set_places(places);
            }
        }
    }

    fn find_series(&self, path: &Path) -> Option<usize> {
        let key = MediaKey::from_path(path);
        self.library.series.iter().position(|s| s.episodes.iter().any(|e| e.file.key() == key))
    }

    fn start(&mut self, path: PathBuf, series: Option<usize>) {
        self.save_progress(false);
        let key = MediaKey::from_path(&path);
        let start = match self.store.watch(&key) {
            Ok(Some(r)) => resume_position(Some(Progress { position: r.position, duration: r.duration })),
            _ => 0.0,
        };
        if let Err(e) = self.player.load(&path, start) {
            eprintln!("animeos: cannot load {}: {e:#}", path.display());
        }
        let series = series.or_else(|| self.find_series(&path));
        let next = series
            .and_then(|i| self.library.series.get(i))
            .and_then(|s| s.next_after(&path))
            .map(|e| e.file.path.clone());
        let back_to = if self.screen == Screen::Player { self.view.back_to } else { self.screen };
        self.view.reset(back_to);
        self.playing = Some(Playing {
            title: fmt::display_title(&path),
            key,
            next,
            last_save: Instant::now(),
            ended_handled: false,
            was_paused: false,
        });
        self.pstate = State::default();
        self.screen = Screen::Player;
    }

    fn stop(&mut self) {
        self.save_progress(false);
        self.player.stop();
        self.playing = None;
        self.screen = self.view.back_to;
        self.refresh_after_playback();
    }

    fn refresh_after_playback(&mut self) {
        self.rebuild_home();
        if let Some(s) = &mut self.series {
            let index = s.index;
            if let Some(series) = self.library.series.get(index) {
                *s = SeriesState::open(index, series, &*self.store);
            }
        }
    }

    fn save_progress(&mut self, ended: bool) {
        let Some(playing) = &mut self.playing else { return };
        let duration = self.pstate.duration;
        let position = if ended { duration } else { self.player.position().unwrap_or(0.0) };
        playing.last_save = Instant::now();
        let progress = Progress { position, duration };
        if !worth_saving(progress) {
            return;
        }
        let record = WatchRecord {
            key: playing.key.clone(),
            title: playing.title.clone(),
            position,
            duration,
            updated_at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64),
        };
        if let Err(e) = self.store.save_watch(&record) {
            eprintln!("animeos: cannot save progress: {e:#}");
            self.save_failed = true;
        }
    }

    fn after_pump(&mut self, ctx: &egui::Context) {
        if self.screen != Screen::Player {
            return;
        }
        let Some(playing) = &mut self.playing else { return };
        let (paused, ended, loaded) = (self.pstate.paused, self.pstate.ended, self.pstate.loaded);
        let pause_started = paused && !playing.was_paused;
        playing.was_paused = paused;
        let due = fmt::save_due(playing.last_save.elapsed(), paused, pause_started);
        let finished_now = ended && !playing.ended_handled;
        playing.ended_handled |= ended;
        if finished_now {
            if playing.next.is_some() {
                self.view.next_deadline = Some(Instant::now() + NEXT_PROMPT);
            }
            self.save_progress(true);
        } else if loaded && due {
            self.save_progress(false);
        }
        if loaded && !paused && !ended {
            ctx.request_repaint_after(fmt::SAVE_EVERY);
        }
    }

    fn handle(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Play { path, series } => self.start(path, series),
            Action::OpenSeries(i) => {
                if let Some(series) = self.library.series.get(i) {
                    self.series = Some(SeriesState::open(i, series, &*self.store));
                    self.screen = Screen::Series;
                }
            }
            Action::OpenBrowser(mode) => {
                self.browser = Some(BrowserState::new(mode, drives::places()));
                self.screen = Screen::Browser;
            }
            Action::AddFolder(path) => {
                if let Err(e) = self.store.add_folder(path) {
                    eprintln!("animeos: cannot add folder: {e:#}");
                    self.save_failed = true;
                }
                self.screen = Screen::Home;
                self.start_scan(ctx);
            }
            Action::RefreshDrives => self.refresh_drives(ctx),
            Action::Back => match self.screen {
                Screen::Player => self.stop(),
                Screen::Series | Screen::Browser => {
                    self.screen = Screen::Home;
                    self.rebuild_home();
                }
                Screen::Home => {}
            },
            Action::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    fn banner(&self, ui: &egui::Ui) {
        if self.store.is_persistent() && !self.save_failed {
            return;
        }
        egui::Area::new(ui.scope_id().with("banner")).anchor(egui::Align2::RIGHT_TOP, [-12.0, 8.0]).show(
            ui.ctx(),
            |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.colored_label(theme::WARN, "Changes can't be saved");
                });
            },
        );
    }

    fn player_error(&self, ui: &mut egui::Ui) {
        if let Some(error) = &self.pstate.error {
            egui::Area::new(ui.scope_id().with("error")).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(
                ui.ctx(),
                |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.colored_label(theme::WARN, format!("Could not play this file: {error}"));
                        widgets::note(ui, "Press Esc to go back");
                    });
                },
            );
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.counters.ui_passes.fetch_add(1, Ordering::Relaxed);
        let ctx = ui.ctx().clone();
        while let Ok(Command::Open(path)) = self.commands.try_recv() {
            self.start(path, None);
        }
        self.poll_background();
        self.pstate = self.player.pump();
        if let Ok(mut shared) = self.shared.lock() {
            *shared = self.pstate.clone();
        }
        self.after_pump(&ctx);

        let keys = ui.input(Keys::read);
        let (fullscreen, add_key) = ui.input(|i| (i.key_pressed(Key::F11), i.key_pressed(Key::A)));
        if fullscreen {
            let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
        }

        let action = match self.screen {
            Screen::Home => home::show(ui, &mut self.home, &keys, &self.library, self.scan_rx.is_some()),
            Screen::Series => match &mut self.series {
                Some(s) => match self.library.series.get(s.index) {
                    Some(series) => series::show(ui, s, &keys, series),
                    None => Some(Action::Back),
                },
                None => Some(Action::Back),
            },
            Screen::Browser => match &mut self.browser {
                Some(b) => browser::show(ui, b, &keys, add_key),
                None => Some(Action::Back),
            },
            Screen::Player => match &self.playing {
                Some(playing) => {
                    let pctx = PlayCtx {
                        player: &self.player,
                        state: &self.pstate,
                        counters: &self.counters,
                        title: &playing.title,
                        next: playing.next.as_deref(),
                        display_hz: Some(f64::from_bits(self.display_hz.load(Ordering::Acquire)))
                            .filter(|v| !v.is_nan()),
                    };
                    let action = self.view.show(ui, &pctx, &keys);
                    self.player_error(ui);
                    action
                }
                None => Some(Action::Back),
            },
        };
        if self.screen != Screen::Player {
            self.banner(ui);
        }
        if self.ignore_input {
            egui::Area::new(ui.scope_id().with("selftest")).anchor(egui::Align2::CENTER_TOP, [0.0, 8.0]).show(
                &ctx,
                |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.colored_label(
                            theme::WARN,
                            "Self-test running, input is ignored. The app starts when it ends.",
                        );
                    });
                },
            );
        }
        if let Some(action) = action {
            self.handle(&ctx, action);
        }
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if self.ignore_input {
            raw_input.events.retain(|e| {
                !matches!(
                    e,
                    egui::Event::Key { .. }
                        | egui::Event::Text(_)
                        | egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { .. }
                        | egui::Event::Touch { .. }
                        | egui::Event::MouseWheel { .. }
                )
            });
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.screen == Screen::Player {
            [0.0, 0.0, 0.0, 1.0]
        } else {
            let c = theme::BG;
            [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0, 1.0]
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_progress(false);
        self.player.destroy_render_context();
    }
}

fn native_display(cc: &eframe::CreationContext<'_>) -> NativeDisplay {
    let display = match cc.display_handle().map(|h| h.as_raw()) {
        Ok(RawDisplayHandle::Wayland(h)) => NativeDisplay::Wayland(h.display.as_ptr()),
        Ok(RawDisplayHandle::Xlib(h)) => h.display.map_or(NativeDisplay::None, |d| NativeDisplay::X11(d.as_ptr())),
        _ => NativeDisplay::None,
    };
    let name = match display {
        NativeDisplay::Wayland(_) => "wayland",
        NativeDisplay::X11(_) => "x11",
        NativeDisplay::None => "none",
    };
    eprintln!("animeos: native display handed to mpv: {name}");
    display
}
