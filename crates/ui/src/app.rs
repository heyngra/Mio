use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mio_core::chapters::skip_target;
use mio_core::library::{Library, build_library};
use mio_core::media::MediaKey;
use mio_core::resume::{Progress, resume_position, worth_saving};
use mio_player::{Player, PlayerConfig, State};
use mio_sources::drives::{self, Place};
use mio_sources::local;
use mio_store::{Store, WatchRecord};
use mio_system::Backlight;
use mio_system::stick::Stick;
use mio_system::wifi::{Network, Wifi};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::AppWindow;
use crate::browser::BrowserState;
use crate::fmt;
use crate::gesture::{Gesture, Taps};
use crate::home::HomeState;
use crate::input::{self, Input, Key};
use crate::library::LibraryState;
use crate::metrics::Counters;
use crate::nav::ListNav;
use crate::onboarding;
use crate::rows::{Row, model_index};
use crate::screen::{Action, BrowseMode, Screen};
use crate::series::SeriesState;
use crate::settings::{DataState, FoldersState, Outcome, Prefs, SettingsState};
use crate::tracks::{Menu, next_in_cycle};
use crate::wifi_screen::{self, NetAction, WifiState};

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
mod playback;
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

mod boot;
mod wire;
use self::boot::set_scale;
pub use self::boot::{ScaleState, run};
use self::wire::to_model;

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
            Screen::Wifi => {
                let rows = self.wifi.rows();
                let selected = model_index(&rows, self.wifi.nav.index());
                let mut toolbar = vec![("Back", Action::Back), ("Rescan", Action::RescanWifi)];
                if self.wifi.selected().is_some_and(|n| n.known) {
                    toolbar.push(("Forget this network", Action::ForgetNetwork));
                }
                (
                    "Wi-Fi".to_string(),
                    rows,
                    selected,
                    toolbar,
                    self.wifi.note(),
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
                let selected = self.layouts.index();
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
                self.theme_nav.index(),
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
        ui.set_cannot_save(
            !self.store.is_persistent()
                || self.store.is_full()
                || self.save_failed
                || self.store.last_error().is_some(),
        );
        let password = self.screen == Screen::Wifi && self.password_for.is_some();
        ui.set_search_visible(password);
        if let (true, Some(network)) = (password, &self.password_for) {
            ui.set_input_hint(format!("Password for {}", network.ssid).into());
            ui.set_search_text("\u{2022}".repeat(self.search.query.chars().count()).into());
        } else {
            ui.set_input_hint("Search anime".into());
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
                self.flush_store();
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
        self.flush_store();
    }

    pub(super) fn flush_store(&mut self) {
        if self.store.flush().is_err() {
            self.save_failed = true;
        }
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
