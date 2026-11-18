use std::collections::HashMap;

use mio_anilist::aniskip::{self, SkipTime};
use mio_core::chapters::{names_songs, skip_chapters};
use mio_core::media::MediaKey;

use super::App;
use super::latest::Latest;
use crate::screen::Screen;

#[derive(Default)]
pub(super) struct SkipTimes {
    cache: HashMap<(i64, u32), Vec<SkipTime>>,
    job: Latest,
}

fn note_skips((mal, episode): (i64, u32), found: usize) {
    eprintln!("mio: AniSkip found {found} skip times for MAL {mal} episode {episode}");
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
        if self.view.skips_asked || !self.prefs.aniskip || !state.loaded || state.duration <= 0.0 {
            return;
        }
        let length = state.duration;
        let Some(key) = self.live.playing.as_ref().map(|p| p.key.clone()) else {
            return;
        };
        if names_songs(&state.chapters) {
            self.view.skips_asked = true;
            eprintln!(
                "mio: AniSkip skipped for {}: its chapters name the skips",
                key.0
            );
            return;
        }
        let played = self.played_now();
        let found = played
            .as_ref()
            .and_then(|p| Some((p.mal.or((p.show < 0).then_some(-p.show))?, p.episode)));
        let Some(at) = found else {
            if let Some(p) = played.filter(|p| p.show > 0) {
                self.meta.data.full(p.show);
            }
            if !self.view.skips_noted {
                self.view.skips_noted = true;
                eprintln!("mio: AniSkip skipped for {}: no MAL id", key.0);
            }
            return;
        };
        self.view.skips_asked = true;
        if let Some(times) = self.skip_times.cache.get(&at) {
            self.view.fetched = aniskip::skip_chapters(times, length);
            note_skips(at, self.view.fetched.len());
            return;
        }
        let (mal, episode) = at;
        self.skip_times.job.spawn(
            "aniskip",
            move || aniskip::skip_times(mal, episode, length),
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
                    "mio: AniSkip failed for MAL {} episode {}: {e:#}",
                    at.0, at.1
                );
                return;
            }
        };
        let fetched = aniskip::skip_chapters(&times, length);
        note_skips(at, fetched.len());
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
