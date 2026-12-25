use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use mio_core::library::is_subtitle_file;
use mio_core::media::MediaKey;
use mio_core::resume::{Progress, ResumeState, classify};
use mio_player::MediaInfo;
use mio_sources::drives::Place;
use mio_sources::local::{self, DirEntry, EntryKind};
use mio_store::Store;
use mio_util::fmt::human_size;

use crate::input::{Input, Key};
use crate::nav::ListNav;
use crate::screen::{Action, BrowseMode};

#[derive(Debug, Clone, PartialEq)]
pub enum Location {
    Places,
    Dir(PathBuf),
}

const PLACE_COLUMNS: usize = 3;
pub const PAGE: usize = 200;
static NEXT_LISTING: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Search,
    Sort,
    Hidden,
    AddFolder,
    StickSettings,
    Refresh,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Name,
    Newest,
    Size,
}

impl Sort {
    pub fn id(self) -> &'static str {
        match self {
            Sort::Name => "name",
            Sort::Newest => "newest",
            Sort::Size => "size",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        [Sort::Name, Sort::Newest, Sort::Size]
            .into_iter()
            .find(|s| s.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Sort::Name => "Name",
            Sort::Newest => "Newest",
            Sort::Size => "Size",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Sort::Name => Sort::Newest,
            Sort::Newest => Sort::Size,
            Sort::Size => Sort::Name,
        }
    }
}

struct DirectoryPosition {
    dir: PathBuf,
    child: PathBuf,
    shown: usize,
    query: String,
    offset: f32,
}

pub struct BrowserState {
    pub mode: BrowseMode,
    pub location: Location,
    pub places: Vec<Place>,
    pub entries: Vec<DirEntry>,
    pub sort: Sort,
    pub show_hidden: bool,
    all: Vec<DirEntry>,
    query: String,
    shown: usize,
    matched: usize,
    pub nav: ListNav,
    pub error: Option<String>,
    pub mounting: bool,
    pub untouched: bool,
    pub extra: usize,
    pub stick: bool,
    pub loading: bool,
    pub slow: bool,
    want: Option<(u64, PathBuf)>,
    request: u64,
    left: Option<PathBuf>,
    on_tool: bool,
    tool_at: usize,
    parents: Vec<DirectoryPosition>,
    pub restore_y: f32,
}

impl BrowserState {
    pub fn new(mode: BrowseMode, places: Vec<Place>) -> Self {
        let mut state = Self {
            mode,
            location: Location::Places,
            places,
            entries: Vec::new(),
            sort: Sort::Name,
            show_hidden: false,
            all: Vec::new(),
            query: String::new(),
            shown: PAGE,
            matched: 0,
            nav: ListNav::default(),
            error: None,
            mounting: false,
            untouched: false,
            extra: 0,
            stick: false,
            loading: false,
            slow: false,
            want: None,
            request: 0,
            left: None,
            on_tool: false,
            tool_at: 0,
            parents: Vec::new(),
            restore_y: 0.0,
        };
        state.refresh_nav();
        state
    }

    pub fn set_places(&mut self, places: Vec<Place>) {
        self.places = places;
        if self.location == Location::Places {
            self.refresh_nav();
        }
    }

    pub fn set_extra(&mut self, extra: usize) {
        if self.extra != extra {
            self.extra = extra;
            if self.location == Location::Places {
                self.refresh_nav();
            }
        }
    }

    pub fn leave(&mut self, root: &Path) {
        if self.current_dir().is_some_and(|dir| dir.starts_with(root)) {
            self.location = Location::Places;
            self.on_tool = false;
            self.entries.clear();
            self.all.clear();
            self.error = None;
            self.loading = false;
            self.want = None;
            self.refresh_nav();
        }
    }

    pub fn row_count(&self) -> usize {
        match &self.location {
            Location::Places => self.places.len() + self.extra,
            Location::Dir(_) => {
                self.entries.len() + usize::from(self.more() || self.error.is_some())
            }
        }
    }

    pub fn more(&self) -> bool {
        self.matched > self.entries.len()
    }

    pub fn matched(&self) -> usize {
        self.matched
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn set_query(&mut self, query: String) {
        if self.query != query {
            self.restore_y = 0.0;
            self.query = query;
            self.shown = PAGE;
            self.rebuild();
            self.nav.select(0);
        }
    }

    pub fn set_view(&mut self, sort: Sort, show_hidden: bool) {
        if (self.sort, self.show_hidden) != (sort, show_hidden) {
            self.restore_y = 0.0;
            self.sort = sort;
            self.show_hidden = show_hidden;
            self.rebuild();
        }
    }

    fn rebuild(&mut self) {
        let needle = self.query.to_lowercase();
        let mut view: Vec<DirEntry> = self
            .all
            .iter()
            .filter(|e| self.show_hidden || !e.hidden)
            .filter(|e| needle.is_empty() || e.name.to_lowercase().contains(&needle))
            .filter(|e| match self.mode {
                BrowseMode::PickSubtitle => e.kind == EntryKind::Dir || is_subtitle_file(&e.path),
                BrowseMode::PickVpn => e.kind == EntryKind::Dir || is_wireguard_file(&e.path),
                _ => true,
            })
            .cloned()
            .collect();
        let file = |e: &DirEntry| e.kind != EntryKind::Dir;
        match self.sort {
            Sort::Name => {}
            Sort::Newest => view.sort_by_key(|e| (file(e), std::cmp::Reverse(e.modified))),
            Sort::Size => view.sort_by_key(|e| (file(e), std::cmp::Reverse(e.size))),
        }
        self.matched = view.len();
        view.truncate(self.shown);
        self.entries = view;
        if matches!(self.location, Location::Dir(_)) {
            self.refresh_nav();
        }
    }

    fn refresh_nav(&mut self) {
        let keep = self.nav.index();
        self.nav = ListNav::new(self.row_count());
        self.nav.select(keep);
    }

    pub fn open_first_place(&mut self) {
        let Some(dir) = self
            .places
            .iter()
            .find(|p| !p.locked)
            .map(|p| p.path.clone())
        else {
            self.untouched = true;
            return;
        };
        if self.current_dir() != Some(dir.as_path()) {
            self.enter_dir(dir);
        }
        self.untouched = true;
    }

    pub fn enter_dir(&mut self, dir: PathBuf) {
        self.parents.retain(|p| dir.starts_with(&p.dir));
        self.restore_y = 0.0;
        self.untouched = false;
        self.left = None;
        self.on_tool = false;
        self.entries.clear();
        self.all.clear();
        self.query.clear();
        self.shown = PAGE;
        self.matched = 0;
        self.error = None;
        self.loading = true;
        self.slow = false;
        self.request = NEXT_LISTING.fetch_add(1, Ordering::Relaxed);
        self.want = Some((self.request, dir.clone()));
        self.location = Location::Dir(dir);
        self.nav = ListNav::new(self.row_count());
    }

    pub fn shows_loading(&self) -> bool {
        self.loading && self.slow
    }

    pub fn take_want(&mut self) -> Option<(u64, PathBuf)> {
        self.want.take()
    }

    pub fn waiting_for_listing(&self, request: u64, dir: &Path) -> bool {
        self.loading && self.request == request && self.current_dir() == Some(dir)
    }

    pub fn listed(
        &mut self,
        request: u64,
        dir: &Path,
        result: Result<Vec<DirEntry>, String>,
    ) -> bool {
        if !self.waiting_for_listing(request, dir) {
            return false;
        }
        self.loading = false;
        match result {
            Ok(entries) => {
                self.all = entries;
                self.error = None;
            }
            Err(e) => {
                self.all.clear();
                self.error = Some(e);
            }
        }
        let returning = self.parents.pop_if(|p| p.dir == dir);
        if let Some(position) = &returning {
            self.shown = position.shown;
            self.query.clone_from(&position.query);
        }
        self.rebuild();
        self.nav = ListNav::new(self.row_count());
        if let Some(position) = returning
            && let Some(index) = self.entries.iter().position(|e| e.path == position.child)
        {
            self.nav.select(index);
            self.restore_y = position.offset;
        }
        true
    }

    pub fn list_now(&mut self) {
        if let Some((request, dir)) = self.take_want() {
            let result = local::list_dir(&dir).map_err(|e| e.to_string());
            self.listed(request, &dir, result);
        }
    }

    pub fn leave_to_places(&mut self) -> bool {
        let Location::Dir(dir) = &self.location else {
            return false;
        };
        let Some(at) = self
            .places
            .iter()
            .enumerate()
            .filter(|(_, p)| dir.starts_with(&p.path))
            .max_by_key(|(_, p)| p.path.as_os_str().len())
            .map(|(i, _)| i)
        else {
            return false;
        };
        self.left = Some(dir.clone());
        self.location = Location::Places;
        self.on_tool = false;
        self.error = None;
        self.nav = ListNav::new(self.row_count());
        self.nav.select(at);
        true
    }

    pub fn picking(&self) -> bool {
        matches!(
            self.mode,
            BrowseMode::PickTorrent
                | BrowseMode::PickKey
                | BrowseMode::PickVpn
                | BrowseMode::PickCert
        )
    }

    pub fn tools(&self) -> &'static [Tool] {
        match self.location {
            Location::Places if self.stick && self.mode == BrowseMode::Play => {
                &[Tool::StickSettings, Tool::Refresh]
            }
            Location::Places => &[Tool::Refresh],
            Location::Dir(_) if !self.picking() => {
                &[Tool::Search, Tool::Sort, Tool::Hidden, Tool::AddFolder]
            }
            Location::Dir(_) => &[],
        }
    }

    fn tool_here(&self) -> Option<Tool> {
        let tools = self.tools();
        tools.get(self.tool_at).or_else(|| tools.last()).copied()
    }

    pub fn tool(&self) -> Option<Tool> {
        self.on_tool.then(|| self.tool_here()).flatten()
    }

    pub fn focus_tool(&mut self, tool: Tool) {
        if let Some(at) = self.tools().iter().position(|t| *t == tool) {
            self.tool_at = at;
            self.on_tool = true;
        }
    }

    pub fn select(&mut self, index: usize) {
        self.untouched = false;
        self.on_tool = false;
        self.nav.select(index);
    }

    pub fn step(&mut self, input: Input) -> bool {
        self.untouched = false;
        if self.on_tool {
            return self.step_from_tool(input.key);
        }
        let places = self.location == Location::Places;
        match input.key {
            Key::Left | Key::Right | Key::Up | Key::Down if places => {
                self.move_in_places(input.key)
            }
            Key::Up if self.nav.index() == 0 => match self.tool_here() {
                Some(_) => {
                    self.on_tool = true;
                    self.tool_at = self.tools().len().saturating_sub(1);
                    true
                }
                None => self.leave_to_places(),
            },
            _ => self.nav.apply(input),
        }
    }

    fn step_from_tool(&mut self, key: Key) -> bool {
        let places = self.location == Location::Places;
        match key {
            Key::Up if places => {
                self.on_tool = false;
                true
            }
            Key::Up => self.leave_to_places(),
            Key::Down if places => self.return_to_left(),
            Key::Down => {
                self.on_tool = false;
                true
            }
            Key::Left if self.tool_at > 0 => {
                self.tool_at = self.tool_at.min(self.tools().len()) - 1;
                true
            }
            Key::Right if self.tool_at + 1 < self.tools().len() => {
                self.tool_at += 1;
                true
            }
            _ => false,
        }
    }

    fn move_in_places(&mut self, key: Key) -> bool {
        let index = self.nav.index();
        let last = self.row_count().saturating_sub(1);
        match key {
            Key::Left => self.nav.up(),
            Key::Right => self.nav.down(),
            Key::Up if index >= PLACE_COLUMNS => {
                self.nav.select(index - PLACE_COLUMNS);
                true
            }
            Key::Down if index / PLACE_COLUMNS < last / PLACE_COLUMNS => {
                self.nav.select((index + PLACE_COLUMNS).min(last));
                true
            }
            Key::Down => {
                self.on_tool = true;
                true
            }
            _ => false,
        }
    }

    fn return_to_left(&mut self) -> bool {
        let index = self.nav.index();
        match self.left.take() {
            Some(dir)
                if self
                    .places
                    .get(index)
                    .is_some_and(|p| dir.starts_with(&p.path)) =>
            {
                self.enter_dir(dir);
                true
            }
            left => {
                self.left = left;
                false
            }
        }
    }

    pub fn go_up(&mut self) -> bool {
        self.untouched = false;
        let parent = match &self.location {
            Location::Places => return false,
            Location::Dir(dir) => parent_of(dir, &self.places),
        };
        match parent {
            Some(p) => self.enter_dir(p),
            None => {
                self.location = Location::Places;
                self.on_tool = false;
                self.error = None;
                self.refresh_nav();
            }
        }
        true
    }

    pub fn current_dir(&self) -> Option<&Path> {
        match &self.location {
            Location::Dir(d) => Some(d),
            Location::Places => None,
        }
    }

    pub fn crumbs(&self) -> Vec<(String, PathBuf)> {
        let Some(dir) = self.current_dir() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let root = self
            .places
            .iter()
            .filter(|p| dir.starts_with(&p.path))
            .max_by_key(|p| p.path.components().count());
        if let Some(place) = root {
            out.push((place.name.clone(), place.path.clone()));
            if let Ok(tail) = dir.strip_prefix(&place.path) {
                let mut at = place.path.clone();
                for part in tail.components() {
                    at.push(part.as_os_str());
                    out.push((part.as_os_str().to_string_lossy().into_owned(), at.clone()));
                }
            }
            return out;
        }
        out.push((dir.to_string_lossy().into_owned(), dir.to_path_buf()));
        out
    }

    pub fn watch_state(&self, index: usize, store: &dyn Store) -> (String, String) {
        match self.entries.get(index) {
            Some(entry) if entry.kind == EntryKind::Video => watch_tag(&entry.path, store),
            _ => (String::new(), String::new()),
        }
    }

    pub fn activate(&mut self, index: usize) -> Option<Action> {
        self.activate_at(index, 0.0)
    }

    pub fn activate_at(&mut self, index: usize, offset: f32) -> Option<Action> {
        match &self.location {
            Location::Places => {
                let place = self.places.get(index).filter(|p| !p.locked)?;
                let path = place.path.clone();
                self.enter_dir(path);
                None
            }
            Location::Dir(_) if index == self.entries.len() && self.more() => {
                self.shown += PAGE;
                self.rebuild();
                self.nav.select(index);
                None
            }
            Location::Dir(dir) if index == 0 && self.error.is_some() => {
                self.enter_dir(dir.clone());
                None
            }
            Location::Dir(dir) => {
                let entry = self.entries.get(index)?.clone();
                match entry.kind {
                    EntryKind::Dir => {
                        self.parents.push(DirectoryPosition {
                            dir: dir.clone(),
                            child: entry.path.clone(),
                            shown: self.shown,
                            query: std::mem::take(&mut self.query),
                            offset,
                        });
                        self.enter_dir(entry.path);
                        None
                    }
                    EntryKind::Video if self.mode == BrowseMode::Play => Some(Action::Play {
                        path: entry.path,
                        series: None,
                    }),
                    EntryKind::Other
                        if self.mode == BrowseMode::Play
                            && mio_core::library::is_torrent_source(&entry.path) =>
                    {
                        Some(Action::PlayTorrent(entry.path))
                    }
                    EntryKind::Other
                        if self.mode == BrowseMode::PickTorrent && is_torrent_file(&entry.path) =>
                    {
                        Some(Action::PickTorrent(entry.path))
                    }
                    EntryKind::Other
                        if self.mode == BrowseMode::PickVpn && is_wireguard_file(&entry.path) =>
                    {
                        Some(Action::Vpn(crate::vpn::VpnAction::File(entry.path)))
                    }
                    EntryKind::Other if self.mode == BrowseMode::PickSubtitle => {
                        Some(Action::LoadSubtitle(entry.path))
                    }
                    EntryKind::Other if self.mode == BrowseMode::PickKey => {
                        Some(Action::PickKey(entry.path))
                    }
                    EntryKind::Other if self.mode == BrowseMode::PickCert => {
                        Some(Action::PickCert(entry.path))
                    }
                    _ => None,
                }
            }
        }
    }
}

fn is_torrent_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("torrent"))
}

fn is_wireguard_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("conf"))
}

fn parent_of(dir: &Path, places: &[Place]) -> Option<PathBuf> {
    if places.iter().any(|p| p.path == dir) {
        return None;
    }
    dir.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
}

pub fn watch_tag(path: &Path, store: &dyn Store) -> (String, String) {
    let key = MediaKey::from_path(path);
    let record = store.watch(&key).ok().flatten();
    let progress = record.map(|r| Progress {
        position: r.position,
        duration: r.duration,
    });
    match classify(progress) {
        ResumeState::Watched => ("Watched".to_string(), "ok".to_string()),
        ResumeState::InProgress { .. } => {
            let left = progress.map_or(0.0, |p| (p.duration - p.position).max(0.0));
            (crate::fmt::left(left), "accent".to_string())
        }
        ResumeState::Unwatched => (String::new(), String::new()),
    }
}

pub fn quality_tag(info: &MediaInfo) -> String {
    let codec = info.video.as_deref().map(crate::tracks::video_codec_name);
    match (info.height, codec) {
        (Some(height), Some(codec)) => format!("{height}p, {codec}"),
        (Some(height), None) => format!("{height}p"),
        (None, Some(codec)) => codec,
        (None, None) => String::new(),
    }
}

pub fn languages_tag(info: &MediaInfo) -> String {
    let audio = short_languages(&info.audio);
    let subs = short_languages(&info.subs);
    match (audio.is_empty(), subs.is_empty()) {
        (false, false) => format!("{audio}, {subs} subs"),
        (false, true) => audio,
        (true, false) => format!("{subs} subs"),
        (true, true) => String::new(),
    }
}

fn short_languages(codes: &[String]) -> String {
    let mut seen: Vec<String> = Vec::new();
    for short in codes
        .iter()
        .filter_map(|c| crate::tracks::language_short(c))
    {
        if !seen.contains(&short) {
            seen.push(short);
        }
    }
    let extra = seen.len().saturating_sub(3);
    seen.truncate(3);
    let list = seen.join(", ");
    if extra > 0 {
        format!("{list} +{extra}")
    } else {
        list
    }
}

pub fn folder_meta(entry: &DirEntry) -> String {
    if entry.unreadable {
        return "Can't open".to_string();
    }
    if !entry.counts_known {
        return "Folder".to_string();
    }
    match (entry.files, entry.folders) {
        (0, 0) => "Empty".to_string(),
        (0, folders) => crate::fmt::count(folders, "folder"),
        (files, 0) => crate::fmt::count(files, "file"),
        (files, folders) => format!(
            "{}, {}",
            crate::fmt::count(folders, "folder"),
            crate::fmt::count(files, "file")
        ),
    }
}

pub fn video_meta(entry: &DirEntry, info: Option<&MediaInfo>) -> String {
    let mut parts = Vec::new();
    parts.extend(crate::fmt::episode_label(&mio_core::parse::parse_filename(
        &entry.name,
    )));
    parts.extend(info.and_then(|i| i.duration).map(crate::fmt::time));
    if entry.size > 0 {
        parts.push(human_size(entry.size));
    }
    if let Some(info) = info {
        parts.extend(info.video.as_deref().map(crate::tracks::video_codec_name));
        let audio = short_languages(&info.audio);
        if !audio.is_empty() {
            parts.push(audio);
        }
        let subs = short_languages(&info.subs);
        if !subs.is_empty() {
            parts.push(format!("{subs} subs"));
        }
    }
    parts.join(", ")
}

pub fn folder_location(places: &[Place], folder: &Path) -> String {
    let Some(parent) = folder.parent() else {
        return String::new();
    };
    let Some(drive) = places
        .iter()
        .filter(|p| p.path != folder && parent.starts_with(&p.path))
        .max_by_key(|p| p.path.components().count())
    else {
        return String::new();
    };
    let mut parts = vec![drive.name.clone()];
    if let Ok(tail) = parent.strip_prefix(&drive.path) {
        parts.extend(
            tail.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned()),
        );
    }
    parts.join(" \u{203a} ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_store::MemoryStore;

    #[test]
    fn a_folder_location_names_its_drive_and_parent_folders() {
        let places = vec![place("Windows (C:)", "/run/mio/mnt/nvme0n1p3")];
        assert_eq!(
            folder_location(
                &places,
                Path::new("/run/mio/mnt/nvme0n1p3/Users/Lenovo/Desktop/anime")
            ),
            "Windows (C:) \u{203a} Users \u{203a} Lenovo \u{203a} Desktop"
        );
        assert_eq!(
            folder_location(&places, Path::new("/run/mio/mnt/nvme0n1p3/anime")),
            "Windows (C:)"
        );
        assert_eq!(folder_location(&places, Path::new("/home/anime")), "");
    }

    fn place(name: &str, path: &str) -> Place {
        Place {
            name: name.into(),
            path: PathBuf::from(path),
            locked: false,
            encryption: None,
            unsupported: false,
            detail: String::new(),
            used: None,
        }
    }

    #[test]
    fn up_from_a_place_root_goes_back_to_places() {
        let places = vec![place("Disk", "/mnt/disk")];
        assert_eq!(parent_of(Path::new("/mnt/disk"), &places), None);
        assert_eq!(
            parent_of(Path::new("/mnt/disk/a"), &places),
            Some(PathBuf::from("/mnt/disk"))
        );
    }

    #[test]
    fn an_empty_places_list_still_waits_for_the_first_drive() {
        let mut state = BrowserState::new(BrowseMode::Play, Vec::new());
        state.open_first_place();
        assert!(state.untouched);
        state.set_places(vec![place("Disk", "/mnt/disk")]);
        state.open_first_place();
        assert_eq!(state.current_dir(), Some(Path::new("/mnt/disk")));
    }

    #[test]
    fn extra_cards_join_the_places_row_and_leaving_a_share_returns_to_places() {
        let mut state = BrowserState::new(BrowseMode::Play, vec![place("Disk", "/mnt/disk")]);
        state.set_extra(2);
        assert_eq!(state.row_count(), 3);
        state.enter_dir(PathBuf::from("/mnt/disk/anime"));
        state.list_now();
        state.leave(Path::new("/run/mio/net/a1"));
        assert_eq!(state.current_dir(), Some(Path::new("/mnt/disk/anime")));
        state.leave(Path::new("/mnt/disk"));
        assert_eq!(state.location, Location::Places);
        assert_eq!(state.row_count(), 3);
    }

    #[test]
    fn stick_settings_sit_next_to_refresh_only_while_browsing() {
        let mut state = BrowserState::new(BrowseMode::Play, vec![place("Disk", "/mnt/disk")]);
        assert_eq!(state.tools(), [Tool::Refresh]);
        state.stick = true;
        assert_eq!(state.tools(), [Tool::StickSettings, Tool::Refresh]);
        assert!(state.step(key(Key::Down)));
        assert_eq!(state.tool(), Some(Tool::StickSettings));
        assert!(state.step(key(Key::Right)));
        assert_eq!(state.tool(), Some(Tool::Refresh));
        let mut picking = BrowserState::new(BrowseMode::PickFolder, Vec::new());
        picking.stick = true;
        assert_eq!(picking.tools(), [Tool::Refresh]);
    }

    #[test]
    fn up_from_a_list_reaches_its_drive_and_down_returns_to_the_same_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("show")).unwrap();
        let places = vec![
            place("A", "/mnt/a"),
            place("Here", root.to_str().unwrap()),
            place("B", "/mnt/b"),
            place("C", "/mnt/c"),
        ];
        let mut state = BrowserState::new(BrowseMode::Play, places);
        state.enter_dir(root.join("show"));
        state.list_now();
        assert!(state.step(key(Key::Up)));
        assert_eq!(state.tool(), Some(Tool::AddFolder));
        assert!(state.step(key(Key::Up)));
        assert_eq!(state.location, Location::Places);
        assert_eq!(state.tool(), None);
        assert_eq!(state.nav.index(), 1);
        assert!(!state.step(key(Key::Up)));
        assert!(state.step(key(Key::Down)));
        assert_eq!(state.nav.index(), 3);
        assert!(state.step(key(Key::Down)));
        assert_eq!(state.tool(), Some(Tool::Refresh));
        assert!(state.step(key(Key::Up)));
        assert_eq!(state.tool(), None);
        assert!(state.step(key(Key::Up)));
        assert_eq!(state.nav.index(), 0);
    }

    #[test]
    fn a_refresh_after_moving_up_to_the_drives_stays_on_the_drives() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("show")).unwrap();
        let places = vec![place("Here", root.to_str().unwrap())];
        let mut state = BrowserState::new(BrowseMode::Play, places.clone());
        state.open_first_place();
        assert!(state.step(key(Key::Up)));
        assert!(state.step(key(Key::Up)));
        assert_eq!(state.location, Location::Places);
        assert!(state.step(key(Key::Down)));
        assert_eq!(state.tool(), Some(Tool::Refresh));
        state.set_places(places);
        assert!(!state.untouched);
        assert_eq!(state.location, Location::Places);
        assert_eq!(state.tool(), Some(Tool::Refresh));
    }

    fn key(key: Key) -> Input {
        Input::plain(key)
    }

    #[test]
    fn the_toolbar_sits_between_the_drives_and_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("show")).unwrap();
        let places = vec![place("Here", root.to_str().unwrap())];
        let mut state = BrowserState::new(BrowseMode::Play, places);
        state.enter_dir(root.clone());
        state.list_now();
        assert!(state.step(key(Key::Up)));
        assert_eq!(state.tool(), Some(Tool::AddFolder));
        assert!(state.step(key(Key::Left)));
        assert_eq!(state.tool(), Some(Tool::Hidden));
        assert!(state.step(key(Key::Left)));
        assert!(state.step(key(Key::Left)));
        assert_eq!(state.tool(), Some(Tool::Search));
        assert!(!state.step(key(Key::Left)));
        assert!(state.step(key(Key::Down)));
        assert_eq!(state.tool(), None);
        assert_eq!(state.nav.index(), 0);
        assert!(state.step(key(Key::Up)));
        state.select(0);
        assert_eq!(state.tool(), None);
    }

    #[test]
    fn a_folder_filters_sorts_hides_and_pages() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir(root.join("Season 1")).unwrap();
        std::fs::write(root.join(".cache"), b"").unwrap();
        std::fs::write(root.join("big.mkv"), vec![0u8; 50]).unwrap();
        for i in 0..PAGE + 5 {
            std::fs::write(root.join(format!("ep {i:03}.txt")), b"").unwrap();
        }
        let places = vec![place("Here", root.to_str().unwrap())];
        let mut state = BrowserState::new(BrowseMode::Play, places);
        state.enter_dir(root.clone());
        state.list_now();
        assert_eq!(state.matched(), PAGE + 7);
        assert_eq!(state.entries.len(), PAGE);
        assert!(state.more());
        assert_eq!(state.row_count(), PAGE + 1);
        assert_eq!(state.activate(PAGE), None);
        assert_eq!(state.entries.len(), PAGE + 7);
        assert!(!state.more());
        state.set_view(Sort::Size, true);
        assert_eq!(state.entries[0].name, "Season 1");
        assert_eq!(state.entries[1].name, "big.mkv");
        assert_eq!(state.matched(), PAGE + 8);
        state.set_query("SEASON".into());
        assert_eq!(state.entries.len(), 1);
        assert_eq!(state.nav.index(), 0);
        state.enter_dir(root.join("Season 1"));
        assert_eq!(state.query(), "");
    }

    #[test]
    fn picking_skips_the_toolbar_in_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let places = vec![place("Here", root.to_str().unwrap())];
        let mut state = BrowserState::new(BrowseMode::PickKey, places);
        state.enter_dir(root.clone());
        state.list_now();
        assert!(state.step(key(Key::Up)));
        assert_eq!(state.location, Location::Places);
        assert!(state.step(key(Key::Down)));
        assert_eq!(state.tool(), Some(Tool::Refresh));
        assert!(state.step(key(Key::Down)));
        assert_eq!(state.current_dir(), Some(root.as_path()));
    }

    #[test]
    fn down_from_the_drive_row_reopens_the_folder_that_was_left() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("show")).unwrap();
        let places = vec![place("Here", root.to_str().unwrap()), place("B", "/mnt/b")];
        let mut state = BrowserState::new(BrowseMode::Play, places);
        state.enter_dir(root.join("show"));
        state.list_now();
        assert!(state.leave_to_places());
        assert!(state.step(key(Key::Right)));
        assert!(state.step(key(Key::Down)));
        assert!(!state.step(key(Key::Down)));
        assert!(state.step(key(Key::Up)));
        assert!(state.step(key(Key::Left)));
        assert!(state.step(key(Key::Down)));
        assert!(state.step(key(Key::Down)));
        assert_eq!(state.current_dir(), Some(root.join("show").as_path()));
    }

    #[test]
    fn picking_a_key_returns_any_plain_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("id_ed25519"), "KEY").unwrap();
        let mut state = BrowserState::new(BrowseMode::PickKey, Vec::new());
        state.enter_dir(dir.path().to_path_buf());
        state.list_now();
        assert_eq!(
            state.activate(0),
            Some(Action::PickKey(dir.path().join("id_ed25519")))
        );
    }

    #[test]
    fn the_breadcrumb_starts_at_the_matching_place() {
        let places = vec![
            place("Disk", "/mnt/disk"),
            place("Anime", "/mnt/disk/anime"),
        ];
        let mut state = BrowserState::new(BrowseMode::Play, places);
        state.enter_dir(PathBuf::from("/mnt/disk/anime/Shows"));
        state.list_now();
        let crumbs: Vec<String> = state.crumbs().into_iter().map(|(name, _)| name).collect();
        assert_eq!(crumbs, ["Anime", "Shows"]);
        let crumbs = state.crumbs();
        assert_eq!(crumbs[0].1, PathBuf::from("/mnt/disk/anime"));
    }

    #[test]
    fn a_late_listing_for_a_folder_already_left_is_dropped() {
        let mut state = BrowserState::new(BrowseMode::Play, vec![place("disk", "/mnt/disk")]);
        state.enter_dir(PathBuf::from("/mnt/disk/a"));
        let (first, a) = state.take_want().unwrap();
        assert_eq!(a, Path::new("/mnt/disk/a"));
        assert_eq!(state.take_want(), None);
        state.enter_dir(PathBuf::from("/mnt/disk/b"));
        let (second, b) = state.take_want().unwrap();
        assert!(!state.listed(first, &a, Ok(Vec::new())));
        assert!(state.loading);
        assert!(state.listed(second, &b, Err("gone".into())));
        assert_eq!(state.error.as_deref(), Some("gone"));
        assert!(!state.listed(second, &b, Ok(Vec::new())));
        state.enter_dir(a.clone());
        let (third, _) = state.take_want().unwrap();
        assert!(!state.listed(first, &a, Ok(Vec::new())));
        assert!(state.listed(third, &a, Ok(Vec::new())));
        state.enter_dir(PathBuf::from("/mnt/disk/c"));
        state.leave(Path::new("/mnt/disk"));
        assert!(!state.loading);
        assert_eq!(state.take_want(), None);
    }

    #[test]
    fn returning_to_an_ancestor_restores_its_view_after_listing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("B/Season")).unwrap();
        std::fs::create_dir(root.join("A")).unwrap();
        let mut state = BrowserState::new(
            BrowseMode::Play,
            vec![place("Disk", root.to_str().unwrap())],
        );
        state.enter_dir(root.to_owned());
        state.list_now();
        state.activate_at(1, -190.5);
        state.list_now();
        assert_eq!(state.restore_y, 0.0);
        state.activate_at(0, -32.0);
        let (stale, child) = state.take_want().unwrap();
        state.enter_dir(root.to_owned());
        assert!(!state.listed(stale, &child, Ok(vec![])));
        std::fs::create_dir(root.join("AA")).unwrap();
        state.list_now();
        assert_eq!(state.nav.index(), 2);
        assert_eq!(state.restore_y, -190.5);
        state.set_query("B".into());
        assert_eq!(state.restore_y, 0.0);
    }

    #[test]
    fn going_up_restores_the_parent_filter_but_a_new_child_starts_at_the_top() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("Other")).unwrap();
        std::fs::create_dir(root.join("Show")).unwrap();
        let mut state = BrowserState::new(
            BrowseMode::Play,
            vec![place("Disk", root.to_str().unwrap())],
        );
        state.enter_dir(root.to_owned());
        state.list_now();
        state.set_query("show".into());
        state.activate_at(0, -23.5);
        state.list_now();
        assert_eq!(state.query(), "");
        assert!(state.go_up());
        state.list_now();
        assert_eq!(state.query(), "show");
        assert_eq!(state.entries.len(), 1);
        assert_eq!(state.restore_y, -23.5);
        state.set_query(String::new());
        state.activate_at(0, -12.0);
        state.list_now();
        assert_eq!(state.restore_y, 0.0);
    }

    #[test]
    fn browsing_a_real_directory() {
        let dir = std::env::temp_dir().join(format!("mio-ui-browser-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("[G] Show - 01.mkv"), b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();

        let mut state =
            BrowserState::new(BrowseMode::Play, vec![place("tmp", dir.to_str().unwrap())]);
        assert_eq!(state.row_count(), 1);
        assert!(state.activate(0).is_none());
        assert!(state.loading);
        assert_eq!(state.row_count(), 0);
        state.list_now();
        assert!(!state.loading);
        assert_eq!(state.row_count(), 3);
        assert!(state.activate(0).is_none());
        assert_eq!(state.current_dir().unwrap(), dir.join("sub"));
        assert!(state.go_up());
        state.list_now();
        let play = state
            .entries
            .iter()
            .position(|e| e.name.ends_with(".mkv"))
            .and_then(|i| state.activate(i));
        assert_eq!(
            play,
            Some(Action::Play {
                path: dir.join("[G] Show - 01.mkv"),
                series: None
            })
        );
        assert!(state.go_up());
        assert!(!state.go_up());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn picking_a_folder_does_not_start_a_video() {
        let dir = std::env::temp_dir().join(format!("mio-ui-pick-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("episode.mkv"), b"x").unwrap();
        let mut state = BrowserState::new(
            BrowseMode::PickFolder,
            vec![place("tmp", dir.to_str().unwrap())],
        );
        assert!(state.activate(0).is_none());
        assert_eq!(state.activate(0), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_subtitle_picker_lists_only_folders_and_subtitles() {
        let dir = std::env::temp_dir().join(format!("mio-ui-subs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Extras")).unwrap();
        std::fs::write(dir.join("episode.mkv"), b"x").unwrap();
        std::fs::write(dir.join("episode.ASS"), b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        let mut state = BrowserState::new(BrowseMode::PickSubtitle, Vec::new());
        state.enter_dir(dir.clone());
        state.list_now();
        let names: Vec<&str> = state.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Extras", "episode.ASS"]);
        assert_eq!(
            state.activate(1),
            Some(Action::LoadSubtitle(dir.join("episode.ASS")))
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tapping_a_torrent_or_magnet_file_plays_it() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.torrent", "b.MAGNET", "c.txt"] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        let mut state = BrowserState::new(BrowseMode::Play, Vec::new());
        state.enter_dir(dir.path().to_path_buf());
        state.list_now();
        assert_eq!(
            state.activate(0),
            Some(Action::PlayTorrent(dir.path().join("a.torrent")))
        );
        assert_eq!(
            state.activate(1),
            Some(Action::PlayTorrent(dir.path().join("b.MAGNET")))
        );
        assert_eq!(state.activate(2), None);
    }

    #[test]
    fn the_vpn_picker_lists_only_folders_and_wireguard_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("vpn")).unwrap();
        std::fs::write(dir.path().join("Mullvad NL.conf"), b"x").unwrap();
        std::fs::write(dir.path().join("episode.mkv"), b"x").unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"x").unwrap();
        let mut state = BrowserState::new(BrowseMode::PickVpn, Vec::new());
        state.enter_dir(dir.path().to_path_buf());
        state.list_now();
        let names: Vec<&str> = state.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["vpn", "Mullvad NL.conf"]);
        assert_eq!(
            state.activate(1),
            Some(Action::Vpn(crate::vpn::VpnAction::File(
                dir.path().join("Mullvad NL.conf")
            )))
        );
    }

    #[test]
    fn a_probed_episode_reads_like_the_mockup() {
        let entry = DirEntry {
            name: "[SubsPlease] Sousou no Frieren - 03 (1080p).mkv".into(),
            path: PathBuf::from("/x.mkv"),
            kind: EntryKind::Video,
            size: 1_503_238_554,
            files: 0,
            folders: 0,
            counts_known: false,
            modified: 0,
            hidden: false,
            unreadable: false,
        };
        assert_eq!(video_meta(&entry, None), "E3, 1.4 GB");
        let info = MediaInfo {
            duration: Some(1450.0),
            video: Some("hevc".into()),
            height: Some(1080),
            audio: vec!["jpn".into()],
            subs: vec!["eng".into(), "eng".into()],
        };
        assert_eq!(
            video_meta(&entry, Some(&info)),
            "E3, 24:10, 1.4 GB, HEVC, JA, EN subs"
        );
        assert_eq!(quality_tag(&info), "1080p, HEVC");
        assert_eq!(languages_tag(&info), "JA, EN subs");
    }

    #[test]
    fn a_folder_counts_what_is_inside() {
        let dir = std::env::temp_dir().join(format!("mio-ui-count-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Extras/inner")).unwrap();
        std::fs::write(dir.join("Extras/a.mkv"), b"x").unwrap();
        std::fs::write(dir.join("Extras/.hidden"), b"x").unwrap();
        let entries = local::list_dir(&dir).unwrap();
        assert_eq!((entries[0].files, entries[0].folders), (1, 1));
        assert_eq!(folder_meta(&entries[0]), "1 folder, 1 file");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_hidden_folder_is_counted_and_an_unreadable_one_is_not_empty() {
        let dir = std::env::temp_dir().join(format!("mio-ui-count-hidden-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".stash")).unwrap();
        std::fs::write(dir.join(".stash/a.mkv"), b"x").unwrap();
        std::fs::write(dir.join("Broken"), b"x").unwrap();
        let entries = local::list_dir(&dir).unwrap();
        let stash = entries.iter().find(|e| e.name == ".stash").unwrap();
        assert_eq!(folder_meta(stash), "1 file");
        let mut broken = stash.clone();
        broken.unreadable = true;
        assert_eq!(folder_meta(&broken), "Can't open");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_started_file_says_how_much_is_left() {
        let dir = std::env::temp_dir().join(format!("mio-ui-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("episode.mkv");
        std::fs::write(&path, b"x").unwrap();
        let store = MemoryStore::new();
        store
            .save_watch(&mio_store::WatchRecord {
                key: MediaKey::from_path(&path),
                title: "episode".into(),
                position: 300.0,
                duration: 1400.0,
                updated_at: 1,
            })
            .unwrap();
        let mut state =
            BrowserState::new(BrowseMode::Play, vec![place("tmp", dir.to_str().unwrap())]);
        state.activate(0);
        state.list_now();
        let entry = state
            .entries
            .iter()
            .position(|e| e.name == "episode.mkv")
            .unwrap();
        assert_eq!(
            state.watch_state(entry, &store),
            ("18 min left".into(), "accent".into())
        );
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        state.enter_dir(dir.clone());
        state.list_now();
        let other = state
            .entries
            .iter()
            .position(|e| e.name == "notes.txt")
            .unwrap();
        assert_eq!(state.watch_state(other, &store), ("".into(), "".into()));
        std::fs::remove_dir_all(&dir).ok();
    }
}
