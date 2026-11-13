use std::sync::LazyLock;

use mio_anilist::Show;
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentQuery {
    pub anilist_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode_count: Option<u32>,
    pub media: Value,
    pub mappings_a: Value,
    pub mappings_e: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub absolute_episode: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anidb_aid: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anidb_eid: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tvdb_aid: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tvdb_eid: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imdb_aid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mvdb_aid: Option<i64>,
    pub titles: Vec<String>,
    pub resolution: String,
    pub exclusions: Vec<String>,
}

fn number(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn titles(show: &Show) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in [
        &show.romaji,
        &show.english,
        &show.native,
        &show.title().to_string(),
    ]
    .into_iter()
    .chain(show.synonyms.iter())
    {
        if name.chars().count() > 3 && !names.contains(name) {
            names.push(name.clone());
        }
    }
    static SEASON_A: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(\d)(?:nd|rd|th) Season").expect("static regex is valid")
    });
    static SEASON_B: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)Season (\d)").expect("static regex is valid"));
    let (season_a, season_b) = (&*SEASON_A, &*SEASON_B);
    let mut out: Vec<String> = Vec::new();
    let mut push = |title: String| out.push(title);
    for name in names {
        let mut variants: Vec<String> = Vec::new();
        for v in [
            name.clone(),
            name.replace('-', " "),
            name.replace('\'', ""),
            name.replace('"', ""),
            name.replace('-', " ").replace(['\'', '"'], ""),
        ] {
            if !variants.contains(&v) {
                variants.push(v);
            }
        }
        for variant in variants {
            push(variant.clone());
            if let Some(c) = season_b.captures(&variant) {
                push(
                    season_b
                        .replace(&variant, format!("S{}", &c[1]))
                        .into_owned(),
                );
            } else if let Some(c) = season_a.captures(&variant) {
                push(
                    season_a
                        .replace(&variant, format!("S{}", &c[1]))
                        .into_owned(),
                );
            }
        }
    }
    out
}

fn media(show: &Show) -> Value {
    json!({
        "id": show.id,
        "idMal": show.id_mal,
        "title": {
            "romaji": show.romaji,
            "english": show.english,
            "native": show.native,
            "userPreferred": show.title(),
        },
        "synonyms": show.synonyms,
        "format": show.format,
        "status": show.status,
        "episodes": show.episodes,
        "duration": show.duration,
        "season": show.season,
        "seasonYear": show.year,
        "averageScore": show.score,
        "popularity": show.popularity,
        "favourites": show.favourites,
        "genres": show.genres,
        "nextAiringEpisode": show.next_episode.map(|episode| json!({ "episode": episode, "airingAt": show.next_airing })),
    })
}

fn episode_count(show: &Show) -> Option<u32> {
    show.episodes.or_else(|| {
        show.next_episode
            .map(|n| n.saturating_sub(1))
            .filter(|n| *n > 0)
    })
}

pub fn build(show: &Show, episode: Option<u32>, resolution: &str) -> TorrentQuery {
    let mappings = &show.mappings;
    let anidb_aid = number(mappings.get("anidb_id"));
    let tvdb_aid = number(mappings.get("thetvdb_id"));
    let info = episode.and_then(|e| show.episode_info.get(&e));

    let mut mappings_e = Map::new();
    if let (Some(e), Some(info)) = (episode, info) {
        mappings_e.insert("episodeNumber".into(), json!(e));
        if let Some(v) = info.anidb_eid {
            mappings_e.insert("anidbEid".into(), json!(v));
        }
        if let Some(v) = info.tvdb_eid {
            mappings_e.insert("tvdbId".into(), json!(v));
        }
        if let Some(v) = info.season_number {
            mappings_e.insert("seasonNumber".into(), json!(v));
        }
        if let Some(v) = info.absolute_number {
            mappings_e.insert("absoluteEpisodeNumber".into(), json!(v));
        }
        if !info.aired.is_empty() {
            mappings_e.insert("airdate".into(), json!(info.aired));
        }
    }

    TorrentQuery {
        anilist_id: show.id,
        episode_count: episode_count(show),
        media: media(show),
        mappings_a: Value::Object(mappings.clone()),
        season: info.and_then(|i| i.season_number),
        episode,
        absolute_episode: info
            .and_then(|i| i.absolute_number)
            .or(episode.filter(|_| info.is_some())),
        anidb_aid,
        anidb_eid: anidb_aid.and(info.and_then(|i| i.anidb_eid)).map(i64::from),
        tvdb_aid,
        tvdb_eid: tvdb_aid.and(info.and_then(|i| i.tvdb_eid)).map(i64::from),
        imdb_aid: mappings
            .get("imdb_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        mvdb_aid: number(mappings.get("themoviedb_id")),
        mappings_e: Value::Object(mappings_e),
        titles: titles(show),
        resolution: resolution.to_string(),
        exclusions: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Show {
        serde_json::from_value(json!({
            "id": 154587, "id_mal": 52991, "romaji": "Sousou no Frieren", "english": "Frieren: Beyond Journey's End",
            "native": "葬送のフリーレン", "synonyms": ["Frieren at the Funeral", "Sousou no Frieren 2nd Season"],
            "format": "TV", "status": "FINISHED", "episodes": 28, "duration": 24, "season": "FALL", "year": 2023, "score": 89,
            "genres": ["Adventure"], "full": true,
            "mappings": { "anidb_id": 17617, "imdb_id": "tt22248376", "thetvdb_id": 424536, "themoviedb_id": "209867", "mal_id": 52991 },
            "episode_info": { "5": { "title": "Five", "aired": "2023-10-13", "anidb_eid": 271000, "tvdb_eid": 9000005, "season_number": 1, "absolute_number": 5 } }
        }))
        .unwrap()
    }

    #[test]
    fn every_field_is_there_with_shirus_names() {
        let query = serde_json::to_value(build(&fixture(), Some(5), "1080")).unwrap();
        let m = query.as_object().unwrap();
        for key in [
            "anilistId",
            "episodeCount",
            "media",
            "mappingsA",
            "mappingsE",
            "season",
            "episode",
            "absoluteEpisode",
            "anidbAid",
            "anidbEid",
            "tvdbAid",
            "tvdbEid",
            "imdbAid",
            "mvdbAid",
            "titles",
            "resolution",
            "exclusions",
        ] {
            assert!(m.contains_key(key), "missing {key}: {query}");
        }
        assert_eq!(query["anilistId"], 154587);
        assert_eq!(query["episode"], 5);
        assert_eq!(query["episodeCount"], 28);
        assert_eq!(query["resolution"], "1080");
        assert_eq!(query["exclusions"], json!([]));
        assert_eq!(query["anidbAid"], 17617);
        assert_eq!(query["anidbEid"], 271000);
        assert_eq!(query["tvdbAid"], 424536);
        assert_eq!(query["tvdbEid"], 9000005);
        assert_eq!(query["imdbAid"], "tt22248376");
        assert_eq!(query["mvdbAid"], 209867);
        assert_eq!(query["season"], 1);
        assert_eq!(query["absoluteEpisode"], 5);
        assert_eq!(query["mappingsA"]["anidb_id"], 17617);
        assert_eq!(query["mappingsE"]["anidbEid"], 271000);
        assert_eq!(query["mappingsE"]["airdate"], "2023-10-13");
        assert_eq!(query["media"]["id"], 154587);
        assert_eq!(query["media"]["idMal"], 52991);
        assert_eq!(query["media"]["title"]["romaji"], "Sousou no Frieren");
        assert_eq!(
            query["media"]["title"]["userPreferred"],
            "Frieren: Beyond Journey's End"
        );
        assert_eq!(query["media"]["seasonYear"], 2023);
        assert_eq!(query["media"]["synonyms"][0], "Frieren at the Funeral");
    }

    #[test]
    fn titles_have_the_variants_sources_search_by() {
        let titles = build(&fixture(), Some(5), "").titles;
        assert!(titles.contains(&"Sousou no Frieren".to_string()));
        assert!(titles.contains(&"葬送のフリーレン".to_string()));
        assert!(titles.contains(&"Frieren at the Funeral".to_string()));
        assert!(
            titles.contains(&"Frieren: Beyond Journeys End".to_string()),
            "quotes removed: {titles:?}"
        );
        assert!(
            titles.contains(&"Sousou no Frieren S2".to_string()),
            "2nd Season written S2: {titles:?}"
        );
        assert_eq!(
            titles.iter().filter(|t| *t == "Sousou no Frieren").count(),
            1
        );
    }

    #[test]
    fn a_movie_or_a_show_without_mappings_leaves_ids_out() {
        let show = Show {
            id: 1,
            romaji: "Kimi no Na wa".into(),
            format: "MOVIE".into(),
            episodes: Some(1),
            ..Show::default()
        };
        let query = serde_json::to_value(build(&show, None, "")).unwrap();
        assert!(query.get("anidbAid").is_none());
        assert!(query.get("episode").is_none());
        assert_eq!(query["episodeCount"], 1);
        assert_eq!(query["mappingsE"], json!({}));
    }
}
