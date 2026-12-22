pub fn colors(key: &str) -> (u32, u32) {
    let hue = hash(key) % 360;
    (
        hsl(hue as f32, 0.45, 0.34),
        hsl(((hue + 38) % 360) as f32, 0.55, 0.18),
    )
}

const GRID: (usize, usize) = (12, 7);
const BACKDROP: (usize, usize) = (192, 108);
const SOFTEN: usize = 10;

pub fn backdrop(image: &slint::Image) -> slint::Image {
    let Some(source) = image.to_rgba8() else {
        return slint::Image::default();
    };
    let (w, h) = (source.width() as usize, source.height() as usize);
    if w < GRID.0 || h < GRID.1 {
        return slint::Image::default();
    }
    let crop_h = (w * BACKDROP.1 / BACKDROP.0).min(h);
    let crop_w = (crop_h * BACKDROP.0 / BACKDROP.1).min(w);
    let (left, top) = ((w - crop_w) / 2, (h - crop_h) / 3);
    let mut grid = [[0.0f32; 3]; GRID.0 * GRID.1];
    for (i, cell) in grid.iter_mut().enumerate() {
        let (gx, gy) = (i % GRID.0, i / GRID.0);
        let columns = left + gx * crop_w / GRID.0..left + (gx + 1) * crop_w / GRID.0;
        let rows = top + gy * crop_h / GRID.1..top + (gy + 1) * crop_h / GRID.1;
        let count = (columns.len() * rows.len()).max(1) as f32;
        for y in rows {
            for x in columns.clone() {
                let p = source.as_slice()[y * w + x];
                cell[0] += f32::from(p.r) / count;
                cell[1] += f32::from(p.g) / count;
                cell[2] += f32::from(p.b) / count;
            }
        }
    }
    let at = |out: usize, size: usize, cells: usize| {
        let place =
            ((out as f32 + 0.5) * cells as f32 / size as f32 - 0.5).clamp(0.0, (cells - 1) as f32);
        let low = place as usize;
        (low, (low + 1).min(cells - 1), place - low as f32)
    };
    let (bw, bh) = BACKDROP;
    let mut pixels = vec![[0.0f32; 3]; bw * bh];
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let (x0, x1, fx) = at(i % bw, bw, GRID.0);
        let (y0, y1, fy) = at(i / bw, bh, GRID.1);
        for c in 0..3 {
            let top = grid[y0 * GRID.0 + x0][c] * (1.0 - fx) + grid[y0 * GRID.0 + x1][c] * fx;
            let low = grid[y1 * GRID.0 + x0][c] * (1.0 - fx) + grid[y1 * GRID.0 + x1][c] * fx;
            pixel[c] = top * (1.0 - fy) + low * fy;
        }
    }
    for (step, length) in [(1, bw), (bw, bh), (1, bw), (bw, bh)] {
        let before = pixels.clone();
        for (i, pixel) in pixels.iter_mut().enumerate() {
            let along = i / step % length;
            let start = i - along * step;
            let near = along.saturating_sub(SOFTEN)..(along + SOFTEN + 1).min(length);
            let count = near.len() as f32;
            let mut sum = [0.0f32; 3];
            for n in near {
                for c in 0..3 {
                    sum[c] += before[start + n * step][c];
                }
            }
            *pixel = sum.map(|v| v / count);
        }
    }
    let mut out = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(bw as u32, bh as u32);
    for (to, from) in out.make_mut_slice().iter_mut().zip(&pixels) {
        let [r, g, b] = from.map(|v| v.round().clamp(0.0, 255.0) as u8);
        *to = slint::Rgb8Pixel { r, g, b };
    }
    slint::Image::from_rgb8(out)
}

pub fn color(rgb: u32) -> slint::Color {
    slint::Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

pub fn initials(title: &str) -> String {
    let mut words = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty());
    let first = words.next().and_then(|w| w.chars().next());
    let second = words.next().and_then(|w| w.chars().next());
    first
        .into_iter()
        .chain(second)
        .flat_map(char::to_uppercase)
        .collect()
}

fn hash(text: &str) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for b in text.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn hsl(h: f32, s: f32, l: f32) -> u32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h as u32 / 60 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let byte = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    byte(r) << 16 | byte(g) << 8 | byte(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backdrop_is_a_small_soft_copy_of_the_picture() {
        let mut poster = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(230, 326);
        poster.make_mut_slice().fill(slint::Rgb8Pixel {
            r: 200,
            g: 40,
            b: 10,
        });
        let soft = backdrop(&slint::Image::from_rgb8(poster))
            .to_rgb8()
            .unwrap();
        assert_eq!((soft.width(), soft.height()), (192, 108));
        assert!(
            soft.as_slice()
                .iter()
                .all(|p| (p.r, p.g, p.b) == (200, 40, 10))
        );
        assert_eq!(backdrop(&slint::Image::default()).size().width, 0);
    }

    #[test]
    fn the_same_title_always_gets_the_same_colors() {
        assert_eq!(colors("Frieren"), colors("Frieren"));
        assert_ne!(colors("Frieren"), colors("Bebop"));
    }

    #[test]
    fn initials_take_the_first_two_words() {
        assert_eq!(initials("Sousou no Frieren"), "SN");
        assert_eq!(initials("bocchi"), "B");
        assert_eq!(initials("[GRP] x"), "GX");
        assert_eq!(initials(""), "");
    }

    #[test]
    fn hsl_hits_the_primaries() {
        assert_eq!(hsl(0.0, 1.0, 0.5), 0xff0000);
        assert_eq!(hsl(120.0, 1.0, 0.5), 0x00ff00);
        assert_eq!(hsl(240.0, 1.0, 0.5), 0x0000ff);
    }
}
