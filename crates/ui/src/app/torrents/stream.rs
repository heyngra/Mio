use super::super::{App, post};
use super::Current;
use super::SubsDue;
use super::Target;
use super::Torrents;
use super::add::file_key;
use super::add::next_target;
use super::screen::speed_text;
use crate::overlays::{Kind, Toast};
use crate::screen::Screen;
use crate::{Overlay, OverlayKind};
use mio_core::batch::{BatchFile, Wanted, next_file, pick_episode};
use mio_core::media::MediaKey;
use mio_core::parse::parse_filename;
use mio_core::subs::{self, SubMatch};
use mio_store::Store;
use mio_torrent::{Config, Engine, Link, Meta, Stats};
use slint::ComponentHandle;

pub(super) const MAX_SUBTITLE: u64 = 4 << 20;

pub(super) fn subtitle_files(current: &Current) -> Vec<SubMatch> {
    let Some(video) = current
        .all_files
        .iter()
        .find(|f| f.index == current.file_index)
    else {
        return Vec::new();
    };
    subs::subtitles_for(&current.all_files, video, current.videos)
}

pub(crate) fn batch_files(meta: &Meta) -> Vec<BatchFile> {
    meta.videos()
        .map(|f| BatchFile {
            index: f.index,
            path: f.path.clone(),
            size: f.size,
        })
        .collect()
}

pub(super) fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub(super) fn episode_number(name: &str) -> Option<u32> {
    parse_filename(name).episode.map(|e| e.number)
}

pub(crate) fn buffer_pill(bps: u64, peers: u32) -> (String, String) {
    let peers = crate::fmt::count(peers as usize, "peer");
    (speed_text(bps), peers)
}

pub(crate) struct StreamBuffer {
    pub file_size: u64,
    pub ahead: u64,
    pub down_bps: u64,
    pub peers: u32,
}

impl App {
    pub(crate) fn torrent_engine(&mut self) -> Engine {
        if self.torrents.engine.is_none() {
            let prefs = self.torrents.prefs;
            let budget = prefs.budget(self.torrents.automatic);
            self.torrents.budget = budget;
            let cfg = Config {
                budget_bytes: budget.torrent_bytes,
                keep_behind_bytes: prefs.keep_behind_bytes(budget),
                upload_bps: prefs.upload_limit,
                bind_interface: self.vpn_bind().map(|_| mio_vpn::IFACE.to_owned()),
                dns_interface: (self.vpn_split() == mio_vpn::Route::Tunnel)
                    .then_some(mio_vpn::IFACE),
                ..Config::default()
            };
            self.torrents.bound = self.vpn_bind();
            let engine = Engine::start(cfg);
            engine.set_upload(prefs.upload, prefs.upload_limit);
            self.torrents.engine = Some(engine);
        }
        self.torrents
            .engine
            .clone()
            .expect("engine was just started")
    }

    pub(crate) fn torrent_active(&self) -> bool {
        self.torrents.current.is_some()
    }

    pub(crate) fn torrents_follow_vpn(&mut self) {
        let Some(engine) = self.torrents.engine.clone() else {
            return;
        };
        if self.torrents.bound != self.vpn_bind() {
            if self.torrent_active() {
                self.torrent_stop();
                self.push_toast(
                    Toast::new(Kind::Info, "shield-check", "Torrent stopped").body("VPN changed"),
                );
            }
            self.torrents.resolving = None;
            self.torrents.waiting = false;
            self.torrents.engine = None;
            return;
        }
        if self.vpn_blocked() {
            engine.pause();
        } else if !self.torrents.paused {
            engine.resume();
        }
    }

    pub(crate) fn torrent_play(&mut self, file_index: usize) {
        let (Some(meta), Some(link)) = (self.torrents.meta.clone(), self.torrents.link.clone())
        else {
            return;
        };
        let Some(file) = meta.files.iter().find(|f| f.index == file_index).cloned() else {
            return;
        };
        let engine = self.torrent_engine();
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::None);
        }
        let videos = meta.videos().count();
        let title = if meta.name.is_empty() {
            file_name(&file.path).to_owned()
        } else {
            meta.name.clone()
        };
        let target = self.torrents.target.take();
        let (key, show) = self.stream_key(&meta.info_hash, &file.path, file_index, target.as_ref());
        let current = Current {
            title,
            link,
            info_hash: meta.info_hash.clone(),
            file_index,
            file_name: file_name(&file.path).to_owned(),
            file_size: file.size,
            total_size: meta.total_size,
            videos,
            key,
            show,
            files: batch_files(&meta),
            all_files: meta
                .files
                .iter()
                .map(|f| BatchFile {
                    index: f.index,
                    path: f.path.clone(),
                    size: f.size,
                })
                .collect(),
            target,
            position: 0.0,
            duration: 0.0,
        };
        self.torrents.resolving = None;
        self.torrents.waiting = false;
        self.torrents.stream += 1;
        let stream = self.torrents.stream;
        engine.stream(file_index, move |result| {
            post(move |app| app.torrent_stream_ready(stream, current, result));
        });
    }

    pub(crate) fn torrent_open_for(&mut self, link: Link, target: Target) {
        self.torrent_open_with(link, target, true);
    }

    pub(crate) fn torrent_open_with(&mut self, link: Link, target: Target, say: bool) {
        let engine = self.torrent_engine();
        self.torrents.reset_sheet();
        self.torrents.hash = link.info_hash();
        self.torrents.link = Some(link.clone());
        self.torrents.target = Some(target);
        self.torrents.waiting = true;
        let token = self.torrents.token.current();
        let handle = engine.open(link, move |result| {
            post(move |app| app.torrent_meta(token, result));
        });
        self.torrents.resolving = Some(handle);
        if say {
            self.push_toast(
                Toast::new(Kind::Info, "magnet", "Opening torrent").key("torrent-open"),
            );
        }
    }

    pub(super) fn torrent_stream_ready(
        &mut self,
        stream: u64,
        mut current: Current,
        result: Result<String, String>,
    ) {
        if stream != self.torrents.stream {
            return;
        }
        let url = match result {
            Ok(url) => url,
            Err(e) => {
                eprintln!("mio: cannot stream the torrent: {e}");
                self.push_toast(Toast::new(
                    Kind::Warn,
                    "magnet",
                    "Could not start this torrent",
                ));
                if self.parked() && self.torrent_playing() {
                    self.stop();
                }
                return;
            }
        };
        if current.key.parse_torrent().is_some()
            && let Some(file) = current.files.iter().find(|f| f.index == current.file_index)
        {
            (current.key, current.show) = self.stream_key(
                &current.info_hash,
                &file.path,
                current.file_index,
                current.target.as_ref(),
            );
        }
        self.torrent_history_add(&current);
        if let Some(target) = &current.target {
            save_choice(&*self.store, target);
        }
        let (header, next) = self.stream_header(&current);
        let spec = super::super::StreamSpec {
            url,
            title: current.file_name.clone(),
            key: current.key.clone(),
            header,
            next,
        };
        self.torrents.samples.clear();
        self.torrents.stats = Stats::default();
        let subtitles = subtitle_files(&current);
        let (hash, key) = (current.info_hash.clone(), current.key.clone());
        self.torrents.paused = false;
        self.torrents.current = Some(current);
        self.torrents.reset_sheet_keep_current();
        self.torrents.subs = Some(SubsDue {
            hash,
            key,
            queue: subtitles.into(),
            reading: false,
        });
        self.begin(super::super::Playable::Stream(spec), None);
        self.sync_rail_torrents();
        self.retime_torrents();
    }

    pub(crate) fn torrent_subtitles_next(&mut self) {
        if !self.live.state.loaded || !self.torrent_playing() {
            return;
        }
        let (Some(engine), Some(due)) = (&self.torrents.engine, &mut self.torrents.subs) else {
            return;
        };
        if due.reading {
            return;
        }
        let Some(sub) = due.queue.pop_front() else {
            self.torrents.subs = None;
            return;
        };
        due.reading = true;
        let key = due.key.clone();
        engine.read_file(&due.hash, sub.index, MAX_SUBTITLE, move |result| {
            post(move |app| app.torrent_subtitle_arrived(&key, sub, result));
        });
    }

    pub(super) fn torrent_subtitle_arrived(
        &mut self,
        key: &MediaKey,
        sub: SubMatch,
        result: Result<Vec<u8>, String>,
    ) {
        if !self
            .live
            .playing
            .as_ref()
            .is_some_and(|p| p.stream && p.key == *key)
        {
            return;
        }
        if let Some(due) = self.torrents.subs.as_mut().filter(|d| d.key == *key) {
            due.reading = false;
        }
        match result {
            Ok(bytes) => self
                .player
                .add_subtitle(subs::decode_text(&bytes), sub.title, sub.lang),
            Err(e) => eprintln!("mio: cannot read the subtitle {}: {e}", sub.path),
        }
        self.torrent_subtitles_next();
    }

    pub(crate) fn feed_torrent_position(&mut self) {
        if !self.torrent_playing() {
            return;
        }
        let (position, duration) = (self.player.position(), self.live.state.duration);
        let (Some(engine), Some(current)) = (&self.torrents.engine, &mut self.torrents.current)
        else {
            return;
        };
        if let Some(position) = position {
            current.position = position;
            current.duration = duration;
            engine.set_playback_time(position, duration);
        }
    }

    pub(crate) fn torrent_playing(&self) -> bool {
        self.live.playing.as_ref().is_some_and(|p| p.stream)
    }

    pub(crate) fn stream_buffer(&self) -> Option<StreamBuffer> {
        if !self.torrent_playing() {
            return None;
        }
        let current = self.torrents.current.as_ref()?;
        let s = &self.torrents.stats;
        Some(StreamBuffer {
            file_size: current.file_size,
            ahead: s.buffered_ahead,
            down_bps: s.down_bps,
            peers: s.peers,
        })
    }

    pub(crate) fn torrent_toggle_pause(&mut self) {
        self.set_torrent_paused(!self.torrents.paused);
    }

    pub(super) fn set_torrent_paused(&mut self, paused: bool) {
        let Some(engine) = &self.torrents.engine else {
            return;
        };
        if self.torrents.current.is_none() || self.torrents.paused == paused {
            return;
        }
        if paused {
            engine.pause();
        } else {
            engine.resume();
        }
        self.torrents.paused = paused;
        self.torrent_tick();
        self.retime_torrents();
    }

    pub(crate) fn torrent_stop(&mut self) {
        if self.torrent_playing() {
            self.stop();
        }
        if let Some(engine) = &self.torrents.engine {
            engine.stop();
        }
        self.torrents.current = None;
        self.torrents.paused = false;
        self.torrents.stream += 1;
        self.torrents.stats = Stats::default();
        self.torrents.samples.clear();
        self.torrents.stop = 0;
        self.torrents.last_episode = None;
        self.sync_rail_torrents();
        self.retime_torrents();
        self.sync_status();
        if self.screen == Screen::Torrents {
            self.sync_torrents();
        }
    }

    pub(super) fn stream_key(
        &self,
        hash: &str,
        path: &str,
        file: usize,
        target: Option<&Target>,
    ) -> (MediaKey, i64) {
        let (key, show) = file_key(&self.meta.data, hash, path, file, target);
        (self.library_key(hash, file).unwrap_or(key), show)
    }

    pub(super) fn stream_header(&self, current: &Current) -> ((String, String), Option<usize>) {
        let Some(t) = &current.target else {
            let next = next_file(&current.files, current.file_index);
            let header = self.hand_added_header(&current.key, &current.title);
            return (header, next);
        };
        let next = next_target(t)
            .and_then(|n| pick_episode(&current.files, n.wanted))
            .filter(|f| *f != current.file_index);
        let title = self
            .meta
            .data
            .by_id(t.show)
            .map_or_else(|| t.title.clone(), |s| s.title().to_owned());
        ((title, self.episode_line(t.show, t.wanted.episode)), next)
    }

    pub(super) fn hand_added_header(&self, key: &MediaKey, fallback: &str) -> (String, String) {
        let known = key
            .parse_al()
            .and_then(|(id, n)| Some((self.meta.data.by_id(id)?.title().to_owned(), id, n)));
        match known {
            Some((title, id, n)) => (title, self.episode_line(id, n)),
            None => (fallback.to_owned(), String::new()),
        }
    }

    pub(crate) fn episode_line(&self, show: i64, episode: u32) -> String {
        let name = self
            .meta
            .data
            .by_id(show)
            .and_then(|s| s.episode(episode))
            .map(|i| i.title.trim())
            .filter(|t| !t.is_empty());
        match name {
            Some(name) => format!("Episode {episode}, {name}"),
            None => format!("Episode {episode}"),
        }
    }

    pub(crate) fn torrent_next_header(&self, file: usize) -> (String, String) {
        let Some(current) = self.torrents.current.as_ref() else {
            return (String::new(), String::new());
        };
        match current.target.as_ref() {
            Some(t) => next_target(t).map_or((String::new(), String::new()), |n| {
                (t.title.clone(), format!("E{}", n.wanted.episode))
            }),
            None => {
                let Some(entry) = current.files.iter().find(|f| f.index == file) else {
                    return (String::new(), String::new());
                };
                let (key, _) = self.stream_key(&current.info_hash, &entry.path, file, None);
                self.hand_added_header(&key, file_name(&entry.path))
            }
        }
    }

    pub(crate) fn torrent_next_key(&self, file: usize) -> Option<MediaKey> {
        let current = self.torrents.current.as_ref()?;
        match current.target.as_ref() {
            Some(t) => next_target(t).map(|n| MediaKey::al(n.show, n.wanted.episode)),
            None => {
                let entry = current.files.iter().find(|f| f.index == file)?;
                Some(
                    self.stream_key(&current.info_hash, &entry.path, file, None)
                        .0,
                )
            }
        }
    }

    pub(crate) fn torrent_play_show_episode(&mut self, show: i64, episode: u32) -> bool {
        let same = self
            .torrents
            .current
            .as_ref()
            .and_then(|c| c.target.as_ref())
            .is_some_and(|t| t.show == show);
        same && self.torrent_play_episode(episode)
    }

    pub(crate) fn torrent_play_episode(&mut self, episode: u32) -> bool {
        let Some(mut current) = self.torrents.current.clone() else {
            return false;
        };
        let Some(target) = current.target.clone() else {
            return false;
        };
        let wanted = Wanted {
            episode,
            absolute: target
                .wanted
                .absolute
                .and_then(|a| (a + episode).checked_sub(target.wanted.episode)),
            ..target.wanted
        };
        let Some(file) =
            pick_episode(&current.files, wanted).filter(|file| *file != current.file_index)
        else {
            return false;
        };
        current.key = MediaKey::al(target.show, episode);
        current.target = Some(Target { wanted, ..target });
        self.torrent_switch_file(current, file);
        true
    }

    pub(crate) fn torrent_play_next(&mut self, file: usize) {
        let Some(mut current) = self.torrents.current.clone() else {
            return;
        };
        let Some(entry) = current.files.iter().find(|f| f.index == file).cloned() else {
            return;
        };
        match current.target.as_ref() {
            Some(t) => {
                let Some(next) = next_target(t) else { return };
                current.key = MediaKey::al(next.show, next.wanted.episode);
                current.target = Some(next);
            }
            None => {
                (current.key, current.show) =
                    self.stream_key(&current.info_hash, &entry.path, file, None);
            }
        }
        self.torrent_switch_file(current, file);
    }

    pub(super) fn torrent_switch_file(&mut self, mut current: Current, file: usize) {
        let Some(entry) = current.files.iter().find(|f| f.index == file).cloned() else {
            return;
        };
        current.file_index = file;
        current.file_name = file_name(&entry.path).to_owned();
        current.file_size = entry.size;
        self.torrents.stream += 1;
        let stream = self.torrents.stream;
        let Some(engine) = &self.torrents.engine else {
            return;
        };
        engine.stream(file, move |result| {
            post(move |app| app.torrent_stream_ready(stream, current, result));
        });
    }

    pub(super) fn torrent_no_episode(&mut self) {
        self.push_toast(Toast::new(
            Kind::Warn,
            "magnet",
            "This episode is not in this torrent",
        ));
    }

    pub(crate) fn files_picked(&mut self, index: usize) {
        self.files_select(index);
    }
}

impl Torrents {
    pub(super) fn metadata_failed(&mut self, reopen: bool) -> (bool, Option<Target>) {
        self.failed = true;
        self.hash = None;
        let toast = reopen || self.target.is_some();
        (toast, self.target.take())
    }
}

pub(super) fn save_choice(store: &dyn Store, target: &Target) {
    if let Some(choice) = &target.choice {
        let _ = store.set_setting(&App::last_key(target.show), choice);
    }
}
