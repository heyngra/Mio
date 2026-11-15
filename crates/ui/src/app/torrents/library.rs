use std::path::PathBuf;

use super::super::{App, post};
use crate::overlays::{Kind, Toast};
use mio_core::library::torrent_source;
use mio_core::media::MediaKey;
use mio_torrent::Link;
use mio_torrent::library::{Source, resolve};

impl App {
    pub(crate) fn play_library_torrent(&mut self, path: PathBuf) {
        std::thread::spawn(move || {
            let source = resolve(&path);
            post(move |app| app.library_torrent_read(path, source));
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
