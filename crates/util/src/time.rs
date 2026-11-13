use std::time::{SystemTime, UNIX_EPOCH};

const DAY: i64 = 86_400;

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn local_day(t: i64, offset: i64) -> i64 {
    (t + offset).div_euclid(DAY)
}

pub fn local_midnight(t: i64, offset: i64) -> i64 {
    local_day(t, offset) * DAY - offset
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_day_follows_the_offset() {
        assert_eq!(local_day(0, 0), 0);
        assert_eq!(local_day(DAY - 1, 0), 0);
        assert_eq!(local_day(DAY - 1, 3600), 1);
        assert_eq!(local_day(-1, 0), -1);
    }

    #[test]
    fn local_midnight_is_the_start_of_the_local_day() {
        let t = 5 * DAY + 4000;
        assert_eq!(local_midnight(t, 0), 5 * DAY);
        assert_eq!(local_midnight(t, 3600), 5 * DAY - 3600);
        assert_eq!(local_midnight(5 * DAY - 3600 + 10, 3600), 5 * DAY - 3600);
    }
}
