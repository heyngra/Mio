use super::super::{App, post};
use super::Current;
use super::Target;
use super::add::key_moves;
use crate::overlays::{Kind, Toast};
use mio_core::batch::Wanted;
use mio_core::library::build_library;
use mio_core::media::{FileEntry, MediaKey};
use mio_store::torrent_history::{self, Entry as HistoryEntry};
use mio_torrent::{Link, Meta};
use mio_util::time::unix_now;
use std::path::PathBuf;

impl App {
    pub(crate) fn torrent_history_load(&mut self) {
        if self.torrents.history_loaded {
            return;
        }
        self.torrents.history_loaded = true;
        self.torrents.history = torrent_history::load(&*self.store);
    }

    pub(super) fn torrent_history_add(&mut self, current: &Current) {
        self.torrent_history_load();
        let link = match &current.link {
            Link::Magnet(m) => m.clone(),
            Link::Hash(h) => format!("magnet:?xt=urn:btih:{h}"),
            Link::Url { url, .. } => url.clone(),
            Link::File(bytes) => {
                if let Err(e) = self
                    .store
                    .set_blob(&torrent_history::blob_name(&current.info_hash), bytes)
                {
                    eprintln!("mio: cannot keep the torrent file: {e:#}");
                }
                current.info_hash.clone()
            }
        };
        let title = current
            .target
            .as_ref()
            .map_or_else(|| current.title.clone(), |t| t.title.clone());
        let entry = HistoryEntry {
            show: current.show,
            title,
            episode: current.key.0.clone(),
            link,
            hash: current.info_hash.clone(),
            file: current.file_index,
            size: current.total_size,
            date: unix_now(),
            wanted: current.target.as_ref().map(|t| t.wanted.into()),
            episodes: Vec::new(),
            release: current.title.clone(),
            videos: current.videos,
        };
        match torrent_history::record(&*self.store, entry) {
            Ok(recorded) => self.torrents.history = recorded.entries,
            Err(e) => eprintln!("mio: cannot save the torrent history: {e:#}"),
        }
    }

    pub(super) fn history_link(&self, entry: &HistoryEntry) -> Link {
        if entry.link.starts_with("magnet:") {
            return Link::Magnet(entry.link.clone());
        }
        if entry.link.starts_with("http") {
            return Link::Url {
                url: entry.link.clone(),
                hash: Some(entry.hash.clone()),
            };
        }
        match self
            .store
            .blob(&torrent_history::blob_name(&entry.hash))
            .ok()
            .flatten()
        {
            Some(bytes) if !bytes.is_empty() => Link::File(bytes),
            _ => Link::Hash(entry.hash.clone()),
        }
    }

    pub(crate) fn torrent_resume(&mut self, index: usize) {
        self.torrent_history_load();
        let open_hash = self.torrents.current.as_ref().map(|c| c.info_hash.clone());
        let entry = self
            .torrents
            .history
            .iter()
            .filter(|e| Some(&e.hash) != open_hash.as_ref())
            .nth(index)
            .cloned();
        if let Some(entry) = entry
            && !self.reopen_paused(&MediaKey(entry.episode.clone()))
        {
            let target = entry
                .wanted
                .and_then(|w| self.remembered_target(&entry, w.into()));
            self.torrent_reopen(&entry, target);
        }
    }

    fn remembered_target(&self, entry: &HistoryEntry, wanted: Wanted) -> Option<Target> {
        let (show, _) = MediaKey(entry.episode.clone()).parse_al()?;
        Some(Target {
            show,
            title: self
                .meta
                .data
                .by_id(show)
                .map_or_else(|| entry.title.clone(), |s| s.title().to_owned()),
            wanted,
            choice: None,
            source: String::new(),
        })
    }

    pub(crate) fn torrent_resume_key(&mut self, key: &MediaKey) {
        self.torrent_history_load();
        let found =
            torrent_history::find_episode(&self.torrents.history, &key.0).map(|(show, played)| {
                let mut torrent = show.clone();
                torrent.link = played.link.clone();
                torrent.hash = played.hash.clone();
                torrent.file = played.file;
                let target = key.parse_al().map(|(id, episode)| Target {
                    show: id,
                    title: show.title.clone(),
                    wanted: played.wanted.map_or(
                        Wanted {
                            episode,
                            ..Wanted::default()
                        },
                        Wanted::from,
                    ),
                    choice: None,
                    source: String::new(),
                });
                (torrent, target)
            });
        if let Some((torrent, target)) = found {
            self.torrent_reopen(&torrent, target);
        } else if let Some((show, episode)) = key.parse_al() {
            self.open_find(show, episode, true);
        } else {
            self.push_toast(Toast::new(
                Kind::Warn,
                "magnet",
                "This torrent is not in the history any more",
            ));
        }
    }

    pub(super) fn torrent_reopen(&mut self, entry: &HistoryEntry, target: Option<Target>) {
        let engine = self.torrent_engine();
        let link = self.history_link(entry);
        self.torrents.reset_sheet();
        self.torrents.link = Some(link.clone());
        self.torrents.hash = link.info_hash();
        self.torrents.waiting = true;
        let token = self.torrents.token.current();
        self.torrents.reopen = target.is_none().then_some((token, entry.file));
        self.torrents.target = target;
        let handle = engine.open(link, move |result| {
            post(move |app| app.torrent_meta(token, result));
        });
        self.torrents.resolving = Some(handle);
        self.push_toast(Toast::new(Kind::Info, "magnet", "Opening torrent").key("torrent-open"));
    }

    pub(super) fn lookup_torrent_show(&mut self, meta: &Meta) -> Option<String> {
        let files = meta.videos().map(|f| FileEntry {
            path: PathBuf::from(&f.path),
            size: f.size,
            modified: 0,
        });
        let series = build_library(files).series.into_iter().next()?;
        self.meta.data.lookup_extra(&series);
        Some(series.key)
    }

    pub(crate) fn migrate_torrent_keys(&mut self) {
        let mut files: Vec<(String, usize, String)> = Vec::new();
        if let Some(meta) = &self.torrents.meta {
            files.extend(
                meta.videos()
                    .map(|f| (meta.info_hash.clone(), f.index, f.path.clone())),
            );
        }
        if let Some(c) = &self.torrents.current {
            files.extend(
                c.files
                    .iter()
                    .map(|f| (c.info_hash.clone(), f.index, f.path.clone())),
            );
        }
        let moves = key_moves(&self.meta.data, files);
        if moves.is_empty() {
            return;
        }
        match mio_store::keys::migrate(&**self.aliases.inner(), &moves) {
            Ok(0) => {}
            Ok(_) => self.rebuild_home(),
            Err(e) => {
                eprintln!("mio: cannot move the progress of a torrent to episode keys: {e:#}")
            }
        }
        match torrent_history::rekey(&*self.store, &moves) {
            Ok(true) => self.torrents.history = torrent_history::load(&*self.store),
            Ok(false) => {}
            Err(e) => eprintln!("mio: cannot move the torrent history to episode keys: {e:#}"),
        }
        let mut retitle = false;
        for (old, new) in &moves {
            if let Some(c) = &mut self.torrents.current
                && c.key == *old
                && let Some((show, _)) = new.parse_al()
            {
                c.key = new.clone();
                c.show = show;
            }
            if let Some(p) = &mut self.live.playing
                && p.stream
                && p.key == *old
            {
                p.key = new.clone();
                retitle = true;
            }
        }
        if retitle {
            let fallback = self
                .live
                .playing
                .as_ref()
                .map(|p| p.header.0.clone())
                .unwrap_or_default();
            if let Some(key) = self.live.playing.as_ref().map(|p| p.key.clone()) {
                let header = self.hand_added_header(&key, &fallback);
                if let Some(p) = &mut self.live.playing {
                    p.header = header;
                }
                self.sync_player();
            }
        }
    }
}
