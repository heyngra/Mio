use super::super::App;
use crate::browser::{BrowserState, Location, Tool, folder_meta, video_meta};
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::screen::{Action, Screen};
use crate::{Browse, DriveData, FileData, FilesData};
use mio_core::library::is_torrent_source;
use mio_player::{MediaInfo, ProbeRequest, Prober};
use mio_sources::drives::{self, Place};
use mio_sources::local::{DirEntry, EntryKind};
use mio_util::fmt::human_size;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::{Cell, LazyCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(in crate::app) struct FilesUi {
    info: HashMap<PathBuf, FileDetail>,
    info_order: VecDeque<PathBuf>,
    pending: RefCell<Vec<ProbeRequest>>,
    next_probe: Cell<u64>,
    pub(in crate::app) detail_start: usize,
    pub(in crate::app) slow_timer: slint::Timer,
    pub(in crate::app) details_timer: slint::Timer,
    pub(in crate::app) stick_usage: Option<(u64, Option<f32>)>,
    pub(in crate::app) places_cache: Option<Vec<Place>>,
    pub(in crate::app) places_gen: crate::app::latest::Latest,
    pub(in crate::app) places_scanning: bool,
    pub(in crate::app) places_since: std::time::Instant,
    pub(in crate::app) places_again: bool,
    pub(in crate::app) searching: bool,
    pub(in crate::app) search_osk: bool,
    pub(in crate::app) plug_timer: slint::Timer,
    prober: LazyCell<Option<Prober>>,
}

const PLACES_STUCK: std::time::Duration = std::time::Duration::from_secs(60);
const KEPT_DETAILS: usize = 512;
const DETAIL_WINDOW: usize = 64;
const DETAIL_TTL: Duration = Duration::from_secs(300);

struct FileDetail {
    size: u64,
    modified: i64,
    seen: Instant,
    info: MediaInfo,
}

impl FilesUi {
    pub(in crate::app) fn places_busy(&self) -> bool {
        self.places_scanning && self.places_since.elapsed() < PLACES_STUCK
    }

    pub(in crate::app) fn places_begin(&mut self) {
        if self.places_scanning {
            eprintln!("mio: the last drive scan did not finish within a minute, starting another");
        }
        self.places_scanning = true;
        self.places_since = std::time::Instant::now();
    }

    pub(in crate::app) fn new() -> Self {
        Self {
            info: Default::default(),
            info_order: Default::default(),
            pending: Default::default(),
            next_probe: Default::default(),
            detail_start: 0,
            slow_timer: Default::default(),
            details_timer: slint::Timer::default(),
            stick_usage: None,
            places_cache: None,
            places_gen: Default::default(),
            places_scanning: false,
            places_since: std::time::Instant::now(),
            places_again: false,
            searching: false,
            search_osk: false,
            plug_timer: slint::Timer::default(),
            prober: LazyCell::new(|| {
                Prober::new(|request, info| {
                    super::super::post(move |app| app.file_details_ready(request, info))
                })
                .map_err(|e| eprintln!("mio: no file details: {e:#}"))
                .ok()
            }),
        }
    }

    pub(in crate::app) fn detail(
        &self,
        path: &Path,
        size: u64,
        modified: i64,
    ) -> Option<&MediaInfo> {
        self.info.get(path).and_then(|detail| {
            (detail.size == size
                && detail.modified == modified
                && detail.seen.elapsed() < DETAIL_TTL)
                .then_some(&detail.info)
        })
    }

    pub(in crate::app) fn queue_details<'a>(
        &self,
        entries: impl Iterator<Item = (&'a Path, u64, i64)>,
    ) {
        let mut pending = self.pending.borrow_mut();
        let wanted: Vec<_> = entries
            .filter(|(path, size, modified)| self.detail(path, *size, *modified).is_none())
            .map(|(path, size, modified)| {
                if let Some(request) = pending
                    .iter()
                    .find(|r| r.path == path && r.size == size && r.modified == modified)
                {
                    return request.clone();
                }
                let tag = self.next_probe.get().wrapping_add(1);
                self.next_probe.set(tag);
                ProbeRequest {
                    path: path.to_path_buf(),
                    size,
                    modified,
                    tag,
                }
            })
            .collect();
        if wanted != *pending
            && let Some(prober) = self.prober.as_ref()
        {
            prober.want(wanted.clone());
            *pending = wanted;
        }
    }

    pub(in crate::app) fn clear_pending_details(&self) {
        self.queue_details(std::iter::empty());
    }

    fn keep_detail(&mut self, request: &ProbeRequest, info: MediaInfo) -> bool {
        let pending = self.pending.get_mut();
        let Some(index) = pending.iter().position(|r| r == request) else {
            return false;
        };
        pending.remove(index);
        self.info_order.retain(|path| path != &request.path);
        self.info_order.push_back(request.path.clone());
        self.info.insert(
            request.path.clone(),
            FileDetail {
                size: request.size,
                modified: request.modified,
                seen: Instant::now(),
                info,
            },
        );
        if self.info_order.len() > KEPT_DETAILS
            && let Some(path) = self.info_order.pop_front()
        {
            self.info.remove(&path);
        }
        true
    }
}

fn tool_index(tool: Option<Tool>) -> i32 {
    match tool {
        Some(Tool::Search | Tool::Refresh) => 0,
        Some(Tool::Sort) => 1,
        Some(Tool::Hidden) => 2,
        Some(Tool::AddFolder) => 3,
        None => -1,
    }
}

impl App {
    pub(crate) fn sync_files(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(browser) = &self.browser else { return };
        if browser.loading && !browser.slow {
            return;
        }
        let b = ui.global::<Browse>();
        let here = browser.current_dir();
        let tool = browser.tool();
        let focused = |i: usize| {
            browser.location == Location::Places && tool.is_none() && i == browser.nav.index()
        };
        let drives: Vec<DriveData> = browser
            .places
            .iter()
            .enumerate()
            .map(|(i, place)| {
                let on = if browser.location == Location::Places {
                    focused(i)
                } else {
                    here.is_some_and(|dir| dir.starts_with(&place.path))
                };
                if let Some(entry) = self.share_at(&place.path) {
                    let (tag, kind) = entry.tag();
                    return DriveData {
                        name: place.name.clone().into(),
                        subtitle: entry.subtitle().into(),
                        progress: -1.0,
                        tag: tag.into(),
                        tag_kind: kind.into(),
                        tag_icon: Default::default(),
                        on,
                        icon: icon("server"),
                    };
                }
                DriveData {
                    name: place.name.clone().into(),
                    subtitle: if place.detail.is_empty() {
                        place.path.display().to_string().into()
                    } else {
                        place.detail.as_str().into()
                    },
                    progress: place.used.unwrap_or(-1.0),
                    tag: if place.unsupported {
                        SharedString::from("Not supported")
                    } else if place.locked {
                        SharedString::from("Locked")
                    } else {
                        SharedString::new()
                    },
                    tag_kind: if place.locked && !place.unsupported {
                        SharedString::from("warn")
                    } else {
                        SharedString::new()
                    },
                    tag_icon: if place.locked && !place.unsupported {
                        icon("lock")
                    } else {
                        Default::default()
                    },
                    on,
                    icon: icon("hard-drive"),
                }
            })
            .chain(self.extra_cards().into_iter().enumerate().map(|(k, card)| {
                let mut card = card;
                card.on = focused(browser.places.len() + k);
                card
            }))
            .collect();
        let crumbs = browser
            .crumbs()
            .into_iter()
            .map(|(name, _)| SharedString::from(name))
            .collect::<Vec<_>>();
        let mut rows: Vec<FileData> = browser
            .entries
            .iter()
            .enumerate()
            .map(|(i, entry)| self.file_row(browser, i, entry))
            .collect();
        if let Some(error) = &browser.error {
            rows.push(FileData {
                title: "Retry folder".into(),
                meta: error.as_str().into(),
                kind: 4,
                accent: true,
                ..FileData::default()
            });
        } else if browser.more() {
            rows.push(FileData {
                title: "Show more".into(),
                meta: format!("{} of {} shown", browser.entries.len(), browser.matched()).into(),
                kind: 4,
                accent: true,
                tag: SharedString::new(),
                tag_kind: SharedString::new(),
                tag_icon: Default::default(),
            });
        }
        self.ask_file_details(browser);
        b.set_files_restore_y(browser.restore_y);
        b.set_files(FilesData {
            drives: ModelRc::new(VecModel::from(drives)),
            crumbs: ModelRc::new(VecModel::from(crumbs)),
            rows: ModelRc::new(VecModel::from(rows)),
            selected: tool.map_or(browser.nav.index() as i32, |_| -1),
            places: browser.location == Location::Places,
            picking: browser.picking(),
            tool: tool.is_some(),
            tool_at: tool_index(tool),
            loading: browser.shows_loading(),
            query: browser.query().into(),
            searching: self.files.searching,
            sort: browser.sort.label().into(),
            hidden: browser.show_hidden,
            view_key: format!(
                "{}|{}|{}|{}|{}",
                here.map(|d| d.display().to_string()).unwrap_or_default(),
                browser.sort.id(),
                browser.show_hidden,
                browser.loading,
                browser.query()
            )
            .into(),
        });
    }

    pub(crate) fn files_search(&mut self) {
        if self.ignore_input
            || self
                .browser
                .as_ref()
                .and_then(|b| b.current_dir())
                .is_none()
        {
            return;
        }
        if let Some(browser) = &mut self.browser {
            browser.focus_tool(Tool::Search);
        }
        self.files.searching = true;
        self.files.search_osk = true;
        self.choices.osk_kept = true;
        self.show_screen();
    }

    pub(crate) fn files_osk(&self) -> bool {
        self.screen == Screen::Browser && self.files.searching && self.files.search_osk
    }

    pub(crate) fn files_stop_search(&mut self, clear: bool) {
        self.files.searching = false;
        self.files.search_osk = false;
        if clear && let Some(browser) = &mut self.browser {
            browser.set_query(String::new());
        }
        self.show_screen();
    }

    pub(crate) fn input_files_search(&mut self, input: Input) {
        let Some(browser) = &mut self.browser else {
            return;
        };
        let mut query = browser.query().to_string();
        match input.key {
            Key::Char(c) if !c.is_control() => query.push(c),
            Key::Space => query.push(' '),
            Key::Backspace if query.is_empty() => return self.files_stop_search(false),
            Key::Backspace => {
                query.pop();
            }
            Key::Escape => return self.files_stop_search(true),
            Key::Enter if !query.is_empty() && !browser.entries.is_empty() => {
                return self.files_row(0);
            }
            Key::Enter => return self.files_stop_search(false),
            _ => {
                self.files.searching = false;
                self.files.search_osk = false;
                if let Some(browser) = &mut self.browser {
                    browser.step(input);
                }
                self.show_screen();
                return;
            }
        }
        browser.set_query(query);
        self.sync_files();
    }

    pub(crate) fn files_sort(&mut self) {
        if self.ignore_input {
            return;
        }
        self.prefs.files_sort = self.prefs.files_sort.next();
        self.files_view_changed(Tool::Sort);
    }

    pub(crate) fn files_hidden(&mut self) {
        if self.ignore_input {
            return;
        }
        self.prefs.files_hidden = !self.prefs.files_hidden;
        self.files_view_changed(Tool::Hidden);
    }

    fn files_view_changed(&mut self, tool: Tool) {
        let (sort, hidden) = (self.prefs.files_sort, self.prefs.files_hidden);
        if let Some(browser) = &mut self.browser {
            browser.set_view(sort, hidden);
            browser.focus_tool(tool);
        }
        self.save_prefs_soon();
        self.sync_files();
    }

    fn sync_files_selection(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(browser) = &self.browser else { return };
        let b = ui.global::<Browse>();
        let files = b.get_files();
        let tool = browser.tool();
        if browser.location == Location::Places {
            for i in 0..files.drives.row_count() {
                let on = tool.is_none() && i == browser.nav.index();
                if let Some(mut card) = files.drives.row_data(i)
                    && card.on != on
                {
                    card.on = on;
                    files.drives.set_row_data(i, card);
                }
            }
        }
        b.set_files(FilesData {
            selected: tool.map_or(browser.nav.index() as i32, |_| -1),
            tool_at: tool_index(tool),
            ..files
        });
    }

    fn extra_cards(&self) -> Vec<DriveData> {
        let add = cfg!(target_os = "linux").then(|| DriveData {
            name: "Add network share".into(),
            subtitle: SharedString::new(),
            progress: -1.0,
            tag: SharedString::new(),
            tag_kind: SharedString::new(),
            tag_icon: Default::default(),
            on: false,
            icon: icon("plus"),
        });
        self.stick_card().into_iter().chain(add).collect()
    }

    fn sync_extra_cards(&mut self) {
        let extra = self.extra_cards().len();
        if let Some(browser) = &mut self.browser {
            browser.set_extra(extra);
        }
    }

    pub(super) fn stick_card(&self) -> Option<DriveData> {
        if !self.data.on_stick() {
            return None;
        }
        let (free, share) = self.files.stick_usage.unwrap_or((0, None));
        let saving = self.data.saving();
        Some(DriveData {
            name: "Mio stick".into(),
            subtitle: if share.is_some() {
                format!("{} free", human_size(free)).into()
            } else {
                "Settings and history".into()
            },
            progress: share.unwrap_or(-1.0),
            tag: if saving { "Saving" } else { "Not saving" }.into(),
            tag_kind: if saving { "ok" } else { "warn" }.into(),
            tag_icon: Default::default(),
            on: false,
            icon: icon("usb"),
        })
    }

    pub(super) fn file_row(&self, browser: &BrowserState, i: usize, entry: &DirEntry) -> FileData {
        let (tag, tag_kind) = browser.watch_state(i, &*self.store);
        let watched = tag_kind == "ok";
        let (kind, meta, accent) = match entry.kind {
            EntryKind::Dir => (0, folder_meta(entry), true),
            EntryKind::Video => (
                1,
                video_meta(
                    entry,
                    self.files.detail(&entry.path, entry.size, entry.modified),
                ),
                !watched,
            ),
            EntryKind::Other if is_torrent_source(&entry.path) => (3, human_size(entry.size), true),
            EntryKind::Other => (2, human_size(entry.size), false),
        };
        FileData {
            title: entry.name.clone().into(),
            meta: meta.into(),
            kind,
            accent,
            tag: tag.into(),
            tag_kind: tag_kind.into(),
            tag_icon: if watched {
                icon("check")
            } else {
                Default::default()
            },
        }
    }

    pub(super) fn ask_file_details(&self, browser: &BrowserState) {
        let start = self
            .files
            .detail_start
            .min(browser.entries.len().saturating_sub(1));
        self.files.queue_details(
            browser
                .entries
                .iter()
                .skip(start.saturating_sub(8))
                .take(DETAIL_WINDOW)
                .filter(|e| e.kind == EntryKind::Video)
                .map(|e| (e.path.as_path(), e.size, e.modified)),
        );
    }

    pub(crate) fn files_detail_start(&mut self, start: usize) {
        if self.screen == Screen::Browser
            && let Some(browser) = &self.browser
        {
            self.files.detail_start = start;
            self.ask_file_details(browser);
        }
    }

    pub(crate) fn file_details_ready(&mut self, request: ProbeRequest, info: MediaInfo) {
        if !self.files.keep_detail(&request, info) {
            return;
        }
        if self.screen == Screen::Series && !self.files.details_timer.running() {
            self.files.details_timer.start(
                slint::TimerMode::SingleShot,
                Duration::from_millis(300),
                || {
                    super::super::with_app(move |a| {
                        if a.screen == Screen::Series {
                            a.sync_series();
                        }
                    });
                },
            );
        }
        if self.screen != Screen::Browser {
            return;
        }
        let Some(ui) = self.ui() else { return };
        let Some(browser) = &self.browser else { return };
        let Some(i) = browser.entries.iter().position(|e| e.path == request.path) else {
            return;
        };
        let row = self.file_row(browser, i, &browser.entries[i]);
        ui.global::<Browse>().get_files().rows.set_row_data(i, row);
    }

    pub(crate) fn input_files(&mut self, input: Input) -> Option<Action> {
        self.sync_extra_cards();
        if self.files.searching {
            self.input_files_search(input);
            return None;
        }
        let in_dir = self
            .browser
            .as_ref()
            .is_some_and(|b| b.current_dir().is_some() && !b.picking());
        if in_dir
            && let Key::Char(c) = input.key
            && !c.is_control()
        {
            self.files.searching = true;
            self.files.search_osk = false;
            if let Some(browser) = &mut self.browser {
                browser.focus_tool(Tool::Search);
                let query = format!("{}{c}", browser.query());
                browser.set_query(query);
            }
            self.sync_files();
            return None;
        }
        if matches!(input.key, Key::Escape | Key::Backspace)
            && self.browser.as_ref().is_some_and(|b| !b.query().is_empty())
        {
            self.files_stop_search(true);
            return None;
        }
        let places = self
            .browser
            .as_ref()
            .is_some_and(|b| b.location == Location::Places);
        if let Some(browser) = &mut self.browser {
            let before = (browser.location.clone(), browser.tool());
            if browser.step(input) {
                if (browser.location.clone(), browser.tool()) == before {
                    self.sync_files_selection();
                } else {
                    self.sync_files();
                }
                return None;
            }
            if let Some(tool) = browser.tool() {
                match input.key {
                    Key::Enter | Key::Space => {
                        match tool {
                            Tool::Search => self.files_search(),
                            Tool::Sort => self.files_sort(),
                            Tool::Hidden => self.files_hidden(),
                            Tool::AddFolder => self.files_add_folder(),
                            Tool::Refresh => self.files_refresh(),
                        }
                        return None;
                    }
                    Key::Escape | Key::Backspace => {}
                    _ => return None,
                }
            }
        }
        let index = self.browser.as_ref().map_or(0, |b| b.nav.index());
        let count = self.browser.as_ref().map_or(0, |b| b.places.len());
        match input.key {
            Key::Enter | Key::Space if places && (index >= count || self.share_index(index)) => {
                self.files_drive(index);
                None
            }
            Key::Menu if places => {
                self.files_drive_held(index);
                None
            }
            Key::Enter | Key::Space
                if places
                    && self
                        .browser
                        .as_ref()?
                        .places
                        .get(index)
                        .is_some_and(|p| p.locked) =>
            {
                self.files_drive(index);
                None
            }
            Key::Enter | Key::Space => self.activate_file(index),
            Key::Escape | Key::Backspace => {
                let went_up = self.browser.as_mut().is_some_and(|b| b.go_up());
                if went_up {
                    self.sync_files();
                    None
                } else {
                    Some(Action::Back)
                }
            }
            _ => None,
        }
    }

    pub(crate) fn files_drive(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
        let Some(browser) = &self.browser else {
            return;
        };
        let count = browser.places.len();
        let Some(place) = browser.places.get(index) else {
            match index - count {
                0 if self.data.on_stick() => self.open_storage_settings(),
                _ if cfg!(target_os = "linux") => self.open_new_share(),
                _ => {}
            }
            return;
        };
        if place.unsupported {
            return;
        }
        let path = place.path.clone();
        if self.share_card(&path) {
            return;
        }
        if let Some(place) = self
            .browser
            .as_ref()
            .and_then(|b| b.places.get(index))
            .filter(|p| p.locked)
            .cloned()
        {
            self.open_unlock(&place);
            return;
        }
        self.end_search_on_move();
        if let Some(browser) = &mut self.browser {
            browser.enter_dir(path);
        }
        self.sync_files();
    }

    fn end_search_on_move(&mut self) {
        if self.files.searching {
            self.files_stop_search(false);
        }
    }

    fn share_index(&self, index: usize) -> bool {
        self.browser
            .as_ref()
            .and_then(|b| b.places.get(index))
            .is_some_and(|p| self.share_at(&p.path).is_some())
    }

    pub(crate) fn files_has_options(&self) -> bool {
        let Some(browser) = self
            .browser
            .as_ref()
            .filter(|b| b.location == Location::Places && b.tool().is_none())
        else {
            return false;
        };
        browser
            .places
            .get(browser.nav.index())
            .is_some_and(|p| self.share_at(&p.path).is_some() || self.drive_menu(&p.path).is_some())
    }

    pub(crate) fn files_drive_held(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
        let Some(path) = self
            .browser
            .as_ref()
            .and_then(|b| b.places.get(index))
            .map(|p| p.path.clone())
        else {
            return;
        };
        let drive_menu = if self.share_at(&path).is_some() {
            None
        } else if let Some(items) = self.drive_menu(&path) {
            Some(items)
        } else {
            return;
        };
        if let Some(browser) = self
            .browser
            .as_mut()
            .filter(|b| b.location == Location::Places)
        {
            browser.select(index);
        }
        self.sync_files();
        match drive_menu {
            Some(items) => self.open_drive_menu(path, items),
            None => self.open_share_menu(&path),
        }
    }

    pub(in crate::app) fn places_changed(&mut self) {
        let places = self.cached_places();
        if let Some(browser) = &mut self.browser {
            browser.set_places(places);
        }
        self.sync_extra_cards();
        if self.screen == Screen::Browser {
            self.sync_files();
        }
    }

    pub(super) fn open_storage_settings(&mut self) {
        self.handle(Action::OpenSettings);
        if let Some(storage) = crate::settings::Category::ALL
            .iter()
            .position(|c| *c == crate::settings::Category::Storage)
        {
            self.settings.select_category(storage);
            self.show_screen();
        }
    }

    pub(crate) fn activate_file(&mut self, index: usize) -> Option<Action> {
        let y = self
            .ui()
            .map_or(0.0, |ui| ui.global::<Browse>().get_files_y());
        self.browser.as_mut()?.activate_at(index, y)
    }

    pub(crate) fn files_row(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
        self.end_search_on_move();
        let Some(browser) = &mut self.browser else {
            return;
        };
        browser.select(index);
        let action = self.activate_file(index);
        self.after_action(action);
    }

    pub(crate) fn files_crumb(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
        self.end_search_on_move();
        let Some(browser) = &mut self.browser else {
            return;
        };
        let Some((_, path)) = browser.crumbs().into_iter().nth(index) else {
            return;
        };
        browser.enter_dir(path);
        self.sync_files();
    }

    pub(crate) fn files_add_folder(&mut self) {
        if self.ignore_input {
            return;
        }
        let Some(dir) = self.browser.as_ref().and_then(|b| b.current_dir()) else {
            return;
        };
        self.handle(Action::AddFolder(dir.to_path_buf()));
    }

    pub(crate) fn files_refresh(&mut self) {
        if self.ignore_input {
            return;
        }
        self.handle(Action::RefreshDrives);
    }

    pub(crate) fn places(&mut self) -> Vec<Place> {
        if self.files.places_cache.is_none() {
            self.request_places();
        }
        self.cached_places()
    }

    pub(crate) fn cached_places(&self) -> Vec<Place> {
        self.with_folders(self.with_shares(self.files.places_cache.clone().unwrap_or_default()))
    }

    pub(crate) fn request_places(&mut self) {
        if self.files.places_busy() {
            return;
        }
        self.files.places_begin();
        self.files
            .places_gen
            .spawn("places", drives::places, Self::places_ready);
    }

    fn places_ready(&mut self, places: Vec<Place>) {
        self.files.places_scanning = false;
        self.files.places_cache = Some(places);
        let places = self.cached_places();
        self.subtitle_places(places);
    }

    pub(crate) fn with_folders(&self, mut places: Vec<Place>) -> Vec<Place> {
        for folder in self.store.folders().unwrap_or_default() {
            if places.iter().any(|p| p.path == folder) {
                continue;
            }
            let mut place = Place::plain(crate::fmt::file_name(&folder), folder);
            place.detail = mio_ui_state::browser::folder_location(&places, &place.path);
            places.push(place);
        }
        places
    }

    pub(crate) fn library_roots(&self) -> Vec<Place> {
        let folders = self.store.folders().unwrap_or_default();
        self.cached_places()
            .into_iter()
            .filter(|p| folders.contains(&p.path))
            .collect()
    }
}
