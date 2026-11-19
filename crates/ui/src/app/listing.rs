use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

use mio_sources::local::{self, DirEntry};
use mio_sources::net::{Net, Share};

use super::{App, post, with_app};
use crate::browser::BrowserState;

const QUICK: Duration = Duration::from_millis(60);
const SLOW: Duration = Duration::from_secs(4);
const ABORT_EVERY: Duration = Duration::from_millis(500);
const UNREADABLE: &str = "cannot read folder";

type Listing = Result<Vec<DirEntry>, String>;

#[derive(Debug, Clone, Copy)]
pub(super) enum Lister {
    Files,
    Subtitles,
}

impl App {
    pub(super) fn pump_listings(&mut self) {
        if let Some(dir) = self.browser.as_mut().and_then(BrowserState::take_want) {
            self.start_listing(Lister::Files, dir);
        }
        if let Some(dir) = self
            .view
            .sub_files
            .as_mut()
            .and_then(BrowserState::take_want)
        {
            self.start_listing(Lister::Subtitles, dir);
        }
    }

    fn start_listing(&mut self, lister: Lister, dir: PathBuf) {
        let share = self.share_holding(&dir);
        let (tx, rx) = mpsc::channel();
        let path = dir.clone();
        std::thread::spawn(move || {
            let _ = tx.send(local::list_dir_cached(&path).map_err(|e| e.to_string()));
        });
        std::thread::spawn(move || supervise(rx, share, lister, dir));
        self.files
            .slow_timer
            .start(slint::TimerMode::SingleShot, QUICK, || {
                with_app(|app| {
                    app.listing_slow(Lister::Files);
                    app.listing_slow(Lister::Subtitles);
                });
            });
    }

    fn listing_slow(&mut self, lister: Lister) {
        let browser = match lister {
            Lister::Files => self.browser.as_mut(),
            Lister::Subtitles => self.view.sub_files.as_mut(),
        };
        let Some(browser) = browser.filter(|b| b.loading && !b.slow) else {
            return;
        };
        browser.slow = true;
        match lister {
            Lister::Files => self.sync_files(),
            Lister::Subtitles => self.subtitle_files_moved(),
        }
    }

    fn listing_done(&mut self, lister: Lister, dir: PathBuf, result: Listing) {
        if result.is_err()
            && let Some(share) = self.share_holding(&dir)
        {
            self.check_share_health(share);
        }
        match lister {
            Lister::Files => {
                let applied = self
                    .browser
                    .as_mut()
                    .is_some_and(|b| b.listed(&dir, result));
                if applied {
                    self.files.probed_dir.replace(None);
                    self.sync_files();
                }
            }
            Lister::Subtitles => {
                let applied = self
                    .view
                    .sub_files
                    .as_mut()
                    .is_some_and(|b| b.listed(&dir, result));
                if applied {
                    self.subtitle_files_moved();
                }
            }
        }
    }
}

fn supervise(rx: Receiver<Listing>, share: Option<Share>, lister: Lister, dir: PathBuf) {
    let result = match rx.recv_timeout(SLOW) {
        Ok(result) => result,
        Err(RecvTimeoutError::Disconnected) => Err(UNREADABLE.into()),
        Err(RecvTimeoutError::Timeout) => match share {
            Some(share) if !Net::system().answers(&share) => {
                let result = abort_until_done(&rx, &share);
                post(move |app| app.shares_lost(vec![share.id]));
                result
            }
            _ => rx.recv().unwrap_or_else(|_| Err(UNREADABLE.into())),
        },
    };
    post(move |app| app.listing_done(lister, dir, result));
}

fn abort_until_done(rx: &Receiver<Listing>, share: &Share) -> Listing {
    let net = Net::system();
    loop {
        net.abort(&share.id);
        match rx.recv_timeout(ABORT_EVERY) {
            Ok(result) => return result,
            Err(RecvTimeoutError::Disconnected) => return Err(UNREADABLE.into()),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}
