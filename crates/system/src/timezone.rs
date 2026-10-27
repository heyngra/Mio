#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    pub name: String,
    pub place: String,
}

pub fn parse_zones(text: &str) -> Vec<Zone> {
    let mut zones: Vec<Zone> = text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let countries = parts.next()?;
            let _coordinates = parts.next()?;
            let name = parts.next()?.trim();
            let comment = parts.next().unwrap_or("").trim();
            let place = if comment.is_empty() { countries.replace(',', " ") } else { comment.to_string() };
            Some(Zone { name: name.to_string(), place })
        })
        .collect();
    if !zones.iter().any(|z| z.name == "UTC") {
        zones.push(Zone { name: "UTC".into(), place: "Coordinated Universal Time".into() });
    }
    zones.sort_by(|a, b| a.name.cmp(&b.name));
    zones
}

pub fn zones() -> Vec<Zone> {
    let text = std::fs::read_to_string("/usr/share/zoneinfo/zone1970.tab").unwrap_or_default();
    parse_zones(&text)
}

pub fn current() -> String {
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
    {
        unsafe extern "C" {
            fn tzset();
        }
        unsafe {
            std::env::set_var("TZ", name);
            tzset();
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = name;
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# tzdata\nPL\t+5215+02100\tEurope/Warsaw\nUS\t+404251-0740023\tAmerica/New_York\tEastern (most areas)\nAD,ES\t+4230+00131\tEurope/Andorra\n";

    #[test]
    fn the_list_reads_tzdata_and_always_has_utc() {
        let zones = parse_zones(SAMPLE);
        assert_eq!(zones[0].name, "America/New_York");
        assert_eq!(zones[0].place, "Eastern (most areas)");
        assert!(zones.iter().any(|z| z.name == "Europe/Warsaw" && z.place == "PL"));
        assert!(zones.iter().any(|z| z.name == "Europe/Andorra" && z.place == "AD ES"));
        assert!(zones.iter().any(|z| z.name == "UTC"));
        assert_eq!(parse_zones("")[0].name, "UTC");
    }
}
