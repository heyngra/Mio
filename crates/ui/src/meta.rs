#[derive(Debug, Clone, PartialEq)]
pub struct ShowMeta {
    pub score: String,
    pub format: &'static str,
    pub season: String,
    pub studio: &'static str,
    pub genres: Vec<&'static str>,
    pub synopsis: String,
}

const STUDIOS: [&str; 8] = [
    "MADHOUSE", "MAPPA", "WIT STUDIO", "Bones", "Kyoto Animation", "A-1 Pictures", "Ufotable", "CloverWorks",
];
const GENRES: [&str; 10] = [
    "Adventure", "Drama", "Fantasy", "Slice of life", "Romance", "Comedy", "Mystery", "Sci-fi", "Action",
    "Supernatural",
];
const SEASONS: [&str; 4] = ["Winter", "Spring", "Summer", "Fall"];
const FORMATS: [&str; 3] = ["TV", "TV", "Movie"];

pub fn of(title: &str) -> ShowMeta {
    let h = hash(title);
    let score = 7.8 + (h % 16) as f64 / 10.0;
    let studio = STUDIOS[(h >> 4) as usize % STUDIOS.len()];
    let format = FORMATS[(h >> 8) as usize % FORMATS.len()];
    let season = format!("{} {}", SEASONS[(h >> 12) as usize % SEASONS.len()], 2018 + (h >> 16) % 7);
    let first = GENRES[(h >> 3) as usize % GENRES.len()];
    let second = GENRES[(h >> 9) as usize % GENRES.len()];
    let third = GENRES[(h >> 15) as usize % GENRES.len()];
    let mut genres = vec![first];
    for g in [second, third] {
        if !genres.contains(&g) {
            genres.push(g);
        }
    }
    ShowMeta {
        score: format!("{score:.1}"),
        format,
        season,
        studio,
        genres,
        synopsis: format!(
            "The story of {title}, told at its own pace. A small cast, a long road and the quiet moments in between, \
             until the last episode settles what the first one started."
        ),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EpisodeInfo {
    pub title: String,
    pub synopsis: String,
    pub minutes: u32,
    pub quality: &'static str,
    pub audio: &'static str,
}

const EPISODE_TITLES: [&str; 12] = [
    "The Long Road",
    "A Village in Need",
    "Killing Magic",
    "The Frozen Pass",
    "Old Friends",
    "The Promise",
    "A Quiet Night",
    "The Letter",
    "Beyond the Hills",
    "The Return",
    "First Snow",
    "The Last Inn",
];

pub fn episode(series: &str, number: u32) -> EpisodeInfo {
    let h = hash(series) ^ number.wrapping_mul(0x9e37_79b9);
    let title = EPISODE_TITLES[(h >> 2) as usize % EPISODE_TITLES.len()];
    let place = ["A mountain village", "A harbour town", "An old library", "A frozen pass", "A roadside inn"]
        [(h >> 7) as usize % 5];
    EpisodeInfo {
        title: title.to_string(),
        synopsis: format!(
            "The party reaches {place} and finds more than they expected. Nothing is settled until the last night."
        ),
        minutes: 24,
        quality: "1080p · HEVC",
        audio: "JA · EN subs",
    }
}

pub fn season_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (year, month) = civil_from_days(secs / 86_400);
    let name = match month {
        1..=3 => "Winter",
        4..=6 => "Spring",
        7..=9 => "Summer",
        _ => "Fall",
    };
    format!("{name} {year}")
}

fn civil_from_days(days: i64) -> (i64, u32) {
    let mut year = 1970;
    let mut left = days;
    loop {
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let len = if leap { 366 } else { 365 };
        if left < len {
            break;
        }
        left -= len;
        year += 1;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let months = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut month = 1;
    for len in months {
        if left < len {
            break;
        }
        left -= len;
        month += 1;
    }
    (year, month)
}

fn hash(text: &str) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for b in text.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_title_always_gets_the_same_meta() {
        assert_eq!(of("Frieren"), of("Frieren"));
        assert_ne!(of("Frieren").studio, of("Bocchi the Rock").studio);
    }

    #[test]
    fn genres_never_repeat() {
        for title in ["a", "b", "c", "Frieren", "Bocchi"] {
            let meta = of(title);
            let mut seen = meta.genres.clone();
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen.len(), meta.genres.len());
            assert!(meta.genres.len() >= 2);
        }
    }

    #[test]
    fn scores_stay_in_range() {
        for title in ["a", "b", "Frieren", "x y z", ""] {
            let score: f64 = of(title).score.parse().unwrap();
            assert!((7.8..=9.3).contains(&score));
        }
    }

    #[test]
    fn episodes_are_stable_and_differ() {
        let a = episode("Frieren", 3);
        assert_eq!(a, episode("Frieren", 3));
        assert_ne!(a.title, episode("Frieren", 4).title);
        assert!(a.synopsis.contains("The party"));
        assert_eq!(a.minutes, 24);
    }

    #[test]
    fn the_calendar_rolls_over_years_and_leap_days() {
        assert_eq!(civil_from_days(0), (1970, 1));
        assert_eq!(civil_from_days(31), (1970, 2));
        assert_eq!(civil_from_days(59 + 1), (1970, 3));
        let end_of_1970 = 364;
        assert_eq!(civil_from_days(end_of_1970), (1970, 12));
        assert_eq!(civil_from_days(365), (1971, 1));
        let leap = 365 + 365 + 59;
        assert_eq!(civil_from_days(leap), (1972, 2));
    }
}
