use std::collections::{HashMap, HashSet};
use std::time::Instant;

use mio_anilist::{ArtKind, Picture};
use slint::{Image, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer};

use crate::meta::{ART_BUDGET, ART_IN_VIEW};

#[derive(Default)]
pub(crate) struct ArtCache {
    pub(crate) images: HashMap<(String, ArtKind), (Image, usize, Instant)>,
    pub(crate) bytes: usize,
    pub(crate) wanted: HashSet<(String, ArtKind)>,
    pub(crate) failed: HashMap<(String, ArtKind), Option<Instant>>,
}

impl ArtCache {
    pub(crate) fn arrived(
        &mut self,
        key: (String, ArtKind),
        picture: Option<Picture>,
        missing: bool,
    ) -> bool {
        self.wanted.remove(&key);
        let Some(picture) = picture else {
            self.failed.insert(key, (!missing).then(Instant::now));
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
        let now = Instant::now();
        if let Some((_, old, _)) = self.images.insert(key, (image, size, now)) {
            self.bytes -= old;
        }
        self.bytes += size;
        while self.bytes > ART_BUDGET {
            let Some(oldest) = self
                .images
                .iter()
                .filter(|(_, (_, _, used))| now.duration_since(*used) > ART_IN_VIEW)
                .min_by_key(|(_, (_, _, used))| *used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some((_, size, _)) = self.images.remove(&oldest) {
                self.bytes -= size;
            }
        }
        true
    }
}
