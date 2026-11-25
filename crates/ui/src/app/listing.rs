use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use mio_sources::local::{self, DirEntry};

use super::{App, post, with_app};
use crate::browser::BrowserState;

const QUICK: Duration = Duration::from_millis(60);
const SLOW: Duration = Duration::from_secs(4);
const UNREADABLE: &str = "cannot read folder";
const MAX_LISTINGS: usize = 6;
static ACTIVE_LISTINGS: AtomicUsize = AtomicUsize::new(0);

type Listing = Result<Vec<DirEntry>, String>;

struct ListingSlot;

impl ListingSlot {
    fn take() -> Option<Self> {
        let mut active = ACTIVE_LISTINGS.load(Ordering::Relaxed);
        while active < MAX_LISTINGS {
            match ACTIVE_LISTINGS.compare_exchange_weak(
                active,
                active + 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(Self),
                Err(current) => active = current,
            }
        }
        None
    }
}

impl Drop for ListingSlot {
    fn drop(&mut self) {
        ACTIVE_LISTINGS.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Lister {
    Files,
    Subtitles,
}

impl App {
    pub(super) fn pump_listings(&mut self) {
        if let Some((request, dir)) = self.browser.as_mut().and_then(BrowserState::take_want) {
            self.start_listing(Lister::Files, request, dir);
        }
        if let Some((request, dir)) = self
            .view
            .sub_files
            .as_mut()
            .and_then(BrowserState::take_want)
        {
            self.start_listing(Lister::Subtitles, request, dir);
        }
    }

    fn start_listing(&mut self, lister: Lister, request: u64, dir: PathBuf) {
        let Some(slot) = ListingSlot::take() else {
            post(move |app| {
                app.listing_done(
                    lister,
                    request,
                    dir,
                    Err("Folder reader is busy. Try again.".into()),
                    false,
                )
            });
            return;
        };
        let (tx, rx) = mpsc::channel();
        let path = dir.clone();
        std::thread::spawn(move || {
            let _slot = slot;
            let _ = tx.send(local::list_dir_cached(&path).map_err(|e| e.to_string()));
        });
        std::thread::spawn(move || {
            let result = match rx.recv_timeout(SLOW) {
                Ok(result) => result,
                Err(RecvTimeoutError::Disconnected) => Err(UNREADABLE.into()),
                Err(RecvTimeoutError::Timeout) => {
                    Err("The folder did not respond. Try again.".into())
                }
            };
            post(move |app| app.listing_done(lister, request, dir, result, true));
        });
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

    fn listing_done(
        &mut self,
        lister: Lister,
        request: u64,
        dir: PathBuf,
        result: Listing,
        check_share: bool,
    ) {
        let failed = result.is_err() && check_share;
        let applied = match lister {
            Lister::Files => {
                let applied = self
                    .browser
                    .as_mut()
                    .is_some_and(|b| b.listed(request, &dir, result));
                if applied {
                    self.files.detail_start = 0;
                    self.sync_files();
                }
                applied
            }
            Lister::Subtitles => {
                let applied = self
                    .view
                    .sub_files
                    .as_mut()
                    .is_some_and(|b| b.listed(request, &dir, result));
                if applied {
                    self.subtitle_files_moved();
                }
                applied
            }
        };
        if applied
            && failed
            && let Some(share) = self.share_holding(&dir)
        {
            self.check_share_health(share);
        }
    }
}
