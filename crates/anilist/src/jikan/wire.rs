use serde::{Deserialize, Deserializer};

#[derive(Deserialize)]
pub(super) struct Reply<T> {
    pub data: T,
    #[serde(default)]
    pub pagination: Option<Pagination>,
}

#[derive(Deserialize)]
pub(super) struct Pagination {
    #[serde(default)]
    pub has_next_page: bool,
    #[serde(default)]
    pub last_visible_page: u32,
}

#[derive(Deserialize)]
pub(super) struct EpisodeEntry {
    pub mal_id: u32,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub title_romanji: Option<String>,
    #[serde(default)]
    pub synopsis: Option<String>,
    #[serde(default)]
    pub filler: Option<bool>,
    #[serde(default)]
    pub recap: Option<bool>,
    #[serde(default, deserialize_with = "timestamp")]
    pub aired: Option<i64>,
}

#[derive(Default, Deserialize)]
pub(super) struct Named {
    #[serde(default)]
    pub mal_id: u32,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub name: String,
}

#[derive(Default, Deserialize)]
pub(super) struct ImageSet {
    pub image_url: Option<String>,
    pub large_image_url: Option<String>,
}

#[derive(Default, Deserialize)]
pub(super) struct Images {
    pub jpg: Option<ImageSet>,
    pub webp: Option<ImageSet>,
}

#[derive(Default, Deserialize)]
pub(super) struct Title {
    #[serde(default)]
    pub title: String,
}

#[derive(Default, Deserialize)]
pub(super) struct Broadcast {
    pub day: Option<String>,
    pub time: Option<String>,
    pub timezone: Option<String>,
}

#[derive(Default, Deserialize)]
pub(super) struct Year {
    pub year: Option<u32>,
}

#[derive(Default, Deserialize)]
pub(super) struct Prop {
    pub from: Option<Year>,
}

#[derive(Default, Deserialize)]
pub(super) struct Aired {
    #[serde(default, deserialize_with = "timestamp")]
    pub from: Option<i64>,
    pub prop: Option<Prop>,
}

#[derive(Deserialize)]
pub(super) struct Relation {
    #[serde(default)]
    pub relation: String,
    #[serde(default)]
    pub entry: Vec<Named>,
}

#[derive(Default, Deserialize)]
pub(super) struct Anime {
    pub mal_id: u32,
    #[serde(default)]
    pub title: String,
    pub title_english: Option<String>,
    pub title_japanese: Option<String>,
    pub title_synonyms: Option<Vec<String>>,
    pub titles: Option<Vec<Title>>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub episodes: Option<u32>,
    pub status: Option<String>,
    pub aired: Option<Aired>,
    pub duration: Option<String>,
    pub score: Option<f32>,
    pub members: Option<u32>,
    pub favorites: Option<u32>,
    pub synopsis: Option<String>,
    pub season: Option<String>,
    pub year: Option<u32>,
    pub broadcast: Option<Broadcast>,
    pub studios: Option<Vec<Named>>,
    pub genres: Option<Vec<Named>>,
    #[serde(default)]
    pub images: Images,
    pub relations: Option<Vec<Relation>>,
}

#[derive(Deserialize)]
pub(super) struct Person {
    #[serde(default)]
    pub name: String,
}

#[derive(Deserialize)]
pub(super) struct Voice {
    #[serde(default)]
    pub language: String,
    pub person: Person,
}

#[derive(Deserialize)]
pub(super) struct Character {
    #[serde(default)]
    pub name: String,
    pub images: Option<Images>,
}

#[derive(Deserialize)]
pub(super) struct CastEntry {
    pub character: Character,
    #[serde(default)]
    pub role: String,
    pub favorites: Option<u32>,
    pub voice_actors: Option<Vec<Voice>>,
}

fn timestamp<'de, D: Deserializer<'de>>(de: D) -> Result<Option<i64>, D::Error> {
    Ok(Option::<String>::deserialize(de)?.and_then(|text| rfc3339(&text)))
}

fn rfc3339(text: &str) -> Option<i64> {
    let (date, rest) = text.split_once(['T', 't', ' '])?;
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    let split = rest.find(['Z', 'z', '+', '-']).unwrap_or(rest.len());
    let (clock, zone) = rest.split_at(split);
    let mut clock = clock.split(':');
    let hours: i64 = clock.next()?.parse().ok()?;
    let minutes: i64 = clock.next()?.parse().ok()?;
    let seconds: i64 = clock
        .next()
        .map_or(Some(0), |s| s.split('.').next()?.parse().ok())?;
    let offset = match zone.as_bytes().first() {
        Some(b'+' | b'-') => {
            let (h, m) = zone[1..].split_once(':').unwrap_or((&zone[1..], "0"));
            let secs = h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60;
            if zone.starts_with('-') { -secs } else { secs }
        }
        _ => 0,
    };
    let shifted = year - i64::from(month <= 2);
    let era = shifted.div_euclid(400);
    let of_year = shifted - era * 400;
    let of_month = (month + 9) % 12;
    let of_era = of_year * 365 + of_year / 4 - of_year / 100 + (153 * of_month + 2) / 5 + day - 1;
    let days = era * 146_097 + of_era - 719_468;
    Some(days * 86_400 + hours * 3600 + minutes * 60 + seconds - offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_times_become_unix_timestamps() {
        assert_eq!(rfc3339("1970-01-01T00:00:00+00:00"), Some(0));
        assert_eq!(rfc3339("2023-09-29T00:00:00+00:00"), Some(1_695_945_600));
        assert_eq!(rfc3339("2023-09-29T09:00:00+09:00"), Some(1_695_945_600));
        assert_eq!(rfc3339("2023-09-29T00:00:00Z"), Some(1_695_945_600));
        assert_eq!(
            rfc3339("2024-03-01T12:30:15.250-05:00"),
            Some(1_709_314_215)
        );
        assert_eq!(rfc3339("soon"), None);
    }
}
