use std::path::{Path, PathBuf};

use super::super::picker::Pick;
use super::super::{App, post};
use super::add::read_torrent_file;
use crate::overlays::{Kind, Toast};
use mio_core::library::torrent_source;
use mio_core::media::MediaKey;
use mio_torrent::Link;
use mio_torrent::library::{Source, magnets, resolve};

const MAX_MAGNET_LIST: u64 = 64 << 10;

enum Opened {
    Link(Link),
    Magnets(Vec<(String, String)>),
}

fn read_source(path: &Path) -> Option<Opened> {
    let magnet_list = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("magnet"));
    if !magnet_list {
        return read_torrent_file(path).map(|(bytes, _)| Opened::Link(Link::File(bytes)));
    }
    std::fs::metadata(path)
        .ok()
        .filter(|m| m.len() <= MAX_MAGNET_LIST)?;
    let text = std::fs::read(path).ok()?;
    let mut found = magnets(&String::from_utf8_lossy(&text));
    match found.len() {
        0 => None,
        1 => Link::parse(&found.remove(0).1).map(Opened::Link),
        _ => Some(Opened::Magnets(found)),
    }
}

impl App {
    pub(crate) fn play_torrent_file(&mut self, path: PathBuf) {
        std::thread::spawn(move || {
            let opened = read_source(&path);
            post(move |app| app.torrent_file_opened(opened));
        });
    }

    fn torrent_file_opened(&mut self, opened: Option<Opened>) {
        match opened {
            None => self.push_toast(Toast::new(
                Kind::Warn,
                "magnet",
                "Could not read this torrent file",
            )),
            Some(Opened::Link(link)) => self.torrent_autoplay_link(link),
            Some(Opened::Magnets(found)) => {
                let names = found.iter().map(|(name, _)| name.clone()).collect();
                self.torrents.magnets = found.into_iter().map(|(_, m)| m).collect();
                self.open_picker(Pick::TorrentMagnet, "Magnet links", names, 0);
            }
        }
    }

    pub(in super::super) fn torrent_magnet_picked(&mut self, index: usize) {
        let magnets = std::mem::take(&mut self.torrents.magnets);
        if let Some(link) = magnets.get(index).and_then(|m| Link::parse(m)) {
            self.torrent_autoplay_link(link);
        }
    }

    fn torrent_autoplay_link(&mut self, link: Link) {
        let engine = self.torrent_engine();
        self.torrents.reset_sheet();
        self.torrents.hash = link.info_hash();
        self.torrents.link = Some(link.clone());
        self.torrents.waiting = true;
        let token = self.torrents.token.current();
        self.torrents.autoplay = Some(token);
        let handle = engine.open(link, move |result| {
            post(move |app| app.torrent_meta(token, result));
        });
        self.torrents.resolving = Some(handle);
        self.push_toast(Toast::new(Kind::Info, "magnet", "Opening torrent").key("torrent-open"));
    }

    pub(crate) fn play_library_torrent(&mut self, path: PathBuf) {
        let stream = self.torrents.stream;
        std::thread::spawn(move || {
            let source = resolve(&path);
            post(move |app| {
                if app.torrents.stream == stream {
                    app.library_torrent_read(path, source);
                }
            });
        });
    }

    fn library_torrent_read(&mut self, path: PathBuf, source: Option<Source>) {
        match source {
            None => self.push_toast(Toast::new(
                Kind::Warn,
                "magnet",
                "Could not read this torrent file",
            )),
            Some(Source::Magnet(magnet)) => {
                self.open_add_sheet();
                self.torrents.text = magnet;
                self.add_text_changed();
            }
            Some(Source::File {
                bytes,
                listing,
                index,
            }) => {
                let Some(dir) = torrent_source(&path) else {
                    return;
                };
                let keys = listing
                    .files
                    .iter()
                    .map(|f| (f.index, MediaKey::from_path(&dir.join(&f.path))))
                    .collect();
                let engine = self.torrent_engine();
                let link = Link::File(bytes);
                self.torrents.reset_sheet();
                self.torrents.library = Some((listing.info_hash.clone(), keys));
                self.torrents.link = Some(link.clone());
                self.torrents.hash = Some(listing.info_hash);
                self.torrents.waiting = true;
                let token = self.torrents.token.current();
                self.torrents.reopen = Some((token, index));
                let handle = engine.open(link, move |result| {
                    post(move |app| app.torrent_meta(token, result));
                });
                self.torrents.resolving = Some(handle);
                self.push_toast(
                    Toast::new(Kind::Info, "magnet", "Opening torrent").key("torrent-open"),
                );
            }
        }
    }

    pub(super) fn library_key(&self, hash: &str, file: usize) -> Option<MediaKey> {
        let (listed, keys) = self.torrents.library.as_ref()?;
        if listed != hash {
            return None;
        }
        keys.iter()
            .find(|(index, _)| *index == file)
            .map(|(_, key)| key.clone())
    }
}
