pub fn colors(key: &str) -> (u32, u32) {
    let hue = hash(key) % 360;
    (
        hsl(hue as f32, 0.45, 0.34),
        hsl(((hue + 38) % 360) as f32, 0.55, 0.18),
    )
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
