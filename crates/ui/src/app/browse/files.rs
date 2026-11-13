use super::super::App;
use crate::browser::{BrowserState, Location, folder_meta, video_meta};
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::overlays::Kind;
use crate::screen::{Action, Screen};
use crate::{Browse, DriveData, FileData, FilesData};
use mio_sources::drives::{self, Place};
use mio_sources::local::{DirEntry, EntryKind};
use mio_util::fmt::human_size;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(in crate::app) struct FilesUi {
    pub(in crate::app) info: std::collections::HashMap<PathBuf, mio_player::MediaInfo>,
    pub(in crate::app) probed_dir: std::cell::RefCell<Option<PathBuf>>,
    pub(in crate::app) details_timer: slint::Timer,
    pub(in crate::app) stick_usage: Option<(u64, Option<f32>)>,
    pub(in crate::app) places_cache: Option<Vec<Place>>,
    pub(in crate::app) places_gen: u64,
    pub(in crate::app) places_scanning: bool,
    pub(in crate::app) prober: Option<mio_player::Prober>,
}

impl FilesUi {
    pub(in crate::app) fn new(prober: Option<mio_player::Prober>) -> Self {
        Self {
            info: Default::default(),
            probed_dir: Default::default(),
            details_timer: slint::Timer::default(),
            stick_usage: None,
            places_cache: None,
            places_gen: 0,
            places_scanning: false,
            prober,
        }
    }
}

impl App {
    pub(crate) fn sync_files(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(browser) = &self.browser else { return };
        let b = ui.global::<Browse>();
        let here = browser.current_dir();
        let drives: Vec<DriveData> = browser
            .places
            .iter()
            .enumerate()
            .map(|(i, place)| {
                let readonly = place.path.starts_with("/run/mio/mnt");
                DriveData {
                    name: place.name.clone().into(),
                    subtitle: if place.detail.is_empty() {
                        place.path.display().to_string().into()
                    } else {
                        place.detail.as_str().into()
                    },
                    progress: place.used.unwrap_or(-1.0),
                    tag: if place.locked {
                        SharedString::from("Locked")
                    } else if readonly {
                        SharedString::from("Read-only")
                    } else {
                        SharedString::new()
                    },
                    tag_kind: if place.locked {
                        SharedString::from("warn")
                    } else {
                        SharedString::new()
                    },
                    tag_icon: if place.locked {
                        icon("lock")
                    } else {
                        Default::default()
                    },
                    on: if browser.location == Location::Places {
                        i == browser.nav.index()
                    } else {
                        here.is_some_and(|dir| dir.starts_with(&place.path))
                    },
                    icon: icon("hard-drive"),
                }
            })
            .chain(self.stick_card())
            .collect();
        let crumbs = browser
            .crumbs()
            .into_iter()
            .map(|(name, _)| SharedString::from(name))
            .collect::<Vec<_>>();
        let rows: Vec<FileData> = browser
            .entries
            .iter()
            .enumerate()
            .map(|(i, entry)| self.file_row(browser, i, entry))
            .collect();
        self.ask_file_details(browser);
        b.set_files(FilesData {
            drives: ModelRc::new(VecModel::from(drives)),
            crumbs: ModelRc::new(VecModel::from(crumbs)),
            rows: ModelRc::new(VecModel::from(rows)),
            selected: browser.nav.index() as i32,
            places: browser.location == Location::Places,
            picking: browser.mode == crate::screen::BrowseMode::PickTorrent,
        });
    }

    pub(super) fn stick_card(&self) -> Option<DriveData> {
        if !self.data.on_stick() {
            return None;
        }
        let (used, share) = self.files.stick_usage.unwrap_or((0, None));
        let saving = self.data.saving();
        Some(DriveData {
            name: "Mio stick".into(),
            subtitle: if used > 0 {
                format!("Settings and history · {} used", human_size(used)).into()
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
                video_meta(entry, self.files.info.get(&entry.path)),
                !watched,
            ),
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
        let Some(prober) = &self.files.prober else {
            return;
        };
        let dir = browser.current_dir().map(Path::to_path_buf);
        if *self.files.probed_dir.borrow() == dir {
            return;
        }
        self.files.probed_dir.replace(dir);
        prober.want(
            browser
                .entries
                .iter()
                .filter(|e| e.kind == EntryKind::Video && !self.files.info.contains_key(&e.path))
                .map(|e| e.path.clone())
                .collect(),
        );
    }

    pub(crate) fn file_details_ready(&mut self, path: PathBuf, info: mio_player::MediaInfo) {
        self.files.info.insert(path.clone(), info);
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
        let Some(i) = browser.entries.iter().position(|e| e.path == path) else {
            return;
        };
        let row = self.file_row(browser, i, &browser.entries[i]);
        ui.global::<Browse>().get_files().rows.set_row_data(i, row);
    }

    pub(crate) fn input_files(&mut self, input: Input) -> Option<Action> {
        let places = self
            .browser
            .as_ref()
            .is_some_and(|b| b.location == Location::Places);
        if let Some(browser) = &mut self.browser {
            let moved = match (places, input.key) {
                (true, Key::Left) => browser.nav.up(),
                (true, Key::Right) => browser.nav.down(),
                _ => browser.nav.apply(input),
            };
            if moved {
                self.sync_files();
                return None;
            }
        }
        let index = self.browser.as_ref().map_or(0, |b| b.nav.index());
        match input.key {
            Key::Enter | Key::Space
                if places
                    && self
                        .browser
                        .as_ref()?
                        .places
                        .get(index)
                        .is_some_and(|p| p.locked) =>
            {
                self.locked_drive_toast();
                None
            }
            Key::Enter | Key::Space => self.browser.as_mut()?.activate(index),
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
        let Some(browser) = &mut self.browser else {
            return;
        };
        if index == browser.places.len() {
            self.open_storage_settings();
            return;
        }
        let Some(place) = browser.places.get(index) else {
            return;
        };
        if place.locked {
            self.locked_drive_toast();
            return;
        }
        browser.enter_dir(place.path.clone());
        self.sync_files();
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

    pub(super) fn locked_drive_toast(&mut self) {
        self.push_toast(
            crate::overlays::Toast::new(Kind::Info, "lock", "This drive is encrypted").body(
                "Windows encrypted it with BitLocker or Device encryption, so Mio cannot read it. Turn encryption off in Windows to play from it here.",
            ),
        );
    }

    pub(crate) fn files_row(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
        let Some(browser) = &mut self.browser else {
            return;
        };
        browser.nav.select(index);
        let action = browser.activate(index);
        self.after_action(action);
    }

    pub(crate) fn files_crumb(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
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
        self.with_folders(self.files.places_cache.clone().unwrap_or_default())
    }

    pub(crate) fn request_places(&mut self) {
        if self.files.places_scanning {
            return;
        }
        self.files.places_scanning = true;
        self.files.places_gen += 1;
        let generation = self.files.places_gen;
        std::thread::spawn(move || {
            let places = drives::places();
            super::super::post(move |app| app.places_ready(generation, places));
        });
    }

    fn places_ready(&mut self, generation: u64, places: Vec<Place>) {
        if generation != self.files.places_gen {
            return;
        }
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
        places
    }
}
