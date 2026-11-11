use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::matching::Candidate;
use crate::model::{Character, EpisodeInfo, Related, Show, fix_quotes, plain_description};
use crate::pace::{Pacer, Priority};

const ANILIST: &str = "https://graphql.anilist.co";
const ANIZIP: &str = "https://api.ani.zip/mappings";
const KITSU: &str = "https://kitsu.app/api/edge";
const KITSU_PAGE: u32 = 20;
const KITSU_PAGES: u32 = 10;
static ANILIST_PACE: Pacer = Pacer::new(Duration::from_millis(2300), 4);

pub fn pace_anilist(priority: Priority) -> bool {
    if let Some(until) = ANILIST_PACE.blocked_until()
        && until.saturating_duration_since(Instant::now()) > SHORT_WAIT
    {
        return false;
    }
    ANILIST_PACE.take(priority);
    true
}

pub fn anilist_limited(wait: Duration) {
    ANILIST_PACE.block_until(Instant::now() + wait.min(LONGEST_WAIT));
}
const SHORT_WAIT: Duration = Duration::from_secs(3);
const LIMIT_WINDOW: Duration = Duration::from_secs(60);
const LONGEST_WAIT: Duration = Duration::from_secs(65);
const MAX_JSON: u64 = 32 << 20;
const MAX_IMAGE: u64 = 12 << 20;

#[derive(Debug)]
pub struct Offline;

impl std::fmt::Display for Offline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("offline")
    }
}

impl std::error::Error for Offline {}

pub fn is_offline(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Offline>().is_some()
}

#[derive(Debug)]
pub struct Transient;

impl std::fmt::Display for Transient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("connection dropped")
    }
}

impl std::error::Error for Transient {}

pub fn is_transient(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Transient>().is_some()
}

fn unreachable(error: &ureq::Error) -> bool {
    use std::io::ErrorKind;
    match error {
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => true,
        ureq::Error::Timeout(timeout) => {
            matches!(timeout, ureq::Timeout::Resolve | ureq::Timeout::Connect)
        }
        ureq::Error::Io(e) => !matches!(
            e.kind(),
            ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe
                | ErrorKind::UnexpectedEof
                | ErrorKind::TimedOut
                | ErrorKind::Interrupted
                | ErrorKind::WouldBlock
        ),
        _ => false,
    }
}

fn transport(error: ureq::Error) -> anyhow::Error {
    if unreachable(&error) {
        anyhow!(error).context(Offline)
    } else {
        anyhow!(error).context(Transient)
    }
}

#[derive(Debug)]
pub struct Limited {
    pub until: Instant,
}

impl std::fmt::Display for Limited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("rate-limited")
    }
}

impl std::error::Error for Limited {}

pub fn limited_until(error: &anyhow::Error) -> Option<Instant> {
    error.downcast_ref::<Limited>().map(|limited| limited.until)
}

fn header_u64(response: &ureq::http::Response<ureq::Body>, name: &str) -> Option<u64> {
    response
        .headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
}

fn reset_wait(response: &ureq::http::Response<ureq::Body>) -> Option<Duration> {
    let reset = header_u64(response, "x-ratelimit-reset")?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(Duration::from_secs(reset.saturating_sub(now) + 1))
}

fn retry_after(response: &ureq::http::Response<ureq::Body>) -> Duration {
    header_u64(response, "retry-after")
        .map(Duration::from_secs)
        .or_else(|| reset_wait(response))
        .unwrap_or(LIMIT_WINDOW)
        .clamp(Duration::from_secs(1), LONGEST_WAIT)
}

fn answer(mut value: Value) -> Result<Value> {
    let data = value["data"].take();
    let whole = data
        .as_object()
        .is_some_and(|fields| fields.values().all(|field| !field.is_null()));
    match value["errors"]
        .as_array()
        .filter(|errors| !errors.is_empty())
    {
        Some(errors) if !whole => bail!("GraphQL errors {}", Value::from(errors.clone())),
        _ if data.is_null() => bail!("AniList answered without data"),
        _ => Ok(data),
    }
}

fn anilist_url() -> String {
    std::env::var("MIO_ANILIST_URL").unwrap_or_else(|_| ANILIST.into())
}

#[derive(Clone)]
pub struct Http {
    agent: ureq::Agent,
    pub priority: Priority,
}

impl Default for Http {
    fn default() -> Self {
        Self::new()
    }
}

impl Http {
    pub fn new() -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_resolve(Some(Duration::from_secs(4)))
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(25)))
            .http_status_as_error(false)
            .user_agent(concat!("Mio/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self {
            agent,
            priority: Priority::default(),
        }
    }

    fn read(response: &mut ureq::http::Response<ureq::Body>, limit: u64) -> Result<Vec<u8>> {
        response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|e| anyhow!(e).context(Transient))
    }

    pub fn get(&mut self, url: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let mut response = self.agent.get(url).call().map_err(transport)?;
        match response.status().as_u16() {
            200 => Self::read(&mut response, limit).map(Some),
            404 | 410 => Ok(None),
            429 => Err(anyhow::Error::new(Limited {
                until: Instant::now() + retry_after(&response),
            })),
            status => bail!("GET {url}: HTTP {status}"),
        }
    }

    pub fn image(&mut self, url: &str) -> Result<Option<Vec<u8>>> {
        self.get(url, MAX_IMAGE)
    }

    pub fn anilist(&mut self, query: &str, variables: Value) -> Result<Value> {
        let body = serde_json::to_vec(&json!({ "query": query, "variables": variables }))?;
        let mut retried = false;
        loop {
            if let Some(until) = ANILIST_PACE.blocked_until()
                && until.saturating_duration_since(Instant::now()) > SHORT_WAIT
            {
                return Err(anyhow::Error::new(Limited { until }));
            }
            ANILIST_PACE.take(self.priority);
            let url = anilist_url();
            let mut response = self
                .agent
                .post(url.as_str())
                .header("Accept", "application/json")
                .header("Content-Type", "application/json")
                .send(&body[..])
                .map_err(transport)?;
            let status = response.status().as_u16();
            if status == 429 {
                let until = Instant::now() + retry_after(&response);
                ANILIST_PACE.block_until(until);
                if !retried && until.saturating_duration_since(Instant::now()) <= SHORT_WAIT {
                    retried = true;
                    continue;
                }
                return Err(anyhow::Error::new(Limited { until }));
            }
            if header_u64(&response, "x-ratelimit-remaining") == Some(0) {
                let wait = reset_wait(&response)
                    .unwrap_or(LIMIT_WINDOW)
                    .min(LONGEST_WAIT);
                ANILIST_PACE.block_until(Instant::now() + wait);
            }
            let bytes = Self::read(&mut response, MAX_JSON)?;
            let value: Value = serde_json::from_slice(&bytes)
                .context("AniList answered with something else than JSON")?;
            if status != 200 {
                bail!("AniList: HTTP {status}: {}", value["errors"]);
            }
            return answer(value);
        }
    }
}

const WEEK: i64 = 7 * 86_400;
const SEARCH_FIELDS: &str =
    "id format episodes seasonYear title { romaji english native } synonyms";
const CARD_FIELDS: &str = "id idMal format status episodes duration season seasonYear averageScore popularity favourites genres isAdult
    title { romaji english native } description(asHtml: false) coverImage { large } bannerImage
    studios(isMain: true) { nodes { name } } nextAiringEpisode { episode airingAt }";
const DETAIL_FIELDS: &str = "id idMal format status episodes duration season seasonYear averageScore popularity favourites genres isAdult synonyms
    title { romaji english native } description(asHtml: false) coverImage { large } bannerImage
    studios(isMain: true) { nodes { name } } nextAiringEpisode { episode airingAt }
    streamingEpisodes { title thumbnail }
    relations { edges { relationType node { id type format status episodes seasonYear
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
    Candidate {
        id: media["id"].as_i64().unwrap_or_default(),
        titles,
        format: media["format"].as_str().unwrap_or_default().to_string(),
        episodes: media["episodes"].as_u64().map(|n| n as u32),
        year: media["seasonYear"].as_u64().map(|n| n as u32),
    }
}

pub fn sequels(http: &mut Http, ids: &[i64]) -> Result<BTreeMap<i64, i64>> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let query = "query ($ids: [Int]) { Page(perPage: 50) { media(id_in: $ids, type: ANIME) {
        id relations { edges { relationType node { id type format } } } } } }";
    let data = http.anilist(query, json!({ "ids": ids }))?;
    let mut out = BTreeMap::new();
    for media in data["Page"]["media"].as_array().into_iter().flatten() {
        let sequel = media["relations"]["edges"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|e| {
                e["relationType"] == "SEQUEL"
                    && e["node"]["type"] == "ANIME"
                    && matches!(
                        e["node"]["format"].as_str(),
                        Some("TV" | "TV_SHORT" | "ONA")
                    )
            });
        if let (Some(id), Some(next)) = (
            media["id"].as_i64(),
            sequel.and_then(|e| e["node"]["id"].as_i64()),
        ) {
            out.insert(id, next);
        }
    }
    Ok(out)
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
        .filter(|(_, s)| s.next_airing.is_some_and(|at| at - now > WEEK))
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
    let Ok(data) = http.anilist(&query, Value::Object(variables)) else {
        return;
    };
    for (i, at) in delayed.into_iter().enumerate() {
        let aired = &data[format!("a{i}")]["airingSchedules"][0];
        shows[at].last_aired = aired["episode"]
            .as_u64()
            .zip(aired["airingAt"].as_i64())
            .map(|(episode, time)| (episode as u32, time));
    }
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
    per_page: u32,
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
                "l{i}: Page(page: 1, perPage: {per_page}) {{ media({args}) {{ {CARD_FIELDS} }} }}"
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

#[derive(Deserialize, Default)]
#[serde(default)]
struct AniZip {
    episodes: BTreeMap<String, AniZipEpisode>,
    mappings: serde_json::Map<String, Value>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AniZipEpisode {
    title: BTreeMap<String, Option<String>>,
    overview: Option<String>,
    summary: Option<String>,
    image: Option<String>,
    runtime: Option<u32>,
    length: Option<u32>,
    airdate: Option<String>,
    #[serde(rename = "anidbEid")]
    anidb_eid: Option<u32>,
    #[serde(rename = "tvdbId")]
    tvdb_eid: Option<u32>,
    #[serde(rename = "seasonNumber")]
    season_number: Option<u32>,
    #[serde(rename = "absoluteEpisodeNumber")]
    absolute_number: Option<u32>,
}

fn anizip_url(id: i64) -> String {
    let base = std::env::var("MIO_ANIZIP_URL").unwrap_or_else(|_| ANIZIP.into());
    if id < 0 {
        format!("{base}?mal_id={}", -id)
    } else {
        format!("{base}?anilist_id={id}")
    }
}

#[derive(Default)]
pub struct Episodes {
    pub list: BTreeMap<u32, EpisodeInfo>,
    pub mappings: serde_json::Map<String, Value>,
    pub kitsu: BTreeMap<u32, EpisodeInfo>,
    opens_with_compilation: bool,
}

impl Episodes {
    pub fn drop_compilation(&mut self, count: Option<u32>) -> bool {
        let extra = self.opens_with_compilation && count == Some(self.list.len() as u32 - 1);
        if extra {
            self.list = std::mem::take(&mut self.list)
                .into_iter()
                .filter(|(number, _)| *number > 1)
                .map(|(number, info)| (number - 1, info))
                .collect();
        }
        extra
    }
}

fn opens_with_compilation(episodes: &BTreeMap<String, AniZipEpisode>) -> bool {
    let length = |n: u32| {
        episodes
            .get(&n.to_string())
            .and_then(|e| e.length)
            .map(u64::from)
    };
    let numbered = episodes.keys().filter(|k| k.parse::<u32>().is_ok()).count() as u32;
    let rest = (2..=numbered).map(length).sum::<Option<u64>>();
    match (numbered >= 3, length(1), rest) {
        (true, Some(whole), Some(rest)) => whole * 5 >= rest * 4 && whole * 5 <= rest * 6,
        _ => false,
    }
}

fn numbered_part(title: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    title
        .strip_prefix("Part ")
        .and_then(|rest| rest.split_once(" of "))
        .is_some_and(|(part, total)| digits(part) && digits(total))
}

pub fn episodes(http: &mut Http, id: i64) -> Result<Episodes> {
    let Some(bytes) = http.get(&anizip_url(id), MAX_JSON)? else {
        return Ok(Default::default());
    };
    let mut found = parse_anizip(&bytes)?;
    let missing = lacking(&found.list);
    if let Some(kitsu) = found.mappings.get("kitsu_id").and_then(Value::as_i64)
        && !missing.is_empty()
    {
        match kitsu_episodes(http, kitsu, &missing) {
            Ok(episodes) => found.kitsu = episodes,
            Err(e) => eprintln!("mio: no Kitsu episodes for Kitsu {kitsu}: {e:#}"),
        }
    }
    Ok(found)
}

pub fn lacking(list: &BTreeMap<u32, EpisodeInfo>) -> Vec<u32> {
    let mut seen = HashMap::new();
    for info in list.values() {
        if !info.synopsis.is_empty() {
            *seen.entry(synopsis_key(&info.synopsis)).or_insert(0) += 1;
        }
    }
    list.iter()
        .filter(|(_, e)| {
            e.image.is_empty()
                || e.synopsis.is_empty()
                || seen.get(&synopsis_key(&e.synopsis)).is_some_and(|n| *n > 1)
        })
        .map(|(n, _)| *n)
        .collect()
}

pub fn synopsis_key(synopsis: &str) -> String {
    synopsis
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .take(80)
        .collect()
}

fn kitsu_episodes(http: &mut Http, id: i64, missing: &[u32]) -> Result<BTreeMap<u32, EpisodeInfo>> {
    let base = std::env::var("MIO_KITSU_URL").unwrap_or_else(|_| KITSU.into());
    let (Some(&first), Some(&last)) = (missing.first(), missing.last()) else {
        return Ok(BTreeMap::new());
    };
    let mut episodes = BTreeMap::new();
    let mut offset = first.saturating_sub(1) / KITSU_PAGE * KITSU_PAGE;
    for _ in 0..KITSU_PAGES {
        let url = format!(
            "{base}/anime/{id}/episodes?sort=number&page%5Blimit%5D={KITSU_PAGE}&page%5Boffset%5D={offset}"
        );
        let Some(bytes) = http.get(&url, MAX_JSON)? else {
            break;
        };
        let (page, more) = parse_kitsu(&bytes)?;
        let reached = page.last_key_value().is_some_and(|(n, _)| *n >= last);
        episodes.extend(page);
        if !more || reached {
            break;
        }
        offset += KITSU_PAGE;
    }
    Ok(episodes)
}

fn parse_kitsu(bytes: &[u8]) -> Result<(BTreeMap<u32, EpisodeInfo>, bool)> {
    let value: Value =
        serde_json::from_slice(bytes).context("Kitsu answered with something else than JSON")?;
    let page = value["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|episode| {
            let attributes = &episode["attributes"];
            let number = u32::try_from(attributes["number"].as_u64()?).ok()?;
            let thumbnail = &attributes["thumbnail"];
            let image = ["original", "large"]
                .iter()
                .find_map(|size| thumbnail[*size].as_str().filter(|u| !u.is_empty()))
                .unwrap_or_default();
            let synopsis = ["synopsis", "description"]
                .iter()
                .find_map(|key| attributes[*key].as_str().filter(|s| !s.trim().is_empty()))
                .map(|s| plain_description(&fix_quotes(s)))
                .unwrap_or_default();
            if image.is_empty() && synopsis.is_empty() {
                return None;
            }
            let info = EpisodeInfo {
                image: image.to_string(),
                synopsis,
                ..EpisodeInfo::default()
            };
            Some((number, info))
        })
        .collect();
    Ok((page, value["links"]["next"].is_string()))
}

pub fn mal_id(http: &mut Http, anilist_id: i64) -> Result<Option<i64>> {
    let Some(bytes) = http.get(&anizip_url(anilist_id), MAX_JSON)? else {
        return Ok(None);
    };
    let value: Value =
        serde_json::from_slice(&bytes).context("ani.zip answered with something else than JSON")?;
    Ok(value["mappings"]["mal_id"].as_i64())
}

fn parse_anizip(bytes: &[u8]) -> Result<Episodes> {
    let data: AniZip =
        serde_json::from_slice(bytes).context("ani.zip answered with something unexpected")?;
    let opens_with_compilation = opens_with_compilation(&data.episodes);
    let pick = |e: &AniZipEpisode, keys: &[&str]| {
        keys.iter()
            .find_map(|k| {
                e.title
                    .get(*k)
                    .cloned()
                    .flatten()
                    .filter(|t| !t.trim().is_empty())
            })
            .unwrap_or_default()
    };
    let list = data
        .episodes
        .into_iter()
        .filter_map(|(key, e)| {
            let number = key.parse::<u32>().ok()?;
            let synopsis = e
                .overview
                .clone()
                .or(e.summary.clone())
                .map(|s| plain_description(&fix_quotes(&s)))
                .unwrap_or_default();
            let order: &[&str] = if numbered_part(&pick(&e, &["en"])) {
                &["x-jat", "en", "ja"]
            } else {
                &["en", "x-jat", "ja"]
            };
            Some((
                number,
                EpisodeInfo {
                    title: fix_quotes(&pick(&e, order)),
                    synopsis,
                    image: e.image.clone().unwrap_or_default(),
                    minutes: e.runtime.or(e.length).filter(|m| *m > 0),
                    aired: e.airdate.clone().unwrap_or_default(),
                    anidb_eid: e.anidb_eid,
                    tvdb_eid: e.tvdb_eid,
                    season_number: e.season_number,
                    absolute_number: e.absolute_number,
                },
            ))
        })
        .collect();
    Ok(Episodes {
        list,
        mappings: data.mappings,
        kitsu: BTreeMap::new(),
        opens_with_compilation,
    })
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
    fn kitsu_pages_give_numbered_stills_and_descriptions_and_say_whether_more_follow() {
        let json = r#"{"data":[
            {"attributes":{"number":2,"thumbnail":{"original":"https://k/2.jpg"}}},
            {"attributes":{"number":3,"thumbnail":null,"synopsis":"Nadeko doesn`t go to school.\n\n(Source: Crunchyroll)"}},
            {"attributes":{"number":5,"thumbnail":null,"synopsis":" "}},
            {"attributes":{"number":null,"thumbnail":{"original":"https://k/x.jpg"}}},
            {"attributes":{"number":4,"thumbnail":{"original":"","large":"https://k/4l.jpg"}}}
        ],"links":{"next":"https://kitsu.app/api/edge/anime/1/episodes?page=2"}}"#;
        let (page, more) = parse_kitsu(json.as_bytes()).unwrap();
        let images: Vec<(u32, &str)> = page.iter().map(|(n, e)| (*n, e.image.as_str())).collect();
        assert_eq!(
            images,
            [(2, "https://k/2.jpg"), (3, ""), (4, "https://k/4l.jpg")]
        );
        assert_eq!(page[&3].synopsis, "Nadeko doesn't go to school.");
        assert!(page[&2].synopsis.is_empty());
        assert!(more);
        let (_, more) = parse_kitsu(br#"{"data":[],"links":{}}"#).unwrap();
        assert!(!more);
    }

    #[test]
    fn episodes_lack_a_still_a_description_or_one_of_their_own() {
        let info = |image: &str, synopsis: &str| EpisodeInfo {
            image: image.into(),
            synopsis: synopsis.into(),
            ..EpisodeInfo::default()
        };
        let list = BTreeMap::from([
            (1, info("a", "Nadeko draws.")),
            (2, info("", "Koyomi runs.")),
            (3, info("c", "")),
            (4, info("d", "Shinobu eats.")),
            (5, info("e", "nadeko DRAWS")),
        ]);
        assert_eq!(lacking(&list), [1, 2, 3, 5]);
    }

    #[test]
    fn anizip_episodes_take_english_titles_and_skip_specials() {
        let json = r#"{"episodes":{
            "1":{"title":{"ja":"冒険の終わり","en":"The Journey`s End","x-jat":"Bouken no Owari"},"overview":"The world celebrates.","image":"https://x/1.jpg","runtime":26,"length":30,"airdate":"2023-09-29","anidbEid":271,"tvdbId":9001,"seasonNumber":1,"absoluteEpisodeNumber":1},
            "2":{"title":{"x-jat":"Betsu ni"},"summary":"Magic.\nSource: Crunchyroll","length":24},
            "S1":{"title":{"en":"Special"}}
        },"mappings":{"anidb_id":17617,"thetvdb_id":424536,"imdb_id":"tt22248376"}}"#;
        let Episodes {
            list: episodes,
            mappings,
            ..
        } = parse_anizip(json.as_bytes()).unwrap();
        assert_eq!(episodes.len(), 2);
        let first = &episodes[&1];
        assert_eq!(first.title, "The Journey's End");
        assert_eq!(first.synopsis, "The world celebrates.");
        assert_eq!(first.minutes, Some(26));
        assert_eq!(first.aired, "2023-09-29");
        assert_eq!(
            (
                first.anidb_eid,
                first.tvdb_eid,
                first.season_number,
                first.absolute_number
            ),
            (Some(271), Some(9001), Some(1), Some(1))
        );
        assert_eq!(mappings["anidb_id"], 17617);
        assert_eq!(mappings["imdb_id"], "tt22248376");
        assert_eq!(episodes[&2].anidb_eid, None);
        assert_eq!(episodes[&2].title, "Betsu ni");
        assert_eq!(episodes[&2].synopsis, "Magic.");
        assert_eq!(episodes[&2].minutes, Some(24));
    }

    fn anizip_with_lengths(lengths: &[u32]) -> Episodes {
        let entries: Vec<String> = lengths
            .iter()
            .enumerate()
            .map(|(i, length)| {
                format!(
                    r#""{}":{{"title":{{"en":"E{i}"}},"length":{length}}}"#,
                    i + 1
                )
            })
            .collect();
        let json = format!(r#"{{"episodes":{{{}}}}}"#, entries.join(","));
        parse_anizip(json.as_bytes()).unwrap()
    }

    #[test]
    fn a_leading_compilation_of_the_parts_is_dropped() {
        let json = r#"{"episodes":{
            "1":{"title":{"en":"TV Special"},"runtime":25,"length":100,"tvdbId":5020935},
            "2":{"title":{"ja":"其ノ壹","en":"Part 1 of 4","x-jat":"Yotsugi Doll Sono Ichi"},"runtime":25,"length":25,"tvdbId":5087117},
            "3":{"title":{"ja":"其ノ貳","en":"Part 2 of 4","x-jat":"Yotsugi Doll Sono Ni"},"runtime":25,"length":25},
            "4":{"title":{"ja":"其ノ參","en":"Part 3 of 4","x-jat":"Yotsugi Doll Sono San"},"runtime":25,"length":25},
            "5":{"title":{"ja":"其ノ肆","en":"Part 4 of 4","x-jat":"Yotsugi Doll Sono Yon"},"length":35}
        }}"#;
        let mut found = parse_anizip(json.as_bytes()).unwrap();
        assert!(found.drop_compilation(Some(4)));
        assert_eq!(found.list.len(), 4);
        assert_eq!(found.list[&1].title, "Yotsugi Doll Sono Ichi");
        assert_eq!(found.list[&1].tvdb_eid, Some(5087117));
        assert_eq!(found.list[&4].title, "Yotsugi Doll Sono Yon");
        assert_eq!(found.list[&4].minutes, Some(35));
    }

    #[test]
    fn a_long_premiere_is_kept() {
        let mut same_count = anizip_with_lengths(&[75, 25, 25, 25]);
        assert!(!same_count.drop_compilation(Some(4)));
        assert_eq!(same_count.list.len(), 4);

        let mut extra_entry =
            anizip_with_lengths(&[85, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25]);
        assert!(!extra_entry.drop_compilation(Some(11)));
        assert_eq!(extra_entry.list[&1].title, "E0");
    }

    #[test]
    fn an_unknown_count_or_length_keeps_every_entry() {
        assert!(!anizip_with_lengths(&[100, 25, 25, 25, 25]).drop_compilation(None));
        let json = r#"{"episodes":{"1":{"length":100},"2":{"length":50},"3":{}}}"#;
        assert!(
            !parse_anizip(json.as_bytes())
                .unwrap()
                .drop_compilation(Some(2))
        );
    }

    #[test]
    fn only_numbered_parts_give_way_to_romaji() {
        assert!(numbered_part("Part 1 of 4"));
        assert!(!numbered_part("Part of Your World"));
        assert!(!numbered_part("Part Two of Three"));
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

    #[test]
    fn an_answer_with_errors_and_missing_parts_is_not_taken() {
        let whole = json!({"data": {"q0": {"media": []}, "q1": {"media": [{"id": 1}]}}});
        assert_eq!(answer(whole).unwrap()["q1"]["media"][0]["id"], 1);
        let partial = json!({"data": {"q0": {"media": []}, "q1": null}, "errors": [{"message": "Internal Server Error"}]});
        assert!(answer(partial).is_err());
        let none =
            json!({"data": null, "errors": [{"message": "Too Many Requests.", "status": 429}]});
        assert!(answer(none).is_err());
        let warned =
            json!({"data": {"Page": {"media": []}}, "errors": [{"message": "deprecated"}]});
        assert!(answer(warned).is_ok());
        assert!(answer(json!({})).is_err());
    }

    #[test]
    fn a_refusal_for_now_says_when_to_ask_again() {
        let until = Instant::now() + Duration::from_secs(9);
        assert_eq!(
            limited_until(&anyhow::Error::new(Limited { until })),
            Some(until)
        );
        assert_eq!(limited_until(&anyhow!("HTTP 500")), None);
    }
}
