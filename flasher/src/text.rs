const MIB: f64 = 1024.0 * 1024.0;

pub fn binary(bytes: u64) -> String {
    let mib = bytes as f64 / MIB;
    if mib >= 1024.0 {
        format!("{:.1} GB", mib / 1024.0)
    } else {
        format!("{} MB", mib.round() as u64)
    }
}

pub fn marketed(bytes: u64) -> String {
    let gb = bytes as f64 / 1e9;
    if gb >= 1.0 {
        format!("{} GB", gb.round() as u64)
    } else {
        format!("{} MB", (bytes as f64 / 1e6).round() as u64)
    }
}

pub fn date(iso: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = iso.get(..10).unwrap_or("").split('-');
    let (_, Some(month), Some(day)) = (parts.next(), parts.next(), parts.next()) else {
        return String::new();
    };
    let (Ok(month), Ok(day)) = (month.parse::<usize>(), day.parse::<u32>()) else {
        return String::new();
    };
    match MONTHS.get(month.wrapping_sub(1)) {
        Some(name) => format!("{day} {name}"),
        None => String::new(),
    }
}

pub fn duration(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub fn rate(bytes_per_second: f64) -> String {
    let mb = bytes_per_second / 1e6;
    if mb >= 100.0 {
        format!("{mb:.0} MB/s")
    } else {
        format!("{mb:.1} MB/s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_match_the_mockups() {
        assert_eq!(binary(32_000_000_000), "29.8 GB");
        assert_eq!(binary(412 * 1024 * 1024), "412 MB");
        assert_eq!(marketed(32_000_000_000), "32 GB");
        assert_eq!(marketed(31_914_983_424), "32 GB");
        assert_eq!(marketed(500_000_000), "500 MB");
    }

    #[test]
    fn dates_and_durations() {
        assert_eq!(date("2026-11-20T12:00:00Z"), "20 Nov");
        assert_eq!(date("2026-01-02"), "2 Jan");
        assert_eq!(date("bad"), "");
        assert_eq!(duration(12.4), "0:12");
        assert_eq!(duration(3725.0), "1:02:05");
        assert_eq!(rate(18_200_000.0), "18.2 MB/s");
        assert_eq!(rate(142_000_000.0), "142 MB/s");
    }
}
