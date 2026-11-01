use std::io::Cursor;

use anyhow::{Context, Result};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ImageFormat, ImageReader, Limits};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArtKind {
    Cover,
    Banner,
    Still,
}

impl ArtKind {
    fn max(self) -> (u32, u32) {
        match self {
            ArtKind::Cover => (320, 480),
            ArtKind::Banner => (1920, 640),
            ArtKind::Still => (480, 270),
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}x{})", self.width, self.height)
    }
}

pub fn decode(bytes: &[u8], kind: ArtKind) -> Result<(Picture, Vec<u8>)> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let format = reader.format();
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(256 << 20);
    reader.limits(limits);
    let image = reader.decode().context("decoding artwork")?;
    let (max_w, max_h) = kind.max();
    let shrink = image.width() > max_w || image.height() > max_h;
    let image = if shrink {
        image.resize(max_w, max_h, FilterType::Triangle)
    } else {
        image
    };
    let rgb = image.into_rgb8();
    let cached = if !shrink && format == Some(ImageFormat::Jpeg) {
        bytes.to_vec()
    } else {
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 85).encode_image(&rgb)?;
        out
    };
    let picture = Picture {
        width: rgb.width(),
        height: rgb.height(),
        rgb: rgb.into_raw(),
    };
    Ok((picture, cached))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = RgbImage::from_pixel(width, height, Rgb([200, 30, 90]));
        let mut out = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn big_pictures_shrink_to_their_kind_and_cache_as_jpeg() {
        let (picture, cached) = decode(&png(1280, 720), ArtKind::Still).unwrap();
        assert_eq!((picture.width, picture.height), (480, 270));
        assert_eq!(picture.rgb.len(), 480 * 270 * 3);
        assert_eq!(image::guess_format(&cached).unwrap(), ImageFormat::Jpeg);
        let (again, _) = decode(&cached, ArtKind::Still).unwrap();
        assert_eq!((again.width, again.height), (480, 270));
    }

    #[test]
    fn small_pictures_keep_their_size() {
        let (picture, _) = decode(&png(230, 326), ArtKind::Cover).unwrap();
        assert_eq!((picture.width, picture.height), (230, 326));
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(decode(b"not an image", ArtKind::Cover).is_err());
    }
}
