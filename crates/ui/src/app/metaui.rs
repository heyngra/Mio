use std::time::Duration;

use mio_anilist::{ArtKind, Event};
use mio_core::media::MediaKey;
use slint::TimerMode;

use super::{App, post, with_app};
use crate::screen::Screen;

const BATCH: Duration = Duration::from_millis(120);
const RETRY: Duration = Duration::from_secs(90);
const REFRESH: Duration = Duration::from_secs(3600);
const MAX_PENDING_ART_BYTES: usize = 32 << 20;

struct PendingArtBudget {
    bytes: std::sync::Mutex<usize>,
    ready: std::sync::Condvar,
}

struct PendingArtGuard {
    budget: std::sync::Arc<PendingArtBudget>,
    bytes: usize,
}

impl Drop for PendingArtGuard {
    fn drop(&mut self) {
        if self.bytes == 0 {
            return;
        }
        let mut used = self.budget.bytes.lock().unwrap_or_else(|e| e.into_inner());
        *used = used.saturating_sub(self.bytes);
        self.budget.ready.notify_all();
    }
}

pub(super) struct MetaUi {
    pub(super) cache_epoch: u64,
    pub(super) cache_clearing: bool,
    pub(super) data: crate::meta::Meta,
    pub(super) timer: slint::Timer,
    pub(super) retry_timer: slint::Timer,
    pub(super) refresh_timer: slint::Timer,
    pub(super) offline: bool,
    pub(super) rebuild: bool,
    pub(super) icons: bool,
    pub(super) lists: Vec<Vec<std::sync::Arc<mio_anilist::Show>>>,
    pub(super) lists_token: u64,
    pub(super) lists_at: Option<std::time::Instant>,
    pub(super) lists_failed: Option<std::time::Instant>,
}

impl MetaUi {
    pub(super) fn start_service(
        store: std::sync::Arc<dyn mio_store::Store>,
        epoch: u64,
    ) -> mio_anilist::Service {
        let budget = std::sync::Arc::new(PendingArtBudget {
            bytes: std::sync::Mutex::new(0),
            ready: std::sync::Condvar::new(),
        });
        let deliver = move |event: Event| {
            let guard = if let Event::Art {
                picture: Some(ref pic),
                ..
            } = event
            {
                let size = pic.pixels.len();
                let mut used = budget.bytes.lock().unwrap_or_else(|e| e.into_inner());
                while *used > 0 && used.saturating_add(size) > MAX_PENDING_ART_BYTES {
                    used = budget.ready.wait(used).unwrap_or_else(|e| e.into_inner());
                }
                *used = used.saturating_add(size);
                Some(PendingArtGuard {
                    budget: budget.clone(),
                    bytes: size,
                })
            } else {
                None
            };
            post(move |app| {
                let _guard = guard;
                if app.meta.cache_epoch == epoch {
                    app.meta_event(event);
                }
            })
        };
        if epoch == 0 {
            mio_anilist::Service::start(store, deliver)
        } else {
            mio_anilist::Service::start_fresh(store, deliver)
        }
    }

    pub(super) fn new(data: crate::meta::Meta) -> Self {
        Self {
            cache_epoch: 0,
            cache_clearing: false,
            data,
            timer: slint::Timer::default(),
            retry_timer: slint::Timer::default(),
            refresh_timer: slint::Timer::default(),
            offline: false,
            rebuild: false,
            icons: false,
            lists: Vec::new(),
            lists_token: 0,
            lists_at: None,
            lists_failed: None,
        }
    }
}

impl App {
    pub(super) fn meta_event(&mut self, event: Event) {
        let mut applied = false;
        let mut annotate_after = false;
        let event = match event {
            Event::Browsed {
                token,
                page,
                shows,
                more,
                stale,
            } => {
                if !stale {
                    self.meta.offline = false;
                }
                if token == self.search_token() {
                    self.search_browsed(page, shows, more, stale);
                } else if token == self.shows_token() {
                    self.shows_browsed(page, shows, more, stale);
                } else if token == self.schedule.season_token() {
                    self.schedule_season_loaded(page, shows, more, stale);
                } else if token == self.fix_token() {
                    self.fix_browsed(shows);
                }
                return;
            }
            Event::Schedule {
                token,
                airings,
                done,
                stale,
            } => {
                self.meta.offline = stale;
                self.schedule_loaded(token, airings, done, stale);
                return;
            }
            Event::Shelves {
                token,
                lists,
                fresh,
            } => {
                if token == self.meta.lists_token {
                    self.home_lists_loaded(lists, fresh);
                }
                return;
            }
            Event::Failed { token, offline } => {
                if token == self.search_token() {
                    self.search_failed();
                } else if token == self.shows_token() {
                    self.shows_failed(offline);
                } else if token == self.meta.lists_token {
                    self.home_lists_failed();
                } else if token == self.fix_token() {
                    self.fix_failed();
                } else {
                    self.schedule_failed(token);
                }
                return;
            }
            Event::Matched(list) => {
                let open = self
                    .series
                    .as_ref()
                    .filter(|_| self.screen == Screen::Series)
                    .and_then(|state| self.library.series.get(state.index));
                let ours = open.is_some_and(|series| {
                    list.iter()
                        .any(|(key, show)| show.is_some() && self.meta.data.owns_key(series, key))
                });
                let event = Event::Matched(list);
                if ours {
                    applied = self.meta.data.apply(event);
                    if let Some(series) = open {
                        self.meta.data.open_series(series);
                    }
                    self.annotate_library();
                    Event::Matched(Vec::new())
                } else {
                    annotate_after = true;
                    event
                }
            }
            other => other,
        };
        let was_offline = self.meta.offline;
        let offline = matches!(event, Event::Offline);
        if offline {
            self.meta.offline = true;
        } else if matches!(&event, Event::Updated(show) if show.full)
            || matches!(&event, Event::Browsed { .. } | Event::Shelves { .. })
        {
            self.meta.offline = false;
        }
        let matched = matches!(event, Event::Matched(_) | Event::Parts { .. });
        let art = matches!(event, Event::Art { .. });
        let icon = matches!(
            event,
            Event::Art {
                kind: ArtKind::Icon,
                ..
            }
        );
        let updated = match &event {
            Event::Updated(show) if show.full => Some(show.id),
            _ => None,
        };
        let changed = self.meta.data.apply(event) | applied | (was_offline != self.meta.offline);
        if annotate_after {
            self.annotate_library();
        }
        self.meta.rebuild |= changed && !art;
        self.meta.icons |= changed && icon;
        if let Some(id) = updated {
            self.find_show_arrived(id);
            self.upnext_show_arrived(id);
        }
        if matched || updated.is_some() {
            if changed {
                self.resplit();
                self.refresh_keys();
            }
            self.migrate_torrent_keys();
        }
        if matched || offline {
            self.release_held_torrent(offline);
        }
        if (changed || offline) && !self.meta.timer.running() {
            self.meta.timer.start(TimerMode::SingleShot, BATCH, || {
                with_app(App::meta_redraw);
            });
        }
        if offline && !self.meta.retry_timer.running() {
            self.meta
                .retry_timer
                .start(TimerMode::SingleShot, RETRY, || {
                    with_app(move |app| {
                        app.meta.data.retry(&app.scanned);
                        app.meta.rebuild = true;
                        app.meta_redraw();
                    });
                });
        }
    }

    pub(super) fn network_up(&mut self) {
        self.meta.data.retry(&self.scanned);
        self.network_back();
        self.shares_network_back();
        self.meta.rebuild = true;
        self.meta_redraw();
        self.find_online();
        self.accounts_online();
        self.refresh_net_status();
        self.guess_timezone_once();
        self.releases_online();
        self.vpn_online();
        self.sync_status();
    }

    pub(super) fn keep_meta_fresh(&mut self) {
        if !self.meta.refresh_timer.running() {
            self.meta
                .refresh_timer
                .start(TimerMode::Repeated, REFRESH, || {
                    with_app(move |app| app.meta.data.refresh());
                });
        }
    }

    pub(super) fn resplit(&mut self) {
        let library = self.meta.data.split(&self.scanned);
        if library == self.library {
            return;
        }
        let open = self
            .series
            .as_ref()
            .and_then(|state| self.library.series.get(state.index))
            .map(|series| series.key.clone());
        self.library = library;
        if let Some(open) = open {
            let (base, _) = crate::meta::piece_of(&open);
            let at = self
                .library
                .series
                .iter()
                .position(|s| s.key == open)
                .or_else(|| {
                    self.library
                        .series
                        .iter()
                        .position(|s| crate::meta::piece_of(&s.key).0 == base)
                });
            match (at, self.series.as_mut()) {
                (Some(at), Some(state)) => state.index = at,
                _ => {
                    self.series = None;
                    if self.screen == Screen::Series {
                        self.screen = self.view.series_back;
                    }
                }
            }
        }
        self.rebuild_library();
    }

    pub(super) fn refresh_keys(&mut self) {
        let pairs: Vec<(MediaKey, MediaKey)> = self
            .library
            .series
            .iter()
            .flat_map(|s| {
                s.episodes
                    .iter()
                    .filter_map(|e| Some((e.file.key(), self.meta.data.episode_key(s, e)?)))
            })
            .collect();
        match self.aliases.align(pairs) {
            Ok(Some(_)) => self.rebuild_home(),
            Ok(None) => {}
            Err(e) => eprintln!("mio: cannot move the progress to episode keys: {e:#}"),
        }
    }

    fn meta_redraw(&mut self) {
        let rebuild = std::mem::take(&mut self.meta.rebuild);
        if rebuild {
            match self.screen {
                Screen::Home => self.rebuild_home(),
                Screen::Series => self.series_rows_changed(),
                _ => {}
            }
        }
        self.sync_fix();
        let icons = std::mem::take(&mut self.meta.icons)
            && matches!(self.screen, Screen::Settings | Screen::ExtensionSource);
        if self.follows_playback() {
            self.episodes_changed();
        }
        if self.screen != Screen::Player {
            self.sync_screen(icons);
        }
        self.sync_second();
    }
}
