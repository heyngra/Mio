use std::time::Duration;

use animeos_anilist::Event;
use slint::TimerMode;

use super::{App, with_app};
use crate::screen::Screen;

const BATCH: Duration = Duration::from_millis(120);
const RETRY: Duration = Duration::from_secs(90);

impl App {
    pub(super) fn meta_event(&mut self, event: Event) {
        let offline = matches!(event, Event::Offline);
        if self.meta.apply(event) && !self.meta_timer.running() {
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
            Screen::Home => self.sync_home(),
            Screen::Library => self.sync_library(),
            Screen::Series => self.sync_series(),
            Screen::Search => self.sync_search(),
            _ => {}
        }
    }
}
