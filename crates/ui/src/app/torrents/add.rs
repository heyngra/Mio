use super::super::{App, field, post, with_app};
use super::Target;
use super::stream::batch_files;
use super::stream::episode_number;
use super::stream::file_name;
use super::watch_key;
use crate::input::{self, Input, Key, TextField};
use crate::overlays::{Kind, Toast};
use crate::screen::{Action, BrowseMode};
use crate::{Browse, Overlay, OverlayKind, TorrentFileData};
use mio_core::batch::{Wanted, pick_episode};
use mio_core::media::MediaKey;
use mio_core::resume::{Progress, ResumeState, classify};
use mio_torrent::{FileMeta, Link, Meta};
use mio_util::fmt::human_size;
use slint::{ComponentHandle, ModelRc, VecModel};

pub(super) const MAX_TORRENT_FILE: u64 = 16 << 20;

pub(super) const FIELD: i32 = 0;

pub(super) const FILE: i32 = 2;

pub(super) const CANCEL: i32 = 3;

pub(super) const PLAY: i32 = 4;

impl App {
    pub(crate) fn ram_free_text(&self) -> String {
        format!(
            "{} RAM free",
            human_size(self.torrents.budget.torrent_bytes)
        )
    }

    pub(crate) fn open_add_sheet(&mut self) {
        if self.ignore_input {
            return;
        }
        self.torrent_engine();
        self.torrents.reset_sheet();
        self.show_add_sheet();
    }

    pub(super) fn show_add_sheet(&mut self) {
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::AddTorrent);
        }
        self.sync_add_sheet();
    }

    pub(crate) fn sync_add_sheet(&self) {
        let Some(ui) = self.ui() else { return };
        let t = &self.torrents;
        let g = ui.global::<Overlay>();
        let ram = self.ram_free_text();
        let (size, free) = if let Some(meta) = &t.meta {
            let size = if meta.videos().next().is_some() {
                human_size(meta.total_size)
            } else {
                "No video".into()
            };
            (size, format!(", {ram}"))
        } else if t.failed {
            ("No answer".into(), String::new())
        } else if t.waiting {
            ("Connecting".into(), String::new())
        } else {
            (String::new(), ram)
        };
        g.set_link(t.text.clone().into());
        g.set_link_size(size.into());
        g.set_link_free(free.into());
        g.set_link_osk(t.osk);
        g.set_link_ready(t.meta.as_ref().is_some_and(|m| m.videos().next().is_some()));
        g.set_focused(t.focus);
    }

    pub(super) fn resolve_link(&mut self) {
        let link = match &self.torrents.file {
            Some(bytes) => Some(Link::File(bytes.clone())),
            None => Link::parse(&self.torrents.text),
        };
        let hash = link.as_ref().and_then(Link::info_hash);
        let same_hints = link.as_ref().map(Link::peer_hints)
            == self.torrents.link.as_ref().map(Link::peer_hints);
        if hash.is_some() && hash == self.torrents.hash && same_hints {
            self.torrents.link = link;
            return;
        }
        if let Some(handle) = self.torrents.resolving.take() {
            handle.cancel();
        }
        let t = &mut self.torrents;
        t.token.bump();
        t.meta = None;
        t.failed = false;
        t.waiting = false;
        t.hash = hash;
        t.link = link.clone();
        let Some(link) = link else { return };
        let token = self.torrents.token.current();
        self.torrents.waiting = true;
        let engine = self.torrent_engine();
        let handle = engine.open(link, move |result| {
            post(move |app| app.torrent_meta(token, result));
        });
        self.torrents.resolving = Some(handle);
    }

    pub(super) fn torrent_meta(&mut self, token: u64, result: Result<Meta, String>) {
        if !self.torrents.token.is(token) {
            return;
        }
        self.torrents.waiting = false;
        let reopen = self.torrents.reopen.take_if(|(t, _)| *t == token);
        let autoplay = self.torrents.autoplay.take_if(|t| *t == token).is_some();
        match result {
            Ok(meta) => {
                let target = self.torrents.target.clone();
                let series = if target.is_none() {
                    self.lookup_torrent_show(&meta)
                } else {
                    None
                };
                let found = target
                    .as_ref()
                    .and_then(|t| pick_episode(&batch_files(&meta), t.wanted));
                self.torrents.meta = Some(meta);
                if let Some((_, file)) = reopen {
                    self.torrent_play(file);
                    return;
                }
                if autoplay {
                    match series.filter(|s| !self.meta.offline && self.meta.data.waiting_for(s)) {
                        Some(series) => self.hold_autoplay(token, series),
                        None => self.torrent_autoplay(),
                    }
                    return;
                }
                if target.is_some() {
                    match found {
                        Some(file) => self.torrent_play(file),
                        None => self.torrent_no_episode(),
                    }
                    return;
                }
            }
            Err(e) => {
                eprintln!("mio: torrent metadata: {e}");
                let (toast, wanted) = self.torrents.metadata_failed(reopen.is_some() || autoplay);
                if toast {
                    self.push_toast(Toast::new(
                        Kind::Warn,
                        "magnet",
                        if self.vpn_blocked() {
                            "VPN not connected"
                        } else {
                            "Could not reach this torrent"
                        },
                    ));
                }
                if let Some(target) = wanted {
                    self.open_find(target.show, target.wanted.episode, false);
                }
            }
        }
        if self.sheet() == OverlayKind::AddTorrent {
            self.sync_add_sheet();
        }
    }

    pub(super) fn add_text_changed(&mut self) {
        self.torrents.file = None;
        self.resolve_link();
        self.sync_add_sheet();
    }

    pub(crate) fn torrent_pick_file(&mut self) {
        self.torrents.return_to = self.screen;
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::None);
        }
        self.handle(Action::OpenBrowser(BrowseMode::PickTorrent));
    }

    pub(crate) fn torrent_file_picked(&mut self, path: std::path::PathBuf) {
        std::thread::spawn(move || {
            let read = read_torrent_file(&path);
            post(move |app| app.torrent_file_read(path, read));
        });
    }

    fn torrent_file_read(&mut self, path: std::path::PathBuf, read: Option<(Vec<u8>, String)>) {
        if self.browser.is_none() {
            return;
        }
        let Some((bytes, hash)) = read else {
            self.push_toast(Toast::new(Kind::Warn, "file", "This is not a torrent file"));
            return;
        };
        let name = path.file_stem().map_or_else(String::new, |n| {
            n.to_string_lossy().replace(['&', '#', ' '], "+")
        });
        self.torrent_return_to_sheet();
        self.torrents.text = format!("magnet:?xt=urn:btih:{hash}&dn={name}");
        self.torrents.file = Some(bytes);
        self.resolve_link();
        self.show_add_sheet();
    }

    pub(super) fn torrent_return_to_sheet(&mut self) {
        self.browser = None;
        self.screen = self.torrents.return_to;
        self.show_screen();
    }

    pub(crate) fn torrent_pick_cancelled(&mut self) {
        self.torrent_return_to_sheet();
        self.show_add_sheet();
    }

    pub(crate) fn torrent_sheet_closed(&mut self) {
        self.torrents.reset_sheet();
    }

    pub(crate) fn torrent_play_link(&mut self) {
        let Some(meta) = &self.torrents.meta else {
            return;
        };
        let mut videos: Vec<FileMeta> = meta.videos().cloned().collect();
        match videos.len() {
            0 => {}
            1 => self.torrent_play(videos[0].index),
            _ => {
                videos.sort_by(|a, b| mio_sources::local::natural_cmp(&a.path, &b.path));
                let hash = meta.info_hash.clone();
                let chosen = videos
                    .iter()
                    .position(|f| !self.torrent_watched(&hash, &f.path, f.index))
                    .unwrap_or(0);
                self.torrents.videos = videos;
                self.torrents.chosen = chosen;
                if let Some(ui) = self.ui() {
                    ui.global::<Overlay>().set_open(OverlayKind::TorrentFiles);
                }
                self.sync_files_sheet();
            }
        }
    }

    pub(super) fn torrent_autoplay(&mut self) {
        if self
            .torrents
            .meta
            .as_ref()
            .is_some_and(|m| m.videos().next().is_none())
        {
            self.torrents.meta = None;
            self.push_toast(Toast::new(Kind::Warn, "magnet", "No video in this torrent"));
            return;
        }
        self.torrent_play_link();
    }

    fn hold_autoplay(&mut self, token: u64, series: String) {
        self.torrents.held = Some((token, series));
        self.torrents.hold_timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_secs(8),
            || {
                with_app(|app| app.release_held_torrent(true));
            },
        );
    }

    pub(crate) fn release_held_torrent(&mut self, now: bool) {
        let Some((token, series)) = &self.torrents.held else {
            return;
        };
        if !self.torrents.token.is(*token) {
            self.torrents.held = None;
            self.torrents.hold_timer.stop();
            return;
        }
        if !now && self.meta.data.waiting_for(series) {
            return;
        }
        self.torrents.held = None;
        self.torrents.hold_timer.stop();
        self.torrent_autoplay();
    }

    pub(super) fn torrent_watched(&self, hash: &str, path: &str, file: usize) -> bool {
        let (key, _) = self.stream_key(hash, path, file, None);
        [key, watch_key(hash, file)].iter().any(|key| {
            let record = self.store.watch(key).ok().flatten();
            let progress = record.map(|r| Progress {
                position: r.position,
                duration: r.duration,
            });
            classify(progress) == ResumeState::Watched
        })
    }

    pub(super) fn files_play_label(&self) -> String {
        self.torrents
            .videos
            .get(self.torrents.chosen)
            .and_then(|f| episode_number(file_name(&f.path)))
            .map_or_else(|| "Play".into(), |n| format!("Play episode {n}"))
    }

    pub(super) fn sync_files_sheet(&self) {
        let Some(ui) = self.ui() else { return };
        let (Some(meta), g) = (&self.torrents.meta, ui.global::<Overlay>()) else {
            return;
        };
        let rows: Vec<TorrentFileData> = self
            .torrents
            .videos
            .iter()
            .map(|f| TorrentFileData {
                episode: episode_number(file_name(&f.path))
                    .map_or_else(String::new, |n| format!("E{n}"))
                    .into(),
                name: file_name(&f.path).into(),
                size: human_size(f.size).into(),
                watched: self.torrent_watched(&meta.info_hash, &f.path, f.index),
            })
            .collect();
        g.set_files_name(meta.name.clone().into());
        g.set_files_summary(
            format!(", {} files, {}", rows.len(), human_size(meta.total_size)).into(),
        );
        g.set_files(ModelRc::new(VecModel::from(rows)));
        g.set_files_selected(self.torrents.chosen as i32);
        g.set_files_free(self.ram_free_text().into());
        g.set_files_play(self.files_play_label().into());
    }

    pub(crate) fn add_field(&self) -> Option<TextField<'_>> {
        let t = &self.torrents;
        (t.focus == FIELD).then(|| TextField::plain(&t.text))
    }

    pub(crate) fn input_torrent_sheet(&mut self, open: OverlayKind, input: Input) -> bool {
        if open == OverlayKind::TorrentFiles {
            let last = self.torrents.videos.len().saturating_sub(1);
            match input.key {
                Key::Escape | Key::Backspace => self.close_sheet(),
                Key::Up => self.files_select(self.torrents.chosen.saturating_sub(1)),
                Key::Down => self.files_select((self.torrents.chosen + 1).min(last)),
                Key::Home => self.files_select(0),
                Key::End => self.files_select(last),
                Key::PageUp => self.files_select(self.torrents.chosen.saturating_sub(7)),
                Key::PageDown => self.files_select((self.torrents.chosen + 7).min(last)),
                Key::Enter | Key::Space => self.torrent_play_chosen(),
                _ => {}
            }
            return true;
        }
        let t = &mut self.torrents;
        match input.key {
            Key::Escape => {
                if t.osk {
                    t.osk = false;
                    self.sync_add_sheet();
                } else {
                    self.close_sheet();
                }
            }
            Key::Backspace => {
                if t.focus == FIELD && !t.text.is_empty() {
                    t.text.pop();
                    self.add_text_changed();
                } else {
                    self.close_sheet();
                }
            }
            Key::Char(c) => {
                t.focus = FIELD;
                t.text.push(c);
                self.add_text_changed();
            }
            Key::Up | Key::Down | Key::Left | Key::Right => {
                t.focus = move_focus(t.focus, input.key);
                self.sync_add_sheet();
            }
            Key::Enter | Key::Space => match t.focus {
                FILE => self.torrent_pick_file(),
                CANCEL => self.close_sheet(),
                PLAY => self.torrent_play_link(),
                _ => {
                    t.osk = false;
                    if t.meta.is_some() {
                        self.torrent_play_link();
                    } else {
                        self.sync_add_sheet();
                    }
                }
            },
            _ => {}
        }
        true
    }

    pub(super) fn files_select(&mut self, index: usize) {
        self.torrents.chosen = index.min(self.torrents.videos.len().saturating_sub(1));
        if let Some(ui) = self.ui() {
            let g = ui.global::<Overlay>();
            g.set_files_selected(self.torrents.chosen as i32);
            g.set_files_play(self.files_play_label().into());
        }
    }

    pub(super) fn torrent_play_chosen(&mut self) {
        if let Some(file) = self.torrents.videos.get(self.torrents.chosen) {
            let index = file.index;
            self.torrent_play(index);
        }
    }

    pub(crate) fn torrent_osk_typed(&mut self, text: &str) {
        if self.ignore_input || self.sheet() != OverlayKind::AddTorrent {
            return;
        }
        let Some(input) = input::parse(text, false) else {
            return;
        };
        match input.key {
            Key::Enter => {
                self.torrents.osk = false;
                self.sync_add_sheet();
            }
            Key::Escape => {}
            _ => {
                self.torrent_osk_key(input);
            }
        }
    }

    pub(super) fn torrent_osk_key(&mut self, input: Input) {
        let t = &mut self.torrents;
        t.focus = FIELD;
        if !field::typed(&mut t.text, input.key) {
            return;
        }
        self.add_text_changed();
    }

    pub(crate) fn torrent_osk_close(&mut self) {
        self.torrents.osk = false;
        self.sync_add_sheet();
    }

    pub(crate) fn torrent_pad_osk(&mut self) -> bool {
        if self.torrents.focus != FIELD || self.torrents.osk {
            return false;
        }
        self.torrent_field_tapped();
        true
    }

    pub(crate) fn torrent_field_tapped(&mut self) {
        self.torrents.focus = FIELD;
        self.torrents.osk = true;
        self.sync_add_sheet();
    }
}

pub(super) fn next_target(t: &Target) -> Option<Target> {
    let episode = t.wanted.episode + 1;
    if t.wanted.episode_count.is_some_and(|count| episode > count) {
        return None;
    }
    let wanted = Wanted {
        episode,
        absolute: t.wanted.absolute.map(|a| a + 1),
        ..t.wanted
    };
    Some(Target {
        wanted,
        ..t.clone()
    })
}

pub(super) fn move_focus(at: i32, key: Key) -> i32 {
    match (at, key) {
        (FIELD, Key::Down) => FILE,
        (FILE, Key::Up) => FIELD,
        (FILE, Key::Down) => PLAY,
        (CANCEL, Key::Up) => FILE,
        (CANCEL, Key::Right | Key::Down) => PLAY,
        (PLAY, Key::Up) => FILE,
        (PLAY, Key::Left) => CANCEL,
        (focus, _) => focus,
    }
}

pub(crate) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Overlay>();
    g.on_link_tapped(|| {
        with_app(App::torrent_field_tapped);
    });
    g.on_pick_file(|| {
        with_app(App::torrent_pick_file);
    });
    g.on_play_link(|| {
        with_app(App::torrent_play_link);
    });
    g.on_osk_typed(|text| {
        with_app(move |a| a.sheet_osk_typed(text.as_str()));
    });
    g.on_osk_close(|| {
        with_app(App::sheet_osk_close);
    });
    g.on_file_picked(|i| {
        with_app(move |a| a.files_picked(i as usize));
    });
    g.on_play_file(|| {
        with_app(App::torrent_play_chosen);
    });
    let b = ui.global::<Browse>();
    b.on_torrent_add(|| {
        with_app(App::open_add_sheet);
    });
    b.on_torrent_pause(|| {
        with_app(App::torrent_toggle_pause);
    });
    b.on_torrent_stop(|| {
        with_app(App::torrent_stop);
    });
    b.on_torrent_search(|| {
        with_app(|a| a.handle(crate::screen::Action::Search));
    });
    b.on_torrent_watch(|| {
        with_app(App::torrent_watch);
    });
    b.on_torrent_play_episode(|i| {
        with_app(move |a| a.torrent_play_row(i as usize));
    });
    b.on_torrent_episodes_seen(|i| {
        super::super::post(move |a| a.torrent_rows_seen(Some(i as usize), None));
    });
    b.on_torrent_history_seen(|i| {
        super::super::post(move |a| a.torrent_rows_seen(None, Some(i as usize)));
    });
    b.on_torrent_resume(|i| {
        with_app(move |a| a.torrent_resume(i as usize));
    });
}

pub(super) fn file_key(
    meta: &crate::meta::Meta,
    hash: &str,
    path: &str,
    file: usize,
    target: Option<&Target>,
) -> (MediaKey, i64) {
    if let Some(t) = target {
        return (MediaKey::al(t.show, t.wanted.episode), t.show);
    }
    if let Some(found) = meta.torrent_file_key(file_name(path)) {
        return found;
    }
    (watch_key(hash, file), 0)
}

pub(super) fn key_moves(
    meta: &crate::meta::Meta,
    files: Vec<(String, usize, String)>,
) -> Vec<(MediaKey, MediaKey)> {
    let mut moves = Vec::new();
    for (hash, index, path) in files {
        let Some((key, _)) = meta.torrent_file_key(file_name(&path)) else {
            continue;
        };
        let pair = (watch_key(&hash, index), key);
        if !moves.contains(&pair) {
            moves.push(pair);
        }
    }
    moves
}

pub(super) fn read_torrent_file(path: &std::path::Path) -> Option<(Vec<u8>, String)> {
    std::fs::metadata(path)
        .ok()
        .filter(|m| m.len() <= MAX_TORRENT_FILE)?;
    let link = Link::File(mio_torrent::library::read_torrent_file(path)?);
    let hash = link.info_hash()?;
    let Link::File(bytes) = link else {
        return None;
    };
    Some((bytes, hash))
}

#[cfg(test)]
mod pick_tests {
    use super::read_torrent_file;

    #[test]
    fn a_missing_or_foreign_file_is_not_a_torrent() {
        let dir = std::env::temp_dir().join(format!("mio-pick-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let text = dir.join("notes.torrent");
        std::fs::write(&text, b"not bencode").unwrap();
        assert!(read_torrent_file(&text).is_none());
        assert!(read_torrent_file(&dir.join("missing.torrent")).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
