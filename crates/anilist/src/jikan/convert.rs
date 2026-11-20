use super::wire::{Anime, Broadcast, CastEntry, EpisodeEntry, Images, Named};
use crate::matching::Candidate;
use crate::model::{Character, Related, Show, plain_description};

pub(super) fn format(kind: Option<&str>) -> String {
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

pub(super) fn status(status: Option<&str>) -> String {
    match status.unwrap_or_default() {
        "Finished Airing" => "FINISHED",
        "Currently Airing" => "RELEASING",
        "Not yet aired" => "NOT_YET_RELEASED",
        _ => "",
    }
    .to_string()
}

pub(super) fn minutes(text: &str) -> Option<u32> {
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

pub(super) fn image(images: &Images) -> String {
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

pub(super) fn names(list: &Option<Vec<Named>>) -> Vec<String> {
    list.iter().flatten().map(|g| g.name.clone()).collect()
}

pub(super) fn person(name: &str) -> String {
    match name.split_once(", ") {
        Some((last, first)) => format!("{first} {last}"),
        None => name.to_string(),
    }
}

pub(super) fn year(anime: &Anime) -> Option<u32> {
    anime.year.or_else(|| {
        anime
            .aired
            .as_ref()
            .and_then(|a| a.prop.as_ref()?.from.as_ref()?.year)
    })
}

pub(super) fn candidate(anime: &Anime) -> Candidate {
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
        format: format(anime.kind.as_deref()),
        episodes: anime.episodes,
        year: year(anime),
        ..Candidate::default()
    }
}

pub(super) fn show(anime: &Anime, now: i64) -> Show {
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
        format: format(anime.kind.as_deref()),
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

pub(super) fn extended(full: &Anime, now: i64) -> Show {
    let mut show = show(full, now);
    for super::wire::Relation { relation, entry } in full.relations.iter().flatten() {
        for entry in entry.iter().filter(|e| e.kind.as_deref() == Some("anime")) {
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

pub(super) fn characters(mut cast: Vec<CastEntry>) -> Vec<Character> {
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

pub(super) const DAY: i64 = 86_400;
const JST: i64 = 9 * 3600;

pub(super) fn slots(broadcast: &Broadcast, from: i64, to: i64) -> Vec<i64> {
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

pub(super) fn episode_at(anime: &Anime, at: i64) -> Option<u32> {
    let start = anime.aired.as_ref()?.from?;
    if at < start - DAY {
        return None;
    }
    let episode = ((at - start + DAY) / (7 * DAY)) as u32 + 1;
    if anime.episodes.is_some_and(|total| episode > total) {
        return None;
    }
    Some(episode)
}

pub(super) fn aired_days(entries: &[EpisodeEntry]) -> Vec<(u32, i64)> {
    entries
        .iter()
        .filter_map(|e| Some((e.mal_id, e.aired?.div_euclid(DAY))))
        .collect()
}

const BREAK_SLACK_DAYS: i64 = 3;

pub fn aired_episode(aired: &[(u32, i64)], at: i64, total: Option<u32>) -> Option<Option<u32>> {
    let day = (at + JST).div_euclid(DAY);
    if let Some((episode, _)) = aired
        .iter()
        .filter(|(_, d)| (d - day).abs() <= 1)
        .min_by_key(|(n, d)| ((d - day).abs(), *n))
    {
        return Some(Some(*episode));
    }
    let (last, last_day) = aired
        .iter()
        .filter(|(_, d)| *d < day)
        .max_by_key(|(n, d)| (*d, *n))?;
    let next = aired
        .iter()
        .filter(|(_, d)| *d > day)
        .min_by_key(|(n, d)| (*d, *n));
    if let Some((next_episode, next_day)) = next {
        let weeks = i64::from(next_episode.saturating_sub(*last).max(1));
        if next_day - last_day > 7 * weeks + BREAK_SLACK_DAYS {
            return Some(None);
        }
    }
    let episode = last + ((day - last_day + 3) / 7).max(1) as u32;
    Some(total.is_none_or(|t| episode <= t).then_some(episode))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jikan::wire::Reply;

    #[test]
    fn real_air_dates_number_the_slots_across_a_break() {
        let first = 1_695_945_600 / DAY;
        let aired: Vec<(u32, i64)> = (1..=4)
            .map(|n| (n, first + 7 * (n as i64 - 1)))
            .chain((5..=6).map(|n| (n, first + 7 * n as i64)))
            .collect();
        let slot = |week: i64| (first + 7 * week) * DAY + 14 * 3600;
        assert_eq!(aired_episode(&aired, slot(1), Some(12)), Some(Some(2)));
        assert_eq!(aired_episode(&aired, slot(4), Some(12)), Some(None));
        assert_eq!(aired_episode(&aired, slot(5), Some(12)), Some(Some(5)));
        assert_eq!(aired_episode(&aired, slot(7), Some(12)), Some(Some(7)));
        assert_eq!(aired_episode(&aired, slot(9), Some(12)), Some(Some(9)));
        assert_eq!(aired_episode(&aired, slot(9), Some(8)), Some(None));
        assert_eq!(aired_episode(&[], slot(9), None), None);
        let late = (first + 7) * DAY - JST + 25 * 3600;
        assert_eq!(aired_episode(&aired, late, None), Some(Some(2)));
        let undated: Vec<(u32, i64)> = aired.iter().copied().filter(|(n, _)| *n != 3).collect();
        assert_eq!(aired_episode(&undated, slot(2), Some(12)), Some(Some(3)));
        assert_eq!(aired_episode(&undated, slot(4), Some(12)), Some(None));
    }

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
    fn real_jikan_answers_read_into_shows() {
        let full: Reply<Anime> =
            serde_json::from_str(include_str!("../../testdata/jikan-full.json")).unwrap();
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

        let week: Reply<Vec<Anime>> =
            serde_json::from_str(include_str!("../../testdata/jikan-schedules.json")).unwrap();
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
    fn cast_names_read_first_name_first() {
        assert_eq!(person("Yamada, Ryou"), "Ryou Yamada");
        assert_eq!(person("Frieren"), "Frieren");
    }
}
