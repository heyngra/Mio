use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;
use mio_store::Store;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::account::{Account, Provider};
use crate::http::{Error, Http};
use crate::profile::{anilist_url, mal_url};

const PER_CHUNK: u32 = 500;
const JOIN_BATCH: usize = 50;
const UNMATCHED_RECHECK: u64 = 7 * 86_400;
pub(crate) const MAL_FIELDS: &str = "list_status%7Bstart_date,finish_date,num_times_rewatched,comments%7D,num_episodes,nsfw,media_type,alternative_titles";

pub(crate) const ENTRY_FIELDS: &str = "id status progress score repeat notes private hiddenFromStatusLists createdAt updatedAt startedAt{year month day} completedAt{year month day} media{id idMal episodes isAdult format title{userPreferred romaji english native} coverImage{large}}";
const JOIN: &str = "query($ids:[Int]){Page(perPage:50){media(idMal_in:$ids,type:ANIME){id idMal}}}";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListStatus {
    Watching,
    Planning,
    Completed,
    Rewatching,
    Paused,
    Dropped,
}

impl ListStatus {
    pub const ALL: [ListStatus; 6] = [
        ListStatus::Watching,
        ListStatus::Planning,
        ListStatus::Completed,
        ListStatus::Rewatching,
        ListStatus::Paused,
        ListStatus::Dropped,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ListStatus::Watching => "Watching",
            ListStatus::Planning => "Planning",
            ListStatus::Completed => "Completed",
            ListStatus::Rewatching => "Rewatching",
            ListStatus::Paused => "Paused",
            ListStatus::Dropped => "Dropped",
        }
    }

    pub(crate) fn anilist(self) -> &'static str {
        name_of(&ANILIST, self).unwrap_or("CURRENT")
    }

    pub(crate) fn mal(self) -> &'static str {
        name_of(&MAL, self).unwrap_or("completed")
    }

    fn from_anilist(status: &str) -> Option<Self> {
        ANILIST.iter().find(|(_, n)| *n == status).map(|(s, _)| *s)
    }

    fn from_mal(status: &str, rewatching: bool) -> Option<Self> {
        if rewatching {
            return Some(ListStatus::Rewatching);
        }
        MAL.iter().find(|(_, n)| *n == status).map(|(s, _)| *s)
    }
}

const ANILIST: [(ListStatus, &str); 6] = [
    (ListStatus::Watching, "CURRENT"),
    (ListStatus::Planning, "PLANNING"),
    (ListStatus::Completed, "COMPLETED"),
    (ListStatus::Rewatching, "REPEATING"),
    (ListStatus::Paused, "PAUSED"),
    (ListStatus::Dropped, "DROPPED"),
];

const MAL: [(ListStatus, &str); 5] = [
    (ListStatus::Watching, "watching"),
    (ListStatus::Planning, "plan_to_watch"),
    (ListStatus::Completed, "completed"),
    (ListStatus::Paused, "on_hold"),
    (ListStatus::Dropped, "dropped"),
];

fn name_of(table: &[(ListStatus, &'static str)], status: ListStatus) -> Option<&'static str> {
    table.iter().find(|(s, _)| *s == status).map(|(_, n)| *n)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub media: i64,
    pub mal: Option<i64>,
    pub status: ListStatus,
    pub progress: u32,
    pub episodes: Option<u32>,
    pub score_raw: f64,
    pub repeat: u32,
    #[serde(default)]
    pub started: Option<String>,
    #[serde(default)]
    pub finished: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub adult: bool,
    pub updated_at: u64,
    #[serde(default)]
    pub created_at: Option<u64>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub title_english: String,
    #[serde(default)]
    pub title_native: String,
    #[serde(default)]
    pub cover: String,
    #[serde(default)]
    pub format: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct List {
    pub provider: Provider,
    pub user_id: u64,
    pub entries: Vec<Entry>,
    pub pulled_at: u64,
    #[serde(default)]
    pub joined: HashMap<i64, i64>,
    #[serde(default)]
    pub joined_at: u64,
}

impl List {
    fn blob_name(provider: Provider) -> String {
        format!("account-list-{}", provider.slug())
    }

    pub fn load(store: &dyn Store, account: &Account) -> Option<Self> {
        let list: List = mio_store::load_json(store, &Self::blob_name(account.provider))?;
        (list.user_id == account.user_id).then_some(list)
    }

    pub fn save(&self, store: &dyn Store) -> Result<()> {
        store.set_blob(&Self::blob_name(self.provider), &serde_json::to_vec(self)?)
    }

    pub fn forget(store: &dyn Store, provider: Provider) -> Result<()> {
        store.set_blob(&Self::blob_name(provider), b"")
    }

    pub fn get(&self, media: i64) -> Option<&Entry> {
        self.entries.iter().find(|e| e.media == media)
    }

    pub fn by_media(&self) -> HashMap<i64, &Entry> {
        self.entries.iter().map(|e| (e.media, e)).collect()
    }

    pub fn count(&self, status: ListStatus) -> usize {
        self.entries.iter().filter(|e| e.status == status).count()
    }

    pub fn visible(&self, show_adult: bool) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(move |e| show_adult || !e.adult)
    }
}

pub trait Gate {
    fn take(&self) -> bool;
    fn limited(&self, secs: u64);
    fn blocked_for(&self) -> u64 {
        0
    }
}

impl Gate for () {
    fn take(&self) -> bool {
        true
    }

    fn limited(&self, _secs: u64) {}
}

pub(crate) fn anilist_post(
    http: &Http,
    url: &str,
    body: &serde_json::Value,
    token: Option<&str>,
    gate: &dyn Gate,
) -> Result<crate::http::Reply, Error> {
    if !gate.take() {
        return Err(Error::Limited(gate.blocked_for()));
    }
    http.post_json(url, body, token)?.ok().inspect_err(|e| {
        if let Error::Limited(secs) = e {
            gate.limited(*secs);
        }
    })
}

pub fn pull(
    account: &Account,
    previous: Option<&List>,
    now: u64,
    gate: &dyn Gate,
) -> Result<List, Error> {
    pull_from(account, previous, now, gate, &anilist_url(), &mal_url())
}

fn pull_from(
    account: &Account,
    previous: Option<&List>,
    now: u64,
    gate: &dyn Gate,
    anilist: &str,
    mal: &str,
) -> Result<List, Error> {
    let http = Http::new(Duration::from_secs(60));
    let token = account.access_token.as_str();
    let (entries, joined, joined_at) = match account.provider {
        Provider::Anilist => (
            pull_anilist(&http, anilist, token, account.user_id, gate)?,
            HashMap::new(),
            0,
        ),
        Provider::Mal => {
            let mut entries = pull_mal(&http, mal, token)?;
            let (mut joined, mut joined_at) =
                previous.map_or_else(Default::default, |p| (p.joined.clone(), p.joined_at));
            if now.saturating_sub(joined_at) >= UNMATCHED_RECHECK {
                joined.retain(|_, id| *id > 0);
                joined_at = now;
            }
            join(&http, anilist, &mut entries, &mut joined, gate)?;
            (entries, joined, joined_at)
        }
    };
    Ok(List {
        provider: account.provider,
        user_id: account.user_id,
        entries,
        pulled_at: now,
        joined,
        joined_at,
    })
}

#[derive(Deserialize)]
pub(crate) struct Gql<T> {
    pub(crate) data: Option<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CollectionData {
    media_list_collection: Option<Collection>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Collection {
    has_next_chunk: Option<bool>,
    lists: Option<Vec<Option<Group>>>,
}

#[derive(Deserialize)]
struct Group {
    entries: Option<Vec<Option<AlEntry>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AlEntry {
    pub(crate) id: Option<i64>,
    status: Option<String>,
    progress: Option<u32>,
    score: Option<f64>,
    repeat: Option<u32>,
    notes: Option<String>,
    private: Option<bool>,
    hidden_from_status_lists: Option<bool>,
    updated_at: Option<u64>,
    created_at: Option<u64>,
    started_at: Option<FuzzyDate>,
    completed_at: Option<FuzzyDate>,
    media: Option<AlMedia>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AlMedia {
    id: i64,
    id_mal: Option<i64>,
    episodes: Option<u32>,
    is_adult: Option<bool>,
    format: Option<String>,
    title: Option<AlTitle>,
    cover_image: Option<AlCover>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AlTitle {
    user_preferred: Option<String>,
    romaji: Option<String>,
    english: Option<String>,
    native: Option<String>,
}

#[derive(Deserialize)]
struct AlCover {
    large: Option<String>,
}

#[derive(Deserialize)]
struct FuzzyDate {
    year: Option<u32>,
    month: Option<u32>,
    day: Option<u32>,
}

impl FuzzyDate {
    fn text(&self) -> Option<String> {
        let year = self.year?;
        Some(match (self.month, self.day) {
            (Some(m), Some(d)) => format!("{year:04}-{m:02}-{d:02}"),
            (Some(m), None) => format!("{year:04}-{m:02}"),
            _ => format!("{year:04}"),
        })
    }
}

fn pull_anilist(
    http: &Http,
    url: &str,
    token: &str,
    user: u64,
    gate: &dyn Gate,
) -> Result<Vec<Entry>, Error> {
    const MAX_PAGES: u32 = 100;
    let mut entries: Vec<Entry> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for chunk in 1..=MAX_PAGES {
        let query = format!(
            "query($user:Int,$chunk:Int,$per:Int){{MediaListCollection(userId:$user,type:ANIME,chunk:$chunk,perChunk:$per){{hasNextChunk lists{{entries{{{ENTRY_FIELDS}}}}}}}}}"
        );
        let body = json!({ "query": query, "variables": { "user": user, "chunk": chunk, "per": PER_CHUNK } });
        let reply: Gql<CollectionData> =
            anilist_post(http, url, &body, Some(token), gate)?.json()?;
        let collection = reply
            .data
            .and_then(|d| d.media_list_collection)
            .ok_or_else(|| Error::Unexpected("no list".into()))?;
        for raw in collection
            .lists
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|g| g.entries)
            .flatten()
            .flatten()
        {
            let Some(entry) = anilist_entry(raw) else {
                continue;
            };
            if seen.insert(entry.media) {
                entries.push(entry);
            }
        }
        if collection.has_next_chunk != Some(true) {
            return Ok(entries);
        }
    }
    Err(Error::Unexpected("list exceeded page limit".into()))
}

pub(crate) fn anilist_entry(raw: AlEntry) -> Option<Entry> {
    let mut media = raw.media?;
    let title = media.title.take().unwrap_or_default();
    Some(Entry {
        media: media.id,
        mal: media.id_mal,
        status: ListStatus::from_anilist(raw.status.as_deref()?)?,
        progress: raw.progress.unwrap_or(0),
        episodes: media.episodes,
        score_raw: raw.score.unwrap_or(0.0),
        repeat: raw.repeat.unwrap_or(0),
        started: raw.started_at.and_then(|d| d.text()),
        finished: raw.completed_at.and_then(|d| d.text()),
        notes: raw.notes.unwrap_or_default(),
        private: raw.private.unwrap_or(false),
        hidden: raw.hidden_from_status_lists.unwrap_or(false),
        adult: media.is_adult.unwrap_or(false),
        updated_at: raw.updated_at.unwrap_or(0),
        created_at: raw.created_at,
        title: title.romaji.or(title.user_preferred).unwrap_or_default(),
        title_english: title.english.unwrap_or_default(),
        title_native: title.native.unwrap_or_default(),
        cover: media.cover_image.and_then(|c| c.large).unwrap_or_default(),
        format: media.format,
    })
}

#[derive(Deserialize)]
struct MalPage {
    data: Vec<MalItem>,
    paging: Option<MalPaging>,
}

#[derive(Deserialize)]
struct MalPaging {
    next: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct MalItem {
    pub(crate) node: MalNode,
    pub(crate) list_status: Option<MalStatus>,
}

#[derive(Deserialize)]
pub(crate) struct MalNode {
    id: i64,
    title: Option<String>,
    alternative_titles: Option<MalTitles>,
    main_picture: Option<MalPicture>,
    num_episodes: Option<u32>,
    nsfw: Option<String>,
    media_type: Option<String>,
}

#[derive(Deserialize)]
struct MalTitles {
    en: Option<String>,
    ja: Option<String>,
}

#[derive(Deserialize)]
struct MalPicture {
    medium: Option<String>,
    large: Option<String>,
}

fn mal_format(media_type: &str) -> Option<String> {
    Some(
        match media_type {
            "tv" => "TV",
            "movie" => "MOVIE",
            "ova" => "OVA",
            "ona" => "ONA",
            "special" | "tv_special" => "SPECIAL",
            "music" => "MUSIC",
            _ => return None,
        }
        .into(),
    )
}

#[derive(Deserialize)]
pub(crate) struct MalStatus {
    status: Option<String>,
    score: Option<f64>,
    num_episodes_watched: Option<u32>,
    is_rewatching: Option<bool>,
    num_times_rewatched: Option<u32>,
    updated_at: Option<String>,
    start_date: Option<String>,
    finish_date: Option<String>,
    comments: Option<String>,
}

fn pull_mal(http: &Http, base: &str, token: &str) -> Result<Vec<Entry>, Error> {
    const MAX_PAGES: u32 = 100;
    let mut next = Some(format!(
        "{base}/users/@me/animelist?fields={MAL_FIELDS}&limit=1000&nsfw=true"
    ));
    let mut entries = Vec::new();
    let mut pages = 0u32;
    while let Some(url) = next.take() {
        pages += 1;
        if pages > MAX_PAGES {
            return Err(Error::Unexpected("list exceeded page limit".into()));
        }
        let page: MalPage = http.get(&url, Some(token))?.ok()?.json()?;
        entries.extend(page.data.into_iter().filter_map(mal_entry));
        next = page
            .paging
            .and_then(|p| p.next)
            .and_then(|n| n.find("/users/").map(|at| format!("{base}{}", &n[at..])));
    }
    Ok(entries)
}

pub(crate) fn mal_entry(item: MalItem) -> Option<Entry> {
    let status = item.list_status?;
    let watched = status.num_episodes_watched.unwrap_or(0);
    let episodes = item.node.num_episodes.filter(|&n| n > 0);
    let titles = item.node.alternative_titles;
    Some(Entry {
        media: -item.node.id,
        mal: Some(item.node.id),
        status: ListStatus::from_mal(
            status.status.as_deref()?,
            status.is_rewatching.unwrap_or(false),
        )?,
        progress: watched,
        episodes,
        score_raw: status.score.unwrap_or(0.0),
        repeat: status.num_times_rewatched.unwrap_or(0),
        started: status.start_date,
        finished: status.finish_date,
        notes: status.comments.unwrap_or_default(),
        private: false,
        hidden: false,
        adult: item.node.nsfw.as_deref() == Some("black"),
        updated_at: status
            .updated_at
            .as_deref()
            .and_then(parse_iso)
            .unwrap_or(0),
        created_at: None,
        title: item.node.title.unwrap_or_default(),
        title_english: titles
            .as_ref()
            .and_then(|t| t.en.clone())
            .unwrap_or_default(),
        title_native: titles.and_then(|t| t.ja).unwrap_or_default(),
        cover: item
            .node
            .main_picture
            .and_then(|p| p.large.or(p.medium))
            .unwrap_or_default(),
        format: item.node.media_type.as_deref().and_then(mal_format),
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JoinData {
    page: Option<JoinPage>,
}

#[derive(Deserialize)]
struct JoinPage {
    media: Option<Vec<Option<JoinMedia>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JoinMedia {
    id: i64,
    id_mal: Option<i64>,
}

fn join(
    http: &Http,
    url: &str,
    entries: &mut [Entry],
    joined: &mut HashMap<i64, i64>,
    gate: &dyn Gate,
) -> Result<(), Error> {
    let missing: Vec<i64> = entries
        .iter()
        .filter_map(|e| e.mal)
        .filter(|m| !joined.contains_key(m))
        .collect();
    for batch in missing.chunks(JOIN_BATCH) {
        let body = json!({ "query": JOIN, "variables": { "ids": batch } });
        let reply: Gql<JoinData> = anilist_post(http, url, &body, None, gate)?.json()?;
        let found = reply
            .data
            .and_then(|d| d.page)
            .and_then(|p| p.media)
            .ok_or_else(|| Error::Unexpected("no join page".into()))?;
        for media in found.into_iter().flatten() {
            if let Some(mal) = media.id_mal {
                joined.insert(mal, media.id);
            }
        }
        for mal in batch {
            joined.entry(*mal).or_insert(-mal);
        }
    }
    for entry in entries.iter_mut() {
        if let Some(id) = entry.mal.and_then(|m| joined.get(&m)) {
            entry.media = *id;
        }
    }
    Ok(())
}

fn parse_iso(text: &str) -> Option<u64> {
    let (date, time) = text.split_once('T')?;
    let mut d = date.splitn(3, '-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.get(..8)?.splitn(3, ':').map(|p| p.parse::<i64>().ok());
    let (hh, mm, ss) = (t.next()??, t.next()??, t.next()??);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let offset = match time.get(8..) {
        Some(zone) if zone.len() >= 6 && (zone.starts_with('+') || zone.starts_with('-')) => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let h: i64 = zone.get(1..3)?.parse().ok()?;
            let mi: i64 = zone.get(4..6)?.parse().ok()?;
            sign * (h * 3600 + mi * 60)
        }
        _ => 0,
    };
    u64::try_from(days * 86_400 + hh * 3600 + mm * 60 + ss - offset).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::sample;
    use crate::mock::Mock;
    use mio_store::MemoryStore;

    const AL_CHUNK_1: &str = r#"{"data":{"MediaListCollection":{"hasNextChunk":true,"lists":[{"entries":[
        {"status":"CURRENT","progress":5,"score":7.5,"repeat":0,"notes":"n","private":false,"hiddenFromStatusLists":false,"updatedAt":1700000000,"startedAt":{"year":2024,"month":3,"day":1},"completedAt":{"year":null,"month":null,"day":null},"media":{"id":1,"idMal":11,"episodes":12,"isAdult":false,"format":"TV","title":{"userPreferred":"Frieren"},"coverImage":{"large":"https://img/1.jpg"}}},
        {"status":"REPEATING","progress":2,"score":0,"repeat":1,"notes":null,"private":true,"hiddenFromStatusLists":false,"updatedAt":1700000001,"startedAt":null,"completedAt":null,"media":{"id":2,"idMal":null,"episodes":null,"isAdult":true}}
    ]}]}}}"#;
    const AL_CHUNK_2: &str = r#"{"data":{"MediaListCollection":{"hasNextChunk":false,"lists":[{"entries":[
        {"status":"PLANNING","progress":0,"score":0,"repeat":0,"notes":"","private":false,"hiddenFromStatusLists":false,"updatedAt":1,"startedAt":null,"completedAt":null,"media":{"id":3,"idMal":33,"episodes":24,"isAdult":false}},
        {"status":"CURRENT","progress":5,"score":7.5,"repeat":0,"notes":"n","private":false,"hiddenFromStatusLists":false,"updatedAt":1700000000,"startedAt":null,"completedAt":null,"media":{"id":1,"idMal":11,"episodes":12,"isAdult":false}}
    ]}]}}}"#;

    #[test]
    fn anilist_chunks_map_statuses_and_drop_duplicates() {
        let mock = Mock::start(vec![
            ("POST /", 200, AL_CHUNK_1),
            ("POST /", 200, AL_CHUNK_2),
        ]);
        let account = sample(Provider::Anilist, "a");
        let list = pull_from(&account, None, 9, &(), &mock.base(), "unused").unwrap();
        let statuses: Vec<_> = list.entries.iter().map(|e| (e.media, e.status)).collect();
        assert_eq!(
            statuses,
            [
                (1, ListStatus::Watching),
                (2, ListStatus::Rewatching),
                (3, ListStatus::Planning)
            ]
        );
        let first = list.get(1).unwrap();
        assert_eq!(
            (first.progress, first.episodes, first.score_raw),
            (5, Some(12), 7.5)
        );
        assert_eq!(first.started.as_deref(), Some("2024-03-01"));
        assert_eq!(first.finished, None);
        assert_eq!(
            (
                first.title.as_str(),
                first.cover.as_str(),
                first.format.as_deref()
            ),
            ("Frieren", "https://img/1.jpg", Some("TV"))
        );
        assert!(list.get(2).unwrap().adult && list.get(2).unwrap().private);
        assert_eq!(list.visible(false).count(), 2);
        assert_eq!(list.pulled_at, 9);
        let sent = mock.requests();
        assert_eq!(sent[0].body["variables"]["chunk"], 1);
        assert_eq!(sent[1].body["variables"]["chunk"], 2);
        assert_eq!(
            sent[0].authorization.as_deref(),
            Some("Bearer secret-access")
        );
    }

    const MAL_PAGE_1: &str = r#"{"data":[
        {"node":{"id":11,"title":"A","alternative_titles":{"synonyms":[],"en":"Alpha","ja":"アルファ"},"main_picture":{"medium":"m.jpg","large":"l.jpg"},"num_episodes":12,"nsfw":"white","media_type":"tv"},"list_status":{"status":"watching","score":8,"num_episodes_watched":5,"is_rewatching":false,"updated_at":"2024-03-02T10:00:00+00:00","start_date":"2024-03-01","num_times_rewatched":0,"comments":""}},
        {"node":{"id":22,"title":"B","num_episodes":0,"nsfw":"black"},"list_status":{"status":"completed","score":0,"num_episodes_watched":3,"is_rewatching":true,"updated_at":"2024-03-02T12:00:00+02:00"}}
    ],"paging":{"next":"https://api.myanimelist.net/v2/users/@me/animelist?offset=2&fields=x&limit=1000&nsfw=true"}}"#;
    const MAL_PAGE_2: &str = r#"{"data":[
        {"node":{"id":44,"title":"D","num_episodes":24,"nsfw":"white"},"list_status":{"status":"on_hold","score":6,"num_episodes_watched":1,"is_rewatching":false,"updated_at":"2024-01-01T00:00:00+00:00"}}
    ],"paging":{}}"#;
    const JOIN_REPLY: &str =
        r#"{"data":{"Page":{"media":[{"id":1,"idMal":11},{"id":4,"idMal":44}]}}}"#;

    #[test]
    fn mal_pages_join_to_anilist_ids_and_keep_the_join() {
        let mock = Mock::start(vec![
            (
                "GET /users/@me/animelist?fields=list_status%7Bstart_date,finish_date,num_times_rewatched,comments%7D,num_episodes,nsfw,media_type,alternative_titles&limit=1000&nsfw=true",
                200,
                MAL_PAGE_1,
            ),
            (
                "GET /users/@me/animelist?offset=2&fields=x&limit=1000&nsfw=true",
                200,
                MAL_PAGE_2,
            ),
            ("POST /", 200, JOIN_REPLY),
        ]);
        let account = sample(Provider::Mal, "m");
        let list = pull_from(&account, None, 5, &(), &mock.base(), &mock.base()).unwrap();
        let ids: Vec<_> = list
            .entries
            .iter()
            .map(|e| (e.media, e.mal, e.status))
            .collect();
        assert_eq!(
            ids,
            [
                (1, Some(11), ListStatus::Watching),
                (-22, Some(22), ListStatus::Rewatching),
                (4, Some(44), ListStatus::Paused),
            ]
        );
        let a = list.get(1).unwrap();
        assert_eq!(
            (a.title.as_str(), a.cover.as_str(), a.format.as_deref()),
            ("A", "l.jpg", Some("TV"))
        );
        assert_eq!(
            (a.title_english.as_str(), a.title_native.as_str()),
            ("Alpha", "アルファ")
        );
        let b = list.get(-22).unwrap();
        assert_eq!((b.episodes, b.adult), (None, true));
        assert_eq!(list.get(1).unwrap().updated_at, 1_709_373_600);
        assert_eq!(b.updated_at, 1_709_373_600);
        let sent = mock.requests();
        assert_eq!(sent[2].authorization, None);
        assert_eq!(sent[2].body["variables"]["ids"], json!([11, 22, 44]));

        let again = Mock::start(vec![(
            "GET /users/@me/animelist?fields=list_status%7Bstart_date,finish_date,num_times_rewatched,comments%7D,num_episodes,nsfw,media_type,alternative_titles&limit=1000&nsfw=true",
            200,
            MAL_PAGE_2,
        )]);
        let second =
            pull_from(&account, Some(&list), 6, &(), &again.base(), &again.base()).unwrap();
        assert_eq!(second.entries[0].media, 4);
        assert_eq!(again.requests().len(), 1);

        let later = Mock::start(vec![
            (
                "GET /users/@me/animelist?fields=list_status%7Bstart_date,finish_date,num_times_rewatched,comments%7D,num_episodes,nsfw,media_type,alternative_titles&limit=1000&nsfw=true",
                200,
                MAL_PAGE_1,
            ),
            (
                "GET /users/@me/animelist?offset=2&fields=x&limit=1000&nsfw=true",
                200,
                MAL_PAGE_2,
            ),
            ("POST /", 200, JOIN_REPLY),
        ]);
        let week = 6 + UNMATCHED_RECHECK;
        let third = pull_from(
            &account,
            Some(&second),
            week,
            &(),
            &later.base(),
            &later.base(),
        )
        .unwrap();
        assert_eq!(third.joined_at, week);
        assert_eq!(later.requests()[2].body["variables"]["ids"], json!([22]));
    }

    #[test]
    fn a_dead_token_is_rejected() {
        let mock = Mock::start(vec![("POST /", 401, r#"{"errors":[{"status":401}]}"#)]);
        let result = pull_from(
            &sample(Provider::Anilist, "a"),
            None,
            0,
            &(),
            &mock.base(),
            "unused",
        );
        assert_eq!(result, Err(Error::Rejected));
    }

    #[test]
    fn saved_per_account_and_ignored_for_another_user() {
        let store = MemoryStore::new();
        let account = sample(Provider::Anilist, "a");
        let list = List {
            provider: Provider::Anilist,
            user_id: account.user_id,
            entries: Vec::new(),
            pulled_at: 3,
            joined: HashMap::new(),
            joined_at: 0,
        };
        list.save(&store).unwrap();
        assert_eq!(List::load(&store, &account), Some(list));
        let mut other = account.clone();
        other.user_id += 1;
        assert_eq!(List::load(&store, &other), None);
        List::forget(&store, Provider::Anilist).unwrap();
        assert_eq!(List::load(&store, &account), None);
    }

    #[test]
    fn iso_times() {
        assert_eq!(parse_iso("1970-01-01T00:00:00+00:00"), Some(0));
        assert_eq!(parse_iso("2024-03-02T10:00:00Z"), Some(1_709_373_600));
        assert_eq!(parse_iso("nope"), None);
    }
}
