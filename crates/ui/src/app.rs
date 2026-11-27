use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use mio_core::chapters::skip_target;
use mio_core::library::{Library, build_library};
use mio_core::media::{FileEntry, MediaKey};
use mio_core::resume::{Progress, resume_position, worth_saving};
use mio_player::{Player, PlayerConfig, State};
use mio_sources::drives::{self, Place};
use mio_store::{Store, WatchRecord};
use mio_system::stick::Stick;

use slint::{ComponentHandle, SharedString, Timer, TimerMode};

use crate::browser::BrowserState;
use crate::fmt;
use crate::gesture::{Gesture, Taps};
use crate::home::HomeState;
use crate::input::{self, Input, Key};
use crate::library::LibraryState;
use crate::metrics::Counters;
use crate::nav::{ListNav, toolbar_step};
use crate::onboarding;
use crate::pad::toast_shortcut;
use crate::rows::{Row, model_index};
use crate::screen::{Action, BrowseMode, Screen};
use crate::series::SeriesState;
use crate::settings::{DataState, FoldersState, Outcome, Prefs, SettingsState};
use crate::tracks::{Menu, next_in_cycle};
use crate::wifi_screen::{self, NetAction};
use crate::{AppWindow, ScreenView};

mod accountsui;
mod bitlockerui;
mod bluetooth;
mod browse;
mod cardmenu;
mod choiceui;
#[cfg_attr(not(unix), allow(dead_code))]
mod devlink;
#[cfg_attr(not(unix), allow(dead_code))]
mod devquery;
#[cfg(feature = "dev-tree")]
mod devtree;
mod eapui;
mod editui;
mod extensionsui;
mod field;
mod findui;
mod fixmatch;
mod gamepad;
mod hostsui;
mod latest;
mod libmenu;
mod listhome;
mod listing;
mod listui;
mod listwrite;
mod menu;
mod metaui;
mod modal;
mod night;
mod onboardingui;
mod picker;
mod playback;
mod playerui;
mod preview;
mod releases;
mod scan;
mod schedule;
mod settingsui;
mod sharesui;
mod sheets;
mod shell;
mod shows;
mod skiptimes;
mod sound;
mod statusfacet;
mod stops;
mod substill;
mod system;
mod timers;
mod torrents;
mod torrentset;
mod updateui;
mod upnext;
mod vpn;

mod boot;
mod wire;
use self::boot::set_scale;
pub use self::boot::{ScaleState, run};

const SCAN_DEPTH: usize = 8;
const HISTORY_LIMIT: usize = 50;
const PLUG_SETTLE: Duration = Duration::from_millis(1500);
const OVERLAY_TIMEOUT: Duration = Duration::from_secs(3);
const TICK: Duration = Duration::from_millis(250);
const POKE_THROTTLE: Duration = Duration::from_millis(200);
const PREFS_SAVE_DELAY: Duration = Duration::from_secs(1);
const SEEK_STEP: f64 = 5.0;
const SEEK_STEP_LONG: f64 = 30.0;
const BUTTON_SEEK: f64 = 10.0;
const THUMBS_KEPT: usize = 32;

pub struct Deps {
    pub store: Arc<dyn Store>,
    pub player_config: PlayerConfig,
    pub open: Option<PathBuf>,
    pub show_stats: bool,
    pub esc_quits: bool,
    pub ignore_input: bool,
    pub video_sync_fixed: bool,
    pub stick: Option<Stick>,
    pub data: DataState,
    pub unbound: bool,
}

pub fn refresh() {
    post(App::store_detached);
}

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<App>>>> = const { RefCell::new(None) };
}

type Deferred = Box<dyn FnOnce(&mut App)>;

thread_local! {
    static DEFERRED: RefCell<std::collections::VecDeque<Deferred>> =
        const { RefCell::new(std::collections::VecDeque::new()) };
}

pub(crate) fn with_app<R: 'static>(f: impl FnOnce(&mut App) -> R + 'static) -> Option<R> {
    let app = APP.with(|a| a.borrow().clone())?;
    let Ok(mut guard) = app.try_borrow_mut() else {
        DEFERRED.with(|queue| {
            queue.borrow_mut().push_back(Box::new(move |app| {
                f(app);
            }));
        });
        return None;
    };
    let result = f(&mut guard);
    for _ in 0..DRAIN_LIMIT {
        let Some(job) = DEFERRED.with(|queue| queue.borrow_mut().pop_front()) else {
            break;
        };
        job(&mut guard);
    }
    guard.pump_listings();
    Some(result)
}

const DRAIN_LIMIT: usize = 256;

pub(crate) fn with_app_now<R: 'static>(f: impl FnOnce(&mut App) -> R + 'static) -> Option<R> {
    let app = APP.with(|a| a.borrow().clone())?;
    let mut guard = app.try_borrow_mut().ok()?;
    let result = f(&mut guard);
    guard.pump_listings();
    Some(result)
}

fn post(f: impl FnOnce(&mut App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        with_app(f);
    });
}

#[derive(Clone)]
pub struct Remote {
    pub player: Player,
    pub counters: Arc<Counters>,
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
    earned: bool,
    skipped: Option<upnext::Skipped>,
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
    stale: bool,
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
            SearchStatus::Finished => "FINISHED",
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
    popup: Option<playerui::Popup>,
    speed_timer: Timer,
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
    next: timers::Rearm,
    auto_skipped: Option<u64>,
    skips: Vec<mio_core::chapters::Chapter>,
    fetched: Vec<mio_core::chapters::Chapter>,
    skips_asked: bool,
    skips_noted: bool,
    stats_window: (Instant, u64, f64),
    watch_timer: Timer,
    watch: (u64, f64, Option<Instant>),
}

struct PlayerLive {
    state: Arc<State>,
    display_hz: Arc<AtomicU64>,
    tune: crate::tune::Tune,
    playing: Option<Playing>,
    thumbs: Option<mio_player::Thumbnailer>,
    thumb_cache: crate::thumbs::NearCache<slint::Image>,
    tick_timer: Timer,
    overlay_timer: Timer,
    sleep: crate::sleep::SleepTimer,
    sleep_timer: Timer,
    sleep_label_timer: Timer,
    sleep_card_timer: Timer,
}

impl PlayerLive {
    fn new(
        display_hz: Arc<AtomicU64>,
        tune: crate::tune::Tune,
        thumbs: Option<mio_player::Thumbnailer>,
    ) -> Self {
        Self {
            state: Arc::default(),
            display_hz,
            tune,
            playing: None,
            thumbs,
            thumb_cache: crate::thumbs::NearCache::new(THUMBS_KEPT),
            tick_timer: Timer::default(),
            overlay_timer: Timer::default(),
            sleep: Default::default(),
            sleep_timer: Timer::default(),
            sleep_label_timer: Timer::default(),
            sleep_card_timer: Timer::default(),
        }
    }
}

impl PlayerView {
    fn new() -> Self {
        Self {
            back_to: Screen::Home,
            series_back: Screen::Home,
            overlay_shown: false,
            last_poke: Instant::now(),
            menu: None,
            popup: None,
            speed_timer: Timer::default(),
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
            next: Default::default(),
            auto_skipped: None,
            skips: Vec::new(),
            fetched: Vec::new(),
            skips_asked: false,
            skips_noted: false,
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
    skip_times: skiptimes::SkipTimes,
    counters: Arc<Counters>,
    prefs: Prefs,
    scale: Arc<ScaleState>,
    library: Library,
    scanned: Library,
    scanning: bool,
    scan_roots: HashMap<PathBuf, Arc<Vec<FileEntry>>>,
    scan_pending: HashSet<PathBuf>,
    scan_notice: Timer,
    scan: scan::Pool,
    scan_projection: latest::Latest,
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
    toolbar_at: Option<(Screen, usize)>,
    notice: String,
    view: PlayerView,
    modals: modal::Modals,
    live: PlayerLive,
    net: system::NetUi,
    meta: metaui::MetaUi,
    energy: shell::Energy,
    night: night::Night,
    system_info: (
        Option<crate::settings::Category>,
        crate::settings::SystemInfo,
    ),
    find: findui::FindUi,
    files: browse::files::FilesUi,
    choices: choiceui::Choices,
    developer: bool,
    developer_pending: bool,
    developer_busy: bool,
    updates: updateui::Updates,
    releases: releases::Releases,
    devlink: devlink::DevLink,
    show_stats: bool,
    esc_quits: bool,
    ignore_input: bool,
    video_sync_fixed: bool,
    prefs_timer: Timer,
    stick: Option<Stick>,
    data: DataState,
    unbound: bool,
    sound: sound::Sound,
    typing: field::Typing,
    btstate: bluetooth::BtState,
    onboarding: Option<onboarding::Step>,
    setup: onboardingui::Setup,
    ejecting: bool,
    stick_back_waiting: bool,
    deleted: Option<mio_store::torrent_history::Removed>,
    home_history: bool,
    overlays: crate::overlays::Overlays,
    toast_timer: Timer,
    search_timer: Timer,
    hero_timer: Timer,
    hero_turns: crate::home::HeroTurns,
    preview: Option<preview::Preview>,
    shows: Option<shows::ShowsState>,
    schedule: schedule::ScheduleState,
    ext: extensionsui::ExtState,
    shares: sharesui::SharesUi,
    eap: eapui::EapUi,
    bitlocker: bitlockerui::BitlockerUi,
    aliases: Arc<mio_store::AliasStore>,
    accounts: accountsui::AccountsState,
    vpn: vpn::VpnUi,
    pads: gamepad::Gamepads,
}

fn log_ui() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("MIO_LOG_UI").is_some())
}

fn screen_view(screen: Screen, first_run: bool, choices: bool) -> ScreenView {
    match screen {
        _ if first_run => ScreenView::Onboarding,
        _ if choices => ScreenView::Choice,
        Screen::Timezone => ScreenView::Timezone,
        Screen::Home => ScreenView::Home,
        Screen::Search => ScreenView::Search,
        Screen::Library => ScreenView::Library,
        Screen::Schedule => ScreenView::Schedule,
        Screen::Torrents => ScreenView::Torrents,
        Screen::Series | Screen::Preview => ScreenView::Series,
        Screen::Shows => ScreenView::Shows,
        Screen::Browser => ScreenView::Files,
        Screen::Settings => ScreenView::Settings,
        Screen::ExtensionSource => ScreenView::ExtensionSource,
        _ => ScreenView::List,
    }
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

    fn apply_state(&mut self, state: Arc<State>) {
        let seek_started = state.seeking && !self.live.state.seeking;
        let tracks_added = state.sub_tracks.len() > self.live.state.sub_tracks.len()
            || state.audio_tracks.len() > self.live.state.audio_tracks.len();
        let tracks_changed = state.sub_tracks != self.live.state.sub_tracks
            || state.audio_tracks != self.live.state.audio_tracks
            || state.sub_id != self.live.state.sub_id
            || state.audio_id != self.live.state.audio_id;
        self.live.state = state;
        self.follow_seek(seek_started);
        self.refresh_skips();
        self.after_state();
        self.torrent_subtitles_next();
        if self.screen == Screen::Player {
            if tracks_added {
                self.follow_languages();
            }
            if tracks_changed {
                self.tracks_changed();
            }
            self.auto_skip_now();
            self.sync_player();
            self.retime();
        }
    }

    fn start_scan(&mut self) {
        let mut roots = self.store.folders().unwrap_or_default();
        roots.sort_unstable();
        roots.dedup();
        self.scan_pending = roots.iter().cloned().collect();
        self.scan_roots
            .retain(|root, _| self.scan_pending.contains(root));
        self.scanning = !roots.is_empty();
        self.scan_notice.stop();
        if self.scanning {
            self.scan_notice
                .start(TimerMode::SingleShot, Duration::from_secs(12), || {
                    with_app(|app| {
                        if app.scan_pending.is_empty() {
                            return;
                        }
                        app.scanning = false;
                        let count = app.scan_pending.len();
                        app.push_toast(
                            crate::overlays::Toast::new(
                                crate::overlays::Kind::Info,
                                "folder",
                                if count == 1 {
                                    "Still waiting for one library folder".to_string()
                                } else {
                                    format!("Still waiting for {count} library folders")
                                },
                            )
                            .key("library-scan")
                            .lasting(Duration::from_secs(6)),
                        );
                        app.show_screen();
                    });
                });
        }
        self.scan.start(roots);
        self.publish_scan();
    }

    fn finish_scan_root(
        &mut self,
        epoch: u64,
        root: PathBuf,
        result: std::io::Result<Vec<FileEntry>>,
    ) {
        if !self.scan.accepts(epoch) || !self.scan_pending.remove(&root) {
            return;
        }
        match result {
            Ok(files) => {
                self.scan_roots.insert(root, Arc::new(files));
            }
            Err(error) => {
                self.scan_roots.remove(&root);
                eprintln!("mio: cannot scan {}: {error}", root.display());
                let name = root
                    .file_name()
                    .unwrap_or(root.as_os_str())
                    .to_string_lossy();
                self.push_toast(
                    crate::overlays::Toast::new(
                        crate::overlays::Kind::Warn,
                        "folder",
                        format!("Couldn't scan {name}"),
                    )
                    .body(error.to_string()),
                );
            }
        }
        if self.scan_pending.is_empty() {
            self.scanning = false;
            self.scan_notice.stop();
        }
        self.publish_scan();
    }

    fn publish_scan(&mut self) {
        let roots = self.scan_roots.clone();
        self.scan_projection.spawn(
            "scan-projection",
            move || {
                let mut entries: Vec<_> = roots
                    .values()
                    .flat_map(|files| files.iter().cloned())
                    .collect();
                entries.sort_unstable_by(|a, b| {
                    a.path
                        .cmp(&b.path)
                        .then_with(|| b.modified.cmp(&a.modified))
                });
                entries.dedup_by(|a, b| a.path == b.path);
                build_library(entries)
            },
            App::finish_scan,
        );
    }

    fn finish_scan(&mut self, library: Library) {
        self.scanned = library;
        self.meta.data.set_overrides(crate::rematch::overrides(
            self.store
                .settings_with_prefix(crate::rematch::PREFIX)
                .unwrap_or_default(),
        ));
        self.meta.data.lookup(&self.scanned);
        self.resplit();
        if self.screen == Screen::Series {
            self.series_rows_changed();
        }
        self.rebuild_home();
        self.show_screen();
        self.refresh_keys();
        self.keep_meta_fresh();
    }

    fn refresh_drives(&mut self) {
        if let Some(b) = &mut self.browser {
            b.mounting = true;
        }
        if self.files.places_busy() {
            self.files.places_again = true;
            self.show_screen();
            return;
        }
        let data_dir = self.store.data_dir().filter(|_| self.data.on_stick());
        self.files.places_begin();
        let generation = self.files.places_gen.bump();
        let keys = self.saved_bitlocker_keys();
        std::thread::spawn(move || {
            if let Err(e) = drives::mount_host_drives_readonly() {
                eprintln!("mio: mounting drives failed: {e:#}");
            }
            bitlockerui::unlock_remembered(&keys);
            let places = drives::places();
            let usage = data_dir
                .as_deref()
                .and_then(mio_system::machine::space)
                .filter(|s| s.total > 0)
                .map(|s| (s.free, Some(1.0 - s.free as f32 / s.total as f32)));
            post(move |app| {
                app.files.stick_usage = usage;
                app.finish_mount(generation, places);
            });
        });
        self.show_screen();
    }

    pub(super) fn apply_renamed_mounts(&mut self) {
        let renamed = drives::renamed_mounts();
        let mut moved = 0;
        for (old, new) in &renamed {
            let shared = renamed.iter().filter(|(o, _)| o == old).count() > 1;
            if shared || old.is_dir() {
                continue;
            }
            match mio_store::keys::move_folder(&**self.aliases.inner(), old, new) {
                Ok(n) => moved += n,
                Err(e) => eprintln!(
                    "mio: cannot move {} to {}: {e:#}",
                    old.display(),
                    new.display()
                ),
            }
        }
        if moved > 0 {
            eprintln!("mio: moved {moved} saved items to the new drive folder names");
            self.refresh_keys();
            self.start_scan();
        }
    }

    fn finish_mount(&mut self, generation: u64, places: Vec<Place>) {
        if self.files.places_gen.is(generation) {
            self.files.places_scanning = false;
            if std::mem::take(&mut self.files.places_again) {
                self.drives_changed();
            }
        }
        self.apply_renamed_mounts();
        self.rescan_if_roots_appeared(&places);
        let gone: Vec<PathBuf> = self
            .files
            .places_cache
            .iter()
            .flatten()
            .filter(|old| !places.iter().any(|p| p.path == old.path))
            .map(|old| old.path.clone())
            .collect();
        self.files.places_cache = Some(places);
        let places = self.cached_places();
        for root in &gone {
            if let Some(b) = &mut self.browser {
                b.leave(root);
            }
            if let Some(b) = &mut self.view.sub_files {
                b.leave(root);
            }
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

    pub(super) fn drives_changed(&mut self) {
        self.files
            .plug_timer
            .start(TimerMode::SingleShot, PLUG_SETTLE, || {
                with_app(App::refresh_drives);
            });
    }

    fn rescan_if_roots_appeared(&mut self, places: &[Place]) {
        let reachable = |root: &Path| {
            places
                .iter()
                .any(|place| !place.locked && root.starts_with(&place.path))
        };
        let appeared = self.store.folders().unwrap_or_default().iter().any(|root| {
            !self.scan_roots.contains_key(root)
                && !self.scan_pending.contains(root)
                && reachable(root)
        });
        let before = self.files.places_cache.as_deref().unwrap_or_default();
        let gone = self.scan_roots.keys().any(|root| {
            !reachable(root) && before.iter().any(|place| root.starts_with(&place.path))
        });
        if appeared || gone {
            self.start_scan();
        }
    }

    fn find_series(&self, path: &Path) -> Option<usize> {
        self.library.series_of(&MediaKey::from_path(path))
    }

    fn dedupe_continue(&mut self) {
        let keys: Vec<Option<(bool, i64)>> = self
            .home
            .continue_cells()
            .iter()
            .map(|cell| match cell {
                crate::home::Cell::Continue { record, series } => record
                    .key
                    .parse_al()
                    .map(|(show, _)| show)
                    .or_else(|| self.list_show_of(record).map(|(show, _)| show))
                    .or_else(|| {
                        let series = self.library.series.get((*series)?)?;
                        self.meta.data.series(series).map(|show| show.id)
                    })
                    .map(|show| (true, show))
                    .or(series.map(|i| (false, i as i64))),
                crate::home::Cell::NextUp { show, .. } => Some((true, *show)),
                _ => None,
            })
            .collect();
        self.home.dedupe_continue(&keys);
    }

    fn rebuild_home(&mut self) {
        let mut history = self.store.history(HISTORY_LIMIT).unwrap_or_default();
        self.meta.data.ask_streamed(&history);
        for record in &mut history {
            if let Some((id, _)) = record.key.parse_al()
                && let Some(show) = self.meta.data.by_id(id)
            {
                record.title = show.title().to_owned();
            }
        }
        if self.home_history {
            let offset = crate::calendar::local_offset();
            let today = crate::calendar::start_of(
                crate::calendar::day_of(mio_util::time::unix_now(), offset),
                offset,
            );
            self.home = HomeState::history(&history, &self.library, today);
            return;
        }
        let listed = self.primary_list().is_some();
        if listed {
            self.ask_list_shows();
            self.mark_list_watched(&mut history);
        }
        let roots = self.library_roots();
        self.home = HomeState::build(
            &history,
            &self.library,
            &roots,
            Some(&self.home),
            self.airing_heroes(),
            |series| listed && self.finished_on_list(series),
        );
        let updated_at: std::collections::HashMap<i64, i64> = history
            .iter()
            .rev()
            .filter_map(|r| Some((r.key.parse_al()?.0, r.updated_at)))
            .collect();
        let next = crate::home::next_up(&history, |id| {
            let show = self.meta.data.by_id(id)?;
            show.aired()
        })
        .into_iter()
        .filter_map(|(id, episode)| {
            let show = self.meta.data.by_id(id)?;
            Some(crate::home::NextUp {
                show: id,
                episode,
                title: show.title().to_owned(),
                name: show
                    .episode(episode)
                    .map(|e| e.title.clone())
                    .unwrap_or_default(),
                file: None,
                at: updated_at.get(&id).copied().unwrap_or(0),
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
            self.dedupe_continue();
            self.announce_new_episodes();
            self.home.drop_shelf(crate::home::ShelfKind::NewEpisodes);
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
            self.dedupe_continue();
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
        let now = mio_util::time::unix_now();
        let offset = crate::calendar::local_offset();
        let mut airing: Vec<(i64, usize, u32)> = self
            .library
            .series
            .iter()
            .enumerate()
            .filter_map(|(i, series)| {
                let show = self.meta.data.series(series)?;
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
                ..crate::home::series_card(&self.library.series[i])
            })
            .collect();
        Some(crate::home::Shelf {
            kind: crate::home::ShelfKind::Other,
            title: "Airing this week".into(),
            wide: false,
            tag: "On this PC",
            tag_icon: "hard-drive",
            tag_accent: true,
            more: crate::home::More::Schedule,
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
                self.meta.data.cancel_retries(token);
            }
        }
    }

    fn show_screen(&mut self) {
        self.end_parked_playback();
        self.bt_discovery();
        self.sync_hints();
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
            Screen::Wifi => {
                let rows = self.net.list.rows();
                let selected = model_index(&rows, self.net.list.nav.index());
                let mut toolbar = vec![("Back", Action::Back), ("Rescan", Action::RescanWifi)];
                if self.net.list.selected().is_some_and(|n| n.known) {
                    toolbar.push(("Forget this network", Action::ForgetNetwork));
                }
                (
                    "Wi-Fi".to_string(),
                    rows,
                    selected,
                    toolbar,
                    self.net.list.note(),
                )
            }
            Screen::Keyboard => {
                let current = self
                    .store
                    .setting("kb_layout")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| self.current_layout_code());
                let rows = wifi_screen::layout_rows(&current);
                let selected = self.choices.layouts.index();
                (
                    "Keyboard layout".to_string(),
                    rows,
                    selected,
                    vec![("Back", Action::Back)],
                    String::new(),
                )
            }
            Screen::SignInStep => (
                String::new(),
                self.sign_in_rows(),
                self.accounts.nav.index(),
                Vec::new(),
                String::new(),
            ),
            Screen::Theme => (
                String::new(),
                self.theme_rows(),
                self.choices.theme_nav.index(),
                Vec::new(),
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
            _ => (String::new(), Vec::new(), 0, Vec::new(), String::new()),
        };
        ui.set_list_title(title.into());
        ui.set_rail_visible(self.onboarding.is_none());
        ui.set_rail_active(self.rail_item());
        self.sync_rail_torrents();
        crate::models::sync(
            ui.get_toolbar(),
            toolbar
                .iter()
                .map(|(label, _)| SharedString::from(*label))
                .collect(),
            |m| ui.set_toolbar(m),
        );
        self.toolbar = toolbar.into_iter().map(|(_, action)| action).collect();
        let tool = self.toolbar_focus();
        ui.set_toolbar_focus(tool.map_or(-1, |i| i as i32));
        crate::models::sync(ui.get_rows(), wire::row_data(&rows), |m| ui.set_rows(m));
        ui.set_selected(if tool.is_some() { -1 } else { selected as i32 });
        self.rows = rows;
        ui.set_note(note.into());
        let first_run = self.first_run_view();
        let choices = self.choice_view();
        ui.set_view(screen_view(self.screen, first_run, choices));
        self.sync_screen(true);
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
            Screen::Wifi => self.net.list.error.clone(),
            _ => None,
        };
        ui.set_warn(error.unwrap_or_else(|| self.notice.clone()).into());
        let password = self.screen == Screen::Wifi && self.net.password_for.is_some();
        ui.set_search_visible(password);
        if let (true, Some(network)) = (password, &self.net.password_for) {
            ui.set_input_hint(format!("Password for {}", network.ssid).into());
            ui.set_search_text("\u{2022}".repeat(self.search.query.chars().count()).into());
        } else {
            ui.set_input_hint("Search anime".into());
            ui.set_search_text(self.search.query.clone().into());
        }
        let typing_screen =
            password || self.screen == Screen::Search || self.screen == Screen::Timezone;

        ui.set_osk_visible(
            typing_screen && self.search.typing && self.search.osk
                || self.layout_osk()
                || self.sources_osk()
                || self.files_osk(),
        );
        ui.set_osk_layout(self.current_layout_code().into());
        self.retime_torrents();
        self.arm_hero_timer(false);
        if !self.wifi_live() {
            self.net.timer.stop();
        }
        if log_ui() {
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

    pub(super) fn sync_screen(&mut self, full: bool) {
        match self.screen {
            Screen::Home => self.sync_home(),
            Screen::Search => self.sync_search(),
            Screen::Library => self.sync_library(),
            Screen::Series => self.sync_series(),
            Screen::Preview => self.sync_preview(),
            Screen::Shows => self.sync_shows(),
            Screen::Torrents => self.sync_torrents(),
            Screen::Schedule => self.sync_schedule(),
            Screen::Browser if full => self.sync_files(),
            Screen::Settings if full => self.sync_settings(),
            Screen::Timezone if full => self.sync_timezone(),
            Screen::ExtensionSource if full => self.sync_extension_source(),
            _ => {}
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

    fn toolbar_focus(&self) -> Option<usize> {
        self.toolbar_at
            .filter(|(screen, at)| *screen == self.screen && *at < self.toolbar.len())
            .map(|(_, at)| at)
    }

    fn input_toolbar(&mut self, input: Input) -> Option<Option<Action>> {
        let at = self.toolbar_focus();
        let top = self.nav_mut().is_none_or(|n| n.index() == 0);
        if let Some(next) = toolbar_step(at, self.toolbar.len(), top, input.key) {
            self.toolbar_at = next.map(|i| (self.screen, i));
            return Some(None);
        }
        let at = at?;
        match input.key {
            Key::Enter | Key::Space => {
                self.toolbar_at = None;
                Some(self.toolbar.get(at).cloned())
            }
            Key::Escape | Key::Backspace => {
                self.toolbar_at = None;
                None
            }
            _ => Some(None),
        }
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
        if let Some(nav) = self.nav_mut() {
            nav.select(item);
        }
        if self.screen == Screen::Settings {
            self.settings.in_page = true;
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
                    self.prefs_changed();
                    self.user_active();
                    None
                }
                Outcome::Choose(item) => {
                    self.open_setting_choices(item);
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
                    if !self.open_output_device(index) {
                        self.pick_output_at(index);
                    }
                    None
                }
                Outcome::Device(pick) => {
                    self.bt_device_pick(pick);
                    None
                }
                Outcome::Bluetooth(pick) => {
                    self.bt_pick(pick);
                    None
                }
                Outcome::Pad(pick) => {
                    self.pad_pick(pick);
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
                match self.net.list.activate(item)? {
                    NetAction::Connect(network) => self.connect_network(network, None),
                    NetAction::Disconnect => self.disconnect_network(),
                    NetAction::Enterprise(network) => self.open_eap_form(network, None),
                    NetAction::AskPassword(network) => {
                        self.net.password_for = Some(network);
                        self.net.pw_caret = 0;
                        self.net.show_password = false;
                        self.net.list.error = None;
                        self.search.query.clear();
                        self.search.typing = true;
                        self.search.osk = true;
                        self.choices.osk_kept = true;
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
            Screen::Onboarding => None,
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
            Screen::Wifi => Some(&mut self.net.list.nav),
            Screen::Keyboard => Some(&mut self.choices.layouts),
            Screen::Theme => Some(&mut self.choices.theme_nav),
            Screen::SignInStep => Some(&mut self.accounts.nav),
            Screen::Onboarding => None,
            Screen::Timezone => Some(&mut self.choices.tz_nav),
            Screen::Player => None,
        }
    }

    fn key(&mut self, text: &str, shift: bool, ctrl: bool) -> bool {
        self.user_active();
        let Some(input) = input::parse_chord(text, shift, ctrl) else {
            return false;
        };
        if input.key == Key::F11 {
            self.toggle_fullscreen();
            return true;
        }
        if self.ignore_input {
            return true;
        }
        if toast_shortcut(input, ctrl) && self.toast_shortcut() {
            return true;
        }
        self.show_focus(false);
        self.type_or_dispatch(input, ctrl);
        true
    }

    fn dispatch(&mut self, input: Input) {
        if self.input_modals(input) {
            return;
        }
        if self.screen == Screen::Player {
            if let Some(action) = self.input_player(input) {
                self.handle(action);
            }
            return;
        }
        let action = self.input_list(input);
        self.after_action(action);
    }

    fn input_list(&mut self, input: Input) -> Option<Action> {
        if self.search.typing && (self.screen == Screen::Home || self.net.password_for.is_some()) {
            return self.input_search(input);
        }
        if self.input_layout_test(input) {
            return None;
        }
        if self.password_card() && !self.search.typing {
            if self.net.hidden.is_some() {
                self.input_hidden_security(input);
            }
            return None;
        }
        match self.screen {
            Screen::Settings => return self.input_settings(input),
            Screen::Theme => return self.input_theme(input),
            Screen::SignInStep => return self.input_sign_in_step(input),
            Screen::Onboarding => return self.input_onboarding(input),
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
        if let Some(action) = self.input_toolbar(input) {
            return action;
        }
        if let Some(nav) = self.nav_mut()
            && nav.apply(input)
        {
            if self.screen == Screen::Wifi {
                self.net.picked = true;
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
                    && self.browser.as_ref().is_some_and(|b| !b.picking()) =>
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
        let password = self.net.password_for.is_some();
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
            self.net.list.error = None;
        } else {
            self.set_query(query);
        }
        None
    }

    fn input_password(&mut self, input: Input) -> bool {
        let len = self.search.query.chars().count();
        let caret = self.net.pw_caret.min(len);
        let at = |q: &str, c: usize| q.char_indices().nth(c).map_or(q.len(), |(i, _)| i);
        match input.key {
            Key::Left => self.net.pw_caret = caret.saturating_sub(1),
            Key::Right => self.net.pw_caret = (caret + 1).min(len),
            Key::Home | Key::Up => self.net.pw_caret = 0,
            Key::End | Key::Down => self.net.pw_caret = len,
            Key::Char(_) | Key::Space => {
                let c = if let Key::Char(c) = input.key { c } else { ' ' };
                let i = at(&self.search.query, caret);
                self.search.query.insert(i, c);
                self.net.pw_caret = caret + 1;
                self.net.list.error = None;
            }
            Key::Backspace if caret > 0 => {
                let i = at(&self.search.query, caret - 1);
                self.search.query.remove(i);
                self.net.pw_caret = caret - 1;
                self.net.list.error = None;
            }
            Key::Backspace => {}
            _ => return false,
        }
        self.show_screen();
        true
    }

    pub(crate) fn apply_query(&mut self, query: String) {
        self.search.query = query;
        self.search.nav = ListNav::new(0);
        self.home.nav.select(0, 0);
    }

    fn set_query(&mut self, query: String) {
        self.apply_query(query);
        self.show_screen();
    }

    fn osk_typed(&mut self, text: &str) {
        if self.ignore_input {
            return;
        }
        if let Some(input) = input::parse(text, false) {
            if self.sources_osk() {
                self.sources_osk_typed(input);
                return;
            }
            if self.files_osk() {
                self.input_files_search(input);
                return;
            }
            if self.layout_osk() {
                if input.key == Key::Enter {
                    self.close_osk();
                } else {
                    self.input_layout_test(input);
                }
                return;
            }
            let action = if self.screen == Screen::Timezone {
                self.input_timezone(input)
            } else if self.net.password_for.is_some() {
                self.input_search(input)
            } else {
                self.input_search_screen(input)
            };
            self.after_action(action);
        }
    }

    fn tap_released(&mut self, y: f32) {
        let Some(ui) = self.ui() else { return };
        if !ui.get_osk_visible() || self.choices.osk_kept {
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
        if self.files_osk() {
            self.files_stop_search(false);
            return;
        }
        if self.sources_osk() {
            self.close_sources_osk();
            return;
        }
        if self.choices.kb_osk {
            self.choices.kb_osk = false;
            self.show_screen();
            return;
        }
        if self.net.password_for.is_some() {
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
        let Some(action) = self.handle_system(action) else {
            return;
        };
        let Some(action) = self.handle_open(action) else {
            return;
        };
        let Some(action) = self.handle_media(action) else {
            return;
        };
        self.handle_extensions(action);
    }

    pub(super) fn handle_open(&mut self, action: Action) -> Option<Action> {
        match action {
            Action::OpenSeries(i) => {
                if let Some(series) = self.library.series.get(i) {
                    let remote = self.series_remote(series);
                    self.meta.data.open_series(series);
                    self.series = Some(SeriesState::open(i, series, &*self.store, remote));
                    self.apply_series_list();
                    if let Some(show) = self
                        .library
                        .series
                        .get(i)
                        .and_then(|s| self.meta.data.series(s))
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
                let mut browser = BrowserState::new(mode, self.cached_places());
                browser.set_view(self.prefs.files_sort, self.prefs.files_hidden);
                self.files.searching = false;
                self.files.search_osk = false;
                browser.open_first_place();
                self.browser = Some(browser);
                self.screen = Screen::Browser;
                self.show_screen();
                self.refresh_drives();
            }
            Action::OpenSettings => {
                if self.screen == Screen::Player {
                    self.park(Screen::Settings);
                }
                self.settings =
                    SettingsState::new(self.energy.backlight.is_some(), self.data.on_stick());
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
                let result = self.store.add_folder(path);
                self.persisted("folder", result);
                self.screen = Screen::Home;
                self.start_scan();
                self.show_screen();
            }
            Action::RemoveFolder(path) => {
                let result = self.store.remove_folder(&path);
                self.persisted("folder", result);
                let selected = self.folders.nav.index();
                self.folders = FoldersState::new(self.store.folders().unwrap_or_default());
                self.folders.nav.select(selected);
                self.start_scan();
                self.show_screen();
            }
            Action::RefreshDrives => self.refresh_drives(),
            Action::Search => {
                self.enter_search();
                self.search.osk = true;
                self.choices.osk_kept = true;
                self.show_screen();
            }
            Action::Power(_) if self.updates.writing => {
                self.push_toast(crate::overlays::Toast::new(
                    crate::overlays::Kind::Warn,
                    "triangle-alert",
                    "Wait for the update to finish",
                ));
            }
            Action::Power(power) => {
                self.flush_store();
                if let Err(e) = mio_system::power(power) {
                    eprintln!("mio: {e:#}");
                    let title = match power {
                        mio_system::Power::Off => "Cannot turn off",
                        mio_system::Power::Reboot => "Cannot restart",
                        mio_system::Power::Suspend => "",
                    };
                    if title.is_empty() {
                        self.notice = format!("{e:#}");
                    } else {
                        self.push_toast(
                            crate::overlays::Toast::new(
                                crate::overlays::Kind::Danger,
                                "triangle-alert",
                                title,
                            )
                            .body(format!("{e:#}")),
                        );
                    }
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
                Screen::Browser if self.picking_share_key() => self.share_pick_done(),
                Screen::Browser if self.picking_eap_file() => self.eap_pick_done(),
                Screen::Browser
                    if self
                        .browser
                        .as_ref()
                        .is_some_and(|b| b.mode == BrowseMode::PickVpn) =>
                {
                    self.vpn_pick_cancelled();
                }
                Screen::ExtensionSource => self.close_extension_source(),
                Screen::ExtensionChoice => self.close_extension_choice(),
                Screen::SignInStep | Screen::Onboarding => self.onboarding_back(),
                Screen::Timezone if self.onboarding.is_some() => {
                    if let Some(step) = self.onboarding {
                        self.begin_onboarding(step);
                    }
                }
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
                Screen::Settings if self.parked() => self.unpark(),
                Screen::Library
                | Screen::Browser
                | Screen::Settings
                | Screen::Search
                | Screen::Schedule
                | Screen::Torrents => {
                    self.search.typing = false;
                    self.search.osk = false;
                    self.go_home();
                }
                Screen::Home => {}
            },
            Action::Quit => {
                let _ = slint::quit_event_loop();
            }
            _ => return Some(action),
        }
        None
    }

    pub(super) fn handle_media(&mut self, action: Action) -> Option<Action> {
        match action {
            Action::Play { path, series } => self.start(path, series),
            Action::MarkSeriesWatched(index) => self.mark_series_watched(index),
            Action::MarkShowWatched(id) => self.mark_show_watched(id),
            Action::OpenShow(id) => self.open_show(id),
            Action::Find {
                show,
                episode,
                auto,
            } => self.open_find(show, episode, auto),
            Action::PickTorrent(path) => self.torrent_file_picked(path),
            Action::PlayTorrent(path) => self.play_torrent_file(path),
            Action::PickKey(path) => self.share_key_picked(path),
            Action::PickCert(path) => self.eap_file_picked(path),
            Action::LoadSubtitle(path) => self.player.add_subtitle_file(&path),
            Action::TorrentMemory
            | Action::TorrentKeepBack
            | Action::TorrentUpload
            | Action::TorrentUploadLimit
            | Action::OpenTorrentHistory
            | Action::ClearTorrentHistory
            | Action::ConfirmClearTorrentHistory => self.handle_torrent_settings(action),
            Action::UndoDeleteShow => self.undo_delete_streamed(),
            Action::UndoHideShow => self.undo_hide_series(),
            Action::ResumeHere => self.player.set_pause(false),
            Action::StartOver => {
                self.player.seek_absolute(0.0);
                self.player.set_pause(false);
            }
            _ => return Some(action),
        }
        None
    }

    pub(super) fn handle_extensions(&mut self, action: Action) {
        match action {
            Action::CheckExtensionUpdates => self.check_extension_updates(),
            Action::AddRepository => self.open_add_repository(),
            Action::OpenExtension(index) => self.open_extension(index),
            Action::RemoveRepository(index) => self.remove_repository_at(index),
            Action::OpenSettings
            | Action::OpenFolders
            | Action::OpenKeyboard
            | Action::OpenTimezone
            | Action::TorrentMemory
            | Action::TorrentKeepBack
            | Action::TorrentUpload
            | Action::TorrentUploadLimit
            | Action::OpenTorrentHistory
            | Action::ClearTorrentHistory
            | Action::ConfirmClearTorrentHistory
            | Action::UndoDeleteShow
            | Action::UndoHideShow
            | Action::ResumeHere
            | Action::StartOver
            | Action::EjectStick
            | Action::PauseOnDisconnect
            | Action::DeveloperMode
            | Action::DeveloperModeOn
            | Action::Update(..)
            | Action::InstallUpdate
            | Action::DeclineUpdate
            | Action::HideUpdateProgress
            | Action::AcceptPair
            | Action::DeclinePair
            | Action::CancelBtPairing
            | Action::RemoteControl
            | Action::SwitchPrimary
            | Action::ListMove
            | Action::ListUndo
            | Action::ConfirmRemoteControl
            | Action::ForgetDevice
            | Action::RescanWifi
            | Action::JoinHiddenNetwork
            | Action::OpenLicences
            | Action::ClearCache
            | Action::ForgetNetwork
            | Action::OnboardingNext
            | Action::RefreshDrives
            | Action::Search
            | Action::Back
            | Action::Quit
            | Action::OpenSeries(..)
            | Action::Play { .. }
            | Action::Find { .. }
            | Action::OpenShow(..)
            | Action::MarkSeriesWatched(..)
            | Action::MarkShowWatched(..)
            | Action::OpenBrowser(..)
            | Action::LoadSubtitle(..)
            | Action::SelectLayout(..)
            | Action::SelectOutput(..)
            | Action::ForgetPairing(..)
            | Action::SignIn(..)
            | Action::AccountButton(..)
            | Action::AddFolder(..)
            | Action::PickTorrent(..)
            | Action::PlayTorrent(..)
            | Action::PickKey(..)
            | Action::PickCert(..)
            | Action::Vpn(..)
            | Action::RemoveFolder(..)
            | Action::Power(..) => {}
        }
    }

    fn before_sleep(&mut self) {
        self.save_progress(false);
        self.prefs.save(&*self.store);
        self.save_sound();
        self.flush_store();
    }

    fn shutdown(&mut self) {
        self.save_progress(false);
        self.save_prefs();
        self.flush_store();
    }

    pub(super) fn flush_store(&mut self) {
        let result = self.store.flush();
        self.persisted("data", result);
    }

    pub(super) fn persisted<T>(&self, what: &str, result: anyhow::Result<T>) {
        if let Err(e) = result {
            eprintln!("mio: cannot save {what}: {e:#}");
        }
    }
}
