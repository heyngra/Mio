const DAY: i64 = 86_400;

pub trait Offset: Copy {
    fn at(self, t: i64) -> i64;
}

impl Offset for i64 {
    fn at(self, _t: i64) -> i64 {
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Local;

impl Offset for Local {
    fn at(self, t: i64) -> i64 {
        mio_system::timezone::offset_minutes_at(t) * 60
    }
}

pub fn local_offset() -> Local {
    Local
}
const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const WEEKDAY_NAMES: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub fn day_of(t: i64, offset: impl Offset) -> i64 {
    mio_util::time::local_day(t, offset.at(t))
}

pub fn weekday(day: i64) -> usize {
    (day + 3).rem_euclid(7) as usize
}

pub fn monday_of(day: i64) -> i64 {
    day - weekday(day) as i64
}

pub fn start_of(day: i64, offset: impl Offset) -> i64 {
    let guess = day * DAY - offset.at(day * DAY);
    day * DAY - offset.at(guess)
}

pub fn civil(day: i64) -> (i64, u32, u32) {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

pub fn day_label(day: i64) -> String {
    format!("{} {}", WEEKDAYS[weekday(day)], civil(day).2)
}

pub fn date_label(day: i64) -> String {
    let (_, month, date) = civil(day);
    format!(
        "{}, {date} {}",
        WEEKDAY_NAMES[weekday(day)],
        MONTH_NAMES[month as usize - 1]
    )
}

pub fn iso_week(day: i64) -> u32 {
    let thursday = monday_of(day) + 3;
    let (year, _, _) = civil(thursday);
    let jan1 = days_from_civil(year, 1, 1);
    ((thursday - jan1) / 7 + 1) as u32
}

pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn season_of(day: i64) -> (&'static str, i64) {
    let (y, m, _) = civil(day);
    let season = match m {
        1..=3 => "WINTER",
        4..=6 => "SPRING",
        7..=9 => "SUMMER",
        _ => "FALL",
    };
    (season, y)
}

pub fn shift_season(season: &str, year: i64, steps: i64) -> (&'static str, i64) {
    const ORDER: [&str; 4] = ["WINTER", "SPRING", "SUMMER", "FALL"];
    let index = ORDER.iter().position(|s| *s == season).unwrap_or(0) as i64 + year * 4 + steps;
    (ORDER[index.rem_euclid(4) as usize], index.div_euclid(4))
}

pub fn season_label(season: &str, year: i64) -> String {
    let mut name = season.to_lowercase();
    if let Some(first) = name.get(..1) {
        name.replace_range(..1, &first.to_uppercase());
    }
    format!("{name} {year}")
}

pub fn time_label(t: i64, offset: impl Offset) -> String {
    let secs = (t + offset.at(t)).rem_euclid(DAY);
    crate::fmt::clock((secs / 3600) as u32, (secs / 60 % 60) as u32)
}

pub fn airs_label(at: i64, now: i64, offset: impl Offset) -> String {
    let days = day_of(at, offset) - day_of(now, offset);
    if at <= now {
        let hours = (now - at) / 3600;
        return match days {
            0 if hours < 1 => "aired just now".to_string(),
            0 => format!("aired {hours} h ago"),
            -1 => "aired yesterday".to_string(),
            d => format!("aired {} days ago", -d),
        };
    }
    match days {
        0 => format!("today {}", time_label(at, offset)),
        1 => format!("tomorrow {}", time_label(at, offset)),
        d if d < 7 => format!(
            "{} {}",
            WEEKDAYS[weekday(day_of(at, offset))],
            time_label(at, offset)
        ),
        d => format!("in {d} days"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_793_188_800;

    #[derive(Clone, Copy)]
    struct Switch(i64);

    impl Offset for Switch {
        fn at(self, t: i64) -> i64 {
            if t >= self.0 { 3600 } else { 7200 }
        }
    }

    #[test]
    fn each_time_uses_its_own_offset_across_a_clock_change() {
        let zone = Switch(NOW + DAY);
        assert_eq!(time_label(NOW, zone), time_label(NOW, 7200));
        let later = NOW + 3 * DAY;
        assert_eq!(time_label(later, zone), time_label(later, 3600));
        assert_ne!(time_label(later, zone), time_label(later, 7200));
        let day = day_of(later, zone);
        assert_eq!(start_of(day, zone), day * DAY - 3600);
    }

    #[test]
    fn days_weeks_and_dates() {
        let day = day_of(NOW, 0);
        assert_eq!(civil(day), (2026, 10, 28));
        assert_eq!(weekday(day), 2);
        assert_eq!(civil(monday_of(day)), (2026, 10, 26));
        assert_eq!(day_label(monday_of(day)), "Mon 26");
        assert_eq!(date_label(monday_of(day)), "Monday, 26 October");
        assert_eq!(date_label(days_from_civil(2027, 1, 3)), "Sunday, 3 January");
        assert_eq!(iso_week(day), 44);
        assert_eq!(iso_week(days_from_civil(2027, 1, 1)), 53);
        assert_eq!(days_from_civil(2026, 10, 28), day);
        assert_eq!(start_of(day, 3600), day * 86_400 - 3600);
    }

    #[test]
    fn the_local_offset_moves_the_day() {
        let late = NOW + 11 * 3600 + 30 * 60;
        assert_eq!(day_of(late, 0), day_of(NOW, 0));
        assert_eq!(day_of(late, 3600), day_of(NOW, 0) + 1);
        assert_eq!(time_label(late, 3600), "00:30");
    }

    #[test]
    fn seasons() {
        let day = day_of(NOW, 0);
        assert_eq!(season_of(day), ("FALL", 2026));
        assert_eq!(shift_season("FALL", 2026, 1), ("WINTER", 2027));
        assert_eq!(shift_season("WINTER", 2027, -1), ("FALL", 2026));
        assert_eq!(season_label("FALL", 2026), "Fall 2026");
    }

    #[test]
    fn airing_labels() {
        assert_eq!(airs_label(NOW + 2 * 3600, NOW, 0), "today 14:00");
        assert_eq!(airs_label(NOW + 86_400, NOW, 0), "tomorrow 12:00");
        assert_eq!(airs_label(NOW + 3 * 86_400, NOW, 0), "Sat 12:00");
        assert_eq!(airs_label(NOW + 9 * 86_400, NOW, 0), "in 9 days");
        assert_eq!(airs_label(NOW - 2 * 3600, NOW, 0), "aired 2 h ago");
        assert_eq!(airs_label(NOW - 86_400, NOW, 0), "aired yesterday");
    }
}
