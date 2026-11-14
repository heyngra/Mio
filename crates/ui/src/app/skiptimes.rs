use std::collections::HashMap;

use mio_anilist::aniskip::{self, SkipTime};
use mio_core::chapters::{names_skips, skip_chapters};
use mio_core::media::MediaKey;

use super::App;
use super::latest::Latest;
use crate::screen::Screen;

#[derive(Default)]
pub(super) struct SkipTimes {
    cache: HashMap<(i64, u32), Vec<SkipTime>>,
    job: Latest,
}

impl App {
    pub(super) fn refresh_skips(&mut self) {
        self.ask_skip_times();
        self.view.skips = skip_chapters(
            &self.live.state.chapters,
            &self.view.fetched,
            self.prefs.guess_chapters,
            self.live.state.duration,
        );
    }

    fn ask_skip_times(&mut self) {
        let state = &self.live.state;
        if self.view.skips_asked
            || !self.prefs.aniskip
            || !state.loaded
            || state.duration <= 0.0
            || names_skips(&state.chapters)
        {
            return;
        }
        let length = state.duration;
        let Some(played) = self.played_now() else {
            return;
        };
        let Some(mal) = played.mal.or((played.show < 0).then_some(-played.show)) else {
            return;
        };
        let Some(key) = self.live.playing.as_ref().map(|p| p.key.clone()) else {
            return;
        };
        self.view.skips_asked = true;
        let at = (mal, played.episode);
        if let Some(times) = self.skip_times.cache.get(&at) {
            self.view.fetched = aniskip::skip_chapters(times, length);
            return;
        }
        self.skip_times.job.spawn(
            "aniskip",
            move || aniskip::skip_times(mal, played.episode, length),
            move |app, result| app.skip_times_arrived(&key, at, length, result),
        );
    }

    fn skip_times_arrived(
        &mut self,
        key: &MediaKey,
        at: (i64, u32),
        length: f64,
        result: anyhow::Result<Vec<SkipTime>>,
    ) {
        let times = match result {
            Ok(times) => times,
            Err(e) => {
                eprintln!(
                    "mio: no skip times for MAL {} episode {}: {e:#}",
                    at.0, at.1
                );
                return;
            }
        };
        let fetched = aniskip::skip_chapters(&times, length);
        self.skip_times.cache.insert(at, times);
        if self.live.playing.as_ref().is_none_or(|p| p.key != *key) {
            return;
        }
        self.view.fetched = fetched;
        self.refresh_skips();
        if self.screen == Screen::Player {
            self.auto_skip_now();
            self.sync_player();
            self.retime();
        }
    }
}
