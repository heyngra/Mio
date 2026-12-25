pub const GB: u64 = 1024 * 2048;

pub fn step(max: u64) -> u64 {
    if max >= 8 * GB { GB } else { GB / 4 }
}

pub fn snap(sectors: u64, max: u64) -> u64 {
    let step = step(max);
    if sectors >= max && max < step {
        return max;
    }
    let snapped = (sectors + step / 2) / step * step;
    if snapped > max {
        max / step * step
    } else {
        snapped.max(GB / 4)
    }
}

pub fn gigabytes(sectors: u64) -> String {
    let text = format!("{:.3}", sectors as f64 / GB as f64);
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn typed_sectors(text: &str) -> Option<u64> {
    let gb: f64 = text.trim().replace(',', ".").parse().ok()?;
    (gb.is_finite() && (0.0..1e6).contains(&gb)).then(|| (gb * 1024.0).round() as u64 * 2048)
}

pub fn fit(sectors: u64, min: u64, max: u64) -> Option<u64> {
    let near = GB / 10;
    (sectors + near >= min && sectors <= max + near).then(|| sectors.clamp(min, max.max(min)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_sizes_are_exact_to_the_megabyte() {
        assert_eq!(typed_sectors("20"), Some(20 * GB));
        assert_eq!(typed_sectors(" 1,5 "), Some(GB * 3 / 2));
        assert_eq!(typed_sectors("0.25"), Some(GB / 4));
        assert_eq!(typed_sectors("12.345").unwrap() % 2048, 0);
        for bad in ["", "x", "-1", "NaN", "inf", "1e9"] {
            assert_eq!(typed_sectors(bad), None, "{bad}");
        }
        assert_eq!(gigabytes(20 * GB), "20");
        assert_eq!(gigabytes(GB / 4), "0.25");
        assert_eq!(gigabytes(GB * 3 / 2), "1.5");
        assert_eq!(snap(20 * GB + 5000, 27 * GB), 20 * GB);
        assert_eq!(snap(27 * GB, 27 * GB - 2048), 26 * GB);
        assert_eq!(snap(GB / 4, 27 * GB), GB / 4);
        assert_eq!(snap(GB, 2 * GB), GB);
    }

    #[test]
    fn a_size_typed_from_the_rounded_label_still_fits() {
        assert_eq!(fit(GB, GB / 4, 2 * GB), Some(GB));
        assert_eq!(fit(2 * GB + GB / 20, GB / 4, 2 * GB), Some(2 * GB));
        assert_eq!(fit(3 * GB, GB / 4, 2 * GB), None);
        assert_eq!(fit(0, GB / 4, 2 * GB), None);
    }
}
