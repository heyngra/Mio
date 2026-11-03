use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use jikan_moe::common::response::{MalCommonTypeResponse, Response};
use jikan_moe::common::structs::anime::{Anime, AnimeExtended, AnimeRelation, Broadcast};
use jikan_moe::common::structs::character::CharacterRole;
use jikan_moe::common::utils::Images;
use jikan_moe::{JikanClient, JikanError};

use crate::api::{Airing, Filter, Offline};
use crate::matching::Candidate;
use crate::model::{Character, Related, Show, plain_description};
use crate::pace::{Pacer, Priority};

static JIKAN_PACE: Pacer = Pacer::new(Duration::from_millis(1100), 3);

const FIRST_REST: Duration = Duration::from_secs(30);
const LONGEST_REST: Duration = Duration::from_secs(10 * 60);
static ANILIST_RESTS_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);
static ANILIST_REFUSALS: AtomicU32 = AtomicU32::new(0);
const JIKAN_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(8)
};
const JIKAN_REST: Duration = Duration::from_secs(5 * 60);
static JIKAN_RESTS_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

fn jikan_resting() -> bool {
    JIKAN_RESTS_UNTIL
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .is_some_and(|until| until > Instant::now())
}

fn jikan_silent() -> anyhow::Error {
    *JIKAN_RESTS_UNTIL.lock().unwrap_or_else(|p| p.into_inner()) =
        Some(Instant::now() + JIKAN_REST);
    anyhow!("Jikan did not answer within {} ms", JIKAN_WAIT.as_millis())
}

fn rest_after(refusals: u32) -> Duration {
    FIRST_REST
        .saturating_mul(1 << refusals.min(5))
        .min(LONGEST_REST)
}

pub fn anilist_resting() -> bool {
    if std::env::var("MIO_METADATA").is_ok_and(|v| v == "jikan") {
        return true;
    }
    anilist_rest_until().is_some()
}

pub fn anilist_rest_until() -> Option<Instant> {
    let until = *ANILIST_RESTS_UNTIL
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    until.filter(|until| *until > Instant::now())
}

pub fn anilist_refused(until: Option<Instant>) {
    let refusals = ANILIST_REFUSALS.fetch_add(1, Ordering::Relaxed);
    *ANILIST_RESTS_UNTIL
        .lock()
        .unwrap_or_else(|p| p.into_inner()) =
        Some(until.unwrap_or_else(|| Instant::now() + rest_after(refusals)));
}

pub fn anilist_back() {
    ANILIST_REFUSALS.store(0, Ordering::Relaxed);
    *ANILIST_RESTS_UNTIL
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = None;
}

#[derive(Default)]
pub struct Jikan {
    inner: Option<(tokio::runtime::Runtime, JikanClient)>,
    pub priority: Priority,
}

impl Jikan {
    fn run<T>(
        &mut self,
        call: impl AsyncFn(&JikanClient) -> Result<T, JikanError>,
    ) -> Result<Option<T>> {
        if self.inner.is_none() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .context("no runtime for Jikan")?;
            let client = {
                let _guard = runtime.enter();
                match std::env::var("MIO_JIKAN_URL") {
                    Ok(url) => JikanClient::new().set_api_base_url(url),
                    Err(_) => JikanClient::new(),
                }
            };
            self.inner = Some((runtime, client));
        }
        let Some((runtime, client)) = &self.inner else {
            unreachable!()
        };
        if jikan_resting() {
            return Err(anyhow!("Jikan did not answer lately"));
        }
        for _ in 0..3 {
            JIKAN_PACE.take(self.priority);
            let answer =
                runtime.block_on(async { tokio::time::timeout(JIKAN_WAIT, call(client)).await });
            match answer {
                Err(_) => return Err(jikan_silent()),
                Ok(Ok(value)) => return Ok(Some(value)),
                Ok(Err(JikanError::NotFound)) => return Ok(None),
                Ok(Err(JikanError::RateLimitExceeded)) => {
                    std::thread::sleep(Duration::from_secs(2))
                }
                Ok(Err(JikanError::RequestFailed(e))) if e.is_timeout() => {
                    return Err(jikan_silent());
                }
                Ok(Err(JikanError::RequestFailed(e))) if e.is_connect() || e.is_request() => {
                    return Err(anyhow!(e).context(Offline));
                }
                Ok(Err(e)) => return Err(anyhow!("Jikan: {e}")),
            }
        }
        Err(anyhow!("Jikan kept rate-limiting"))
    }

    fn list(&mut self, path: &str) -> Result<(Vec<Anime>, bool)> {
        let response: Option<Response<Vec<Anime>>> = self.run(async |c| c.get(path).await)?;
        Ok(response.map_or((Vec::new(), false), |r| {
            let more = r.pagination.is_some_and(|p| p.has_next_page);
            (r.data, more)
        }))
    }

    pub fn search(&mut self, titles: &[String]) -> Result<Vec<Vec<Candidate>>> {
        let mut out = Vec::new();
        for title in titles {
            let (list, _) = self.list(&format!("/anime?q={}&limit=8&sfw=true", encode(title)))?;
            out.push(list.iter().map(candidate).collect());
        }
        Ok(out)
    }

    pub fn sequels(&mut self, mal_ids: &[i64]) -> Result<BTreeMap<i64, i64>> {
        let mut out = BTreeMap::new();
        for &id in mal_ids {
            let relations = self.run(async |c| c.get_anime_relations(id as u32).await)?;
            let sequel = relations
                .into_iter()
                .flat_map(|r| r.data)
                .filter(|r| r.relation == "Sequel")
                .flat_map(|r| r.entry)
                .find(|e| e.r#type.as_deref() == Some("anime"));
            if let Some(sequel) = sequel {
                out.insert(id, sequel.mal_id as i64);
            }
        }
        Ok(out)
    }

    pub fn details(&mut self, mal_ids: &[i64], now: i64) -> Result<Vec<Show>> {
        let mut out = Vec::new();
        for &id in mal_ids {
            let Some(full) = self.run(async |c| c.get_anime_full(id as u32).await)? else {
                continue;
            };
            let mut show = extended(&full.data, now);
            let cast = self.run(async |c| c.get_anime_characters(id as u32).await)?;
            show.characters = characters(cast.map(|r| r.data).unwrap_or_default());
            show.full = true;
            out.push(show);
        }
        Ok(out)
    }

    pub fn browse(
        &mut self,
        filter: &Filter,
        page: u32,
        per_page: u32,
        now: i64,
    ) -> Result<(Vec<Show>, bool)> {
        let (list, more) = self.list(&browse_path(filter, page.max(1), per_page))?;
        let mut shows: Vec<Show> = list.iter().map(|a| show(a, now)).collect();
        if filter.season.is_some() && filter.search.trim().is_empty() {
            sort_page(
                &mut shows,
                filter.sort.as_deref().unwrap_or("POPULARITY_DESC"),
            );
        }
        Ok((shows, more))
    }

    pub fn browse_many(
        &mut self,
        filters: &[Filter],
        per_page: u32,
        now: i64,
    ) -> Result<Vec<Vec<Show>>> {
        filters
            .iter()
            .map(|f| self.browse(f, 1, per_page, now).map(|(s, _)| s))
            .collect()
    }

    pub fn schedule_page(
        &mut self,
        from: i64,
        to: i64,
        page: u32,
        now: i64,
    ) -> Result<(Vec<Airing>, bool)> {
        let (list, more) = self.list(&format!("/schedules?sfw=true&page={page}&limit=25"))?;
        let mut airings = Vec::new();
        for anime in &list {
            let Some(broadcast) = &anime.broadcast else {
                continue;
            };
            for at in slots(broadcast, from, to) {
                if let Some(episode) = episode_at(anime, at) {
                    airings.push(Airing {
                        episode,
                        at,
                        show: show(anime, now),
                    });
                }
            }
        }
        airings.sort_by_key(|a| a.at);
        Ok((airings, more))
    }
}

fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.trim().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn genre_id(genre: &str) -> Option<u32> {
    Some(match genre {
        "Action" => 1,
        "Adventure" => 2,
        "Comedy" => 4,
        "Mystery" => 7,
        "Drama" => 8,
        "Ecchi" => 9,
        "Fantasy" => 10,
        "Horror" => 14,
        "Mecha" => 18,
        "Music" => 19,
        "Romance" => 22,
        "Sci-Fi" => 24,
        "Sports" => 30,
        "Slice of Life" => 36,
        "Supernatural" => 37,
        "Psychological" => 40,
        "Thriller" => 41,
        "Mahou Shoujo" => 66,
        _ => return None,
    })
}

fn browse_path(filter: &Filter, page: u32, per_page: u32) -> String {
    let search = filter.search.trim();
    let sort = filter.sort.as_deref().unwrap_or("POPULARITY_DESC");
    let mut query = vec![
        format!("page={page}"),
        format!("limit={per_page}"),
        "sfw=true".to_string(),
    ];
    if let (Some(season), Some(year), true) = (&filter.season, filter.year, search.is_empty()) {
        if let Some(format) = filter.format.as_deref().and_then(type_param) {
            query.push(format!("filter={format}"));
        }
        return format!(
            "/seasons/{year}/{}?{}",
            season.to_lowercase(),
            query.join("&")
        );
    }
    let plain = search.is_empty()
        && filter.genre.is_none()
        && filter.year.is_none()
        && filter.format.is_none()
        && filter.status.is_none();
    if plain && sort == "TRENDING_DESC" {
        return format!("/top/anime?filter=airing&{}", query.join("&"));
    }
    if search.is_empty() {
        let (order, direction) = match sort {
            "SCORE_DESC" => ("score", "desc"),
            "FAVOURITES_DESC" => ("favorites", "desc"),
            "TITLE_ROMAJI" => ("title", "asc"),
            "START_DATE_DESC" => ("start_date", "desc"),
            _ => ("members", "desc"),
        };
        query.push(format!("order_by={order}&sort={direction}"));
        if sort == "TRENDING_DESC" && filter.year.is_none() && filter.status.is_none() {
            query.push("status=airing".into());
        }
    } else {
        query.push(format!("q={}", encode(search)));
    }
    if let Some(id) = filter.genre.as_deref().and_then(genre_id) {
        query.push(format!("genres={id}"));
    }
    if let Some(year) = filter.year {
        query.push(format!("start_date={year}-01-01&end_date={year}-12-31"));
    }
    if let Some(format) = filter.format.as_deref().and_then(type_param) {
        query.push(format!("type={format}"));
    }
    if let Some(status) = filter.status.as_deref() {
        let status = match status {
            "RELEASING" => "airing",
            "FINISHED" => "complete",
            _ => "upcoming",
        };
        query.push(format!("status={status}"));
    }
    format!("/anime?{}", query.join("&"))
}

fn type_param(format: &str) -> Option<&'static str> {
    Some(match format {
        "TV" | "TV_SHORT" => "tv",
        "MOVIE" => "movie",
        "OVA" => "ova",
        "ONA" => "ona",
        "SPECIAL" => "special",
        "MUSIC" => "music",
        _ => return None,
    })
}

fn sort_page(shows: &mut [Show], sort: &str) {
    match sort {
        "SCORE_DESC" => shows.sort_by_key(|s| std::cmp::Reverse(s.score)),
        "FAVOURITES_DESC" => shows.sort_by_key(|s| std::cmp::Reverse(s.favourites)),
        "TITLE_ROMAJI" => shows.sort_by_key(|s| s.romaji.to_lowercase()),
        _ => {}
    }
}

fn format(kind: Option<&str>) -> String {
    match kind.unwrap_or_default() {
        "TV" => "TV",
        "Movie" => "MOVIE",
        "OVA" => "OVA",
        "ONA" => "ONA",
        "Special" | "TV Special" => "SPECIAL",
        "Music" | "CM" | "PV" => "MUSIC",
        _ => "",
    }
    .to_string()
}

fn status(status: Option<&str>) -> String {
    match status.unwrap_or_default() {
        "Finished Airing" => "FINISHED",
        "Currently Airing" => "RELEASING",
        "Not yet aired" => "NOT_YET_RELEASED",
        _ => "",
    }
    .to_string()
}

fn minutes(text: &str) -> Option<u32> {
    let (mut total, mut number) = (0, None);
    for word in text.split_whitespace() {
        if let Ok(n) = word.parse::<u32>() {
            number = Some(n);
        } else if let Some(n) = number.take() {
            if word.starts_with("hr") {
                total += n * 60;
            } else if word.starts_with("min") {
                total += n;
            }
        }
    }
    (total > 0).then_some(total)
}

fn image(images: &Images) -> String {
    [&images.jpg, &images.webp]
        .into_iter()
        .flatten()
        .find_map(|set| {
            set.large_image_url
                .clone()
                .or_else(|| set.image_url.clone())
        })
        .unwrap_or_default()
}

fn names(list: &Option<Vec<MalCommonTypeResponse>>) -> Vec<String> {
    list.iter().flatten().map(|g| g.name.clone()).collect()
}

fn person(name: &str) -> String {
    match name.split_once(", ") {
        Some((last, first)) => format!("{first} {last}"),
        None => name.to_string(),
    }
}

fn year(anime: &Anime) -> Option<u32> {
    anime
        .year
        .or_else(|| anime.aired.as_ref().and_then(|a| a.prop.from.year))
}

fn candidate(anime: &Anime) -> Candidate {
    let mut titles = vec![anime.title.clone()];
    titles.extend(anime.title_english.clone());
    titles.extend(anime.title_japanese.clone());
    titles.extend(anime.title_synonyms.iter().flatten().cloned());
    for t in anime.titles.iter().flatten() {
        if !titles.contains(&t.title) {
            titles.push(t.title.clone());
        }
    }
    Candidate {
        id: -(anime.mal_id as i64),
        titles,
        format: format(anime.r#type.as_deref()),
        episodes: anime.episodes,
        year: year(anime),
    }
}

fn show(anime: &Anime, now: i64) -> Show {
    let description = anime
        .synopsis
        .as_deref()
        .unwrap_or_default()
        .replace("[Written by MAL Rewrite]", "");
    let mut show = Show {
        id: -(anime.mal_id as i64),
        id_mal: Some(anime.mal_id as i64),
        romaji: anime.title.clone(),
        english: anime.title_english.clone().unwrap_or_default(),
        native: anime.title_japanese.clone().unwrap_or_default(),
        format: format(anime.r#type.as_deref()),
        status: status(anime.status.as_deref()),
        episodes: anime.episodes,
        duration: anime.duration.as_deref().and_then(minutes),
        season: anime.season.as_deref().unwrap_or_default().to_uppercase(),
        year: year(anime),
        score: anime.score.map(|s| (s * 10.0).round() as u32),
        popularity: anime.members,
        favourites: anime.favorites,
        genres: names(&anime.genres),
        studio: names(&anime.studios).into_iter().next().unwrap_or_default(),
        description: plain_description(&description),
        cover: image(&anime.images),
        fetched_at: now,
        ..Show::default()
    };
    if show.status == "RELEASING"
        && let Some(broadcast) = &anime.broadcast
        && let Some(at) = slots(broadcast, now, now + 8 * DAY).into_iter().next()
        && let Some(episode) = episode_at(anime, at)
    {
        show.next_airing = Some(at);
        show.next_episode = Some(episode);
    }
    show
}

fn extended(full: &AnimeExtended, now: i64) -> Show {
    let base: Option<Anime> = serde_json::to_value(full)
        .ok()
        .and_then(|v| serde_json::from_value(v).ok());
    let mut show = base.map(|b| show(&b, now)).unwrap_or_default();
    for AnimeRelation { relation, entry } in full.relations.iter().flatten() {
        for entry in entry
            .iter()
            .filter(|e| e.r#type.as_deref() == Some("anime"))
        {
            show.related.push(Related {
                relation: relation.to_uppercase().replace([' ', '-'], "_"),
                show: Show {
                    id: -(entry.mal_id as i64),
                    id_mal: Some(entry.mal_id as i64),
                    romaji: entry.name.clone(),
                    ..Show::default()
                },
            });
        }
    }
    show
}

fn characters(mut cast: Vec<CharacterRole>) -> Vec<Character> {
    cast.sort_by_key(|c| {
        (
            c.role != "Main",
            std::cmp::Reverse(c.favorites.unwrap_or(0)),
        )
    });
    cast.iter()
        .take(18)
        .map(|c| Character {
            name: person(&c.character.name),
            role: c.role.to_uppercase(),
            image: c.character.images.as_ref().map(image).unwrap_or_default(),
            voice: c
                .voice_actors
                .iter()
                .flatten()
                .find(|v| v.language == "Japanese")
                .map(|v| person(&v.person.name))
                .unwrap_or_default(),
        })
        .collect()
}

const DAY: i64 = 86_400;
const JST: i64 = 9 * 3600;

fn slots(broadcast: &Broadcast, from: i64, to: i64) -> Vec<i64> {
    let (Some(day), Some(time)) = (&broadcast.day, &broadcast.time) else {
        return Vec::new();
    };
    let weekday = match day.get(..3).unwrap_or_default() {
        "Sun" => 0,
        "Mon" => 1,
        "Tue" => 2,
        "Wed" => 3,
        "Thu" => 4,
        "Fri" => 5,
        "Sat" => 6,
        _ => return Vec::new(),
    };
    let Some((hours, mins)) = time.split_once(':') else {
        return Vec::new();
    };
    let (Ok(hours), Ok(mins)) = (hours.parse::<i64>(), mins.parse::<i64>()) else {
        return Vec::new();
    };
    let offset = if broadcast
        .timezone
        .as_deref()
        .is_none_or(|z| z == "Asia/Tokyo")
    {
        JST
    } else {
        0
    };
    ((from + offset).div_euclid(DAY)..=(to + offset).div_euclid(DAY))
        .filter(|d| (d + 4).rem_euclid(7) == weekday)
        .map(|d| d * DAY + hours * 3600 + mins * 60 - offset)
        .filter(|at| (from..to).contains(at))
        .collect()
}

fn episode_at(anime: &Anime, at: i64) -> Option<u32> {
    let start = anime.aired.as_ref()?.from?.timestamp();
    if at < start - DAY {
        return None;
    }
    let episode = ((at - start + DAY) / (7 * DAY)) as u32 + 1;
    if anime.episodes.is_some_and(|total| episode > total) {
        return None;
    }
    Some(episode)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frieren() -> Anime {
        serde_json::from_str(
            r#"{"mal_id": 52991, "url": "", "images": {"jpg": {"image_url": "a.jpg", "large_image_url": "l.jpg"}},
            "title": "Sousou no Frieren", "title_english": "Frieren: Beyond Journey's End", "title_japanese": "葬送のフリーレン",
            "title_synonyms": ["Frieren at the Funeral"], "type": "TV", "episodes": 28, "status": "Currently Airing",
            "aired": {"from": "2023-09-29T00:00:00+00:00", "to": null, "prop": {"from": {"day": 29, "month": 9, "year": 2023}}},
            "duration": "24 min per ep", "score": 9.31, "members": 1000000, "favorites": 60000,
            "synopsis": "An elf mage.\n\n[Written by MAL Rewrite]", "season": "fall", "year": 2023,
            "broadcast": {"day": "Fridays", "time": "23:00", "timezone": "Asia/Tokyo"},
            "studios": [{"mal_id": 11, "type": "anime", "name": "Madhouse", "url": ""}],
            "genres": [{"mal_id": 2, "type": "anime", "name": "Adventure", "url": ""}]}"#,
        )
        .unwrap()
    }

    #[test]
    fn a_jikan_entry_becomes_a_show_keyed_by_the_negative_mal_id() {
        let show = show(&frieren(), 0);
        assert_eq!(show.id, -52991);
        assert_eq!(show.id_mal, Some(52991));
        assert_eq!(show.title(), "Frieren: Beyond Journey's End");
        assert_eq!(
            (show.format.as_str(), show.status.as_str()),
            ("TV", "RELEASING")
        );
        assert_eq!(
            (show.season.as_str(), show.year, show.score),
            ("FALL", Some(2023), Some(93))
        );
        assert_eq!(
            (show.duration, show.studio.as_str()),
            (Some(24), "Madhouse")
        );
        assert_eq!(show.description, "An elf mage.");
        assert_eq!(show.cover, "l.jpg");
        let c = candidate(&frieren());
        assert!(c.titles.contains(&"Frieren at the Funeral".to_string()));
    }

    #[test]
    fn durations_read_hours_and_minutes() {
        assert_eq!(minutes("24 min per ep"), Some(24));
        assert_eq!(minutes("1 hr 50 min"), Some(110));
        assert_eq!(minutes("Unknown"), None);
    }

    #[test]
    fn broadcast_slots_are_in_japan_time() {
        let broadcast = frieren().broadcast.unwrap();
        let first = 1_695_996_000;
        assert_eq!(slots(&broadcast, first - DAY, first + 7 * DAY), vec![first]);
        assert_eq!(episode_at(&frieren(), first), Some(1));
        assert_eq!(episode_at(&frieren(), first + 7 * DAY * 3), Some(4));
        assert_eq!(episode_at(&frieren(), first + 7 * DAY * 40), None);
    }

    #[test]
    fn filters_turn_into_jikan_requests() {
        let season = Filter {
            season: Some("FALL".into()),
            year: Some(2026),
            sort: Some("SCORE_DESC".into()),
            ..Filter::default()
        };
        assert_eq!(
            browse_path(&season, 2, 24),
            "/seasons/2026/fall?page=2&limit=24&sfw=true"
        );
        let trending = Filter {
            sort: Some("TRENDING_DESC".into()),
            ..Filter::default()
        };
        assert_eq!(
            browse_path(&trending, 1, 20),
            "/top/anime?filter=airing&page=1&limit=20&sfw=true"
        );
        let romance = Filter {
            genre: Some("Romance".into()),
            sort: Some("TRENDING_DESC".into()),
            ..Filter::default()
        };
        assert_eq!(
            browse_path(&romance, 1, 20),
            "/anime?page=1&limit=20&sfw=true&order_by=members&sort=desc&status=airing&genres=22"
        );
        let search = Filter {
            search: "Frieren 2".into(),
            ..Filter::default()
        };
        assert_eq!(
            browse_path(&search, 1, 24),
            "/anime?page=1&limit=24&sfw=true&q=Frieren%202"
        );
    }

    #[test]
    fn real_jikan_answers_read_into_shows() {
        let full: Response<AnimeExtended> =
            serde_json::from_str(include_str!("../testdata/jikan-full.json")).unwrap();
        let show = extended(&full.data, 0);
        assert_eq!(
            (show.id, show.romaji.as_str()),
            (-52991, "Sousou no Frieren")
        );
        assert_eq!(
            (show.format.as_str(), show.episodes, show.studio.as_str()),
            ("TV", Some(28), "Madhouse")
        );
        assert!(show.score.is_some_and(|s| s > 85) && !show.description.contains("MAL Rewrite"));
        assert!(show.cover.starts_with("https://") && !show.genres.is_empty());
        assert!(
            show.related
                .iter()
                .any(|r| r.relation == "OTHER" && r.show.id < 0)
                && show.related.iter().all(|r| r.relation != "ADAPTATION")
        );

        let week: Response<Vec<Anime>> =
            serde_json::from_str(include_str!("../testdata/jikan-schedules.json")).unwrap();
        assert!(week.pagination.unwrap().has_next_page);
        let mell = week.data.iter().find(|a| a.mal_id == 61379).unwrap();
        let slots = slots(
            mell.broadcast.as_ref().unwrap(),
            1_744_243_200,
            1_744_243_200 + DAY,
        );
        assert_eq!(slots, vec![1_744_289_640]);
        assert_eq!(episode_at(mell, slots[0]), Some(2));
    }

    #[test]
    fn anilist_rests_longer_each_time_it_refuses_in_a_row() {
        assert_eq!(rest_after(0), Duration::from_secs(30));
        assert_eq!(rest_after(1), Duration::from_secs(60));
        assert_eq!(rest_after(3), Duration::from_secs(240));
        assert_eq!(rest_after(9), Duration::from_secs(600));
    }

    #[test]
    fn cast_names_read_first_name_first() {
        assert_eq!(person("Yamada, Ryou"), "Ryou Yamada");
        assert_eq!(person("Frieren"), "Frieren");
    }

    #[test]
    fn a_silent_jikan_is_given_up_quickly_and_left_alone_for_a_while() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v4", listener.local_addr().unwrap());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = {
            let _guard = runtime.enter();
            JikanClient::new().set_api_base_url(url)
        };
        let mut jikan = Jikan {
            inner: Some((runtime, client)),
            priority: Priority::Page,
        };
        let started = Instant::now();
        let first = jikan.search(&["frieren".into()]).unwrap_err();
        assert!(started.elapsed() < JIKAN_WAIT * 4, "{first:#}");
        assert!(!crate::api::is_offline(&first));
        let again = Instant::now();
        assert!(jikan.search(&["frieren".into()]).is_err());
        assert!(again.elapsed() < JIKAN_WAIT / 2);
        *JIKAN_RESTS_UNTIL.lock().unwrap() = None;
        drop(listener);
    }
}
