use super::APP;
use super::App;
use super::Deps;
use super::PlayerView;
use super::Remote;
use super::Search;
use super::bluetooth;
use super::extensionsui;
use super::findui;
use super::post;
use super::schedule;
use super::shell;
use super::sound;
use super::system;
use super::torrents;
use super::upnext;
use super::wire::wire_callbacks;
use super::with_app;
use crate::AppWindow;
use crate::display;
use crate::home::HomeState;
use crate::library::LibraryState;
use crate::metrics::Counters;
use crate::nav::ListNav;
use crate::screen::Screen;
use crate::settings::{DataState, FoldersState, Prefs, SettingsState};
use crate::theme;
use crate::video::Video;
use crate::wifi_screen::WifiState;
use anyhow::Result;
use mio_core::library::Library;
use mio_player::{NativeDisplay, Player, State};
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use slint::{ComponentHandle, Timer};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct ScaleState {
    pick: AtomicU32,
    auto: AtomicU32,
}

impl ScaleState {
    pub(super) fn new(pick: Option<f32>) -> Self {
        Self {
            pick: AtomicU32::new(pick.map_or(0, f32::to_bits)),
            auto: AtomicU32::new(0),
        }
    }

    pub(super) fn set_pick(&self, pick: Option<f32>) {
        self.pick
            .store(pick.map_or(0, f32::to_bits), Ordering::Release);
    }

    pub(super) fn set_auto(&self, auto: f32) {
        self.auto.store(auto.to_bits(), Ordering::Release);
    }

    pub(super) fn effective(&self) -> f32 {
        let load = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Acquire));
        [load(&self.pick), load(&self.auto)]
            .into_iter()
            .find(|v| *v >= 1.0)
            .unwrap_or(1.0)
    }
}

pub fn run(deps: Deps, on_ready: impl FnOnce(Remote)) -> Result<()> {
    if let Some(want) = deps.store.setting("kb_layout").ok().flatten()
        && want != mio_system::current_layout()
        && let Err(e) = mio_system::request_layout(&want)
    {
        eprintln!("mio: cannot use the saved keyboard layout: {e:#}");
    }
    let ui = AppWindow::new()?;
    watch_pointer(&ui);
    slint::Timer::single_shot(Duration::ZERO, || {
        with_app(App::user_active);
    });
    let snapshots = deps.snapshots.clone();
    let clip = deps.snapshot_clip.clone();
    let snapshot_repo = deps.snapshot_repo.clone();
    let prefs = Prefs::load(&*deps.store);
    let (boost, evener) = (prefs.boost, prefs.evener);
    let torrent_prefs = crate::torrent_prefs::TorrentPrefs::load(&*deps.store);
    let decoded = findui::load_decoded(&*deps.store);
    let config = deps.player_config;
    let hardware = system::Hardware::probe();
    let stick_attached = deps.data == DataState::Stick;

    let queued = Arc::new(AtomicBool::new(false));
    let wake = {
        let queued = queued.clone();
        move || {
            if !queued.swap(true, Ordering::AcqRel) {
                let queued = queued.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    queued.store(false, Ordering::Release);
                    if with_app(App::on_wake).is_none() {
                        slint::Timer::single_shot(Duration::from_millis(5), || {
                            with_app(App::on_wake);
                        });
                    }
                });
            }
        }
    };
    mio_player::hwdec::start();
    let player = Player::new(config, wake)?;
    let counters = Arc::new(Counters::default());
    let shared = Arc::new(Mutex::new(State::default()));
    let display_hz = Arc::new(AtomicU64::new(f64::NAN.to_bits()));

    let scale_override = std::env::var("MIO_SCALE")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| (1.0..=3.0).contains(v))
        .or_else(|| theme::load_scale_override(&*deps.store));
    ui.global::<crate::Theme>()
        .set_palette(theme::Theme::load(&*deps.store).palette());
    let scale = Arc::new(ScaleState::new(scale_override));
    if let Some(scale) = scale_override {
        set_scale(&ui.as_weak(), scale);
    }
    install_video(&ui, &player, &counters, &display_hz, &scale);

    let meta = crate::meta::Meta::new(mio_anilist::Service::start(deps.store.clone(), |event| {
        post(move |app| app.meta_event(event))
    }));
    let ext = extensionsui::ExtState::start(deps.store.clone());
    let aliases = Arc::new(mio_store::AliasStore::new(deps.store));
    let mut app = App {
        ui: ui.as_weak(),
        store: aliases.clone(),
        aliases,
        player: player.clone(),
        torrents: torrents::Torrents::new(torrent_prefs),
        upnext: upnext::UpNext::new(),
        counters: counters.clone(),
        shared: shared.clone(),
        display_hz: display_hz.clone(),
        prefs,
        scale,
        library: Library::default(),
        scanning: false,
        scan: 0,
        screen: Screen::Home,
        home: HomeState::default(),
        library_view: LibraryState::default(),
        series: None,
        browser: None,
        settings: SettingsState::new(hardware.backlight.is_some(), stick_attached),
        folders: FoldersState::new(Vec::new()),
        search: Search::new(),
        rows: Vec::new(),
        toolbar: Vec::new(),
        notice: String::new(),
        view: PlayerView::new(),
        tune: crate::tune::Tune {
            boost,
            evener,
            ..crate::tune::Tune::default()
        },
        playing: None,
        pstate: State::default(),
        save_failed: false,
        developer: false,
        updates: Default::default(),
        devlink: Default::default(),
        show_stats: deps.show_stats,
        esc_quits: deps.esc_quits,
        ignore_input: deps.ignore_input,
        overlay_timer: Timer::default(),
        tick_timer: Timer::default(),
        prefs_timer: Timer::default(),
        stick: deps.stick,
        profile: deps.profile,
        data: deps.data,
        backlight: hardware.backlight,
        wifi: WifiState::new(),
        wifi_client: None,
        wifi_refreshing: false,
        wifi_timer: Timer::default(),
        password_for: None,
        net_status: String::new(),
        sound: sound::Sound::default(),
        btstate: bluetooth::BtState::default(),
        onboarding: None,
        ejecting: false,
        layouts: ListNav::new(mio_system::LAYOUTS.len()),
        kb_test: String::new(),
        kb_osk: false,
        osk_kept: false,
        thumbs: mio_player::Thumbnailer::new(|frame| {
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|a| a.thumb_ready(frame));
            });
        })
        .map_err(|e| eprintln!("mio: no seek previews: {e:#}"))
        .ok(),
        keep_awake: None,
        wifi_off: false,
        dim_timer: slint::Timer::default(),
        details_timer: slint::Timer::default(),
        dimmed_from: None,
        last_active: None,
        prober: mio_player::Prober::new(|path, info| {
            post(move |a| a.file_details_ready(path, info));
        })
        .map_err(|e| eprintln!("mio: no file details: {e:#}"))
        .ok(),
        file_info: Default::default(),
        probed_dir: Default::default(),
        stick_usage: None,
        zones: Vec::new(),
        tz_nav: ListNav::new(0),
        wifi_picked: false,
        pw_caret: 0,
        show_password: false,
        sheet_focus: 0,
        card_menu: None,
        library_menu: None,
        deleted: None,
        home_history: false,
        theme_nav: ListNav::default(),
        overlays: crate::overlays::Overlays::default(),
        toast_timer: Timer::default(),
        clock_timer: Timer::default(),
        battery: None,
        battery_stages: shell::BatteryStages::default(),
        meta,
        meta_timer: Timer::default(),
        meta_retry_timer: Timer::default(),
        meta_refresh_timer: Timer::default(),
        meta_offline: false,
        meta_rebuild: false,
        search_timer: Timer::default(),
        hero_timer: Timer::default(),
        preview: None,
        shows: None,
        home_lists: Vec::new(),
        home_lists_token: 0,
        home_lists_at: None,
        home_lists_failed: None,
        schedule: schedule::ScheduleState::default(),
        picker: None,
        status_facet: None,
        ext,
        find: None,
        find_tokens: 0,
        find_wait: Timer::default(),
        find_answered: std::collections::HashMap::new(),
        decoded,
        accounts: Default::default(),
    };
    app.apply_prefs_to_player();
    app.init_system();
    app.init_shell();
    app.load_accounts();
    app.apply_look();
    app.rebuild_home();
    app.start_scan();
    if std::env::var_os("MIO_AUTOMOUNT").is_some() {
        app.refresh_drives();
    }
    if let Some(path) = deps.open {
        app.start(path, None);
    }
    APP.with(|a| *a.borrow_mut() = Some(Rc::new(RefCell::new(app))));
    wire_callbacks(&ui);
    if let Some(dir) = snapshots {
        let steps = match snapshot_repo {
            Some(repo) => crate::snapshot::torrent_script(repo),
            None => crate::snapshot::script(clip),
        };
        crate::snapshot::start(&ui, dir, steps);
    }
    with_app(App::on_wake);
    slint::Timer::single_shot(std::time::Duration::ZERO, || {
        with_app(App::restore_extensions);
    });
    on_ready(Remote {
        player,
        counters,
        state: shared,
        display_hz,
    });

    ui.run()?;
    with_app(App::shutdown);
    APP.with(|a| *a.borrow_mut() = None);
    Ok(())
}

pub(super) fn install_video(
    ui: &AppWindow,
    player: &Player,
    counters: &Arc<Counters>,
    display_hz: &Arc<AtomicU64>,
    scale: &Arc<ScaleState>,
) {
    let (player, counters, display_hz) = (player.clone(), counters.clone(), display_hz.clone());
    let scale = scale.clone();
    let weak = ui.as_weak();
    let mut video: Option<Video> = None;
    let result = ui.window().set_rendering_notifier(move |state, api| {
        use slint::RenderingState as S;
        match state {
            S::RenderingSetup => {
                let display = || {
                    let native = weak
                        .upgrade()
                        .map_or(NativeDisplay::None, |ui| native_display(&ui));
                    watch_refresh_rate(&player, &display_hz, &native, weak.clone(), scale.clone());
                    native
                };
                match Video::setup(api, &player, display) {
                    Ok(v) => video = Some(v),
                    Err(e) => {
                        eprintln!("mio: cannot set up video: {e}");
                        std::process::exit(2);
                    }
                }
            }
            S::BeforeRendering => {
                if let (Some(video), Some(ui)) = (video.as_mut(), weak.upgrade()) {
                    video.before_rendering(&ui, &player, &counters);
                }
            }
            S::RenderingTeardown => {
                if let Some(mut v) = video.take() {
                    v.teardown(&player);
                }
            }
            _ => {}
        }
    });
    if let Err(e) = result {
        eprintln!("mio: cannot install the video renderer: {e}");
        std::process::exit(2);
    }
}

pub(super) fn native_display(ui: &AppWindow) -> NativeDisplay {
    let display = match ui
        .window()
        .window_handle()
        .display_handle()
        .map(|h| h.as_raw())
    {
        Ok(RawDisplayHandle::Wayland(h)) => NativeDisplay::Wayland(h.display.as_ptr()),
        Ok(RawDisplayHandle::Xlib(h)) => h
            .display
            .map_or(NativeDisplay::None, |d| NativeDisplay::X11(d.as_ptr())),
        _ => NativeDisplay::None,
    };
    let name = match display {
        NativeDisplay::Wayland(_) => "wayland",
        NativeDisplay::X11(_) => "x11",
        NativeDisplay::None => "none",
    };
    eprintln!("mio: native display handed to mpv: {name}");
    display
}

pub(super) fn watch_refresh_rate(
    player: &Player,
    display_hz: &Arc<AtomicU64>,
    display: &NativeDisplay,
    ui: slint::Weak<AppWindow>,
    scale: Arc<ScaleState>,
) {
    let forced = std::env::var("MIO_DISPLAY_HZ")
        .ok()
        .and_then(|v| v.parse::<f64>().ok());
    match (forced, display) {
        (Some(hz), _) => {
            player.set_display_fps(hz);
            display_hz.store(hz.to_bits(), Ordering::Release);
        }
        (None, NativeDisplay::Wayland(_)) => {
            let (player, shared) = (player.clone(), display_hz.clone());
            display::watch_wayland(
                move |hz| {
                    player.set_display_fps(hz);
                    shared.store(hz.to_bits(), Ordering::Release);
                },
                move |panel| {
                    scale.set_auto(theme::auto_scale(
                        panel.width_px,
                        panel.height_px,
                        panel.width_mm,
                        panel.height_mm,
                    ));
                    let scale = scale.effective();
                    let ui = ui.clone();
                    let _ = slint::invoke_from_event_loop(move || set_scale(&ui, scale));
                },
            );
        }
        _ => {}
    }
}

pub(super) fn set_scale(ui: &slint::Weak<AppWindow>, scale: f32) {
    if let Some(ui) = ui.upgrade() {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
    }
}

pub(super) fn watch_pointer(ui: &AppWindow) {
    use slint::winit_030::winit::event::{ElementState, TouchPhase, WindowEvent};
    use slint::winit_030::{EventResult, WinitWindowAccessor};
    let cursor = std::cell::Cell::new((0.0f64, 0.0f64));
    let weak = ui.as_weak();
    let set_touch = move |touch: bool| {
        if let Some(ui) = weak.upgrade() {
            ui.global::<crate::Player>().set_touch(touch);
        }
    };
    ui.window().on_winit_window_event(move |window, event| {
        let mut press = None;
        match event {
            WindowEvent::Touch(touch) => {
                set_touch(true);
                window.with_winit_window(|w| w.set_cursor_visible(false));
                match touch.phase {
                    TouchPhase::Started => press = Some((true, touch.location.x, touch.location.y)),
                    TouchPhase::Ended => press = Some((false, touch.location.x, touch.location.y)),
                    _ => {}
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                set_touch(false);
                window.with_winit_window(|w| w.set_cursor_visible(true));
                cursor.set((position.x, position.y));
                with_app(App::user_active);
            }
            WindowEvent::MouseInput { state, .. } => {
                press = Some((
                    *state == ElementState::Pressed,
                    cursor.get().0,
                    cursor.get().1,
                ))
            }
            _ => {}
        }
        match press {
            Some((true, x, y)) => {
                let scale = f64::from(window.scale_factor());
                with_app(|a| {
                    a.user_active();
                    a.osk_kept = false;
                    if let Some(ui) = a.ui() {
                        ui.global::<crate::Focus>().set_visible(false);
                    }
                    if a.developer {
                        eprintln!(
                            "mio: press at {:.0},{:.0} on {:?}",
                            x / scale,
                            y / scale,
                            a.screen
                        );
                    }
                });
            }
            Some((false, _, y)) => {
                let y = y as f32 / window.scale_factor();
                slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                    with_app(|a| a.tap_released(y));
                });
            }
            None => {}
        }
        EventResult::Propagate
    });
}
