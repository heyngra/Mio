use std::time::Duration;

use mio_anilist::Event;
use mio_core::media::MediaKey;
use slint::TimerMode;

use super::{App, with_app};
use crate::screen::Screen;

const BATCH: Duration = Duration::from_millis(120);
const RETRY: Duration = Duration::from_secs(90);
const REFRESH: Duration = Duration::from_secs(3600);

impl App {
    pub(super) fn meta_event(&mut self, event: Event) {
        let mut applied = false;
        let event = match event {
            Event::Browsed {
                token,
                page,
                shows,
                more,
                stale,
            } => {
                self.meta_offline = stale;
                if token == self.search_token() {
                    self.search_browsed(page, shows, more);
                } else if token == self.shows_token() {
                    self.shows_browsed(page, shows, more);
                } else if token == self.schedule.season_token() {
                    self.schedule_season_loaded(page, shows, more);
                }
                return;
            }
            Event::Schedule {
                token,
                airings,
                done,
                stale,
            } => {
                self.meta_offline = stale;
                self.schedule_loaded(token, airings, done, stale);
                return;
            }
            Event::Shelves {
                token,
                lists,
                fresh,
            } => {
                if token == self.home_lists_token {
                    self.home_lists_loaded(lists, fresh);
                }
                return;
            }
            Event::Failed { token } => {
                if token == self.search_token() {
                    self.search_failed();
                } else if token == self.shows_token() {
                    self.shows_failed();
                } else if token == self.home_lists_token {
                    self.home_lists_failed();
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
                        .any(|(key, show)| show.is_some() && self.meta.owns_key(series, key))
                });
                let event = Event::Matched(list);
                if ours {
                    applied = self.meta.apply(event);
                    if let Some(series) = open {
                        self.meta.open_series(series);
                    }
                    self.annotate_library();
                    Event::Matched(Vec::new())
                } else {
                    self.annotate_library();
                    event
                }
            }
            other => other,
        };
        let offline = matches!(event, Event::Offline);
        if offline {
            self.meta_offline = true;
        } else if matches!(&event, Event::Updated(show) if show.full)
            || matches!(&event, Event::Browsed { .. } | Event::Shelves { .. })
        {
            self.meta_offline = false;
        }
        let matched = matches!(event, Event::Matched(_));
        let art = matches!(event, Event::Art { .. });
        let updated = match &event {
            Event::Updated(show) if show.full => Some(show.id),
            _ => None,
        };
        let changed = self.meta.apply(event) | applied;
        self.meta_rebuild |= changed && !art;
        if let Some(id) = updated {
            self.find_show_arrived(id);
            self.upnext_show_arrived(id);
        }
        if changed && (matched || updated.is_some()) {
            self.refresh_keys();
            self.migrate_torrent_keys();
        }
        if (changed || offline) && !self.meta_timer.running() {
            self.meta_timer.start(TimerMode::SingleShot, BATCH, || {
                with_app(App::meta_redraw);
            });
        }
        if offline && !self.meta_retry_timer.running() {
            self.meta_retry_timer
                .start(TimerMode::SingleShot, RETRY, || {
                    with_app(|app| {
                        app.meta.retry(&app.library);
                        app.meta_rebuild = true;
                        app.meta_redraw();
                    });
                });
        }
    }

    pub(super) fn network_up(&mut self) {
        self.meta.retry(&self.library);
        self.network_back();
        self.meta_rebuild = true;
        self.meta_redraw();
        self.find_online();
        self.accounts_online();
        self.refresh_net_status();
        self.sync_status();
    }

    pub(super) fn keep_meta_fresh(&mut self) {
        if !self.meta_refresh_timer.running() {
            self.meta_refresh_timer
                .start(TimerMode::Repeated, REFRESH, || {
                    with_app(|app| app.meta.refresh());
                });
        }
    }

    pub(super) fn refresh_keys(&mut self) {
        let pairs: Vec<(MediaKey, MediaKey)> = self
            .library
            .series
            .iter()
            .flat_map(|s| {
                s.episodes
                    .iter()
                    .filter_map(|e| Some((e.file.key(), self.meta.episode_key(s, e)?)))
            })
            .collect();
        match self.aliases.align(pairs) {
            Ok(Some(_)) => self.rebuild_home(),
            Ok(None) => {}
            Err(e) => eprintln!("mio: cannot move the progress to episode keys: {e:#}"),
        }
    }

    fn meta_redraw(&mut self) {
        let rebuild = std::mem::take(&mut self.meta_rebuild);
        match self.screen {
            Screen::Home => {
                if rebuild {
                    self.rebuild_home();
                }
                self.sync_home();
            }
            Screen::Library => self.sync_library(),
            Screen::Series => {
                if rebuild {
                    self.series_rows_changed();
                }
                self.sync_series();
            }
            Screen::Preview => self.sync_preview(),
            Screen::Shows => self.sync_shows(),
            Screen::Search => self.sync_search(),
            Screen::Schedule => self.sync_schedule(),
            Screen::Torrents => self.sync_torrents(),
            Screen::Player => self.episodes_changed(),
            _ => {}
        }
    }
}
