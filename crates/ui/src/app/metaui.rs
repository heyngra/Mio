use std::time::Duration;

use animeos_anilist::Event;
use slint::TimerMode;

use super::{App, with_app};
use crate::screen::Screen;

const BATCH: Duration = Duration::from_millis(120);
const RETRY: Duration = Duration::from_secs(90);

impl App {
    pub(super) fn meta_event(&mut self, event: Event) {
        let event = match event {
            Event::Browsed { token, page, shows, more } => {
                self.meta_offline = false;
                if token == self.search_token() {
                    self.search_browsed(page, shows, more);
                } else if token == self.shows_token() {
                    self.shows_browsed(page, shows, more);
                } else if token == self.schedule.season_token() {
                    self.schedule_season_loaded(page, shows, more);
                }
                return;
            }
            Event::Schedule { token, airings, done, stale } => {
                self.meta_offline = stale;
                self.schedule_loaded(token, airings, done, stale);
                return;
            }
            Event::Shelves { token, lists, fresh } => {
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
            Event::Matched(_) => {
                self.annotate_library();
                event
            }
            other => other,
        };
        let offline = matches!(event, Event::Offline);
        if offline {
            self.meta_offline = true;
        } else if matches!(&event, Event::Updated(show) if show.full) {
            self.meta_offline = false;
        }
        if (self.meta.apply(event) || offline) && !self.meta_timer.running() {
            self.meta_timer.start(TimerMode::SingleShot, BATCH, || {
                with_app(App::meta_redraw);
            });
        }
        if offline && !self.meta_retry_timer.running() {
            self.meta_retry_timer.start(TimerMode::SingleShot, RETRY, || {
                with_app(|app| app.meta.retry(&app.library));
            });
        }
    }

    fn meta_redraw(&mut self) {
        match self.screen {
            Screen::Home => {
                self.rebuild_home();
                self.sync_home();
            }
            Screen::Library => self.sync_library(),
            Screen::Series => self.sync_series(),
            Screen::Preview => self.sync_preview(),
            Screen::Shows => self.sync_shows(),
            Screen::Search => self.sync_search(),
            Screen::Schedule => self.sync_schedule(),
            Screen::Torrents => self.sync_torrents(),
            _ => {}
        }
    }
}
