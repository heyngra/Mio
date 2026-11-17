use mio_anilist::ArtKind;
use mio_store::WatchRecord;
use slint::Image;

use super::{App, HISTORY_LIMIT};

impl App {
    pub(super) fn sub_still(&self) -> Image {
        let mut chosen = self.choices.sub_still.borrow_mut();
        if chosen.is_none() {
            *chosen = self.pick_sub_still();
        }
        chosen
            .as_ref()
            .and_then(Option::as_deref)
            .map_or_else(Image::default, |url| {
                self.meta.data.image(url, ArtKind::Still)
            })
    }

    fn pick_sub_still(&self) -> Option<Option<String>> {
        let history = self.store.history(HISTORY_LIMIT).unwrap_or_default();
        let mut urls: Vec<String> = Vec::new();
        for url in history.iter().filter_map(|r| self.record_still(r)) {
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
        if urls.is_empty() {
            return None;
        }
        shuffle(&mut urls);
        Some(
            urls.into_iter()
                .find(|url| mio_anilist::art_cached(&*self.store, url, ArtKind::Still)),
        )
    }

    fn record_still(&self, record: &WatchRecord) -> Option<String> {
        let info = match record.key.parse_al() {
            Some((id, number)) => self.meta.data.by_id(id)?.episode(number),
            None => self.library.series.iter().find_map(|series| {
                let episode = series
                    .episodes
                    .iter()
                    .find(|e| e.file.is_key(&record.key))?;
                self.meta.data.episode(series, episode)?.1
            }),
        }?;
        Some(info.image.clone()).filter(|url| !url.is_empty())
    }
}

fn shuffle<T>(items: &mut [T]) {
    let Ok(bytes) = mio_util::random::random_bytes(items.len() * 4) else {
        return;
    };
    for i in (1..items.len()).rev() {
        let at = i * 4;
        let r = u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        items.swap(i, r as usize % (i + 1));
    }
}
