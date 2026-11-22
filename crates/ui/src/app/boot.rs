use super::APP;
use super::App;
use super::Deps;
use super::PlayerLive;
use super::PlayerView;
use super::Remote;
use super::Search;
use super::bluetooth;
use super::browse;
use super::choiceui;
use super::extensionsui;
use super::findui;
use super::metaui;
use super::onboardingui;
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
use crate::screen::Screen;
use crate::settings::{DataState, FoldersState, Prefs, SettingsState};
use crate::theme;
use crate::video::Video;
use anyhow::{Context, Result};
use mio_core::library::Library;
use mio_player::{NativeDisplay, Player};
use mio_store::Store;
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use slint::{ComponentHandle, Timer};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

pub struct ScaleState {
    pick: AtomicU32,
    auto: AtomicU32,
    cap: AtomicU32,
    from_env: bool,
}

impl ScaleState {
    pub(super) fn new(pick: Option<f32>, from_env: bool) -> Self {
        Self {
            pick: AtomicU32::new(pick.map_or(0, f32::to_bits)),
            auto: AtomicU32::new(0),
            cap: AtomicU32::new(0),
            from_env,
        }
    }

    pub(super) fn set_cap(&self, cap: f32) {
        self.cap.store(cap.to_bits(), Ordering::Release);
    }

    pub(super) fn cap(&self) -> f32 {
        if self.from_env {
            return 0.0;
        }
        f32::from_bits(self.cap.load(Ordering::Acquire))
    }

    pub(super) fn env_forced(&self) -> bool {
        self.from_env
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
        let pick = load(&self.pick);
        let cap = load(&self.cap);
        if pick >= 1.0 {
            return if cap >= 1.0 && !self.from_env {
                pick.min(cap)
            } else {
                pick
            };
        }
        Some(load(&self.auto)).filter(|v| *v >= 1.0).unwrap_or(1.0)
    }
}

pub fn run(deps: Deps, on_ready: impl FnOnce(Remote)) -> Result<()> {
    if let Some(want) = deps.store.setting("kb_layout").ok().flatten()
        && want != mio_system::current_layout()
        && let Err(e) = mio_system::request_layout(&want)
    {
        eprintln!("mio: cannot use the saved keyboard layout: {e:#}");
    }
    let ui = AppWindow::new().context("cannot create the window")?;
    ui.set_boot_cover(std::env::var_os("MIO_BOOT_COVER").is_some_and(|v| v == "1"));
    watch_pointer(&ui);
    slint::Timer::single_shot(Duration::ZERO, || {
        with_app(App::user_active);
    });
    let prefs = Prefs::load(&*deps.store);
    deps.store.set_sharing(prefs.share_cache);
    mio_core::resume::set_watched_percent(prefs.mark_watched);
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
                    with_app(App::on_wake);
                });
            }
        }
    };
    mio_player::hwdec::start();
    let player = Player::new(config, wake).context("cannot start libmpv")?;
    let counters = Arc::new(Counters::default());
    let display_hz = Arc::new(AtomicU64::new(f64::NAN.to_bits()));

    let scale_override = std::env::var("MIO_SCALE")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| (1.0..=3.0).contains(v))
        .or_else(|| theme::load_scale_override(&*deps.store));
    ui.global::<crate::Theme>()
        .set_palette(theme::palette(theme::Theme::load(&*deps.store)));
    let scale = Arc::new(ScaleState::new(
        scale_override,
        std::env::var_os("MIO_SCALE").is_some(),
    ));
    if let Some(scale) = scale_override {
        set_scale(&ui.as_weak(), scale);
    }
    install_video(&ui, &player, &counters, &display_hz, &scale, &deps.store);

    let meta = crate::meta::Meta::new(mio_anilist::Service::start(deps.store.clone(), |event| {
        post(move |app| app.meta_event(event))
    }));
    let ext = extensionsui::ExtState::start(deps.store.clone());
    let aliases = Arc::new(mio_store::AliasStore::new(deps.store));
    let thumbs = mio_player::Thumbnailer::new(|frame| {
        post(move |a| a.thumb_ready(frame));
    })
    .map_err(|e| eprintln!("mio: no seek previews: {e:#}"))
    .ok();
    let prober = mio_player::Prober::new(|path, info| {
        post(move |a| a.file_details_ready(path, info));
    })
    .map_err(|e| eprintln!("mio: no file details: {e:#}"))
    .ok();
    let tune = crate::tune::Tune {
        boost,
        evener,
        ..crate::tune::Tune::default()
    };
    let mut app = App {
        ui: ui.as_weak(),
        view: PlayerView::new(),
        modals: Default::default(),
        live: PlayerLive::new(display_hz.clone(), tune, thumbs),
        net: system::NetUi::new(),
        meta: metaui::MetaUi::new(meta),
        find: findui::FindUi::new(decoded),
        files: browse::files::FilesUi::new(prober),
        choices: choiceui::Choices::new(),
        store: aliases.clone(),
        aliases,
        player: player.clone(),
        torrents: torrents::Torrents::new(torrent_prefs),
        upnext: upnext::UpNext::new(),
        skip_times: Default::default(),
        counters: counters.clone(),
        prefs,
        scale,
        library: Library::default(),
        scanned: Library::default(),
        scanning: false,
        scanned_roots: Vec::new(),
        scan: Default::default(),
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
        toolbar_at: None,
        notice: String::new(),
        developer: false,
        developer_pending: false,
        updates: Default::default(),
        releases: Default::default(),
        devlink: Default::default(),
        show_stats: deps.show_stats,
        esc_quits: deps.esc_quits,
        ignore_input: deps.ignore_input,
        video_sync_fixed: deps.video_sync_fixed,
        prefs_timer: Timer::default(),
        stick: deps.stick,
        data: deps.data,
        unbound: deps.unbound,
        sound: sound::Sound::default(),
        typing: Default::default(),
        btstate: bluetooth::BtState::default(),
        onboarding: None,
        setup: onboardingui::Setup::default(),
        ejecting: false,
        stick_back_waiting: false,
        deleted: None,
        home_history: false,
        overlays: crate::overlays::Overlays::default(),
        toast_timer: Timer::default(),
        search_timer: Timer::default(),
        hero_timer: Timer::default(),
        hero_turns: crate::home::HeroTurns::default(),
        preview: None,
        shows: None,
        schedule: schedule::ScheduleState::default(),
        ext,
        shares: Default::default(),
        bitlocker: Default::default(),
        eap: Default::default(),
        accounts: Default::default(),
        vpn: Default::default(),
        pads: Default::default(),
        energy: shell::Energy::new(hardware.backlight),
        night: Default::default(),
        system_info: Default::default(),
    };
    app.apply_prefs_to_player();
    app.init_system();
    app.init_shell();
    app.apply_night_light(true);
    mio_system::watch_sleep(
        |lock| {
            let _ = slint::invoke_from_event_loop(move || {
                let _lock = lock;
                with_app(App::before_sleep);
            });
        },
        || {
            let _ = slint::invoke_from_event_loop(|| {
                with_app(App::night_light_resumed);
            });
        },
    );
    app.load_accounts();
    app.apply_look();
    app.rebuild_home();
    app.start_scan();
    app.restore_shares();
    app.restore_bitlocker_keys();
    if std::env::var_os("MIO_AUTOMOUNT").is_some() {
        app.refresh_drives();
    }
    if let Some(path) = deps.open {
        app.start(path, None);
    }
    APP.with(|a| *a.borrow_mut() = Some(Rc::new(RefCell::new(app))));
    wire_callbacks(&ui);
    with_app(App::show_screen);
    with_app(App::on_wake);
    slint::Timer::single_shot(std::time::Duration::ZERO, || {
        with_app(App::restore_extensions);
    });
    on_ready(Remote {
        player,
        counters,
        display_hz,
    });

    ui.run().context("the window event loop failed")?;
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
    store: &Arc<dyn Store>,
) {
    let (player, counters, display_hz) = (player.clone(), counters.clone(), display_hz.clone());
    let fail = {
        let store = store.clone();
        move || -> ! {
            let _ = store.flush();
            std::process::exit(2)
        }
    };
    let scale = scale.clone();
    let weak = ui.as_weak();
    let mut video: Option<Video> = None;
    let mut cover = ui.get_boot_cover();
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
                        fail();
                    }
                }
            }
            S::BeforeRendering => {
                if let (Some(video), Some(ui)) = (video.as_mut(), weak.upgrade()) {
                    video.before_rendering(&ui, &player, &counters);
                }
            }
            S::AfterRendering if cover => {
                cover = false;
                let weak = weak.clone();
                slint::Timer::single_shot(Duration::ZERO, move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.set_boot_revealed(true);
                        let weak = ui.as_weak();
                        slint::Timer::single_shot(Duration::from_millis(300), move || {
                            if let Some(ui) = weak.upgrade() {
                                ui.set_boot_cover(false);
                            }
                        });
                    }
                });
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
        let _ = store.flush();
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
                    scale.set_cap(theme::max_scale(panel.height_px));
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
                with_app(move |a| {
                    a.user_active();
                    a.choices.osk_kept = false;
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
                    with_app(move |a| {
                        a.hide_focus();
                        a.tap_released(y);
                    });
                });
            }
            None => {}
        }
        EventResult::Propagate
    });
}
