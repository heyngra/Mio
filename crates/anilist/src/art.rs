use std::io::Cursor;

use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ImageFormat, ImageReader, Limits};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArtKind {
    Cover,
    Banner,
    Still,
    Icon,
    Slide,
}

impl ArtKind {
    fn max(self) -> (u32, u32) {
        match self {
            ArtKind::Cover => (320, 480),
            ArtKind::Banner => (1920, 640),
            ArtKind::Still => (480, 270),
            ArtKind::Icon => (96, 96),
            ArtKind::Slide => (1920, 1080),
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub alpha: bool,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}x{})", self.width, self.height)
    }
}

pub fn decode(bytes: &[u8], kind: ArtKind) -> Result<(Picture, Vec<u8>)> {
    let (picture, cached) = decode_inner(bytes, kind, true)?;
    Ok((picture, cached.unwrap_or_default()))
}

pub fn decode_picture(bytes: &[u8], kind: ArtKind) -> Result<Picture> {
    let (picture, _) = decode_inner(bytes, kind, false)?;
    Ok(picture)
}

pub(crate) fn estimated_decode_bytes(bytes: &[u8], kind: ArtKind) -> usize {
    if kind == ArtKind::Icon && is_svg(bytes) {
        let (w, h) = kind.max();
        return (w as usize) * (h as usize) * 4;
    }
    let Ok(reader) = ImageReader::new(Cursor::new(bytes)).with_guessed_format() else {
        return bytes.len().saturating_mul(4);
    };
    match reader.into_dimensions() {
        Ok((w, h)) => (w as usize)
            .saturating_mul(h as usize)
            .saturating_mul(4)
            .min(256 << 20),
        Err(_) => bytes.len().saturating_mul(4),
    }
}

fn decode_inner(
    bytes: &[u8],
    kind: ArtKind,
    encode_cache: bool,
) -> Result<(Picture, Option<Vec<u8>>)> {
    if kind == ArtKind::Icon && is_svg(bytes) {
        let cached = encode_cache.then(|| bytes.to_vec());
        return Ok((svg(bytes, kind.max())?, cached));
    }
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
    if kind == ArtKind::Icon {
        let rgba = image.into_rgba8();
        let cached = if encode_cache {
            Some(if !shrink && format == Some(ImageFormat::Png) {
                bytes.to_vec()
            } else {
                let mut out = Vec::new();
                rgba.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)?;
                out
            })
        } else {
            None
        };
        let picture = Picture {
            width: rgba.width(),
            height: rgba.height(),
            pixels: rgba.into_raw(),
            alpha: true,
        };
        return Ok((picture, cached));
    }
    let rgb = image.into_rgb8();
    let cached = if encode_cache {
        Some(if !shrink && format == Some(ImageFormat::Jpeg) {
            bytes.to_vec()
        } else {
            let mut out = Vec::new();
            JpegEncoder::new_with_quality(&mut out, 85).encode_image(&rgb)?;
            out
        })
    } else {
        None
    };
    let picture = Picture {
        width: rgb.width(),
        height: rgb.height(),
        pixels: rgb.into_raw(),
        alpha: false,
    };
    Ok((picture, cached))
}

fn is_svg(bytes: &[u8]) -> bool {
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    text.trim_ascii_start().starts_with(b"<")
}

const EMBEDDED_SIDE: u32 = 512;
const EMBEDDED_PIXELS: u64 = 4 * 512 * 512;
const SVG_BYTES: usize = 512 << 10;
const SVG_USES: usize = 64;

fn raster_size(data: &[u8]) -> Option<(u32, u32)> {
    ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()
        .filter(|r| r.format().is_some())
        .and_then(|r| r.into_dimensions().ok())
}

fn uses(bytes: &[u8]) -> usize {
    bytes
        .windows(4)
        .filter(|w| w[1..] == *b"use" && (w[0] == b'<' || w[0] == b':'))
        .count()
}

fn svg(bytes: &[u8], (max_w, max_h): (u32, u32)) -> Result<Picture> {
    anyhow::ensure!(bytes.len() <= SVG_BYTES, "the svg is too large");
    anyhow::ensure!(uses(bytes) <= SVG_USES, "the svg repeats too many parts");
    let fallback = resvg::usvg::ImageHrefResolver::default_data_resolver();
    let budget = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(EMBEDDED_PIXELS));
    let options = resvg::usvg::Options {
        image_href_resolver: resvg::usvg::ImageHrefResolver {
            resolve_data: Box::new(move |mime, data, options| {
                if mime == "image/svg+xml" {
                    return None;
                }
                let (w, h) = raster_size(&data)?;
                if w > EMBEDDED_SIDE || h > EMBEDDED_SIDE {
                    return None;
                }
                let pixels = u64::from(w) * u64::from(h);
                budget
                    .try_update(
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                        |left| left.checked_sub(pixels),
                    )
                    .ok()?;
                fallback(mime, data, options)
            }),
            resolve_string: Box::new(|_, _| None),
        },
        ..resvg::usvg::Options::default()
    };
    let tree = resvg::usvg::Tree::from_data(bytes, &options).context("decoding svg")?;
    let size = tree.size();
    let scale = (max_w as f32 / size.width()).min(max_h as f32 / size.height());
    let width = (size.width() * scale).round().max(1.0) as u32;
    let height = (size.height() * scale).round().max(1.0) as u32;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height).context("sizing svg")?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let pixels = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    Ok(Picture {
        width,
        height,
        pixels,
        alpha: true,
    })
}

pub fn inline(url: &str) -> Option<Vec<u8>> {
    if url.starts_with("http://") || url.starts_with("https://") {
        return None;
    }
    if is_svg(url.as_bytes()) {
        return Some(url.as_bytes().to_vec());
    }
    let data = match url.strip_prefix("data:") {
        Some(rest) => {
            let (header, data) = rest.split_once(',')?;
            if !header.ends_with(";base64") {
                return Some(percent_encoding::percent_decode_str(data).collect());
            }
            data
        }
        None => url,
    };
    let data: String = data.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    STANDARD_NO_PAD.decode(data.trim_end_matches('=')).ok()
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

    fn transparent_png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 0]));
        let mut out = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    const CIRCLE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 10"><circle cx="5" cy="5" r="5" fill="#ff0000"/></svg>"##;

    #[test]
    fn big_pictures_shrink_to_their_kind_and_cache_as_jpeg() {
        let (picture, cached) = decode(&png(1280, 720), ArtKind::Still).unwrap();
        assert_eq!((picture.width, picture.height), (480, 270));
        assert_eq!(picture.pixels.len(), 480 * 270 * 3);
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
    fn icons_keep_their_transparency_and_shrink() {
        let (picture, cached) = decode(&transparent_png(256, 128), ArtKind::Icon).unwrap();
        assert!(picture.alpha);
        assert_eq!((picture.width, picture.height), (96, 48));
        assert_eq!(picture.pixels.len(), 96 * 48 * 4);
        assert_eq!(picture.pixels[3], 0);
        assert_eq!(image::guess_format(&cached).unwrap(), ImageFormat::Png);
    }

    #[test]
    fn inline_icons_are_data_uris_bare_base64_or_svg_text() {
        let png = transparent_png(2, 2);
        let encoded = base64::engine::general_purpose::STANDARD.encode(&png);
        assert_eq!(
            inline(&format!("data:image/png;base64,{encoded}")),
            Some(png.clone())
        );
        assert_eq!(inline(&encoded), Some(png));
        assert_eq!(inline("https://example.org/icon.png"), None);
        assert_eq!(
            inline("data:image/svg+xml,%3Csvg%2F%3E"),
            Some(b"<svg/>".to_vec())
        );
        assert_eq!(
            inline("data:image/svg+xml;utf8,<svg/>"),
            Some(b"<svg/>".to_vec())
        );
        assert_eq!(inline("<svg/>"), Some(b"<svg/>".to_vec()));
    }

    #[test]
    fn svg_icons_are_drawn_to_fit_with_transparency() {
        let (picture, cached) = decode(CIRCLE.as_bytes(), ArtKind::Icon).unwrap();
        assert!(picture.alpha);
        assert_eq!((picture.width, picture.height), (96, 48));
        let at = |x: u32, y: u32| {
            let i = ((y * picture.width + x) * 4) as usize;
            picture.pixels[i..i + 4].to_vec()
        };
        assert_eq!(at(24, 24), [255, 0, 0, 255]);
        assert_eq!(at(80, 24)[3], 0);
        assert_eq!(cached, CIRCLE.as_bytes());
        assert!(decode(CIRCLE.as_bytes(), ArtKind::Cover).is_err());
    }

    #[test]
    fn svg_icons_cannot_read_local_files() {
        let path = std::env::temp_dir().join("mio-svg-href.png");
        std::fs::write(&path, png(4, 4)).unwrap();
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 4 4"><image width="4" height="4" xlink:href="{}"/></svg>"#,
            path.display()
        );
        let (picture, _) = decode(svg.as_bytes(), ArtKind::Icon).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(picture.pixels.chunks(4).all(|p| p[3] == 0));
    }

    #[test]
    fn svg_icons_skip_embedded_images_that_are_too_big() {
        let embed = |bytes: Vec<u8>| {
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 4 4"><image width="4" height="4" preserveAspectRatio="none" xlink:href="data:image/png;base64,{data}"/></svg>"#
            )
        };
        let (small, _) = decode(embed(png(4, 4)).as_bytes(), ArtKind::Icon).unwrap();
        assert!(small.pixels.chunks(4).any(|p| p[3] != 0));
        let (big, _) = decode(embed(png(600, 1)).as_bytes(), ArtKind::Icon).unwrap();
        assert!(big.pixels.chunks(4).all(|p| p[3] == 0));
    }

    #[test]
    fn svg_icons_with_many_repeats_are_refused() {
        let data = base64::engine::general_purpose::STANDARD.encode(png(512, 512));
        let repeats = "<use href=\"#i\"/>".repeat(65);
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4"><defs><image id="i" width="4" height="4" href="data:image/png;base64,{data}"/></defs>{repeats}</svg>"#
        );
        assert!(decode(svg.as_bytes(), ArtKind::Icon).is_err());
        let few = svg.replacen(&"<use href=\"#i\"/>".repeat(60), "", 1);
        assert!(decode(few.as_bytes(), ArtKind::Icon).is_ok());
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(decode(b"not an image", ArtKind::Cover).is_err());
    }
}
