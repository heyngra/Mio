use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use mio_core::chapters::skip_target;
use mio_core::library::{Library, build_library};
use mio_core::media::MediaKey;
use mio_core::resume::{Progress, resume_position, worth_saving};
use mio_player::{NativeDisplay, Player, PlayerConfig, State};
use mio_sources::drives::{self, Place};
use mio_sources::local;
use mio_store::{Store, WatchRecord};
use mio_system::Backlight;
use mio_system::stick::Stick;
use mio_system::wifi::{Network, Wifi};
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::browser::BrowserState;
use crate::display;
use crate::fmt;
use crate::gesture::{Gesture, Taps};
use crate::home::HomeState;
use crate::input::{self, Input, Key};
use crate::library::LibraryState;
use crate::metrics::Counters;
use crate::nav::ListNav;
use crate::onboarding;
use crate::rows::{Marker, Row, model_index};
use crate::screen::{Action, BrowseMode, Screen};
use crate::series::SeriesState;
use crate::settings::{DataState, FoldersState, Outcome, Prefs, SettingsState};
use crate::theme;
use crate::tracks::{Menu, next_in_cycle};
use crate::video::Video;
use crate::wifi_screen::{self, NetAction, WifiState};
use crate::{AppWindow, RowData};

mod accountsui;
mod bluetooth;
mod browse;
mod cardmenu;
mod choiceui;
#[cfg_attr(not(unix), allow(dead_code))]
mod devlink;
#[cfg_attr(not(unix), allow(dead_code))]
mod devquery;
mod editui;
mod extensionsui;
mod field;
mod findui;
mod libmenu;
mod listhome;
mod listui;
mod listwrite;
mod metaui;
mod onboardingui;
mod picker;
mod playerui;
mod preview;
mod schedule;
mod settingsui;
mod sheets;
mod shell;
mod shows;
mod sound;
mod statusfacet;
mod system;
mod torrents;
mod torrentset;
mod updateui;
mod upnext;

const SCAN_DEPTH: usize = 8;
const HISTORY_LIMIT: usize = 50;
const OVERLAY_TIMEOUT: Duration = Duration::from_secs(3);
const TICK: Duration = Duration::from_millis(250);
const POKE_THROTTLE: Duration = Duration::from_millis(200);
const PREFS_SAVE_DELAY: Duration = Duration::from_secs(1);
const SEEK_STEP: f64 = 5.0;
const SEEK_STEP_LONG: f64 = 30.0;
const VOLUME_STEP: i32 = 5;

pub struct Deps {
    pub store: Arc<dyn Store>,
    pub player_config: PlayerConfig,
    pub open: Option<PathBuf>,
    pub show_stats: bool,
    pub esc_quits: bool,
    pub ignore_input: bool,
    pub stick: Option<Stick>,
    pub data: DataState,
    pub profile: Option<PathBuf>,
    pub snapshots: Option<PathBuf>,
    pub snapshot_clip: Option<PathBuf>,
    pub snapshot_repo: Option<String>,
}

pub fn refresh() {
    post(App::store_detached);
}

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<App>>>> = const { RefCell::new(None) };
}

pub(crate) fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    let app = APP.with(|a| a.borrow().clone())?;
    let mut guard = app.try_borrow_mut().ok()?;
    Some(f(&mut guard))
}

fn post(f: impl FnOnce(&mut App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        with_app(f);
    });
}

pub struct ScaleState {
    pick: AtomicU32,
    auto: AtomicU32,
}

impl ScaleState {
    fn new(pick: Option<f32>) -> Self {
        Self {
            pick: AtomicU32::new(pick.map_or(0, f32::to_bits)),
            auto: AtomicU32::new(0),
        }
    }

    fn set_pick(&self, pick: Option<f32>) {
        self.pick
            .store(pick.map_or(0, f32::to_bits), Ordering::Release);
    }

    fn set_auto(&self, auto: f32) {
        self.auto.store(auto.to_bits(), Ordering::Release);
    }

    fn effective(&self) -> f32 {
        let load = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Acquire));
        [load(&self.pick), load(&self.auto)]
            .into_iter()
            .find(|v| *v >= 1.0)
            .unwrap_or(1.0)
    }
}

#[derive(Clone)]
pub struct Remote {
    pub player: Player,
    pub counters: Arc<Counters>,
    pub state: Arc<Mutex<State>>,
    display_hz: Arc<AtomicU64>,
}

impl Remote {
    pub fn open(&self, path: PathBuf) {
        post(move |app| app.start(path, None));
    }

    pub fn display_hz(&self) -> Option<f64> {
        Some(f64::from_bits(self.display_hz.load(Ordering::Acquire))).filter(|v| !v.is_nan())
    }

    pub fn close(&self) {
        let _ = slint::quit_event_loop();
    }
}

enum Playable {
    File(PathBuf),
    Stream(StreamSpec),
}

struct StreamSpec {
    url: String,
    title: String,
    key: MediaKey,
    header: (String, String),
    next: Option<usize>,
}

#[derive(Clone)]
enum Next {
    File(PathBuf),
    Stream(usize),
    Find { show: i64, episode: u32 },
}

struct Playing {
    key: MediaKey,
    title: String,
    header: (String, String),
    series: Option<usize>,
    next: Option<Next>,
    stream: bool,
    last_save: Instant,
    ended_handled: bool,
    was_paused: bool,
    listed: bool,
    chain_asked: bool,
}

#[derive(Default)]
struct Search {
    query: String,
    typing: bool,
    osk: bool,
    scope: usize,
    filters: bool,
    facets: Facets,
    bar: Option<usize>,
    shelf: usize,
    nav: ListNav,
    anilist: AniSearch,
}

#[derive(Default)]
struct AniSearch {
    filter: Option<mio_anilist::Filter>,
    token: u64,
    page: u32,
    raw: Vec<Arc<mio_anilist::Show>>,
    shows: Vec<Arc<mio_anilist::Show>>,
    more: bool,
    loading: bool,
    failed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShelfKind {
    Local,
    AniList,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchStatus {
    Airing,
    Finished,
    Upcoming,
}

impl SearchStatus {
    const ALL: [SearchStatus; 3] = [
        SearchStatus::Airing,
        SearchStatus::Finished,
        SearchStatus::Upcoming,
    ];

    fn label(self) -> &'static str {
        match self {
            SearchStatus::Airing => "Airing",
            SearchStatus::Finished => "Finished",
            SearchStatus::Upcoming => "Not yet aired",
        }
    }

    fn anilist(self) -> &'static str {
        match self {
            SearchStatus::Airing => "RELEASING",
            SearchStatus::Finished => "FINISHED",
            SearchStatus::Upcoming => "NOT_YET_RELEASED",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListFacet {
    Status(mio_accounts::ListStatus),
    NotOnList,
}

impl ListFacet {
    fn label(self) -> &'static str {
        match self {
            ListFacet::Status(s) => s.label(),
            ListFacet::NotOnList => "Not on my list",
        }
    }
}

impl Search {
    fn new() -> Self {
        Self {
            filters: true,
            ..Self::default()
        }
    }
}

#[derive(Default)]
struct Facets {
    genre: Option<String>,
    year: Option<u32>,
    season: Option<(&'static str, u32)>,
    format: Option<&'static str>,
    status: Option<SearchStatus>,
    list: Option<ListFacet>,
}

impl Facets {
    fn is_empty(&self) -> bool {
        self.genre.is_none()
            && self.year.is_none()
            && self.season.is_none()
            && self.format.is_none()
            && self.status.is_none()
            && self.list.is_none()
    }
}

struct PlayerView {
    back_to: Screen,
    series_back: Screen,
    overlay_shown: bool,
    last_poke: Instant,
    menu: Option<(Menu, ListNav)>,
    sub_files: Option<BrowserState>,
    file_dir: Option<PathBuf>,
    gesture: Gesture,
    taps: Taps,
    hold_timer: Timer,
    tap_timer: Timer,
    hud_timer: Timer,
    seek_slow: bool,
    seek_timer: Timer,
    segs_key: Option<(usize, u64)>,
    raised: Option<bool>,
    scrub: Option<f32>,
    next_cancelled: bool,
    next_at: Option<Instant>,
    auto_skipped: Option<u64>,
    next_timer: Timer,
    stats_window: (Instant, u64, f64),
    watch_timer: Timer,
    watch: (u64, f64, Option<Instant>),
}

impl PlayerView {
    fn new() -> Self {
        Self {
            back_to: Screen::Home,
            series_back: Screen::Home,
            overlay_shown: false,
            last_poke: Instant::now(),
            menu: None,
            sub_files: None,
            file_dir: None,
            gesture: Gesture::default(),
            taps: Taps::default(),
            hold_timer: Timer::default(),
            tap_timer: Timer::default(),
            hud_timer: Timer::default(),
            seek_slow: false,
            seek_timer: Timer::default(),
            segs_key: None,
            raised: None,
            scrub: None,
            next_cancelled: false,
            next_at: None,
            auto_skipped: None,
            next_timer: Timer::default(),
            stats_window: (Instant::now(), 0, 0.0),
            watch_timer: Timer::default(),
            watch: (0, 0.0, None),
        }
    }
}

pub struct App {
    ui: slint::Weak<AppWindow>,
    store: Arc<dyn Store>,
    player: Player,
    torrents: torrents::Torrents,
    upnext: upnext::UpNext,
    counters: Arc<Counters>,
    shared: Arc<Mutex<State>>,
    display_hz: Arc<AtomicU64>,
    prefs: Prefs,
    scale: Arc<ScaleState>,
    library: Library,
    scanning: bool,
    /// Counts scans, so a slow scan of an older folder list cannot land after a newer one.
    scan: u64,
    screen: Screen,
    home: HomeState,
    library_view: LibraryState,
    series: Option<SeriesState>,
    browser: Option<BrowserState>,
    settings: SettingsState,
    folders: FoldersState,
    search: Search,
    rows: Vec<Row>,
    toolbar: Vec<Action>,
    notice: String,
    view: PlayerView,
    tune: crate::tune::Tune,
    playing: Option<Playing>,
    pstate: State,
    save_failed: bool,
    developer: bool,
    updates: updateui::Updates,
    devlink: devlink::DevLink,
    show_stats: bool,
    esc_quits: bool,
    ignore_input: bool,
    overlay_timer: Timer,
    tick_timer: Timer,
    prefs_timer: Timer,
    stick: Option<Stick>,
    profile: Option<PathBuf>,
    data: DataState,
    backlight: Option<Backlight>,
    wifi: WifiState,
    wifi_client: Option<Wifi>,
    wifi_refreshing: bool,
    wifi_timer: Timer,
    password_for: Option<Network>,
    net_status: String,
    sound: sound::Sound,
    btstate: bluetooth::BtState,
    onboarding: Option<onboarding::Step>,
    ejecting: bool,
    layouts: ListNav,
    kb_test: String,
    kb_osk: bool,
    osk_kept: bool,
    thumbs: Option<mio_player::Thumbnailer>,
    prober: Option<mio_player::Prober>,
    keep_awake: Option<std::process::Child>,
    wifi_off: bool,
    dim_timer: slint::Timer,
    details_timer: slint::Timer,
    dimmed_from: Option<u8>,
    last_active: Option<Instant>,
    file_info: std::collections::HashMap<PathBuf, mio_player::MediaInfo>,
    probed_dir: std::cell::RefCell<Option<PathBuf>>,
    stick_usage: Option<(u64, Option<f32>)>,
    zones: Vec<mio_system::timezone::Zone>,
    tz_nav: ListNav,
    wifi_picked: bool,
    pw_caret: usize,
    show_password: bool,
    sheet_focus: usize,
    card_menu: Option<cardmenu::MenuState>,
    library_menu: Option<libmenu::MenuState>,
    deleted: Option<mio_store::torrent_history::Removed>,
    home_history: bool,
    theme_nav: ListNav,
    overlays: crate::overlays::Overlays,
    toast_timer: Timer,
    clock_timer: Timer,
    battery: Option<mio_system::Battery>,
    battery_stages: shell::BatteryStages,
    meta: crate::meta::Meta,
    meta_timer: Timer,
    meta_retry_timer: Timer,
    meta_refresh_timer: Timer,
    meta_offline: bool,
    meta_rebuild: bool,
    search_timer: Timer,
    hero_timer: Timer,
    preview: Option<preview::Preview>,
    shows: Option<shows::ShowsState>,
    home_lists: Vec<Vec<std::sync::Arc<mio_anilist::Show>>>,
    home_lists_token: u64,
    home_lists_at: Option<std::time::Instant>,
    home_lists_failed: Option<std::time::Instant>,
    schedule: schedule::ScheduleState,
    picker: Option<picker::PickerState>,
    status_facet: Option<usize>,
    ext: extensionsui::ExtState,
    aliases: Arc<mio_store::AliasStore>,
    find: Option<findui::Find>,
    find_tokens: u64,
    find_wait: Timer,
    find_answered: std::collections::HashMap<i64, Vec<String>>,
    decoded: std::collections::HashMap<String, bool>,
    accounts: accountsui::AccountsState,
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

fn install_video(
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

fn native_display(ui: &AppWindow) -> NativeDisplay {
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

fn watch_refresh_rate(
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

fn set_scale(ui: &slint::Weak<AppWindow>, scale: f32) {
    if let Some(ui) = ui.upgrade() {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
    }
}

fn wire_callbacks(ui: &AppWindow) {
    onboardingui::wire(ui);
    accountsui::wire(ui);
    choiceui::wire(ui);
    extensionsui::wire(ui);
    sheets::wire(ui);
    picker::wire(ui);
    statusfacet::wire(ui);
    listui::wire(ui);
    editui::wire(ui);
    cardmenu::wire(ui);
    libmenu::wire(ui);
    ui.on_key(|text, shift| with_app(|a| a.key(text.as_str(), shift)).unwrap_or(false));
    torrents::wire(ui);
    findui::wire(ui);
    ui.on_row_clicked(|i| {
        with_app(|a| a.row_clicked(i as usize));
    });
    ui.on_theme_picked(|i| {
        with_app(|a| a.pick_theme(i as usize));
    });
    ui.on_toolbar_clicked(|i| {
        with_app(|a| a.toolbar_clicked(i as usize));
    });
    ui.on_search_clicked(|| {
        with_app(|a| a.handle(Action::Search));
    });
    ui.on_osk_typed(|text| {
        with_app(|a| a.osk_typed(text.as_str()));
    });
    ui.on_osk_close(|| {
        with_app(App::close_osk);
    });
    let p = ui.global::<crate::Player>();
    p.on_pointer_moved(|| {
        with_app(App::pointer_moved);
    });
    p.on_video_down(|x, y| {
        with_app(|a| a.video_down(x, y));
    });
    p.on_video_move(|x, y, w, h| {
        with_app(|a| a.video_move(x, y, w, h));
    });
    p.on_video_up(|x, _y, w, _h| {
        with_app(|a| a.video_up(x, w));
    });
    p.on_video_cancel(|| {
        with_app(App::video_cancel);
    });
    p.on_seek_scrub(|f| {
        with_app(|a| a.seek_scrub(f));
    });
    p.on_seek_commit(|f| {
        with_app(|a| a.seek_commit(f));
    });
    p.on_volume_set(|f| {
        with_app(|a| a.set_volume_fraction(f));
    });
    p.on_toggle_pause(|| {
        with_app(App::toggle_pause);
    });
    p.on_toggle_mute(|| {
        with_app(App::toggle_mute);
    });
    p.on_jump(|d| {
        with_app(|a| a.jump(d));
    });
    p.on_cycle_speed(|| {
        with_app(App::cycle_speed);
    });
    p.on_open_sheet(|i| {
        with_app(|a| a.toggle_menu(Menu::from_tab(i)));
    });
    p.on_close_sheet(|| {
        with_app(App::close_menu);
    });
    p.on_sheet_pick(|i| {
        with_app(|a| a.pick(i as usize));
    });
    p.on_sheet_step(|i, d| {
        with_app(|a| a.sheet_step(i as usize, d));
    });
    p.on_sheet_option(|i, j| {
        with_app(|a| a.sheet_option(i as usize, j as usize));
    });
    p.on_sheet_switch(|i, on| {
        with_app(|a| a.sheet_switch(i as usize, on));
    });
    p.on_next_now(|| {
        with_app(App::play_next);
    });
    p.on_next_cancel(|| {
        with_app(App::cancel_next);
    });
    p.on_next_change(|| {
        with_app(App::next_change);
    });
    p.on_skip(|| {
        with_app(App::skip);
    });
    p.on_back(|| {
        with_app(|a| a.handle(Action::Back));
    });
    p.on_next(|| {
        with_app(App::play_next);
    });
    let b = ui.global::<crate::Browse>();
    b.on_card_clicked(|r, c| {
        with_app(|a| a.card_clicked(r as usize, c as usize));
    });
    b.on_grid_clicked(|i| {
        with_app(|a| a.grid_clicked(i as usize));
    });
    b.on_lib_held(|i| {
        with_app(|a| a.library_held(i as usize));
    });
    b.on_lib_chip_picked(|i| {
        with_app(|a| a.library_chip_picked(i as usize));
    });
    b.on_series_back(|| {
        with_app(App::series_back);
    });
    b.on_series_source_picked(|i| {
        with_app(|a| a.series_source_picked(i as usize));
    });
    b.on_series_action_picked(|i| {
        with_app(|a| {
            if a.screen == Screen::Preview {
                a.preview_action(i as usize);
            } else {
                a.series_action(i as usize);
            }
        });
    });
    b.on_series_range_picked(|i| {
        with_app(|a| {
            if a.screen == Screen::Preview {
                a.preview_range_picked(i as usize);
            } else {
                a.series_range_picked(i as usize);
            }
        });
    });
    b.on_series_episode_picked(|i| {
        with_app(|a| {
            if a.screen == Screen::Preview {
                a.preview_item_picked(i as usize);
            } else {
                a.series_episode_picked(i as usize);
            }
        });
    });
    b.on_series_tab_picked(|i| {
        with_app(|a| {
            if a.screen == Screen::Preview {
                a.preview_tab_picked(i as usize);
            } else {
                a.series_tab_picked(i as usize);
            }
        });
    });
    b.on_series_related_picked(|i| {
        with_app(|a| {
            if a.screen == Screen::Preview {
                a.preview_item_picked(i as usize);
            } else {
                a.series_related_picked(i as usize);
            }
        });
    });
    b.on_series_synopsis_picked(|| {
        with_app(|a| {
            if a.screen == Screen::Preview {
                a.preview_synopsis_picked();
            } else {
                a.series_synopsis_picked();
            }
        });
    });
    b.on_schedule_week_picked(|i| {
        with_app(|a| a.schedule_mode_picked(i as usize));
    });
    b.on_schedule_my_list_toggled(|| {
        with_app(|a| a.schedule_toggle(true));
    });
    b.on_schedule_hide_aired_toggled(|| {
        with_app(|a| a.schedule_toggle(false));
    });
    b.on_schedule_today(|| {
        with_app(|a| a.schedule_shift(0));
    });
    b.on_schedule_shift(|d| {
        with_app(|a| a.schedule_shift(d as i64));
    });
    b.on_schedule_show(|d, i| {
        with_app(|a| a.schedule_show_clicked(d as usize, i as usize));
    });
    b.on_schedule_season_picked(|i| {
        with_app(|a| a.schedule_poster_clicked(i as usize));
    });
    b.on_shows_back(|| {
        with_app(App::shows_back);
    });
    b.on_shows_picked(|i| {
        with_app(|a| a.shows_picked(i as usize));
    });
    b.on_shows_seen(|n| {
        with_app(|a| a.shows_seen(n as usize));
    });
    b.on_schedule_sort_clicked(|| {
        with_app(App::schedule_sort_clicked);
    });
    b.on_schedule_season_seen(|n| {
        with_app(|a| a.schedule_season_seen(n as usize));
    });
    b.on_search_focus(|| {
        with_app(App::search_focus);
    });
    b.on_search_clear(|| {
        with_app(App::search_clear);
    });
    b.on_search_filters_toggled(|| {
        with_app(App::search_filters_toggled);
    });
    b.on_search_scope_picked(|i| {
        with_app(|a| a.search_scope_picked(i as usize));
    });
    b.on_search_chip_picked(|i| {
        with_app(|a| a.search_chip_picked(i as usize));
    });
    b.on_search_result(|s, c| {
        with_app(|a| a.search_result(s as usize, c as usize));
    });
    b.on_search_more(|s| {
        with_app(|a| a.search_more(s as usize));
    });
    b.on_files_drive(|i| {
        with_app(|a| a.files_drive(i as usize));
    });
    b.on_files_row(|i| {
        with_app(|a| a.files_row(i as usize));
    });
    b.on_files_crumb(|i| {
        with_app(|a| a.files_crumb(i as usize));
    });
    b.on_files_add_folder(|| {
        with_app(App::files_add_folder);
    });
    b.on_files_refresh(|| {
        with_app(App::files_refresh);
    });
    b.on_hero_play(|| {
        with_app(|a| a.hero_action(0));
    });
    b.on_hero_episodes(|| {
        with_app(|a| a.hero_action(1));
    });
    b.on_shelf_more(|row| {
        with_app(|a| {
            let Some(shelf) = a.home.shelves.get(row as usize) else {
                return;
            };
            let (title, schedule, planning) = (
                shelf.title.clone(),
                shelf.more == "Schedule",
                shelf.more == "Library",
            );
            if schedule {
                a.navigate(3);
            } else if planning {
                a.open_library_planning();
            } else if a.open_home_list(&title) {
            } else {
                a.toggle_history(!a.home_history);
            }
        });
    });
    b.on_grid_cols_changed(|n| {
        with_app(|a| a.grid_cols(n as usize));
    });
    let settings = ui.global::<crate::Settings>();
    settings.on_nav_picked(|i| {
        with_app(|a| a.cat_clicked(i as usize));
    });
    settings.on_row_picked(|i| {
        with_app(|a| a.settings_row(i as usize));
    });
    ui.global::<crate::SettingsSliders>().on_changed(|id, v| {
        with_app(|a| a.settings_slider(id as usize, v));
    });
    settings.on_theme_picked(|i| {
        with_app(|a| a.pick_theme(i as usize));
    });
    ui.on_navigate(|i| {
        with_app(|a| a.navigate(i));
    });
    ui.on_open_quick(|| {
        with_app(|a| a.open_status_sheet(1));
    });
    ui.on_open_mixer(|| {
        with_app(|a| a.open_status_sheet(2));
    });
    ui.on_toast_action(|id| {
        with_app(|a| a.toast_action(id));
    });
    ui.on_toast_dismiss(|id| {
        with_app(|a| a.toast_dismiss(id));
    });
    ui.on_modal_choice(|i| {
        with_app(|a| a.modal_choice(i));
    });
}

fn to_model(rows: &[Row]) -> ModelRc<RowData> {
    let data: Vec<RowData> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| RowData {
            kicker: r.kicker.clone().into(),
            thumb: Default::default(),
            badge: Default::default(),
            title: r.title.clone().into(),
            subtitle: r.subtitle.clone().into(),
            trailing: r.trailing.clone().into(),
            progress: r.progress.unwrap_or(-1.0),
            marker: match r.marker {
                Marker::None => 0,
                Marker::Accent => 1,
                Marker::Done => 2,
                Marker::Dim => 3,
            },
            kind: r.kind,
            corners: panel_corners(rows, i),
            icon: crate::icons::icon(&r.icon),
        })
        .collect();
    ModelRc::new(VecModel::from(data))
}

fn panel_corners(rows: &[Row], at: usize) -> i32 {
    let opens = at == 0 || rows[at - 1].kind != 0;
    let closes = at + 1 == rows.len() || rows[at + 1].kind != 0;
    let mut corners = 0;
    if opens {
        corners |= 1;
    }
    if closes {
        corners |= 2;
    }
    corners
}

impl App {
    fn ui(&self) -> Option<AppWindow> {
        self.ui.upgrade()
    }

    fn on_wake(&mut self) {
        if let Some(state) = self.player.poll_state() {
            self.apply_state(state);
        }
        if self.screen == Screen::Player
            && self.player.frame_pending()
            && let Some(ui) = self.ui()
        {
            ui.window().request_redraw();
        }
    }

    fn apply_state(&mut self, state: State) {
        let seek_started = state.seeking && !self.pstate.seeking;
        let tracks_changed = state.sub_tracks != self.pstate.sub_tracks
            || state.audio_tracks != self.pstate.audio_tracks
            || state.sub_id != self.pstate.sub_id
            || state.audio_id != self.pstate.audio_id;
        self.pstate = state;
        self.follow_seek(seek_started);
        if let Ok(mut shared) = self.shared.lock() {
            *shared = self.pstate.clone();
        }
        self.after_state();
        self.torrent_subtitles_next();
        if self.screen == Screen::Player {
            if tracks_changed {
                self.tracks_changed();
            }
            self.sync_player();
            self.retime();
        }
    }

    fn start_scan(&mut self) {
        self.scan += 1;
        let roots = self.store.folders().unwrap_or_default();
        if roots.is_empty() {
            self.library = Library::default();
            self.scanning = false;
            self.rebuild_home();
            return;
        }
        self.scanning = true;
        let scan = self.scan;
        std::thread::spawn(move || {
            let files = roots
                .iter()
                .flat_map(|root| local::scan_videos(root, SCAN_DEPTH));
            let library = build_library(files);
            post(move |app| {
                if scan == app.scan {
                    app.finish_scan(library);
                }
            });
        });
    }

    fn finish_scan(&mut self, library: Library) {
        self.library = library;
        self.scanning = false;
        self.series = None;
        if self.screen == Screen::Series {
            self.screen = self.view.series_back;
        }
        self.rebuild_library();
        self.rebuild_home();
        self.show_screen();
        self.meta.lookup(&self.library);
        self.refresh_keys();
        self.keep_meta_fresh();
    }

    fn refresh_drives(&mut self) {
        if let Some(b) = &mut self.browser {
            b.mounting = true;
        }
        let data_dir = self.store.data_dir().filter(|_| self.data.on_stick());
        std::thread::spawn(move || {
            if let Err(e) = drives::mount_host_drives_readonly() {
                eprintln!("mio: mounting drives failed: {e:#}");
            }
            let places = drives::places();
            let usage = data_dir.as_deref().map(drives::saved_data_usage);
            post(move |app| {
                app.stick_usage = usage;
                app.finish_mount(places);
            });
        });
        self.show_screen();
    }

    fn finish_mount(&mut self, mut places: Vec<Place>) {
        for folder in self.store.folders().unwrap_or_default() {
            if places.iter().any(|p| p.path == folder) {
                continue;
            }
            let name = folder
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| folder.display().to_string());
            places.push(Place {
                name,
                path: folder,
                locked: false,
                detail: String::new(),
                used: None,
            });
        }
        if let Some(b) = &mut self.browser {
            b.mounting = false;
            b.set_places(places);
            if b.untouched {
                b.open_first_place();
            }
        }
        self.show_screen();
    }

    fn find_series(&self, path: &Path) -> Option<usize> {
        let key = MediaKey::from_path(path);
        self.library
            .series
            .iter()
            .position(|s| s.episodes.iter().any(|e| e.file.key() == key))
    }

    fn start(&mut self, path: PathBuf, series: Option<usize>) {
        if let Some(prober) = &self.prober {
            prober.want(Vec::new());
        }
        self.probed_dir.replace(None);
        let key = MediaKey(path.to_string_lossy().into_owned());
        if key.parse_torrent().is_some() || key.parse_al().is_some() {
            self.torrent_resume_key(&key);
            return;
        }
        self.begin(Playable::File(path), series);
    }

    fn begin(&mut self, what: Playable, series: Option<usize>) {
        self.save_progress(false);
        let (path, stream) = match what {
            Playable::File(path) => (path, None),
            Playable::Stream(spec) => (PathBuf::from(&spec.title), Some(spec)),
        };
        let key = match &stream {
            Some(s) => s.key.clone(),
            None => MediaKey::from_path(&path),
        };
        let start = match self.store.watch(&key) {
            Ok(Some(r)) => resume_position(Some(Progress {
                position: r.position,
                duration: r.duration,
            })),
            _ => 0.0,
        };
        self.player.set_sub_visibility(self.prefs.subtitles);
        if let Some(thumbs) = &self.thumbs {
            if stream.is_some() {
                let ram = self.torrents.thumbnail_url();
                thumbs.open_source(ram.as_deref());
            } else {
                thumbs.open(Some(&path));
            }
        }
        let loaded = match &stream {
            Some(s) => self
                .player
                .load_stream(&s.url, start, self.torrents.mpv_cache()),
            None => self.player.load(&path, start),
        };
        if let Err(e) = loaded {
            eprintln!("mio: cannot load {}: {e:#}", path.display());
        }
        let series = if stream.is_some() {
            None
        } else {
            series.or_else(|| self.find_series(&path))
        };
        let next = series
            .and_then(|i| {
                self.library
                    .series
                    .get(i)
                    .map(|s| (s, self.series_remote(s)))
            })
            .and_then(|(s, remote)| {
                Some(match crate::series::next_row(s, &remote, &path)? {
                    crate::series::Row::Local(i) => Next::File(s.episodes[i].file.path.clone()),
                    crate::series::Row::Remote { show, episode } => Next::Find { show, episode },
                })
            });
        let next = match &stream {
            Some(s) => s
                .next
                .map(Next::Stream)
                .or_else(|| self.stream_next_find(&s.key)),
            None => next,
        };
        self.upnext_reset(stream.is_none());
        let back_to = if self.screen == Screen::Player {
            self.view.back_to
        } else {
            self.screen
        };
        self.view = PlayerView {
            back_to,
            series_back: self.view.series_back,
            overlay_shown: true,
            file_dir: path.parent().map(Path::to_path_buf),
            ..PlayerView::new()
        };
        let header = match &stream {
            Some(s) => s.header.clone(),
            None => self.header_for(&path, series),
        };
        self.playing = Some(Playing {
            title: fmt::display_title(&path),
            header,
            series,
            key,
            next,
            stream: stream.is_some(),
            last_save: Instant::now(),
            ended_handled: false,
            was_paused: false,
            listed: false,
            chain_asked: false,
        });
        self.pstate = State::default();
        self.screen = Screen::Player;
        if let Some(ui) = self.ui() {
            ui.set_player_screen(true);
        }
        self.view.auto_skipped = None;
        self.tune = crate::tune::Tune {
            audio_delay: self.sound.delay_now(),
            speed: self.prefs.default_speed,
            boost: self.tune.boost,
            evener: self.tune.evener,
            ..crate::tune::Tune::default()
        };
        self.apply_tune();
        self.sync_menu();
        self.sync_player();
        self.poke_overlay(true);
    }

    fn header_for(&self, path: &Path, series: Option<usize>) -> (String, String) {
        let episode = series
            .and_then(|i| self.library.series.get(i))
            .and_then(|s| {
                let key = MediaKey::from_path(path);
                s.episodes.iter().find(|e| e.file.key() == key).map(|e| {
                    let label = fmt::episode_label(&e.parsed);
                    match self.meta.episode(s, e) {
                        Some((show, info)) => {
                            let name = info.map(|i| i.title.as_str()).filter(|t| !t.is_empty());
                            let label = label.map(|l| fmt::spelled_label(&l));
                            let label = match (label, name) {
                                (Some(label), Some(name)) => Some(format!("{label} · {name}")),
                                (label, name) => label.or(name.map(str::to_string)),
                            };
                            (show.title().to_string(), label)
                        }
                        None => (s.title.clone(), label),
                    }
                })
            });
        match episode {
            Some((title, Some(label))) => (title, label),
            Some((title, None)) => (title, String::new()),
            None => (fmt::display_title(path), String::new()),
        }
    }

    fn stop(&mut self) {
        self.save_progress(false);
        if let Some(p) = &self.playing {
            eprintln!(
                "mio: stopped {} at {:.0} of {:.0} s",
                p.key.0,
                self.player.position().unwrap_or(0.0),
                self.pstate.duration
            );
        }
        self.player.stop();
        if let Some(thumbs) = &self.thumbs {
            thumbs.open(None);
        }
        self.upnext_reset(true);
        self.playing = None;
        self.overlay_timer.stop();
        self.tick_timer.stop();
        self.view.watch_timer.stop();
        self.view.next_timer.stop();
        self.view.next_at = None;
        self.screen = self.view.back_to;
        self.show_ask();
        if let Some(ui) = self.ui() {
            ui.set_player_screen(false);
            let p = ui.global::<crate::Player>();
            p.set_sheet_open(false);
            p.set_next_open(false);
            p.set_scrub_open(false);
            p.set_hold(false);
        }
        self.refresh_after_playback();
        self.show_screen();
    }

    fn refresh_after_playback(&mut self) {
        self.rebuild_home();
        let remote = self
            .series
            .as_ref()
            .and_then(|s| self.library.series.get(s.index))
            .map(|series| self.series_remote(series))
            .unwrap_or_default();
        if let Some(s) = &mut self.series {
            let index = s.index;
            if let Some(series) = self.library.series.get(index) {
                let nav = s.nav.index();
                *s = SeriesState::open(index, series, &*self.store, remote);
                s.nav.select(nav);
            }
        }
        self.apply_series_list();
    }

    fn save_progress(&mut self, ended: bool) {
        let Some(playing) = &mut self.playing else {
            return;
        };
        let duration = self.pstate.duration;
        let position = if ended {
            duration
        } else {
            self.player.position().unwrap_or(0.0)
        };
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
            updated_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64),
        };
        if let Err(e) = self.store.save_watch(&record) {
            eprintln!("mio: cannot save progress: {e:#}");
            self.save_failed = true;
        }
        self.watched_point(position, duration);
    }

    fn after_state(&mut self) {
        if self.screen != Screen::Player {
            return;
        }
        let Some(playing) = &mut self.playing else {
            return;
        };
        let (paused, ended, loaded) = (self.pstate.paused, self.pstate.ended, self.pstate.loaded);
        let pause_started = paused && !playing.was_paused;
        let resumed = !paused && playing.was_paused;
        playing.was_paused = paused;
        if pause_started {
            self.view.overlay_shown = true;
            self.sync_player();
        } else if resumed && self.view.overlay_shown {
            self.poke_overlay(true);
        }
        let Some(playing) = &mut self.playing else {
            return;
        };
        let due = fmt::save_due(playing.last_save.elapsed(), paused, pause_started);
        let finished_now = ended && !playing.ended_handled;
        playing.ended_handled |= ended;
        let has_next = playing.next.is_some();
        if finished_now {
            self.save_progress(true);
            if has_next && !self.view.next_cancelled && self.prefs.autoplay_next {
                self.play_next();
            }
        } else if loaded && due {
            self.save_progress(false);
            self.learn_decoding();
        }
    }

    fn play_next(&mut self) {
        match self.playing.as_ref().and_then(|p| p.next.clone()) {
            Some(Next::File(path)) => self.start(path, None),
            Some(Next::Stream(file)) => self.torrent_play_next(file),
            Some(Next::Find { show, episode }) if !self.upnext_play(show, episode) => {
                self.open_find(show, episode, true);
            }
            _ => {}
        }
    }

    fn cancel_next(&mut self) {
        self.upnext_reset(true);
        self.view.next_cancelled = true;
        self.view.next_at = None;
        self.view.next_timer.stop();
        self.sync_player();
        self.retime();
    }

    fn preview_next(&mut self) {
        let Some(path) = self.playing.as_ref().map(|p| PathBuf::from(&p.key.0)) else {
            return;
        };
        if let Some(playing) = &mut self.playing {
            playing.next = Some(Next::File(path));
        }
        let duration = self.pstate.duration;
        if duration > 0.0 {
            self.player.seek_absolute((duration - 12.0).max(0.0));
        }
        self.hide_overlay();
        self.sync_player();
    }

    fn next_shown(&self) -> bool {
        self.next_card().is_some() && !self.overlay_visible()
    }

    fn skip(&mut self) {
        let position = self.player.position().unwrap_or(0.0);
        if let Some(to) = skip_target(&self.pstate.chapters, position) {
            self.player.seek_absolute(to);
        }
    }

    fn toggle_pause(&mut self) {
        self.player.set_pause(!self.pstate.paused);
        self.poke_overlay(true);
    }

    fn overlay_visible(&self) -> bool {
        self.view.menu.is_some() || self.view.overlay_shown
    }

    fn poke_overlay(&mut self, force: bool) {
        if !force && self.view.overlay_shown && self.view.last_poke.elapsed() < POKE_THROTTLE {
            return;
        }
        self.view.last_poke = Instant::now();
        self.view.overlay_shown = true;
        self.overlay_timer
            .start(TimerMode::SingleShot, OVERLAY_TIMEOUT, || {
                with_app(App::hide_overlay);
            });
        self.sync_player();
        self.retime();
    }

    fn hide_overlay(&mut self) {
        if self.pstate.paused {
            return;
        }
        self.view.overlay_shown = false;
        self.sync_player();
        self.retime();
    }

    fn tick(&mut self) {
        if self.screen != Screen::Player {
            return;
        }
        let playing = self.pstate.loaded && !self.pstate.paused && !self.pstate.ended;
        if let Some(p) = &self.playing
            && playing
            && p.last_save.elapsed() >= fmt::SAVE_EVERY
        {
            self.save_progress(false);
        }
        self.feed_torrent_position();
        self.sync_player();
    }

    fn stats_text(&mut self) -> String {
        let draws = self.counters.video_draws.load(Ordering::Relaxed);
        let (t0, d0, _) = self.view.stats_window;
        if t0.elapsed() >= Duration::from_secs(1) {
            let rate = (draws - d0) as f64 / t0.elapsed().as_secs_f64();
            self.view.stats_window = (Instant::now(), draws, rate);
        }
        let fps = self.view.stats_window.2;
        format!(
            "draw {fps:.1} fps | video {} fps | display {} Hz | hwdec {} | ui passes {}",
            self.player
                .container_fps()
                .map_or("?".into(), |v| format!("{v:.2}")),
            Some(f64::from_bits(self.display_hz.load(Ordering::Acquire)))
                .filter(|v| !v.is_nan())
                .map_or("?".into(), |v| format!("{v:.2}")),
            self.player.hwdec_current().unwrap_or_default(),
            self.counters.ui_passes.load(Ordering::Relaxed),
        )
    }

    fn pointer_moved(&mut self) {
        if self.ignore_input || self.screen != Screen::Player {
            return;
        }
        self.poke_overlay(false);
    }

    fn set_volume_fraction(&mut self, fraction: f32) {
        self.prefs.volume = (fraction * 100.0).round().clamp(0.0, 100.0) as u8;
        self.prefs.muted = false;
        self.volume_changed();
    }

    fn step_volume(&mut self, delta: i32) {
        self.prefs.step_volume(delta);
        self.volume_changed();
    }

    fn toggle_mute(&mut self) {
        self.prefs.muted = !self.prefs.muted;
        self.volume_changed();
    }

    fn volume_changed(&mut self) {
        self.apply_prefs_to_player();
        self.prefs_timer
            .start(TimerMode::SingleShot, PREFS_SAVE_DELAY, || {
                with_app(App::save_prefs);
            });
        match self.screen {
            Screen::Player => self.poke_overlay(true),
            Screen::Settings => self.sync_settings(),
            _ => {}
        }
        self.sync_status();
        self.sync_sheet();
    }

    fn apply_prefs_to_player(&mut self) {
        self.apply_player_volume();
        if self.sound.has_sink() {
            self.sink_volume_changed();
        }
        self.player.set_sub_visibility(self.prefs.subtitles);
    }

    fn apply_player_volume(&self) {
        if self.sound.has_sink() {
            self.player.set_volume(100.0);
            self.player.set_mute(false);
        } else {
            self.player.set_volume(self.prefs.volume as f64);
            self.player.set_mute(self.prefs.muted);
        }
    }

    /// Saves prefs a second after the last change, so a slider drag is one write.
    pub(super) fn save_prefs_soon(&self) {
        self.prefs_timer
            .start(TimerMode::SingleShot, PREFS_SAVE_DELAY, || {
                with_app(App::save_prefs);
            });
    }

    fn save_prefs(&mut self) {
        if !self.prefs.save(&*self.store) {
            self.save_failed = true;
        }
        // Per-output volumes change with the volume, so they save on the same delay.
        self.save_sound();
        self.sync_status();
    }

    fn input_player(&mut self, input: Input) -> Option<Action> {
        if self.view.menu.is_some() {
            return self.input_menu(input);
        }
        self.poke_overlay(false);
        let step = if input.shift {
            SEEK_STEP_LONG
        } else {
            SEEK_STEP
        };
        match input.key {
            Key::Space => self.toggle_pause(),
            Key::Enter => {
                if self.next_shown() {
                    self.play_next();
                } else {
                    self.toggle_pause();
                }
            }
            Key::Left => self.player.seek_relative(-step),
            Key::Right => self.player.seek_relative(step),
            Key::Up => self.step_volume(VOLUME_STEP),
            Key::Down => self.step_volume(-VOLUME_STEP),
            Key::Escape | Key::Backspace => {
                if self.next_shown() {
                    self.cancel_next();
                } else {
                    return Some(Action::Back);
                }
            }
            Key::Char(c) => match c.to_ascii_lowercase() {
                'm' => self.toggle_mute(),
                'a' => self.cycle_audio(),
                'v' => self.cycle_subs(),
                'c' if self.next_shown() && self.next_can_change() => self.next_change(),
                'c' => self.toggle_menu(Menu::Chapters),
                'e' => self.toggle_menu(Menu::Episodes),
                's' => self.skip(),
                'n' => self.play_next(),
                'f' => self.toggle_fullscreen(),
                'i' => {
                    self.show_stats = !self.show_stats;
                    self.sync_player();
                    self.retime();
                }
                'q' if self.esc_quits => return Some(Action::Quit),
                _ => {}
            },
            _ => {}
        }
        None
    }

    fn cycle_audio(&self) {
        let s = &self.pstate;
        if !s.audio_tracks.is_empty() {
            self.player
                .set_audio_track(next_in_cycle(&s.audio_tracks, s.audio_id, false));
        }
    }

    fn show_chosen_subtitles(&self, id: Option<i64>) {
        if id.is_some() {
            self.player.set_sub_visibility(true);
        }
    }

    fn cycle_subs(&self) {
        let s = &self.pstate;
        if !s.sub_tracks.is_empty() {
            let id = next_in_cycle(&s.sub_tracks, s.sub_id, true);
            self.show_chosen_subtitles(id);
            self.player.set_sub_track(id);
        }
    }

    fn toggle_fullscreen(&self) {
        if let Some(ui) = self.ui() {
            let window = ui.window();
            window.set_fullscreen(!window.is_fullscreen());
        }
    }

    fn rebuild_home(&mut self) {
        let mut history = self.store.history(HISTORY_LIMIT).unwrap_or_default();
        self.meta.ask_streamed(&history);
        for record in &mut history {
            if let Some((id, _)) = record.key.parse_al()
                && let Some(show) = self.meta.by_id(id)
            {
                record.title = show.title().to_owned();
            }
        }
        if self.home_history {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64);
            let local = now + mio_system::timezone::offset_minutes() * 60;
            let today = now - local.rem_euclid(86_400);
            self.home = HomeState::history(&history, &self.library, today);
            return;
        }
        let listed = self.primary_list().is_some();
        if listed {
            self.ask_list_shows();
            self.mark_list_watched(&mut history);
        }
        let folders = self.store.folders().unwrap_or_default();
        self.home = HomeState::build(
            &history,
            &self.library,
            &folders,
            Some(&self.home),
            "",
            self.airing_heroes(),
        );
        let next = crate::home::next_up(&history, |id| {
            let show = self.meta.by_id(id)?;
            show.next_episode
                .map(|n| n.saturating_sub(1))
                .or(show.episodes)
        })
        .into_iter()
        .filter_map(|(id, episode)| {
            let show = self.meta.by_id(id)?;
            Some(crate::home::NextUp {
                show: id,
                episode,
                title: show.title().to_owned(),
                name: show
                    .episode(episode)
                    .map(|e| e.title.clone())
                    .unwrap_or_default(),
                file: None,
                at: history
                    .iter()
                    .find(|r| r.key.parse_al().is_some_and(|(s, _)| s == id))
                    .map_or(0, |r| r.updated_at),
            })
        })
        .collect();
        if listed {
            let merged = self.merge_list_next(next, &history);
            let stamps: Vec<(i64, u32, i64)> =
                merged.iter().map(|n| (n.show, n.episode, n.at)).collect();
            self.home.add_next_up(merged);
            self.home.sort_continue(|cell| match cell {
                crate::home::Cell::Continue { record, .. } => record.updated_at,
                crate::home::Cell::NextUp { show, episode, .. } => stamps
                    .iter()
                    .find(|(s, e, _)| s == show && e == episode)
                    .map_or(0, |(_, _, at)| *at),
                _ => 0,
            });
            self.announce_new_episodes();
            self.home.drop_shelf("New episodes");
            if let Some(shelf) = self.new_episodes_shelf() {
                self.home.add_shelf(shelf);
            }
            if let Some(shelf) = self.list_sequels_shelf() {
                self.home.add_shelf(shelf);
            }
            if let Some(shelf) = self.planning_shelf() {
                self.home.add_shelf(shelf);
            }
            if let Some(shelf) = self.airing_shelf() {
                self.home.add_shelf(shelf);
            }
        } else {
            self.home.add_next_up(next);
            if let Some(shelf) = self.airing_shelf() {
                self.home.add_shelf(shelf);
            }
            if let Some(shelf) = self.sequels_shelf() {
                self.home.push_shelf(shelf);
            }
        }
        for shelf in self.anilist_shelves() {
            self.home.push_shelf(shelf);
        }
        self.ask_home_lists();
    }

    fn airing_shelf(&self) -> Option<crate::home::Shelf> {
        let now = mio_anilist::now();
        let offset = crate::calendar::local_offset();
        let mut airing: Vec<(i64, usize, u32)> = self
            .library
            .series
            .iter()
            .enumerate()
            .filter_map(|(i, series)| {
                let show = self.meta.series(series)?;
                let at = show
                    .next_airing
                    .filter(|at| *at > now && *at < now + 7 * 86_400)?;
                Some((at, i, show.next_episode?))
            })
            .collect();
        if airing.is_empty() {
            return None;
        }
        airing.sort();
        let cards = airing
            .iter()
            .map(|&(at, i, episode)| crate::home::Card {
                meta: format!(
                    "E{episode} {}",
                    crate::calendar::airs_label(at, now, offset)
                ),
                ..crate::home::series_card(&self.library.series[i], "")
            })
            .collect();
        Some(crate::home::Shelf {
            title: "Airing this week".into(),
            wide: false,
            tag: "On this PC",
            tag_icon: "hard-drive",
            tag_accent: true,
            more: "Schedule",
            cells: airing
                .iter()
                .map(|&(_, i, _)| crate::home::Cell::Series(i))
                .collect(),
            cards,
        })
    }

    fn cancel_page_retries(&mut self) {
        let [week, season] = self.schedule.take_asks();
        for token in [self.search_token(), self.shows_token(), week, season] {
            if token != 0 {
                self.meta.cancel_retries(token);
            }
        }
    }

    fn show_screen(&mut self) {
        self.bt_discovery();
        if !matches!(
            self.screen,
            Screen::Search | Screen::Shows | Screen::Schedule
        ) {
            self.cancel_page_retries();
        }
        let Some(ui) = self.ui() else { return };
        if self.screen == Screen::Player {
            return;
        }
        let (title, rows, selected, toolbar, note) = match self.screen {
            Screen::Home
            | Screen::Library
            | Screen::Search
            | Screen::Schedule
            | Screen::Torrents
            | Screen::Preview
            | Screen::Shows => (String::new(), Vec::new(), 0, Vec::new(), String::new()),
            Screen::Series => (String::new(), Vec::new(), 0, Vec::new(), String::new()),
            Screen::Browser => (String::new(), Vec::new(), 0, Vec::new(), String::new()),
            Screen::Settings
            | Screen::Timezone
            | Screen::ExtensionSource
            | Screen::ExtensionChoice => (String::new(), Vec::new(), 0, Vec::new(), String::new()),
            Screen::Wifi => {
                let rows = self.wifi.rows();
                let selected = model_index(&rows, self.wifi.nav.index());
                let mut toolbar = if self.onboarding.is_some() {
                    vec![("Skip", Action::OnboardingNext)]
                } else {
                    vec![("Back", Action::Back)]
                };
                toolbar.push(("Rescan", Action::RescanWifi));
                if self.wifi.selected().is_some_and(|n| n.known) {
                    toolbar.push(("Forget this network", Action::ForgetNetwork));
                }
                let title = if self.onboarding.is_some() {
                    "Connect to Wi-Fi"
                } else {
                    "Wi-Fi"
                };
                (title.to_string(), rows, selected, toolbar, self.wifi.note())
            }
            Screen::Keyboard => {
                let current = self
                    .store
                    .setting("kb_layout")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| self.current_layout_code());
                let rows = wifi_screen::layout_rows(&current);
                let selected = self.layouts.index();
                let (title, toolbar, note) = if self.onboarding.is_some() {
                    (
                        "Welcome to Mio",
                        vec![("Keep the current layout", Action::OnboardingNext)],
                        "",
                    )
                } else {
                    ("Keyboard layout", vec![("Back", Action::Back)], "")
                };
                (title.to_string(), rows, selected, toolbar, note.to_string())
            }
            Screen::SignInStep => (
                "Sign in".to_string(),
                self.sign_in_rows(),
                self.accounts.nav.index(),
                vec![("Done", Action::OnboardingNext)],
                String::new(),
            ),
            Screen::Theme => (
                "Choose a look".to_string(),
                self.theme_rows(),
                self.theme_nav.index(),
                vec![("Done", Action::OnboardingNext)],
                String::new(),
            ),
            Screen::Folders => {
                let rows = self.folders.rows();
                let selected = model_index(&rows, self.folders.nav.index());
                let note = if rows.is_empty() {
                    "No folders yet."
                } else {
                    ""
                };
                (
                    "Library folders".to_string(),
                    rows,
                    selected,
                    vec![
                        ("Back", Action::Back),
                        ("Add folder", Action::OpenBrowser(BrowseMode::PickFolder)),
                    ],
                    note.to_string(),
                )
            }
            Screen::Player => return,
        };
        ui.set_list_title(title.into());
        ui.set_rail_visible(self.onboarding.is_none());
        ui.set_rail_active(self.rail_index());
        ui.set_rail_schedule(shell::SCHEDULE_AVAILABLE);
        ui.set_rail_torrents(true);
        ui.set_torrent_count(i32::from(self.torrents.is_open()));
        ui.set_toolbar(ModelRc::new(VecModel::from(
            toolbar
                .iter()
                .map(|(label, _)| SharedString::from(*label))
                .collect::<Vec<_>>(),
        )));
        self.toolbar = toolbar.into_iter().map(|(_, action)| action).collect();
        ui.set_rows(to_model(&rows));
        ui.set_selected(selected as i32);
        self.rows = rows;
        ui.set_note(note.into());
        let first_run = self.first_run_view();
        let choices = self.choice_view();
        ui.set_view(match self.screen {
            _ if first_run => 8,
            _ if choices => 11,
            Screen::Timezone => 12,
            Screen::Home => 1,
            Screen::Search => 6,
            Screen::Library => 2,
            Screen::Schedule => 9,
            Screen::Torrents => 10,
            Screen::Series | Screen::Preview => 5,
            Screen::Shows => 13,
            Screen::Browser => 7,
            Screen::Settings => 4,
            Screen::ExtensionSource => 14,
            _ => 0,
        });
        match self.screen {
            Screen::Home => self.sync_home(),
            Screen::Search => self.sync_search(),
            Screen::Library => self.sync_library(),
            Screen::Series => self.sync_series(),
            Screen::Preview => self.sync_preview(),
            Screen::Shows => self.sync_shows(),
            Screen::Torrents => self.sync_torrents(),
            Screen::Schedule => self.sync_schedule(),
            Screen::Browser => self.sync_files(),
            Screen::Settings => self.sync_settings(),
            Screen::Timezone => self.sync_timezone(),
            Screen::ExtensionSource => self.sync_extension_source(),
            _ => {}
        }
        if first_run {
            self.sync_onboarding();
        }
        if choices {
            self.sync_choice();
        }
        let data_notice = if matches!(self.screen, Screen::Home | Screen::Settings) {
            self.data.notice()
        } else {
            ""
        };
        let banner = if self.ignore_input {
            "Self-test running, input is ignored. The app starts when it ends."
        } else if self.screen == Screen::Browser
            && self.browser.as_ref().is_some_and(|b| b.mounting)
        {
            "Looking for drives..."
        } else {
            data_notice
        };
        ui.set_banner(banner.into());
        let error = match self.screen {
            Screen::Browser => self.browser.as_ref().and_then(|b| b.error.clone()),
            Screen::Wifi => self.wifi.error.clone(),
            _ => None,
        };
        ui.set_warn(error.unwrap_or_else(|| self.notice.clone()).into());
        ui.set_cannot_save(!self.store.is_persistent() || self.store.is_full() || self.save_failed);
        let password = self.screen == Screen::Wifi && self.password_for.is_some();
        ui.set_search_visible(password);
        if let (true, Some(network)) = (password, &self.password_for) {
            ui.set_input_hint(format!("Password for {}", network.ssid).into());
            ui.set_search_text("\u{2022}".repeat(self.search.query.chars().count()).into());
        } else {
            ui.set_input_hint("Search the library".into());
            ui.set_search_text(self.search.query.clone().into());
        }
        let typing_screen = password || self.screen == Screen::Search;

        ui.set_osk_visible(
            typing_screen && self.search.typing && self.search.osk || self.layout_osk(),
        );
        ui.set_osk_layout(mio_system::current_layout().into());
        self.retime_torrents();
        if std::env::var_os("MIO_LOG_UI").is_some() {
            eprintln!(
                "ui: screen={:?} rows={} selected={} input={} osk={} banner={:?} warn={:?}",
                self.screen,
                self.rows.len(),
                selected,
                password,
                typing_screen && self.search.typing && self.search.osk,
                banner,
                self.notice
            );
        }
    }

    fn row_clicked(&mut self, model_index: usize) {
        if self.ignore_input || self.screen == Screen::Player {
            return;
        }
        let Some(item) = self.rows.get(model_index).and_then(|r| r.item) else {
            return;
        };
        self.select(item);
        let action = self.activate(item);
        self.after_action(action);
    }

    fn toolbar_clicked(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
        if let Some(action) = self.toolbar.get(index).cloned() {
            self.handle(action);
        }
    }

    fn select(&mut self, item: usize) {
        match self.screen {
            Screen::Home
            | Screen::Library
            | Screen::Search
            | Screen::Schedule
            | Screen::Torrents
            | Screen::Preview
            | Screen::Shows => {}
            Screen::Series => {
                if let Some(s) = &mut self.series {
                    s.nav.select(item);
                }
            }
            Screen::Browser => {
                if let Some(b) = &mut self.browser {
                    b.nav.select(item);
                }
            }
            Screen::Settings => {
                self.settings.nav.select(item);
                self.settings.in_page = true;
            }
            Screen::ExtensionSource => self.ext.source_nav.select(item),
            Screen::ExtensionChoice => self.ext.choice_nav.select(item),
            Screen::Folders => self.folders.nav.select(item),
            Screen::Wifi => self.wifi.nav.select(item),
            Screen::Keyboard => self.layouts.select(item),
            Screen::Theme => self.theme_nav.select(item),
            Screen::SignInStep => self.accounts.nav.select(item),
            Screen::Timezone => self.tz_nav.select(item),
            Screen::Player => {}
        }
    }

    fn activate(&mut self, item: usize) -> Option<Action> {
        match self.screen {
            Screen::Home
            | Screen::Library
            | Screen::Search
            | Screen::Schedule
            | Screen::Torrents
            | Screen::Preview
            | Screen::Shows => None,
            Screen::Series => {
                let s = self.series.as_ref()?;
                s.activate(item, self.library.series.get(s.index)?)
            }
            Screen::Browser => self.browser.as_mut()?.activate(item),
            Screen::Settings => match self.settings.activate(item, &mut self.prefs)? {
                Outcome::Action(action) => Some(action),
                Outcome::PrefsChanged => {
                    let titles_changed = mio_anilist::romaji_titles() != self.prefs.romaji_titles;
                    self.apply_prefs_to_player();
                    self.apply_look();
                    self.save_prefs();
                    if titles_changed {
                        self.rebuild_library();
                        self.rebuild_home();
                    }
                    self.user_active();
                    None
                }
                Outcome::WifiRadio => {
                    self.toggle_wifi();
                    None
                }
                Outcome::Network(index) => {
                    self.settings_network(index);
                    None
                }
                Outcome::Output(index) => {
                    self.pick_output_at(index);
                    None
                }
                Outcome::Bluetooth(pick) => {
                    self.bt_pick(pick);
                    None
                }
            },
            Screen::ExtensionSource => {
                self.activate_extension_source(item);
                None
            }
            Screen::ExtensionChoice => self.choose_extension_option(item),
            Screen::Folders => self.folders.activate(item),
            Screen::Wifi => {
                match self.wifi.activate(item)? {
                    NetAction::Connect(network) => self.connect_network(network, None),
                    NetAction::Disconnect => self.disconnect_network(),
                    NetAction::AskPassword(network) => {
                        self.password_for = Some(network);
                        self.pw_caret = 0;
                        self.show_password = false;
                        self.wifi.error = None;
                        self.search.query.clear();
                        self.search.typing = true;
                        self.search.osk = true;
                        self.osk_kept = true;
                    }
                }
                None
            }
            Screen::Keyboard => mio_system::LAYOUTS
                .get(item)
                .map(|l| Action::SelectLayout(l.code)),
            Screen::Theme => {
                self.pick_theme(item);
                None
            }
            Screen::SignInStep => Some(Action::AccountButton(item)),
            Screen::Timezone => None,
            Screen::Player => None,
        }
    }

    fn after_action(&mut self, action: Option<Action>) {
        match action {
            Some(action) => self.handle(action),
            None => self.show_screen(),
        }
    }

    fn nav_mut(&mut self) -> Option<&mut ListNav> {
        match self.screen {
            Screen::Home
            | Screen::Library
            | Screen::Search
            | Screen::Schedule
            | Screen::Torrents
            | Screen::Preview
            | Screen::Shows => None,
            Screen::Series => self.series.as_mut().map(|s| &mut s.nav),
            Screen::Browser => self.browser.as_mut().map(|b| &mut b.nav),
            Screen::Settings => Some(&mut self.settings.nav),
            Screen::ExtensionSource => Some(&mut self.ext.source_nav),
            Screen::ExtensionChoice => Some(&mut self.ext.choice_nav),
            Screen::Folders => Some(&mut self.folders.nav),
            Screen::Wifi => Some(&mut self.wifi.nav),
            Screen::Keyboard => Some(&mut self.layouts),
            Screen::Theme => Some(&mut self.theme_nav),
            Screen::SignInStep => Some(&mut self.accounts.nav),
            Screen::Timezone => Some(&mut self.tz_nav),
            Screen::Player => None,
        }
    }

    fn key(&mut self, text: &str, shift: bool) -> bool {
        self.user_active();
        let Some(input) = input::parse(text, shift) else {
            return false;
        };
        if input.key == Key::F11 {
            self.toggle_fullscreen();
            return true;
        }
        if self.ignore_input {
            return true;
        }
        if let Some(ui) = self.ui() {
            ui.global::<crate::Focus>().set_visible(true);
        }
        if self.input_modal(input) {
            return true;
        }
        if self.input_picker(input) {
            return true;
        }
        if self.input_status_facet(input) {
            return true;
        }
        if self.input_list_menu(input) {
            return true;
        }
        if self.input_edit(input) {
            return true;
        }
        if self.input_card_menu(input) {
            return true;
        }
        if self.input_library_menu(input) {
            return true;
        }
        if self.input_sheet(input) {
            return true;
        }
        if self.screen == Screen::Player {
            let action = self.input_player(input);
            if let Some(action) = action {
                self.handle(action);
            }
            return true;
        }
        let action = self.input_list(input);
        self.after_action(action);
        true
    }

    fn input_list(&mut self, input: Input) -> Option<Action> {
        if self.search.typing && (self.screen == Screen::Home || self.password_for.is_some()) {
            return self.input_search(input);
        }
        if self.input_layout_test(input) {
            return None;
        }
        if self.password_card() && !self.search.typing {
            return None;
        }
        match self.screen {
            Screen::Settings => return self.input_settings(input),
            Screen::Theme => return self.input_theme(input),
            Screen::SignInStep => return self.input_sign_in_step(input),
            Screen::Home => return self.input_home(input),
            Screen::Search => return self.input_search_screen(input),
            Screen::Library => return self.input_library(input),
            Screen::Schedule => return self.input_schedule(input),
            Screen::Torrents => return self.input_torrents(input),
            Screen::Series => return self.input_series(input),
            Screen::Preview => return self.input_preview(input),
            Screen::Shows => return self.input_shows(input),
            Screen::Browser => return self.input_files(input),
            Screen::Timezone => return self.input_timezone(input),
            _ => {}
        }
        if let Some(nav) = self.nav_mut()
            && nav.apply(input)
        {
            if self.screen == Screen::Wifi {
                self.wifi_picked = true;
            }
            return None;
        }
        let index = self.nav_mut().map_or(0, |n| n.index());
        match (self.screen, input.key) {
            (Screen::Series, Key::Enter) | (Screen::Folders, Key::Enter) => self.activate(index),
            (Screen::ExtensionSource | Screen::ExtensionChoice, Key::Enter | Key::Space) => {
                self.activate(index)
            }
            (
                Screen::ExtensionSource | Screen::ExtensionChoice,
                Key::Escape | Key::Backspace | Key::Left,
            ) => Some(Action::Back),
            (Screen::Series | Screen::Folders, Key::Escape | Key::Backspace) => Some(Action::Back),
            (Screen::Wifi | Screen::Keyboard, Key::Enter) => self.activate(index),
            (Screen::Wifi, Key::Char(c)) if c.eq_ignore_ascii_case(&'r') => {
                Some(Action::RescanWifi)
            }
            (Screen::Wifi | Screen::Keyboard, Key::Escape | Key::Backspace) => {
                if self.onboarding.is_some() {
                    Some(Action::OnboardingNext)
                } else {
                    Some(Action::Back)
                }
            }
            (Screen::Browser, Key::Enter) => self.activate(index),
            (Screen::Browser, Key::Escape | Key::Backspace) => {
                let went_up = self.browser.as_mut().is_some_and(|b| b.go_up());
                if went_up { None } else { Some(Action::Back) }
            }
            (Screen::Browser, Key::Char(c))
                if c.eq_ignore_ascii_case(&'a')
                    && self
                        .browser
                        .as_ref()
                        .is_some_and(|b| b.mode != BrowseMode::PickTorrent) =>
            {
                self.browser
                    .as_ref()
                    .and_then(|b| b.current_dir())
                    .map(|d| Action::AddFolder(d.to_path_buf()))
            }
            _ => None,
        }
    }

    fn input_search(&mut self, input: Input) -> Option<Action> {
        let password = self.password_for.is_some();
        if password && self.input_password(input) {
            return None;
        }
        let mut query = self.search.query.clone();
        match input.key {
            Key::Char(c) => query.push(c),
            Key::Space => query.push(' '),
            Key::Backspace => {
                query.pop();
            }
            Key::Enter => {
                if password {
                    self.submit_password();
                } else {
                    self.search.typing = false;
                    self.search.osk = false;
                }
                return None;
            }
            Key::Escape => {
                if password {
                    self.cancel_password();
                } else {
                    self.search = Search::default();
                    self.rebuild_home();
                }
                return None;
            }
            _ => {
                if !password {
                    self.home.nav.apply(input);
                }
                return None;
            }
        }
        if password {
            self.search.query = query;
            self.wifi.error = None;
        } else {
            self.set_query(query);
        }
        None
    }

    fn input_password(&mut self, input: Input) -> bool {
        let len = self.search.query.chars().count();
        let caret = self.pw_caret.min(len);
        let at = |q: &str, c: usize| q.char_indices().nth(c).map_or(q.len(), |(i, _)| i);
        match input.key {
            Key::Left => self.pw_caret = caret.saturating_sub(1),
            Key::Right => self.pw_caret = (caret + 1).min(len),
            Key::Home | Key::Up => self.pw_caret = 0,
            Key::End | Key::Down => self.pw_caret = len,
            Key::Char(_) | Key::Space => {
                let c = if let Key::Char(c) = input.key { c } else { ' ' };
                let i = at(&self.search.query, caret);
                self.search.query.insert(i, c);
                self.pw_caret = caret + 1;
                self.wifi.error = None;
            }
            Key::Backspace if caret > 0 => {
                let i = at(&self.search.query, caret - 1);
                self.search.query.remove(i);
                self.pw_caret = caret - 1;
                self.wifi.error = None;
            }
            Key::Backspace => {}
            _ => return false,
        }
        self.show_screen();
        true
    }

    fn set_query(&mut self, query: String) {
        self.search.query = query;
        self.search.nav = ListNav::new(0);
        self.home.nav.select(0, 0);
        self.rebuild_home();
        self.home.nav.select(0, 0);
        self.show_screen();
    }

    fn osk_typed(&mut self, text: &str) {
        if self.ignore_input {
            return;
        }
        if let Some(input) = input::parse(text, false) {
            if self.layout_osk() {
                if input.key == Key::Enter {
                    self.close_osk();
                } else {
                    self.input_layout_test(input);
                }
                return;
            }
            let action = if self.password_for.is_some() {
                self.input_search(input)
            } else {
                self.input_search_screen(input)
            };
            self.after_action(action);
        }
    }

    fn tap_released(&mut self, y: f32) {
        let Some(ui) = self.ui() else { return };
        if !ui.get_osk_visible() || self.osk_kept {
            return;
        }
        let top = ui
            .window()
            .size()
            .to_logical(ui.window().scale_factor())
            .height
            - ui.global::<crate::Theme>().get_osk_h();
        if y < top {
            self.close_osk();
        }
    }

    fn close_osk(&mut self) {
        if self.kb_osk {
            self.kb_osk = false;
            self.show_screen();
            return;
        }
        if self.password_for.is_some() {
            self.search.osk = false;
            self.show_screen();
            return;
        }
        self.search.typing = false;
        self.search.osk = false;
        self.show_screen();
    }

    pub(super) fn handle(&mut self, action: Action) {
        if self.ignore_input {
            return;
        }
        self.accounts_tick();
        if self.developer {
            eprintln!("mio: action {action:?} on {:?}", self.screen);
        }
        self.notice.clear();
        if self.handle_system(action.clone()) {
            return;
        }
        match action {
            Action::Play { path, series } => self.start(path, series),
            Action::MarkSeriesWatched(index) => self.mark_series_watched(index),
            Action::OpenShow(id) => self.open_show(id),
            Action::Find {
                show,
                episode,
                auto,
            } => self.open_find(show, episode, auto),
            Action::OpenSeries(i) => {
                if let Some(series) = self.library.series.get(i) {
                    let remote = self.series_remote(series);
                    self.meta.open_series(series);
                    self.series = Some(SeriesState::open(i, series, &*self.store, remote));
                    self.apply_series_list();
                    if let Some(show) = self
                        .library
                        .series
                        .get(i)
                        .and_then(|s| self.meta.series(s))
                        .map(|s| s.id)
                    {
                        self.refetch_entry(show);
                    }
                    if matches!(
                        self.screen,
                        Screen::Home
                            | Screen::Library
                            | Screen::Search
                            | Screen::Schedule
                            | Screen::Preview
                            | Screen::Shows
                    ) {
                        self.view.series_back = self.screen;
                    }
                    self.screen = Screen::Series;
                }
                self.show_screen();
            }
            Action::OpenBrowser(mode) => {
                let mut browser = BrowserState::new(mode, self.places());
                browser.open_first_place();
                self.browser = Some(browser);
                self.screen = Screen::Browser;
                self.show_screen();
                self.refresh_drives();
            }
            Action::OpenSettings => {
                if self.screen == Screen::Player {
                    self.stop();
                }
                self.settings = SettingsState::new(self.backlight.is_some(), self.data.on_stick());
                self.screen = Screen::Settings;
                self.refresh_net_status();
                self.show_screen();
            }
            Action::OpenFolders => {
                self.folders = FoldersState::new(self.store.folders().unwrap_or_default());
                self.screen = Screen::Folders;
                self.show_screen();
            }
            Action::AddFolder(path) => {
                if let Err(e) = self.store.add_folder(path) {
                    eprintln!("mio: cannot add folder: {e:#}");
                    self.save_failed = true;
                }
                self.screen = Screen::Home;
                self.start_scan();
                self.show_screen();
            }
            Action::RemoveFolder(path) => {
                if let Err(e) = self.store.remove_folder(&path) {
                    eprintln!("mio: cannot remove folder: {e:#}");
                    self.save_failed = true;
                }
                let selected = self.folders.nav.index();
                self.folders = FoldersState::new(self.store.folders().unwrap_or_default());
                self.folders.nav.select(selected);
                self.start_scan();
                self.show_screen();
            }
            Action::PickTorrent(path) => self.torrent_file_picked(path),
            Action::LoadSubtitle(path) => self.player.add_subtitle_file(&path),
            Action::RefreshDrives => self.refresh_drives(),
            Action::Search => {
                if self.screen != Screen::Search {
                    self.screen = Screen::Search;
                    self.rebuild_library();
                    self.refresh_search();
                }
                self.search.typing = true;
                self.search.osk = true;
                self.osk_kept = true;
                self.show_screen();
            }
            Action::Power(power) => {
                if let Err(e) = mio_system::power(power) {
                    self.notice = format!("{e:#}");
                }
                self.show_screen();
            }
            Action::Back => match self.screen {
                Screen::Player => self.stop(),
                Screen::Browser
                    if self
                        .browser
                        .as_ref()
                        .is_some_and(|b| b.mode == BrowseMode::PickTorrent) =>
                {
                    self.torrent_pick_cancelled();
                }
                Screen::ExtensionSource => self.close_extension_source(),
                Screen::ExtensionChoice => self.close_extension_choice(),
                Screen::SignInStep => self.onboarding_back(),
                Screen::Folders | Screen::Keyboard | Screen::Theme | Screen::Timezone => {
                    self.screen = Screen::Settings;
                    self.show_screen();
                }
                Screen::Wifi => {
                    self.leave_wifi();
                    self.screen = Screen::Settings;
                    self.show_screen();
                }
                Screen::Series => {
                    self.screen = self.view.series_back;
                    if self.screen == Screen::Preview && self.preview.is_none() {
                        self.screen = Screen::Home;
                    }
                    self.rebuild_home();
                    self.show_screen();
                }
                Screen::Preview => self.preview_back(),
                Screen::Shows => self.leave_shows(),
                Screen::Library
                | Screen::Browser
                | Screen::Settings
                | Screen::Search
                | Screen::Schedule
                | Screen::Torrents => {
                    self.search.typing = false;
                    self.search.osk = false;
                    self.screen = Screen::Home;
                    self.rebuild_home();
                    self.show_screen();
                }
                Screen::Home => {}
            },
            Action::Quit => {
                let _ = slint::quit_event_loop();
            }
            Action::CheckExtensionUpdates => self.check_extension_updates(),
            Action::AddRepository => self.open_add_repository(),
            Action::OpenExtension(index) => self.open_extension(index),
            Action::RemoveRepository(index) => self.remove_repository_at(index),
            Action::TorrentMemory
            | Action::TorrentKeepBack
            | Action::TorrentUpload
            | Action::TorrentUploadLimit
            | Action::OpenTorrentHistory
            | Action::ClearTorrentHistory
            | Action::ConfirmClearTorrentHistory => self.handle_torrent_settings(action),
            Action::UndoDeleteShow => self.undo_delete_streamed(),
            Action::OpenKeyboard
            | Action::OpenTimezone
            | Action::SelectLayout(_)
            | Action::EjectStick
            | Action::SelectOutput(_)
            | Action::PauseOnDisconnect
            | Action::DeveloperMode
            | Action::InstallUpdate
            | Action::DeclineUpdate
            | Action::HideUpdateProgress
            | Action::AcceptPair
            | Action::DeclinePair
            | Action::ForgetPairing(_)
            | Action::RemoteControl
            | Action::SwitchPrimary
            | Action::SignIn(_)
            | Action::AccountButton(_)
            | Action::ListMove
            | Action::ConfirmRemoteControl
            | Action::ForgetDevice
            | Action::RescanWifi
            | Action::ForgetNetwork
            | Action::OnboardingNext => {}
        }
    }

    fn shutdown(&mut self) {
        self.save_progress(false);
        self.save_prefs();
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Step {
    Wait,
    Keys(&'static [&'static str]),
    OpenKeyboard,
    Rail(i32),
    Play(PathBuf),
    NextCard,
    Type(String),
    Act(Action),
    Find(i64, u32),
    Seek(f64),
    Scrub(f64),
    ScrubEnd,
    Quit,
}

impl App {
    pub(crate) fn run_step(&mut self, step: Step) {
        let was_ignoring = std::mem::replace(&mut self.ignore_input, false);
        match step {
            Step::Wait => {}
            Step::Keys(keys) => {
                for key in keys {
                    self.key(key, false);
                }
            }
            Step::OpenKeyboard => self.handle(Action::Search),
            Step::Rail(id) => self.navigate(id),
            Step::Play(path) => self.start(path, None),
            Step::NextCard => self.preview_next(),
            Step::Type(text) => {
                for c in text.chars() {
                    self.key(&c.to_string(), false);
                }
            }
            Step::Act(action) => self.handle(action),
            Step::Find(show, episode) => self.open_find(show, episode, false),
            Step::Seek(share) => self.player.seek_absolute(self.pstate.duration * share),
            Step::Scrub(share) => self.show_scrub(self.pstate.duration * share, None),
            Step::ScrubEnd => self.hide_scrub(),
            Step::Quit => {
                let _ = slint::quit_event_loop();
            }
        }
        self.ignore_input = was_ignoring;
    }
}

fn watch_pointer(ui: &AppWindow) {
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
