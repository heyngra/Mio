const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

pub fn human_size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn human_rate(bytes_per_second: u64) -> String {
    let mb = bytes_per_second as f64 / 1_000_000.0;
    if mb >= 1.0 {
        format!("{mb:.1} MB/s")
    } else {
        format!("{} kB/s", (bytes_per_second / 1000).max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_use_decimal_units() {
        assert_eq!(human_rate(8_400_000), "8.4 MB/s");
        assert_eq!(human_rate(250_000), "250 kB/s");
        assert_eq!(human_rate(0), "1 kB/s");
    }

    #[test]
    fn sizes_use_binary_units_and_one_decimal() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(12), "12 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(5 * 1024 * 1024 * 1024), "5.0 GB");
        assert_eq!(human_size(1536 * 1024 * 1024), "1.5 GB");
        assert_eq!(human_size(3 * 1024 * 1024 * 1024 * 1024), "3.0 TB");
        assert_eq!(human_size(u64::MAX), "16777216.0 TB");
    }
}
