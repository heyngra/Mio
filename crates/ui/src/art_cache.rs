use std::collections::{HashMap, HashSet};
use std::time::Instant;

use mio_anilist::{ArtKind, Picture};
use slint::{Image, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer};

use crate::meta::{ART_BUDGET, ART_IN_VIEW};

const MAX_FAILED_KEYS: usize = 2048;

#[derive(Default)]
pub(crate) struct ArtCache {
    pub(crate) images: HashMap<(String, ArtKind), (Image, usize, Instant)>,
    pub(crate) bytes: usize,
    pub(crate) wanted: HashSet<(String, ArtKind)>,
    pub(crate) failed: HashMap<(String, ArtKind), (Instant, bool)>,
}

impl ArtCache {
    pub(crate) fn arrived(
        &mut self,
        key: (String, ArtKind),
        picture: Option<Picture>,
        missing: bool,
    ) -> bool {
        self.wanted.remove(&key);
        let now = Instant::now();
        let Some(picture) = picture else {
            if self.failed.len() >= MAX_FAILED_KEYS {
                self.failed.retain(|_, (at, _)| {
                    now.duration_since(*at) < std::time::Duration::from_secs(3600)
                });
                if self.failed.len() >= MAX_FAILED_KEYS {
                    self.failed.clear();
                }
            }
            self.failed.insert(key, (now, missing));
            return false;
        };
        let size = picture.pixels.len();
        let image = if picture.alpha {
            Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                &picture.pixels,
                picture.width,
                picture.height,
            ))
        } else {
            Image::from_rgb8(SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(
                &picture.pixels,
                picture.width,
                picture.height,
            ))
        };
        if let Some((_, old, _)) = self.images.insert(key, (image, size, now)) {
            self.bytes -= old;
        }
        self.bytes += size;
        self.trim(now);
        true
    }

    pub(crate) fn trim(&mut self, now: Instant) {
        if self.bytes <= ART_BUDGET {
            return;
        }
        let mut victims: Vec<(Instant, (String, ArtKind))> = self
            .images
            .iter()
            .filter(|(_, (_, _, used))| now.duration_since(*used) > ART_IN_VIEW)
            .map(|(key, (_, _, used))| (*used, key.clone()))
            .collect();
        victims.sort_unstable_by_key(|(used, _)| *used);
        for (_, key) in victims {
            if self.bytes <= ART_BUDGET {
                break;
            }
            if let Some((_, size, _)) = self.images.remove(&key) {
                self.bytes -= size;
            }
        }
    }
}
