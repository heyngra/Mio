mod convert;
mod path;
mod wire;

use std::collections::BTreeMap;
use std::sync::Arc;

use std::time::Duration;

use anyhow::{Result, anyhow};
use mio_http::{Reach, reach, read_body};
use serde::de::DeserializeOwned;

use crate::api::{Airing, Filter};
use crate::episodes::named;
use crate::gate::Gate;
use crate::http::Offline;
use crate::matching::Candidate;
use crate::model::{Show, fix_quotes, plain_description};
use crate::pace::{Pacer, Priority};
pub use convert::aired_episode;
use convert::{aired_days, candidate, characters, episode_at, extended, show, slots};
use path::{browse_path, sort_page};
use wire::{Anime, CastEntry, EpisodeEntry, Relation, Reply};

const JIKAN: &str = "https://api.tenrai.org/v1";
const MAX_JSON: u64 = 8 << 20;
const PAGE_LIMIT: u32 = 25;
const EPISODE_PAGES: u32 = 20;
pub(crate) const EPISODES_PER_PAGE: u32 = 100;

#[derive(Debug)]
struct Unavailable(String);

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unavailable {}

fn unavailable(message: String) -> anyhow::Error {
    anyhow::Error::new(Unavailable(message))
}

pub(crate) fn gives_up(error: &anyhow::Error) -> bool {
    crate::http::is_offline(error) || error.downcast_ref::<Unavailable>().is_some()
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mark {
    pub title: Option<String>,
    pub synopsis: Option<String>,
    pub filler: bool,
    pub recap: bool,
}
static JIKAN_PACE: Pacer = Pacer::new(Duration::from_millis(1100), 3);

const JIKAN_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(400)
} else {
    Duration::from_secs(8)
};
const JIKAN_RETRY: Duration = Duration::from_secs(2);
const JIKAN_RETRY_LONGEST: Duration = Duration::from_secs(10);

pub struct Jikan {
    agent: mio_http::ureq::Agent,
    gate: Arc<Gate>,
    base: String,
    pub priority: Priority,
}

impl Jikan {
    pub(crate) fn new(agent: mio_http::ureq::Agent, gate: Arc<Gate>) -> Self {
        Self {
            agent,
            gate,
            base: std::env::var("MIO_JIKAN_URL").unwrap_or_else(|_| JIKAN.into()),
            priority: Priority::default(),
        }
    }

    fn silent(&self) -> anyhow::Error {
        self.gate.jikan_silent();
        unavailable(format!(
            "Jikan did not answer within {} ms",
            JIKAN_WAIT.as_millis()
        ))
    }

    fn get<T: DeserializeOwned>(&mut self, path: &str) -> Result<Option<T>> {
        if self.gate.jikan_resting() {
            return Err(unavailable("Jikan did not answer lately".into()));
        }
        let url = format!("{}{path}", self.base);
        for _ in 0..3 {
            JIKAN_PACE.take(self.priority);
            let request = self
                .agent
                .get(&url)
                .config()
                .timeout_global(Some(JIKAN_WAIT))
                .build();
            let mut response = match request.call() {
                Ok(response) => response,
                Err(mio_http::ureq::Error::Timeout(_)) => return Err(self.silent()),
                Err(e) if reach(&e) == Reach::Offline => {
                    return Err(anyhow!(e).context(Offline));
                }
                Err(e) => return Err(anyhow!("Jikan: {e}")),
            };
            match response.status().as_u16() {
                200 => {
                    let bytes = match read_body(&mut response, MAX_JSON) {
                        Ok(bytes) => bytes,
                        Err(mio_http::ureq::Error::Timeout(_)) => return Err(self.silent()),
                        Err(e) => return Err(anyhow!("Jikan: {e}")),
                    };
                    return serde_json::from_slice(&bytes)
                        .map(Some)
                        .map_err(|e| anyhow!("Jikan: {e}"));
                }
                404 => return Ok(None),
                429 => std::thread::sleep(
                    mio_http::retry_after(&response)
                        .unwrap_or(JIKAN_RETRY)
                        .clamp(JIKAN_RETRY, JIKAN_RETRY_LONGEST),
                ),
                status => return Err(anyhow!("Jikan: HTTP {status}")),
            }
        }
        Err(unavailable("Jikan kept rate-limiting".into()))
    }

    fn list(&mut self, path: &str) -> Result<(Vec<Anime>, bool)> {
        let reply: Option<Reply<Vec<Anime>>> = self.get(path)?;
        Ok(reply.map_or((Vec::new(), false), |r| {
            (r.data, r.pagination.is_some_and(|p| p.has_next_page))
        }))
    }

    pub fn search(&mut self, titles: &[String]) -> Result<Vec<Vec<Candidate>>> {
        let mut out = Vec::new();
        for title in titles {
            let (list, _) = self.list(&format!(
                "/anime?q={}&limit=8&sfw=true",
                mio_util::percent::encode(title.trim())
            ))?;
            out.push(list.iter().map(candidate).collect());
        }
        Ok(out)
    }

    pub fn sequels(&mut self, mal_ids: &[i64]) -> Result<BTreeMap<i64, i64>> {
        let mut out = BTreeMap::new();
        for &id in mal_ids {
            let relations: Option<Reply<Vec<Relation>>> =
                self.get(&format!("/anime/{id}/relations"))?;
            let sequel = relations
                .into_iter()
                .flat_map(|r| r.data)
                .filter(|r| r.relation == "Sequel")
                .flat_map(|r| r.entry)
                .find(|e| e.kind.as_deref() == Some("anime"));
            if let Some(sequel) = sequel {
                out.insert(id, sequel.mal_id as i64);
            }
        }
        Ok(out)
    }

    pub fn episode_details(&mut self, mal_id: i64, first_page: u32) -> Result<BTreeMap<u32, Mark>> {
        let mut titles = BTreeMap::new();
        let first_page = first_page.max(1);
        for page in first_page..first_page + EPISODE_PAGES {
            let reply: Option<Reply<Vec<EpisodeEntry>>> =
                self.get(&format!("/anime/{mal_id}/episodes?page={page}"))?;
            let Some(reply) = reply else {
                break;
            };
            titles.extend(reply.data.iter().map(|e| {
                let title = [&e.title, &e.title_romanji]
                    .into_iter()
                    .find_map(|t| t.as_deref().and_then(named));
                let mark = Mark {
                    title,
                    synopsis: e
                        .synopsis
                        .as_deref()
                        .map(|text| plain_description(&fix_quotes(text)))
                        .filter(|text| !text.is_empty()),
                    filler: e.filler.unwrap_or(false),
                    recap: e.recap.unwrap_or(false),
                };
                (e.mal_id, mark)
            }));
            if !reply.pagination.is_some_and(|p| p.has_next_page) {
                break;
            }
        }
        Ok(titles)
    }

    pub fn aired(&mut self, mal_id: i64) -> Result<Vec<(u32, i64)>> {
        let first: Option<Reply<Vec<EpisodeEntry>>> =
            self.get(&format!("/anime/{mal_id}/episodes"))?;
        let Some(first) = first else {
            return Ok(Vec::new());
        };
        let mut aired = aired_days(&first.data);
        let last = first
            .pagination
            .filter(|p| p.has_next_page)
            .map_or(1, |p| p.last_visible_page);
        if last > 1 {
            match self
                .get::<Reply<Vec<EpisodeEntry>>>(&format!("/anime/{mal_id}/episodes?page={last}"))
            {
                Ok(tail) => aired.extend(tail.iter().flat_map(|t| aired_days(&t.data))),
                Err(e) if gives_up(&e) => return Err(e),
                Err(e) => eprintln!("mio: Jikan air dates for {mal_id}, last page: {e:#}"),
            }
        }
        Ok(aired)
    }

    pub fn details(&mut self, mal_ids: &[i64], now: i64) -> Result<Vec<Show>> {
        let mut out = Vec::new();
        for &id in mal_ids {
            let full: Option<Reply<Anime>> = self.get(&format!("/anime/{id}/full"))?;
            let Some(full) = full else {
                continue;
            };
            let mut show = extended(&full.data, now);
            let cast: Option<Reply<Vec<CastEntry>>> =
                self.get(&format!("/anime/{id}/characters"))?;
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
        per_page: impl Fn(&Filter) -> u32,
        now: i64,
    ) -> Result<Vec<Vec<Show>>> {
        filters
            .iter()
            .map(|f| {
                self.browse(f, 1, per_page(f).min(PAGE_LIMIT), now)
                    .map(|(s, _)| s)
            })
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

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;
    use std::time::Instant;

    use super::*;

    static SERVER: Mutex<()> = Mutex::new(());

    type Routes = &'static [(&'static str, u16, &'static str)];

    fn serve(routes: Routes) -> (String, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v4", listener.local_addr().unwrap());
        let accept = listener.try_clone().unwrap();
        std::thread::spawn(move || {
            for stream in accept.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap_or(0) == 0 {
                        break;
                    }
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head);
                let path = head
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .trim_start_matches("/v4");
                let (status, body) = routes
                    .iter()
                    .find(|(prefix, ..)| path.starts_with(prefix))
                    .map_or((404, ""), |(_, status, body)| (*status, *body));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (url, listener)
    }

    fn client(url: String) -> Jikan {
        Jikan {
            agent: mio_http::agent(mio_http::Timeouts::new(2, 2, 10)),
            gate: Arc::default(),
            base: url,
            priority: Priority::Page,
        }
    }

    fn quiet() -> std::sync::MutexGuard<'static, ()> {
        SERVER.lock().unwrap_or_else(|p| p.into_inner())
    }

    #[test]
    fn search_answers_become_candidates() {
        let _guard = quiet();
        let (url, _listener) = serve(&[(
            "/anime?q=frieren%202&limit=8&sfw=true",
            200,
            include_str!("../../testdata/jikan-search.json"),
        )]);
        let found = client(url).search(&[" frieren 2 ".into()]).unwrap();
        let [list] = &found[..] else {
            panic!("one answer per title")
        };
        assert_eq!(list.len(), 2);
        assert_eq!(
            (list[0].id, list[0].episodes, list[0].year),
            (-52991, Some(28), Some(2023))
        );
        assert_eq!(list[0].format, "TV");
        assert_eq!(
            list[0].titles,
            [
                "Sousou no Frieren",
                "Frieren: Beyond Journey's End",
                "葬送のフリーレン",
                "Frieren at the Funeral",
                "Frieren"
            ]
        );
        assert_eq!(
            (list[1].format.as_str(), list[1].year),
            ("MOVIE", Some(1999))
        );
    }

    #[test]
    fn the_sequel_is_the_anime_entry_of_the_sequel_relation() {
        let _guard = quiet();
        let (url, _listener) = serve(&[(
            "/anime/52991/relations",
            200,
            include_str!("../../testdata/jikan-relations.json"),
        )]);
        let sequels = client(url).sequels(&[52991, 5]).unwrap();
        assert_eq!(sequels.len(), 1);
        assert_eq!(sequels[&52991], 59978);
    }

    #[test]
    fn details_join_the_full_entry_and_the_cast() {
        let _guard = quiet();
        let (url, _listener) = serve(&[
            (
                "/anime/52991/full",
                200,
                include_str!("../../testdata/jikan-full.json"),
            ),
            (
                "/anime/52991/characters",
                200,
                include_str!("../../testdata/jikan-characters.json"),
            ),
        ]);
        let shows = client(url).details(&[52991, 404], 0).unwrap();
        let [show] = &shows[..] else {
            panic!("the unknown id is skipped")
        };
        assert!(show.full && show.id == -52991);
        let cast: Vec<_> = show
            .characters
            .iter()
            .map(|c| {
                (
                    c.name.as_str(),
                    c.role.as_str(),
                    c.voice.as_str(),
                    c.image.as_str(),
                )
            })
            .collect();
        assert_eq!(
            cast,
            [
                ("Frieren", "MAIN", "Atsumi Tanezaki", "fl.jpg"),
                ("Fern", "SUPPORTING", "Kana Ichinose", "fern.jpg"),
                ("Extra", "BACKGROUND", "", ""),
            ]
        );
    }

    #[test]
    fn listings_report_whether_another_page_follows() {
        let _guard = quiet();
        let (url, _listener) = serve(&[(
            "/schedules",
            200,
            include_str!("../../testdata/jikan-schedules.json"),
        )]);
        let (_, more) = client(url)
            .schedule_page(1_744_243_200, 1_744_243_200 + 86_400, 1, 0)
            .unwrap();
        assert!(more);
    }

    #[test]
    fn server_trouble_is_an_error_and_a_missing_id_is_nothing() {
        let _guard = quiet();
        let (url, _listener) = serve(&[("/anime/1/relations", 500, "{}"), ("/anime/2", 200, "[]")]);
        let mut jikan = client(url);
        assert!(jikan.sequels(&[1]).unwrap_err().to_string().contains("500"));
        assert!(jikan.sequels(&[2]).is_err());
        assert!(jikan.sequels(&[3]).unwrap().is_empty());
    }

    #[test]
    fn episode_titles_take_english_then_romaji_and_skip_numbered_ones() {
        let _guard = quiet();
        let (url, _listener) = serve(&[(
            "/anime/36999/episodes?page=1",
            200,
            include_str!("../../testdata/jikan-episodes.json"),
        )]);
        let titles = client(url).episode_details(36999, 1).unwrap();
        assert_eq!(
            titles
                .into_iter()
                .filter_map(|(n, m)| Some((n, m.title?)))
                .collect::<Vec<_>>(),
            [
                (1, "Koyomi Reverse, Part 1".to_string()),
                (2, "Koyomi Reverse, Part 2".to_string()),
                (3, "Koyomi Reverse Sono San".to_string()),
                (4, "Koyomi Reverse, Part 4".to_string()),
                (5, "Koyomi Reverse Sono Go".to_string()),
            ]
        );
    }

    #[test]
    fn a_broken_last_page_keeps_the_first_page_of_air_dates() {
        let _guard = quiet();
        let (url, _listener) = serve(&[
            ("/anime/5/episodes?page=3", 500, "{}"),
            (
                "/anime/5/episodes",
                200,
                r#"{"pagination":{"last_visible_page":3,"has_next_page":true},"data":[{"mal_id":1,"aired":"2024-01-05T00:00:00+00:00"}]}"#,
            ),
        ]);
        let aired = client(url).aired(5).unwrap();
        assert_eq!(aired.iter().map(|(n, _)| *n).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn episode_titles_follow_the_next_pages() {
        let _guard = quiet();
        let (url, _listener) = serve(&[
            (
                "/anime/21/episodes?page=1",
                200,
                r#"{"pagination":{"last_visible_page":2,"has_next_page":true},"data":[{"mal_id":1,"title":"I'm Luffy!","title_romanji":"Ore wa Luffy!","synopsis":"<p>The crew sets sail.</p> (Source: Example)","filler":false,"recap":false}]}"#,
            ),
            (
                "/anime/21/episodes?page=2",
                200,
                r#"{"pagination":{"last_visible_page":2,"has_next_page":false},"data":[{"mal_id":101,"title":"Reverse Mountain","title_romanji":null,"synopsis":"  ","filler":true,"recap":false}]}"#,
            ),
            (
                "/anime/21/episodes?page=3",
                200,
                r#"{"data":[{"mal_id":201,"title":"Never asked"}]}"#,
            ),
        ]);
        let titles = client(url).episode_details(21, 1).unwrap();
        assert_eq!(titles.keys().copied().collect::<Vec<_>>(), [1, 101]);
        assert_eq!(titles[&101].title.as_deref(), Some("Reverse Mountain"));
        assert_eq!(titles[&1].synopsis.as_deref(), Some("The crew sets sail."));
        assert_eq!(titles[&101].synopsis, None);
        assert!(titles[&101].filler && !titles[&1].filler);
    }

    #[test]
    fn episode_titles_from_a_silent_jikan_fail_quickly_and_rest() {
        let _guard = quiet();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut jikan = client(format!("http://{}/v4", listener.local_addr().unwrap()));
        let started = Instant::now();
        assert!(jikan.episode_details(36999, 1).is_err());
        assert!(started.elapsed() < JIKAN_WAIT * 4);
        assert!(jikan.gate.jikan_resting());
        let again = Instant::now();
        assert!(jikan.episode_details(36999, 1).is_err());
        assert!(again.elapsed() < JIKAN_WAIT / 2);
    }

    #[test]
    fn a_silent_jikan_is_given_up_quickly_and_left_alone_for_a_while() {
        let _guard = quiet();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut jikan = client(format!("http://{}/v4", listener.local_addr().unwrap()));
        let started = Instant::now();
        let first = jikan.search(&["frieren".into()]).unwrap_err();
        assert!(started.elapsed() < JIKAN_WAIT * 4, "{first:#}");
        assert!(!crate::http::is_offline(&first));
        assert!(gives_up(&first));
        let again = Instant::now();
        assert!(jikan.search(&["frieren".into()]).is_err());
        assert!(again.elapsed() < JIKAN_WAIT / 2);
    }
}
