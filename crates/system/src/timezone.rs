#[derive(Debug, Clone, PartialEq)]
pub struct Zone {
    pub name: String,
    pub place: String,
    pub at: Option<(f32, f32)>,
}

impl Zone {
    pub fn city(&self) -> String {
        self.name
            .rsplit('/')
            .next()
            .unwrap_or(&self.name)
            .replace('_', " ")
    }
}

fn parse_coordinates(text: &str) -> Option<(f32, f32)> {
    let split = text[1..].find(['+', '-'])? + 1;
    let (lat, lon) = text.split_at(split);
    let degrees = |part: &str, width: usize| -> Option<f32> {
        let sign = if part.starts_with('-') { -1.0 } else { 1.0 };
        let digits = &part[1..];
        let d: f32 = digits.get(..width)?.parse().ok()?;
        let m: f32 = digits.get(width..width + 2)?.parse().ok()?;
        let s: f32 = digits
            .get(width + 2..width + 4)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.0);
        Some(sign * (d + m / 60.0 + s / 3600.0))
    };
    Some((degrees(lat, 2)?, degrees(lon, 3)?))
}

fn parse_zone_lines(text: &str, countries: &str) -> Vec<Zone> {
    let country = |code: &str| {
        countries
            .lines()
            .find_map(|l| l.strip_prefix(code)?.strip_prefix('\t'))
            .unwrap_or(code)
            .to_string()
    };
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let countries = parts.next()?;
            let at = parse_coordinates(parts.next()?);
            let name = parts.next()?.trim();
            let comment = parts.next().unwrap_or("").trim();
            let place = if comment.is_empty() {
                countries
                    .split(',')
                    .map(country)
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                comment.to_string()
            };
            Some(Zone {
                name: name.to_string(),
                place,
                at,
            })
        })
        .collect()
}

pub fn parse_zones(text: &str, countries: &str) -> Vec<Zone> {
    parse_all_zones(text, "", countries)
}

pub fn parse_all_zones(primary: &str, extra: &str, countries: &str) -> Vec<Zone> {
    let mut zones = parse_zone_lines(primary, countries);
    let mut seen: std::collections::HashSet<String> =
        zones.iter().map(|z| z.name.clone()).collect();
    for zone in parse_zone_lines(extra, countries) {
        if seen.insert(zone.name.clone()) {
            zones.push(zone);
        }
    }
    if !seen.contains("UTC") {
        zones.push(Zone {
            name: "UTC".into(),
            place: "Coordinated Universal Time".into(),
            at: None,
        });
    }
    zones.sort_by(|a, b| {
        let lon = |z: &Zone| z.at.map_or(f32::MIN, |(_, lon)| lon);
        lon(a).total_cmp(&lon(b)).then_with(|| a.name.cmp(&b.name))
    });
    zones
}

pub fn nearest(zones: &[Zone], lat: f32, lon: f32) -> Option<usize> {
    zones
        .iter()
        .enumerate()
        .filter_map(|(i, z)| z.at.map(|at| (i, distance(at, (lat, lon)))))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

pub fn step(zones: &[Zone], from: usize, dlat: i32, dlon: i32) -> Option<usize> {
    let (lat0, lon0) = zones.get(from)?.at?;
    zones
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != from)
        .filter_map(|(i, z)| {
            let (lat, lon) = z.at?;
            let (along, side) = if dlat != 0 {
                ((lat - lat0) * dlat as f32, lon - lon0)
            } else {
                ((lon - lon0) * dlon as f32, lat - lat0)
            };
            (along > 0.05).then_some((i, along + side.abs() * 2.0))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

fn distance((lat1, lon1): (f32, f32), (lat2, lon2): (f32, f32)) -> f32 {
    let dlon = (lon1 - lon2).abs();
    let dlon = dlon.min(360.0 - dlon) * ((lat1 + lat2) / 2.0).to_radians().cos();
    (lat1 - lat2).hypot(dlon)
}

pub fn offset_text() -> String {
    let minutes = offset_minutes();
    if minutes == 0 {
        return "UTC".into();
    }
    let sign = if minutes < 0 { '-' } else { '+' };
    format!(
        "UTC{sign}{:02}:{:02}",
        minutes.abs() / 60,
        minutes.abs() % 60
    )
}

#[cfg(target_os = "linux")]
pub fn offset_minutes() -> i64 {
    offset_minutes_at(mio_util::time::unix_now())
}

#[cfg(target_os = "linux")]
static SELECTED: std::sync::RwLock<Option<jiff::tz::TimeZone>> = std::sync::RwLock::new(None);

#[cfg(target_os = "linux")]
pub fn offset_minutes_at(t: i64) -> i64 {
    let selected = SELECTED.read().unwrap_or_else(|err| err.into_inner());
    if let Some(zone) = selected.as_ref() {
        return jiff::Timestamp::from_second(t)
            .map_or(0, |stamp| i64::from(zone.to_offset(stamp).seconds()) / 60);
    }
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return 0;
    }
    tm.tm_gmtoff / 60
}

#[cfg(not(target_os = "linux"))]
pub fn offset_minutes() -> i64 {
    0
}

#[cfg(not(target_os = "linux"))]
pub fn offset_minutes_at(_t: i64) -> i64 {
    0
}

pub const GEO_URL: &str = "https://ipapi.co/timezone/";

pub fn guess() -> Option<String> {
    let agent = mio_http::agent(mio_http::Timeouts::new(4, 5, 10));
    let mut reply = agent.get(GEO_URL).call().ok()?;
    if !reply.status().is_success() {
        return None;
    }
    let body = mio_http::read_body(&mut reply, 256).ok()?;
    zone_from_reply(&String::from_utf8_lossy(&body), |name| {
        std::path::Path::new("/usr/share/zoneinfo")
            .join(name)
            .is_file()
    })
}

pub fn zone_from_reply(body: &str, known: impl Fn(&str) -> bool) -> Option<String> {
    let name = body.trim();
    let plain = !name.is_empty()
        && name.len() <= 64
        && !name.contains("..")
        && !name.starts_with('/')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b));
    (plain && known(name)).then(|| name.to_string())
}

pub fn zones() -> Vec<Zone> {
    let primary = std::fs::read_to_string("/usr/share/zoneinfo/zone.tab").unwrap_or_default();
    let extra = std::fs::read_to_string("/usr/share/zoneinfo/zone1970.tab").unwrap_or_default();
    let countries = std::fs::read_to_string("/usr/share/zoneinfo/iso3166.tab").unwrap_or_default();
    parse_all_zones(&primary, &extra, &countries)
}

pub fn current() -> String {
    #[cfg(target_os = "linux")]
    if let Some(name) = SELECTED
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .as_ref()
        .and_then(jiff::tz::TimeZone::iana_name)
    {
        return name.to_owned();
    }
    if let Ok(tz) = std::env::var("TZ")
        && !tz.is_empty()
    {
        return tz.trim_start_matches(':').to_string();
    }
    if let Ok(name) = std::fs::read_to_string("/etc/timezone") {
        let name = name.trim();
        if !name.is_empty() {
            return name.to_string();
        }
    }
    if let Ok(target) = std::fs::read_link("/etc/localtime")
        && let Some(name) = target.to_string_lossy().split("zoneinfo/").nth(1)
    {
        return name.to_string();
    }
    "UTC".to_string()
}

pub fn apply(name: &str) {
    #[cfg(target_os = "linux")]
    if let Ok(zone) = jiff::tz::TimeZone::get(name) {
        *SELECTED.write().unwrap_or_else(|err| err.into_inner()) = Some(zone);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = name;
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# tzdata\nPL\t+5215+02100\tEurope/Warsaw\nUS\t+404251-0740023\tAmerica/New_York\tEastern (most areas)\nAD,ES\t+4230+00131\tEurope/Andorra\n";

    const COUNTRIES: &str = "# iso3166\nPL\tPoland\nAD\tAndorra\n";

    #[test]
    fn the_list_reads_tzdata_and_always_has_utc() {
        let zones = parse_zones(SAMPLE, COUNTRIES);
        assert_eq!(zones[0].name, "UTC");
        assert_eq!(zones[1].name, "America/New_York");
        assert_eq!(zones[1].place, "Eastern (most areas)");
        assert_eq!(zones[1].city(), "New York");
        assert!(
            zones
                .iter()
                .any(|z| z.name == "Europe/Warsaw" && z.place == "Poland")
        );
        assert!(
            zones
                .iter()
                .any(|z| z.name == "Europe/Andorra" && z.place == "Andorra, ES")
        );
        assert!(zones.iter().any(|z| z.name == "UTC"));
        assert_eq!(parse_zones("", "")[0].name, "UTC");
    }

    #[test]
    fn the_guess_accepts_only_a_known_zone_name() {
        let known = |name: &str| ["Europe/Warsaw", "UTC"].contains(&name);
        assert_eq!(
            zone_from_reply("Europe/Warsaw\n", known).as_deref(),
            Some("Europe/Warsaw")
        );
        assert_eq!(zone_from_reply("UTC", known).as_deref(), Some("UTC"));
        assert_eq!(zone_from_reply("Mars/Olympus", known), None);
        assert_eq!(zone_from_reply("", known), None);
        assert_eq!(zone_from_reply("../../etc/passwd", |_| true), None);
        assert_eq!(
            zone_from_reply("{\"error\": true, \"reason\": \"RateLimited\"}", |_| true),
            None
        );
    }

    #[test]
    fn coordinates_read_as_degrees() {
        let (lat, lon) = parse_coordinates("+404251-0740023").unwrap();
        assert!((lat - 40.714).abs() < 0.01 && (lon + 74.006).abs() < 0.01);
        let (lat, lon) = parse_coordinates("+5215+02100").unwrap();
        assert!((lat - 52.25).abs() < 0.01 && (lon - 21.0).abs() < 0.01);
    }

    #[test]
    fn a_tap_picks_the_closest_city_and_keys_walk_the_map() {
        let zones = parse_zones(SAMPLE, COUNTRIES);
        let warsaw = zones
            .iter()
            .position(|z| z.name == "Europe/Warsaw")
            .unwrap();
        let andorra = zones
            .iter()
            .position(|z| z.name == "Europe/Andorra")
            .unwrap();
        assert_eq!(nearest(&zones, 51.0, 19.0), Some(warsaw));
        assert_eq!(step(&zones, warsaw, 0, -1), Some(andorra));
        assert_eq!(step(&zones, andorra, 1, 0), Some(warsaw));
        assert_eq!(step(&zones, warsaw, 0, 1), None);
    }

    #[test]
    fn merges_zone_tab_and_zone1970_tab_without_duplicates() {
        let zone_tab =
            "DE\t+5230+01322\tEurope/Berlin\tmost of Germany\nSE\t+5920+01803\tEurope/Stockholm\n";
        let zone1970 = "DE,DK,NO,SE,SJ\t+5230+01322\tEurope/Berlin\tmost of Germany\nCL\t-4534-07204\tAmerica/Coyhaique\tAysen Region\n";
        let countries = "DE\tGermany\nSE\tSweden\nCL\tChile\n";
        let zones = parse_all_zones(zone_tab, zone1970, countries);
        assert!(
            zones
                .iter()
                .any(|z| z.name == "Europe/Stockholm" && z.place == "Sweden" && z.at.is_some())
        );
        assert!(zones.iter().any(|z| z.name == "America/Coyhaique"));
        assert_eq!(
            zones.iter().filter(|z| z.name == "Europe/Berlin").count(),
            1
        );
        assert!(zones.iter().any(|z| z.name == "UTC"));
    }
}
