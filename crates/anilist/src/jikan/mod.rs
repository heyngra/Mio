mod convert;
mod path;
mod wire;

use std::collections::BTreeMap;
use std::sync::Mutex;

use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use mio_http::{Reach, reach, read_body};
use serde::de::DeserializeOwned;

use crate::api::{Airing, Filter};
use crate::http::Offline;
use crate::matching::Candidate;
use crate::model::Show;
use crate::pace::{Pacer, Priority};
use convert::{candidate, characters, episode_at, extended, show, slots};
use path::{browse_path, sort_page};
use wire::{Anime, CastEntry, Relation, Reply};

const JIKAN: &str = "https://api.jikan.moe/v4";
const MAX_JSON: u64 = 8 << 20;
static JIKAN_PACE: Pacer = Pacer::new(Duration::from_millis(1100), 3);

const JIKAN_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(1500)
} else {
    Duration::from_secs(8)
};
const JIKAN_RETRY: Duration = Duration::from_secs(2);
const JIKAN_RETRY_LONGEST: Duration = Duration::from_secs(10);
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

pub struct Jikan {
    agent: mio_http::ureq::Agent,
    base: String,
    pub priority: Priority,
}

impl Jikan {
    pub fn new(agent: mio_http::ureq::Agent) -> Self {
        Self {
            agent,
            base: std::env::var("MIO_JIKAN_URL").unwrap_or_else(|_| JIKAN.into()),
            priority: Priority::default(),
        }
    }

    fn get<T: DeserializeOwned>(&mut self, path: &str) -> Result<Option<T>> {
        if jikan_resting() {
            return Err(anyhow!("Jikan did not answer lately"));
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
                Err(mio_http::ureq::Error::Timeout(_)) => return Err(jikan_silent()),
                Err(e) if reach(&e) == Reach::Offline => {
                    return Err(anyhow!(e).context(Offline));
                }
                Err(e) => return Err(anyhow!("Jikan: {e}")),
            };
            match response.status().as_u16() {
                200 => {
                    let bytes = match read_body(&mut response, MAX_JSON) {
                        Ok(bytes) => bytes,
                        Err(mio_http::ureq::Error::Timeout(_)) => return Err(jikan_silent()),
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
        Err(anyhow!("Jikan kept rate-limiting"))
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

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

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
            base: url,
            priority: Priority::Page,
        }
    }

    fn quiet() -> std::sync::MutexGuard<'static, ()> {
        let guard = SERVER.lock().unwrap_or_else(|p| p.into_inner());
        *JIKAN_RESTS_UNTIL.lock().unwrap() = None;
        guard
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
    fn a_silent_jikan_is_given_up_quickly_and_left_alone_for_a_while() {
        let _guard = quiet();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut jikan = client(format!("http://{}/v4", listener.local_addr().unwrap()));
        let started = Instant::now();
        let first = jikan.search(&["frieren".into()]).unwrap_err();
        assert!(started.elapsed() < JIKAN_WAIT * 4, "{first:#}");
        assert!(!crate::http::is_offline(&first));
        let again = Instant::now();
        assert!(jikan.search(&["frieren".into()]).is_err());
        assert!(again.elapsed() < JIKAN_WAIT / 2);
        *JIKAN_RESTS_UNTIL.lock().unwrap() = None;
    }
}
