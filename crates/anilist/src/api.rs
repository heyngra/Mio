use std::collections::BTreeMap;

use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::http::Http;
use crate::matching::Candidate;
use crate::model::{Character, EpisodeInfo, Related, Show, plain_description};

const RECOMMENDED: u32 = 12;
const SEARCH_FIELDS: &str = "id format episodes seasonYear title { romaji english native } synonyms
    relations { edges { relationType node { id type } } }";
const SEQUEL_FIELDS: &str =
    "id relations { edges { relationType node { id type format episodes seasonYear
    title { romaji english native } synonyms } } }";
const CARD_FIELDS: &str = "id idMal format status episodes duration season seasonYear averageScore popularity favourites genres isAdult
    title { romaji english native } description(asHtml: false) coverImage { large } bannerImage
    studios(isMain: true) { nodes { name } } nextAiringEpisode { episode airingAt }";
const DETAIL_FIELDS: &str = "id idMal format status episodes duration season seasonYear averageScore popularity favourites genres isAdult synonyms
    title { romaji english native } description(asHtml: false) coverImage { large } bannerImage
    studios(isMain: true) { nodes { name } } nextAiringEpisode { episode airingAt }
    streamingEpisodes { title thumbnail }
    relations { edges { relationType node { id type format status episodes season seasonYear
        title { romaji english native } coverImage { large } } } }
    characters(sort: [ROLE, RELEVANCE], perPage: 18) { edges { role node { name { full } image { medium } }
        voiceActors(language: JAPANESE, sort: RELEVANCE) { name { full } } } }";

pub fn search(http: &mut Http, titles: &[String]) -> Result<Vec<Vec<Candidate>>> {
    if titles.is_empty() {
        return Ok(Vec::new());
    }
    let params: Vec<String> = (0..titles.len())
        .map(|i| format!("$s{i}: String"))
        .collect();
    let pages: Vec<String> = (0..titles.len())
        .map(|i| {
            format!("q{i}: Page(perPage: 8) {{ media(search: $s{i}, type: ANIME, sort: SEARCH_MATCH) {{ {SEARCH_FIELDS} }} }}")
        })
        .collect();
    let query = format!("query ({}) {{ {} }}", params.join(", "), pages.join(" "));
    let variables: serde_json::Map<String, Value> = titles
        .iter()
        .enumerate()
        .map(|(i, t)| (format!("s{i}"), Value::String(t.clone())))
        .collect();
    let data = http.anilist(&query, Value::Object(variables))?;
    Ok((0..titles.len())
        .map(|i| {
            data[format!("q{i}")]["media"]
                .as_array()
                .map(|list| list.iter().map(candidate).collect())
                .unwrap_or_default()
        })
        .collect())
}

fn candidate(media: &Value) -> Candidate {
    let mut titles: Vec<String> = ["romaji", "english", "native"]
        .iter()
        .filter_map(|k| media["title"][k].as_str().map(str::to_string))
        .collect();
    if let Some(synonyms) = media["synonyms"].as_array() {
        titles.extend(
            synonyms
                .iter()
                .filter_map(|s| s.as_str().map(str::to_string)),
        );
    }
    let related = |kind: &str| -> Vec<i64> {
        anime_edges(media, kind)
            .filter_map(|e| e["node"]["id"].as_i64())
            .collect()
    };
    Candidate {
        id: media["id"].as_i64().unwrap_or_default(),
        titles,
        format: media["format"].as_str().unwrap_or_default().to_string(),
        episodes: media["episodes"].as_u64().map(|n| n as u32),
        year: media["seasonYear"].as_u64().map(|n| n as u32),
        sequels: related("SEQUEL"),
        prequels: related("PREQUEL"),
        summaries: related("SUMMARY"),
    }
}

fn anime_edges<'a>(media: &'a Value, kind: &'a str) -> impl Iterator<Item = &'a Value> {
    media["relations"]["edges"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |e| e["relationType"] == kind && e["node"]["type"] == "ANIME")
}

pub fn sequels(http: &mut Http, ids: &[i64]) -> Result<BTreeMap<i64, Vec<Candidate>>> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let query = format!(
        "query ($ids: [Int]) {{ Page(perPage: 50) {{ media(id_in: $ids, type: ANIME) {{ {SEQUEL_FIELDS} }} }} }}"
    );
    let data = http.anilist(&query, json!({ "ids": ids }))?;
    Ok(sequels_of(&data))
}

fn sequels_of(data: &Value) -> BTreeMap<i64, Vec<Candidate>> {
    data["Page"]["media"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|media| {
            let sequels: Vec<Candidate> = anime_edges(media, "SEQUEL")
                .map(|e| candidate(&e["node"]))
                .collect();
            Some((media["id"].as_i64()?, sequels))
        })
        .filter(|(_, sequels)| !sequels.is_empty())
        .collect()
}

pub fn details(http: &mut Http, ids: &[i64], now: i64) -> Result<Vec<Show>> {
    details_by(http, "id_in", ids, now)
}

pub fn details_mal(http: &mut Http, mal_ids: &[i64], now: i64) -> Result<Vec<Show>> {
    let mut shows = details_by(http, "idMal_in", mal_ids, now)?;
    for show in &mut shows {
        show.id = -show.id_mal.unwrap_or_default();
    }
    Ok(shows)
}

fn details_by(http: &mut Http, field: &str, ids: &[i64], now: i64) -> Result<Vec<Show>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let query = format!(
        "query ($ids: [Int]) {{ Page(perPage: 50) {{ media({field}: $ids, type: ANIME) {{ {DETAIL_FIELDS} }} }} }}"
    );
    let data = http.anilist(&query, json!({ "ids": ids }))?;
    let mut shows: Vec<Show> = data["Page"]["media"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let mut show = show(m, now);
            show.full = true;
            show
        })
        .collect();
    fill_last_aired(http, &mut shows, now);
    Ok(shows)
}

fn fill_last_aired(http: &mut Http, shows: &mut [Show], now: i64) {
    let delayed: Vec<usize> = shows
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            (s.next_airing.is_some_and(|at| at > now) && s.next_episode.is_some_and(|n| n > 1))
                || (s.status == "RELEASING" && s.next_episode.is_none())
        })
        .map(|(i, _)| i)
        .collect();
    if delayed.is_empty() {
        return;
    }
    let params: Vec<String> = (0..delayed.len()).map(|i| format!("$m{i}: Int")).collect();
    let pages: Vec<String> = (0..delayed.len())
        .map(|i| {
            format!("a{i}: Page(perPage: 1) {{ airingSchedules(mediaId: $m{i}, notYetAired: false, sort: TIME_DESC) {{ episode airingAt }} }}")
        })
        .collect();
    let query = format!("query ({}) {{ {} }}", params.join(", "), pages.join(" "));
    let variables: serde_json::Map<String, Value> = delayed
        .iter()
        .enumerate()
        .map(|(i, at)| (format!("m{i}"), json!(shows[*at].id)))
        .collect();
    let data = match http.anilist(&query, Value::Object(variables)) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("mio: no last airing for {} shows: {e:#}", delayed.len());
            return;
        }
    };
    for (i, at) in delayed.into_iter().enumerate() {
        let aired = &data[format!("a{i}")]["airingSchedules"][0];
        shows[at].last_aired = aired["episode"]
            .as_u64()
            .zip(aired["airingAt"].as_i64())
            .map(|(episode, time)| (episode as u32, time));
    }
}

pub fn recommended(http: &mut Http, id: i64, now: i64) -> Result<Vec<Show>> {
    let query = format!(
        "query ($id: Int) {{ Media(id: $id, type: ANIME) {{ recommendations(sort: [RATING_DESC], perPage: {RECOMMENDED}) {{
        nodes {{ mediaRecommendation {{ {CARD_FIELDS} }} }} }} }} }}"
    );
    let data = http.anilist(&query, json!({ "id": id }))?;
    Ok(recommended_shows(&data, now))
}

fn recommended_shows(data: &Value, now: i64) -> Vec<Show> {
    data["Media"]["recommendations"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| &n["mediaRecommendation"])
        .filter(|m| m["id"].as_i64().is_some() && !m["isAdult"].as_bool().unwrap_or(false))
        .map(|m| show(m, now))
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, serde::Serialize, Deserialize)]
#[serde(default)]
pub struct Filter {
    pub search: String,
    pub genre: Option<String>,
    pub year: Option<u32>,
    pub season: Option<String>,
    pub format: Option<String>,
    pub status: Option<String>,
    pub sort: Option<String>,
}

fn media_args(
    filter: &Filter,
    prefix: &str,
    params: &mut Vec<String>,
    variables: &mut serde_json::Map<String, Value>,
) -> String {
    let mut args = vec!["type: ANIME".to_string(), "isAdult: false".to_string()];
    let mut arg = |name: &str, kind: &str, value: Value| {
        params.push(format!("${prefix}{name}: {kind}"));
        args.push(format!("{name}: ${prefix}{name}"));
        variables.insert(format!("{prefix}{name}"), value);
    };
    let search = filter.search.trim();
    if !search.is_empty() {
        arg("search", "String", json!(search));
    }
    if let Some(genre) = &filter.genre {
        arg("genre", "String", json!(genre));
    }
    if let Some(year) = filter.year {
        if filter.season.is_some() {
            arg("seasonYear", "Int", json!(year));
        } else {
            arg("startDate_like", "String", json!(format!("{year}%")));
        }
    }
    if let Some(season) = &filter.season {
        arg("season", "MediaSeason", json!(season));
    }
    if let Some(format) = &filter.format {
        arg("format", "MediaFormat", json!(format));
    }
    if let Some(status) = &filter.status {
        arg("status", "MediaStatus", json!(status));
    }
    let sort = if search.is_empty() {
        filter
            .sort
            .clone()
            .unwrap_or_else(|| "POPULARITY_DESC".into())
    } else {
        "SEARCH_MATCH".into()
    };
    arg("sort", "[MediaSort]", json!([sort]));
    args.join(", ")
}

pub fn browse(http: &mut Http, filter: &Filter, page: u32, now: i64) -> Result<(Vec<Show>, bool)> {
    let mut variables = serde_json::Map::new();
    let mut params = vec!["$page: Int".to_string()];
    variables.insert("page".into(), json!(page.max(1)));
    let args = media_args(filter, "", &mut params, &mut variables);
    let query = format!(
        "query ({}) {{ Page(page: $page, perPage: 24) {{ pageInfo {{ hasNextPage }} media({args}) {{ {CARD_FIELDS} }} }} }}",
        params.join(", "),
    );
    let data = http.anilist(&query, Value::Object(variables))?;
    let shows = data["Page"]["media"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| show(m, now))
        .collect();
    Ok((
        shows,
        data["Page"]["pageInfo"]["hasNextPage"]
            .as_bool()
            .unwrap_or(false),
    ))
}

pub fn browse_many(
    http: &mut Http,
    filters: &[Filter],
    per_page: impl Fn(&Filter) -> u32,
    now: i64,
) -> Result<Vec<Vec<Show>>> {
    if filters.is_empty() {
        return Ok(Vec::new());
    }
    let mut variables = serde_json::Map::new();
    let mut params = Vec::new();
    let pages: Vec<String> = filters
        .iter()
        .enumerate()
        .map(|(i, filter)| {
            let args = media_args(filter, &format!("l{i}_"), &mut params, &mut variables);
            format!(
                "l{i}: Page(page: 1, perPage: {}) {{ media({args}) {{ {CARD_FIELDS} }} }}",
                per_page(filter)
            )
        })
        .collect();
    let query = format!("query ({}) {{ {} }}", params.join(", "), pages.join(" "));
    let data = http.anilist(&query, Value::Object(variables))?;
    Ok((0..filters.len())
        .map(|i| {
            data[format!("l{i}")]["media"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| show(m, now))
                .collect()
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, Deserialize)]
pub struct Airing {
    pub episode: u32,
    pub at: i64,
    pub show: Show,
}

pub fn schedule_page(
    http: &mut Http,
    from: i64,
    to: i64,
    page: u32,
    now: i64,
) -> Result<(Vec<Airing>, bool)> {
    let query = format!(
        "query ($page: Int, $from: Int, $to: Int) {{ Page(page: $page, perPage: 50) {{ pageInfo {{ hasNextPage }}
        airingSchedules(airingAt_greater: $from, airingAt_lesser: $to, sort: TIME) {{ episode airingAt
        media {{ {CARD_FIELDS} }} }} }} }}"
    );
    let data = http.anilist(&query, json!({ "page": page, "from": from, "to": to }))?;
    let airings = data["Page"]["airingSchedules"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| !entry["media"]["isAdult"].as_bool().unwrap_or(false))
        .map(|entry| Airing {
            episode: entry["episode"].as_u64().unwrap_or_default() as u32,
            at: entry["airingAt"].as_i64().unwrap_or_default(),
            show: show(&entry["media"], now),
        })
        .collect();
    Ok((
        airings,
        data["Page"]["pageInfo"]["hasNextPage"]
            .as_bool()
            .unwrap_or(false),
    ))
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn show(media: &Value, now: i64) -> Show {
    let mut show = Show {
        id: media["id"].as_i64().unwrap_or_default(),
        id_mal: media["idMal"].as_i64(),
        romaji: text(&media["title"]["romaji"]),
        english: text(&media["title"]["english"]),
        native: text(&media["title"]["native"]),
        synonyms: media["synonyms"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        format: text(&media["format"]),
        status: text(&media["status"]),
        episodes: media["episodes"].as_u64().map(|n| n as u32),
        duration: media["duration"].as_u64().map(|n| n as u32),
        season: text(&media["season"]),
        year: media["seasonYear"].as_u64().map(|n| n as u32),
        score: media["averageScore"].as_u64().map(|n| n as u32),
        popularity: media["popularity"].as_u64().map(|n| n as u32),
        favourites: media["favourites"].as_u64().map(|n| n as u32),
        genres: media["genres"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| g.as_str().map(str::to_string))
            .collect(),
        studio: text(&media["studios"]["nodes"][0]["name"]),
        description: plain_description(media["description"].as_str().unwrap_or_default()),
        cover: text(&media["coverImage"]["large"]),
        banner: text(&media["bannerImage"]),
        fetched_at: now,
        next_episode: media["nextAiringEpisode"]["episode"]
            .as_u64()
            .map(|n| n as u32),
        next_airing: media["nextAiringEpisode"]["airingAt"].as_i64(),
        ..Show::default()
    };
    for edge in media["relations"]["edges"].as_array().into_iter().flatten() {
        let node = &edge["node"];
        if node["type"] != "ANIME" || node["format"] == "MUSIC" {
            continue;
        }
        show.related.push(Related {
            relation: text(&edge["relationType"]),
            show: crate::api::show(node, now),
        });
    }
    for edge in media["characters"]["edges"]
        .as_array()
        .into_iter()
        .flatten()
    {
        show.characters.push(Character {
            name: text(&edge["node"]["name"]["full"]),
            role: text(&edge["role"]),
            image: text(&edge["node"]["image"]["medium"]),
            voice: text(&edge["voiceActors"][0]["name"]["full"]),
        });
    }
    for episode in media["streamingEpisodes"].as_array().into_iter().flatten() {
        let title = episode["title"].as_str().unwrap_or_default();
        let Some((number, name)) = streaming_title(title) else {
            continue;
        };
        show.episode_info
            .entry(number)
            .or_insert_with(|| EpisodeInfo {
                title: name.to_string(),
                image: text(&episode["thumbnail"]),
                ..EpisodeInfo::default()
            });
    }
    show
}

fn streaming_title(title: &str) -> Option<(u32, &str)> {
    let rest = title.strip_prefix("Episode ")?;
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let number = rest[..digits].parse().ok()?;
    let name = rest[digits..]
        .trim_start_matches([' ', '-', ':', '–'])
        .trim();
    Some((number, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_titles_split_into_number_and_name() {
        assert_eq!(
            streaming_title("Episode 3 - Killing Magic"),
            Some((3, "Killing Magic"))
        );
        assert_eq!(streaming_title("Episode 12"), Some((12, "")));
        assert_eq!(streaming_title("Special"), None);
    }

    #[test]
    fn recommendations_skip_missing_and_adult_entries() {
        let data = json!({ "Media": { "recommendations": { "nodes": [
            { "mediaRecommendation": { "id": 108465, "format": "TV", "episodes": 11,
                "title": { "romaji": "Mushoku Tensei" } } },
            { "mediaRecommendation": null },
            { "mediaRecommendation": { "id": 9, "isAdult": true, "title": { "romaji": "X" } } }
        ] } } });
        let shows = recommended_shows(&data, 3);
        assert_eq!(shows.len(), 1);
        assert_eq!(shows[0].id, 108465);
        assert_eq!(shows[0].episodes, Some(11));
    }

    #[test]
    fn details_read_the_media_object() {
        let media = json!({
            "id": 154587, "idMal": 52991, "format": "TV", "status": "FINISHED", "episodes": 28, "duration": 24,
            "season": "FALL", "seasonYear": 2023, "averageScore": 89, "genres": ["Adventure", "Drama"],
            "title": {"romaji": "Sousou no Frieren", "english": "Frieren: Beyond Journey's End", "native": "葬送のフリーレン"},
            "description": "An elf.<br>(Source: Crunchyroll)", "coverImage": {"large": "https://c"}, "bannerImage": null,
            "studios": {"nodes": [{"name": "Madhouse"}]},
            "streamingEpisodes": [{"title": "Episode 2 - It Didn't Have to Be Magic...", "thumbnail": "https://t2"}]
        });
        let show = show(&media, 5);
        assert_eq!(show.studio, "Madhouse");
        assert_eq!(show.description, "An elf.");
        assert_eq!(show.banner, "");
        assert_eq!(
            show.episode(2).unwrap().title,
            "It Didn't Have to Be Magic..."
        );
        assert_eq!(show.episode(2).unwrap().image, "https://t2");
        assert_eq!(show.fetched_at, 5);
    }

    fn monogatari() -> Value {
        serde_json::from_str(include_str!("../testdata/anilist-monogatari.json")).unwrap()
    }

    fn searched(fixture: &Value, title: &str) -> Vec<Candidate> {
        let index = fixture["titles"]
            .as_array()
            .unwrap()
            .iter()
            .position(|t| t == title)
            .unwrap_or_else(|| panic!("no recorded search for {title}"));
        fixture["search"]["data"][format!("q{index}")]["media"]
            .as_array()
            .unwrap()
            .iter()
            .map(candidate)
            .collect()
    }

    fn mtbb_library() -> Vec<mio_core::library::Series> {
        let second = "Monogatari Series Second Season";
        let folders = [
            ("01 - Bakemonogatari", "Bakemonogatari", 1..=15, ""),
            ("02 - Kizumonogatari", "Kizumonogatari", 1..=3, ""),
            ("03 - Nisemonogatari", "Nisemonogatari", 1..=11, ""),
            (
                "04 - Nekomonogatari (Black)",
                "Nekomonogatari (Black)",
                1..=4,
                "v2",
            ),
            ("05 - Nekomonogatari (White)", second, 1..=5, ""),
            ("06 - Kabukimonogatari", second, 6..=9, ""),
            ("07 - Hanamonogatari aaa", "Hanamonogatari", 1..=5, ""),
            ("08 - Otorimonogatari", second, 10..=13, ""),
            ("09 - Onimonogatari", second, 14..=17, ""),
            ("10 - Koimonogatari", second, 18..=23, ""),
            ("11 - Tsukimonogatari", "Tsukimonogatari", 1..=4, ""),
            ("12 - Koyomimonogatari", "Koyomimonogatari", 1..=12, ""),
            ("13 - Owarimonogatari S1", "Owarimonogatari", 1..=12, ""),
            ("14 - Owarimonogatari S2", "Owarimonogatari S2", 1..=7, ""),
            (
                "15 - Zoku Owarimonogatari",
                "Zoku Owarimonogatari",
                1..=6,
                "",
            ),
        ];
        let files = folders.into_iter().flat_map(|(folder, title, numbers, version)| {
            numbers.map(move |n| mio_core::media::FileEntry {
                path: format!(
                    "D:/[MTBB] Monogatari Series (BD 1080p)/{folder}/[MTBB] {title} - {n:02}{version} [1AA860BA].mkv"
                )
                .into(),
                size: 1,
                modified: 0,
            })
        });
        mio_core::library::build_library(files).series
    }

    fn picked(fixture: &Value, query: &crate::matching::Query) -> Option<Candidate> {
        let mut candidates = searched(fixture, &query.title);
        if query.season > 1 {
            for c in searched(fixture, &format!("{} season {}", query.title, query.season)) {
                if candidates.iter().all(|x| x.id != c.id) {
                    candidates.push(c);
                }
            }
        }
        let (index, _) = crate::matching::best(query, &candidates)?;
        Some(candidates.swap_remove(index))
    }

    #[test]
    fn every_monogatari_folder_matches_its_entry_and_kizumonogatari_runs_through_its_three_movies()
    {
        let fixture = monogatari();
        let sequels = sequels_of(&fixture["sequels"]["data"]);
        let mut picks = Vec::new();
        let mut split = Vec::new();
        for series in mtbb_library() {
            for query in crate::matching::queries(&series) {
                let pick = picked(&fixture, &query).unwrap();
                let mut walk = crate::matching::Walk::start(&query, &pick).unwrap();
                while walk.open() {
                    let at = walk.at;
                    walk.step(&query, sequels.get(&at).into_iter().flatten());
                }
                if !walk.parts.is_empty() {
                    split.push((query.key.clone(), walk.parts));
                }
                picks.push((query.key, pick.id));
            }
        }
        let picks: Vec<(&str, i64)> = picks.iter().map(|(k, id)| (k.as_str(), *id)).collect();
        assert_eq!(
            picks,
            [
                ("bakemonogatari#1", 5081),
                ("hanamonogatari#1", 20593),
                ("kizumonogatari#1", 9260),
                ("koyomimonogatari#1", 21520),
                ("monogatari series second season#1", 17074),
                ("nekomonogatari black#1", 15689),
                ("nisemonogatari#1", 11597),
                ("owarimonogatari#1", 21262),
                ("owarimonogatari#2", 21745),
                ("tsukimonogatari#1", 20918),
                ("zoku owarimonogatari#1", 100815),
            ]
        );
        assert_eq!(
            split,
            [("kizumonogatari#1".to_string(), vec![(2, 21399), (3, 21400)])]
        );
    }

    #[test]
    fn search_results_carry_their_sequels_prequels_and_summaries() {
        let kizu = searched(&monogatari(), "Kizumonogatari");
        let second = kizu.iter().find(|c| c.id == 21399).unwrap();
        assert_eq!(second.format, "MOVIE");
        assert_eq!(second.episodes, Some(1));
        assert_eq!(second.sequels, [21400]);
        assert_eq!(second.prequels, [9260]);
        assert_eq!(second.summaries, [181970]);
    }

    #[test]
    fn a_sequel_with_another_name_is_not_walked_into() {
        let fixture = monogatari();
        let sequels = sequels_of(&fixture["sequels"]["data"]);
        let kuro = searched(&fixture, "Nekomonogatari")
            .into_iter()
            .find(|c| c.id == 15689)
            .unwrap();
        let query = crate::matching::Query {
            key: "nekomonogatari#1".into(),
            title: "Nekomonogatari".into(),
            season: 1,
            year: None,
            files: 5,
            max_episode: Some(5),
            signals: true,
        };
        let mut walk = crate::matching::Walk::start(&query, &kuro).unwrap();
        walk.step(&query, sequels.get(&15689).into_iter().flatten());
        assert!(!walk.open());
        assert!(walk.parts.is_empty());
    }
}
