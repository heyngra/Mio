use std::time::Duration;

use mio_core::batch::{Wanted, pick_episode};
use mio_extensions::{Release, SearchOutcome};
use mio_torrent::Link;

use super::torrents::{Target, batch_files};
use super::{App, Next, post};
use crate::screen::Screen;
use crate::stream::{Step, has_next_episode, next_step, prebuffer_status, release_label};
use mio_util::fmt::human_size;

const HELD_RECHECK: f64 = 2.0;
const LOOK_AGAIN: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pre {
    Idle,
    Asked,
    Held,
    Failed,
}

pub(super) struct Found {
    show: i64,
    episode: u32,
    title: String,
    wanted: Wanted,
    release: Release,
    link: Link,
    change: bool,
}

pub(super) struct Skipped {
    from: u32,
    to: u32,
    first: Next,
}

impl Skipped {
    pub(super) fn label(&self) -> (String, String) {
        let range = if self.from == self.to {
            self.from.to_string()
        } else {
            format!("{}-{}", self.from, self.to)
        };
        (
            format!("Skips {range}, filler"),
            format!("Play {}", self.from),
        )
    }
}

pub(super) struct UpNext {
    token: super::latest::Latest,
    searched: bool,
    searching: bool,
    found: Option<Found>,
    pre: Pre,
    ready: Option<(u64, u64)>,
    rearm: super::timers::Rearm,
}

impl UpNext {
    pub(super) fn new() -> Self {
        Self {
            token: Default::default(),
            searched: false,
            searching: false,
            found: None,
            pre: Pre::Idle,
            ready: None,
            rearm: Default::default(),
        }
    }

    pub(super) fn leave(&mut self) -> bool {
        let held = self.pre != Pre::Idle;
        self.token.bump();
        self.searched = false;
        self.searching = false;
        self.found = None;
        self.pre = Pre::Idle;
        self.ready = None;
        self.rearm.stop();
        held
    }

    pub(super) fn wants_stats(&self) -> bool {
        self.pre == Pre::Asked || self.pre == Pre::Held
    }

    pub(super) fn holds(&self) -> bool {
        self.pre != Pre::Idle
    }

    pub(super) fn card(&self) -> (String, String, f32) {
        let Some(found) = self.found.as_ref().filter(|f| f.change) else {
            return (String::new(), String::new(), 0.0);
        };
        let r = &found.release;
        let label = release_label(r.group.as_deref(), r.resolution, r.size, human_size);
        let (status, ready) = prebuffer_status(self.ready.filter(|_| self.pre != Pre::Idle));
        (label, status, ready)
    }

    pub(super) fn can_change(&self) -> bool {
        self.found.as_ref().is_some_and(|f| f.change)
    }

    fn arrived(&mut self, token: u64, found: Option<Found>) -> bool {
        if !self.token.is(token) {
            return false;
        }
        self.searching = false;
        self.found = found;
        true
    }
}

impl App {
    pub(super) fn upnext_reset(&mut self, drop_engine: bool) {
        let held = self.upnext.leave();
        if held
            && drop_engine
            && let Some(engine) = &self.torrents.engine
        {
            engine.drop_prebuffer();
        }
    }

    pub(super) fn stream_next_find(&self, key: &mio_core::media::MediaKey) -> Option<Next> {
        let (show, episode) = key.parse_al()?;
        if !self.has_sources() {
            return None;
        }
        let info = self
            .meta
            .data
            .full(show)
            .filter(|s| s.full && !s.is_movie())?;
        has_next_episode(info.aired(), episode).then_some(Next::Find {
            show,
            episode: episode + 1,
        })
    }

    fn is_filler(&self, (show, episode): (i64, u32)) -> bool {
        self.meta
            .data
            .by_id(show)
            .and_then(|s| s.episode(episode))
            .is_some_and(|e| e.filler)
    }

    pub(super) fn skip_filler(
        &self,
        next: Option<Next>,
        series: Option<usize>,
        path: &std::path::Path,
    ) -> (Option<Next>, Option<Skipped>) {
        if !self.prefs.skip_filler {
            return (next, None);
        }
        let mut walk: Vec<((i64, u32), Next)> = Vec::new();
        if let Some(series) = series.and_then(|i| self.library.series.get(i)) {
            let remote = self.series_remote(series);
            for row in crate::series::rows_after(series, &remote, path) {
                let (key, step) = match row {
                    crate::series::Row::Local(i) => {
                        let episode = &series.episodes[i];
                        let Some(key) = self
                            .meta
                            .data
                            .episode_key(series, episode)
                            .and_then(|k| k.parse_al())
                        else {
                            break;
                        };
                        (key, Next::File(episode.file.path.clone()))
                    }
                    crate::series::Row::Remote { show, episode } => {
                        ((show, episode), Next::Find { show, episode })
                    }
                };
                let filler = self.is_filler(key);
                walk.push((key, step));
                if !filler {
                    break;
                }
            }
        } else if let Some((show, episode, first)) = match &next {
            Some(Next::Find { show, episode }) => Some((*show, *episode, None)),
            Some(Next::Stream(file)) => self
                .torrent_next_key(*file)
                .and_then(|k| k.parse_al())
                .map(|(show, episode)| (show, episode, Some(Next::Stream(*file)))),
            _ => None,
        } {
            let aired = self.meta.data.by_id(show).and_then(|s| s.aired());
            let mut at = episode;
            loop {
                let step = match &first {
                    Some(first) if at == episode => first.clone(),
                    _ => Next::Find { show, episode: at },
                };
                walk.push(((show, at), step));
                if !self.is_filler((show, at)) || aired.is_none_or(|n| at >= n) {
                    break;
                }
                at += 1;
            }
        }
        let Some(((_, _), landing)) = walk.last().cloned() else {
            return (next, None);
        };
        let fillers = walk.len() - 1;
        let lands_on_filler = walk.last().is_some_and(|(key, _)| self.is_filler(*key));
        if fillers == 0 || lands_on_filler {
            return (next, None);
        }
        let skipped = Skipped {
            from: walk[0].0.1,
            to: walk[fillers - 1].0.1,
            first: walk[0].1.clone(),
        };
        (Some(landing), Some(skipped))
    }

    pub(super) fn skipped_label(&self) -> Option<String> {
        if !self.next_shown() {
            return None;
        }
        let skipped = self.live.playing.as_ref()?.skipped.as_ref()?;
        Some(skipped.label().1)
    }

    pub(super) fn play_skipped(&mut self) {
        let Some(playing) = self.live.playing.as_mut() else {
            return;
        };
        let Some(skipped) = playing.skipped.take() else {
            return;
        };
        playing.next = Some(skipped.first);
        self.upnext_reset(true);
        self.play_next();
    }

    fn sequel_of(&self, show: i64) -> Option<i64> {
        let info = self
            .meta
            .data
            .full(show)
            .filter(|s| s.full && !s.is_movie())?;
        super::listwrite::season_neighbour(info, "SEQUEL").map(|s| s.id)
    }

    pub(super) fn sequel_next(
        &self,
        key: &mio_core::media::MediaKey,
        series: Option<usize>,
    ) -> Option<Next> {
        let (show, episode) = self.key_on_list(key, series)?;
        let info = self.meta.data.by_id(show)?;
        if info.status != "FINISHED" || info.episodes.is_none_or(|total| episode < total) {
            return None;
        }
        let sequel = self.sequel_of(show)?;
        self.meta
            .data
            .full(sequel)
            .filter(|s| s.full && s.aired().is_some_and(|n| n > 0))?;
        let local = self.library.series.iter().find_map(|s| {
            s.episodes
                .iter()
                .find(|e| super::listwrite::list_key(&self.meta.data, s, e) == Some((sequel, 1)))
                .map(|e| e.file.path.clone())
        });
        match local {
            Some(path) => Some(Next::File(path)),
            None if self.has_sources() => Some(Next::Find {
                show: sequel,
                episode: 1,
            }),
            None => None,
        }
    }

    fn rest_held(&self, position: f64) -> bool {
        let Some(held) = self.stream_buffer() else {
            return true;
        };
        let until = self.player.buffered_until();
        crate::stream::buffered_fraction(
            position,
            self.live.state.duration,
            held.file_size,
            held.ahead,
            until,
        ) >= 0.999
    }

    pub(super) fn upnext_arm(&mut self) {
        let next = self.live.playing.as_ref().and_then(|p| p.next.clone());
        let usable = self.screen == Screen::Player
            && self.live.state.loaded
            && !self.live.state.ended
            && self.live.state.duration > 0.0
            && !self.view.next_cancelled;
        let (search, holds) = match &next {
            Some(Next::Find { .. }) => (true, true),
            Some(Next::Stream(_)) => (false, true),
            _ => (false, false),
        };
        if !usable || !holds {
            self.upnext.rearm.stop();
            return;
        }
        let position = self.player.position().unwrap_or(0.0);
        let nothing_to_hold =
            search && self.upnext.searched && !self.upnext.searching && self.upnext.found.is_none();
        let prebuffered = self.upnext.pre != Pre::Idle || nothing_to_hold;
        let step = match next_step(
            search,
            self.upnext.searched,
            prebuffered,
            position,
            self.live.state.duration,
            &self.view.skips,
        ) {
            Step::Prebuffer if !self.rest_held(position) => Step::Wait(HELD_RECHECK),
            step => step,
        };
        match step {
            Step::Search => self.upnext_search(next),
            Step::Prebuffer => self.upnext_prebuffer(next),
            Step::Done => {
                self.upnext.rearm.stop();
            }
            Step::Wait(seconds) => {
                if self.live.state.paused {
                    self.upnext.rearm.stop();
                    return;
                }
                let wait = Duration::from_secs_f64(seconds.max(0.25)).min(LOOK_AGAIN);
                self.upnext
                    .rearm
                    .arm(wait, |app| &mut app.upnext.rearm, |app| app.upnext_arm());
            }
        }
    }

    fn upnext_search(&mut self, next: Option<Next>) {
        let Some(Next::Find { show, episode }) = next else {
            return;
        };
        let Some((request, wanted)) = self.search_request(show, episode) else {
            self.meta.data.full(show);
            return;
        };
        self.upnext.searched = true;
        let title = self
            .meta
            .data
            .by_id(show)
            .map_or_else(String::new, |s| s.title().to_owned());
        let token = self.upnext.token.current();
        self.upnext.searching = true;
        self.ext.engine.search(request, move |outcome| {
            post(move |app| app.upnext_found(token, show, episode, title, wanted, outcome));
        });
    }

    fn upnext_found(
        &mut self,
        token: u64,
        show: i64,
        episode: u32,
        title: String,
        wanted: Wanted,
        outcome: SearchOutcome,
    ) {
        let last = self.last_choice(show);
        let picked = super::findui::choose_up_next(
            &outcome.releases,
            self.auto_on(show),
            last.as_ref().map(|(g, r)| (g.as_str(), *r)),
            |r| self.release_warn(r),
        );
        let found = picked.and_then(|p| {
            let link = Link::from_release(&p.release.link, &p.release.hash)?;
            Some(Found {
                show,
                episode,
                title,
                wanted,
                release: p.release,
                link,
                change: p.change,
            })
        });
        if !self.upnext.arrived(token, found) {
            return;
        }
        if self.screen == Screen::Player {
            self.sync_player();
            self.retime();
        }
    }

    fn upnext_prebuffer(&mut self, next: Option<Next>) {
        let token = self.upnext.token.current();
        let done = move |result: Result<mio_torrent::Prebuffered, String>| {
            post(move |app| app.upnext_prebuffered(token, result.map(|_| ())));
        };
        match next {
            Some(Next::Find { .. }) => {
                let Some(found) = &self.upnext.found else {
                    return;
                };
                let (link, wanted) = (found.link.clone(), found.wanted);
                let engine = self.torrent_engine();
                engine.prebuffer(
                    link,
                    move |meta| pick_episode(&batch_files(meta), wanted),
                    done,
                );
            }
            Some(Next::Stream(file)) => {
                let Some(link) = self.torrents.current_link() else {
                    return;
                };
                let engine = self.torrent_engine();
                engine.prebuffer(link, move |_| Some(file), done);
            }
            _ => return,
        }
        self.upnext.pre = Pre::Asked;
        self.retime_torrents();
    }

    fn upnext_prebuffered(&mut self, token: u64, result: Result<(), String>) {
        if !self.upnext.token.is(token) {
            return;
        }
        match result {
            Ok(()) => self.upnext.pre = Pre::Held,
            Err(e) => {
                eprintln!("mio: cannot pre-buffer the next episode: {e}");
                self.upnext.pre = Pre::Failed;
            }
        }
        self.upnext_progress();
        if self.screen == Screen::Player {
            self.sync_player();
        }
    }

    pub(super) fn upnext_progress(&mut self) {
        if !self.upnext.wants_stats() {
            return;
        }
        let stats = self
            .torrents
            .engine
            .as_ref()
            .and_then(|e| e.prebuffer_stats());
        self.upnext.ready = stats.map(|s| (s.held, s.target));
    }

    pub(super) fn upnext_show_arrived(&mut self, id: i64) {
        let Some(playing) = &self.live.playing else {
            return;
        };
        let key = playing.key.clone();
        let (series, stream) = (playing.series, playing.stream);
        let refresh = playing.next.is_none()
            && self
                .key_on_list(&key, series)
                .is_some_and(|(show, _)| show == id || self.sequel_of(show) == Some(id));
        let waits = matches!(&playing.next, Some(Next::Find { show, .. }) if *show == id)
            && !self.upnext.searched;
        let found = refresh
            .then(|| {
                stream
                    .then(|| self.stream_next_find(&key))
                    .flatten()
                    .or_else(|| self.sequel_next(&key, series))
            })
            .flatten();
        if let Some(next) = found {
            let (next, skipped) =
                self.skip_filler(Some(next), series, std::path::Path::new(&key.0));
            if let Some(playing) = &mut self.live.playing {
                playing.next = next;
                if skipped.is_some() {
                    playing.skipped = skipped;
                }
            }
        } else if !waits {
            return;
        }
        if self.screen == Screen::Player {
            self.sync_player();
            self.retime();
        }
    }

    pub(super) fn upnext_play(&mut self, show: i64, episode: u32) -> bool {
        let Some(found) = self
            .upnext
            .found
            .take_if(|f| f.show == show && f.episode == episode)
        else {
            return false;
        };
        let choice = if found.change {
            None
        } else {
            super::findui::choice_of(&found.release)
        };
        let source = self.source_name(&found.release);
        let target = Target {
            show,
            title: found.title,
            wanted: found.wanted,
            choice,
            source,
        };
        let quiet = self.upnext.pre == Pre::Held;
        self.torrent_open_with(found.link, target, !quiet);
        true
    }

    pub(super) fn next_change(&mut self) {
        if let Some(Next::Find { show, episode }) =
            self.live.playing.as_ref().and_then(|p| p.next.clone())
        {
            self.open_find(show, episode, false);
        }
    }

    pub(super) fn next_can_change(&self) -> bool {
        self.upnext.can_change()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(change: bool) -> Found {
        Found {
            show: 1,
            episode: 6,
            title: "Show".into(),
            wanted: Wanted {
                episode: 6,
                ..Wanted::default()
            },
            release: Release {
                title: String::new(),
                link: String::new(),
                hash: String::new(),
                seeders: 10,
                leechers: 0,
                downloads: 0,
                size: 1 << 30,
                date: String::new(),
                accuracy: mio_extensions::Accuracy::High,
                kind: None,
                sources: Vec::new(),
                group: Some("SubsPlease".into()),
                resolution: Some(1080),
                codec: None,
                ten_bit: false,
                tags: Vec::new(),
                hard_to_decode: false,
                best: false,
            },
            link: Link::Magnet(
                "magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            ),
            change,
        }
    }

    #[test]
    fn leaving_drops_the_result_and_the_pre_buffer_and_ignores_late_answers() {
        let mut up = UpNext::new();
        let token = up.token.current();
        up.searched = true;
        up.found = Some(found(true));
        up.pre = Pre::Held;
        up.ready = Some((20, 20));
        assert!(up.leave());
        assert!(up.found.is_none() && !up.searched && up.pre == Pre::Idle && up.ready.is_none());
        assert!(!up.arrived(token, Some(found(true))));
        assert!(up.found.is_none());
        assert!(!up.leave());
    }

    #[test]
    fn the_card_shows_the_release_only_when_change_is_offered() {
        let mut up = UpNext::new();
        assert_eq!(up.card(), (String::new(), String::new(), 0.0));
        up.found = Some(found(false));
        assert_eq!(up.card(), (String::new(), String::new(), 0.0));
        assert!(!up.can_change());
        up.found = Some(found(true));
        assert!(up.can_change());
        assert_eq!(
            up.card(),
            ("SubsPlease, 1080p, 1.0 GB".to_owned(), String::new(), 0.0)
        );
        up.pre = Pre::Held;
        up.ready = Some((10, 20));
        assert_eq!(
            up.card(),
            (
                "SubsPlease, 1080p, 1.0 GB".to_owned(),
                "50%".to_owned(),
                0.5
            )
        );
        up.ready = Some((20, 20));
        assert_eq!(up.card().1, "Ready");
    }
}
