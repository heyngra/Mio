use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::account::{Account, Provider};
use crate::http::{Error, Http};
use crate::list::{
    AlEntry, ENTRY_FIELDS, Entry, Gate, Gql, ListStatus, MAL_FIELDS, MalItem, MalNode, MalStatus,
    anilist_entry, anilist_post, mal_entry,
};
use crate::profile::{anilist_url, mal_url};
use crate::rules::Change;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub media: i64,
    pub mal: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Remote {
    pub entry: Option<Entry>,
    pub list_id: Option<i64>,
}

pub struct Writer<'a> {
    account: &'a Account,
    gate: &'a dyn Gate,
    http: Http,
    anilist: String,
    mal: String,
}

fn anilist_status(status: ListStatus) -> &'static str {
    match status {
        ListStatus::Watching => "CURRENT",
        ListStatus::Planning => "PLANNING",
        ListStatus::Completed => "COMPLETED",
        ListStatus::Rewatching => "REPEATING",
        ListStatus::Paused => "PAUSED",
        ListStatus::Dropped => "DROPPED",
    }
}

fn mal_status(status: ListStatus) -> &'static str {
    match status {
        ListStatus::Watching => "watching",
        ListStatus::Planning => "plan_to_watch",
        ListStatus::Completed | ListStatus::Rewatching => "completed",
        ListStatus::Paused => "on_hold",
        ListStatus::Dropped => "dropped",
    }
}

fn fuzzy(date: &str) -> Value {
    let mut parts = date.split('-').map(|p| p.parse::<u32>().ok());
    json!({ "year": parts.next().flatten(), "month": parts.next().flatten(), "day": parts.next().flatten() })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct OneData {
    media_list: Option<AlEntry>,
}

#[derive(Deserialize)]
struct MalAnime {
    #[serde(flatten)]
    node: MalNode,
    my_list_status: Option<MalStatus>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ViewerData {
    viewer: Option<ViewerFavourites>,
}

#[derive(Deserialize)]
struct ViewerFavourites {
    favourites: Option<Toggled>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ToggledData {
    toggle_favourite: Option<Toggled>,
}

#[derive(Deserialize)]
struct Toggled {
    anime: Option<ToggledAnime>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToggledAnime {
    page_info: Option<ToggledPage>,
    #[serde(default)]
    nodes: Vec<ToggledNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToggledPage {
    has_next_page: Option<bool>,
}

#[derive(Deserialize)]
struct ToggledNode {
    id: i64,
}

impl<'a> Writer<'a> {
    pub fn new(account: &'a Account, gate: &'a dyn Gate) -> Self {
        Self::with_urls(account, gate, anilist_url(), mal_url())
    }

    #[cfg(test)]
    pub(crate) fn for_test(account: &'a Account, base: &str) -> Self {
        Self::with_urls(account, &(), base.to_string(), base.to_string())
    }

    fn with_urls(account: &'a Account, gate: &'a dyn Gate, anilist: String, mal: String) -> Self {
        Self {
            account,
            gate,
            http: Http::new(Duration::from_secs(20)),
            anilist,
            mal,
        }
    }

    fn token(&self) -> &str {
        &self.account.access_token
    }

    fn mal_id(&self, target: Target) -> Result<i64, Error> {
        target
            .mal
            .or((target.media < 0).then_some(-target.media))
            .ok_or_else(|| Error::Unexpected("no MAL id".into()))
    }

    pub fn fetch(&self, target: Target) -> Result<Remote, Error> {
        match self.account.provider {
            Provider::Anilist => {
                let query = format!(
                    "query($user:Int,$media:Int){{MediaList(userId:$user,mediaId:$media,type:ANIME){{{ENTRY_FIELDS}}}}}"
                );
                let body = json!({ "query": query, "variables": { "user": self.account.user_id, "media": target.media } });
                if !self.gate.take() {
                    return Err(Error::Limited(0));
                }
                let reply = self
                    .http
                    .post_json(&self.anilist, &body, Some(self.token()))?;
                if reply.status == 404 {
                    return Ok(Remote {
                        entry: None,
                        list_id: None,
                    });
                }
                let reply: Gql<OneData> = reply.ok().inspect_err(|e| self.limited(e))?.json()?;
                let raw = reply.data.and_then(|d| d.media_list);
                let list_id = raw.as_ref().and_then(|r| r.id);
                Ok(Remote {
                    entry: raw.and_then(anilist_entry),
                    list_id,
                })
            }
            Provider::Mal => {
                let id = self.mal_id(target)?;
                let fields = MAL_FIELDS.replace("list_status", "my_list_status");
                let anime: MalAnime = self
                    .http
                    .get(
                        &format!("{}/anime/{id}?fields={fields}", self.mal),
                        Some(self.token()),
                    )?
                    .ok()?
                    .json()?;
                let entry = mal_entry(MalItem {
                    node: anime.node,
                    list_status: anime.my_list_status,
                })
                .map(|mut e| {
                    e.media = target.media;
                    e
                });
                Ok(Remote {
                    entry,
                    list_id: None,
                })
            }
        }
    }

    fn limited(&self, error: &Error) {
        if let Error::Limited(secs) = error {
            self.gate.limited(*secs);
        }
    }

    pub fn send(&self, target: Target, change: &Change) -> Result<(), Error> {
        if change.is_empty() {
            return Ok(());
        }
        match self.account.provider {
            Provider::Anilist => {
                let mut vars = Map::new();
                vars.insert("mediaId".into(), json!(target.media));
                if let Some(s) = change.status {
                    vars.insert("status".into(), json!(anilist_status(s)));
                }
                if let Some(p) = change.progress {
                    vars.insert("progress".into(), json!(p));
                }
                if let Some(r) = change.repeat {
                    vars.insert("repeat".into(), json!(r));
                }
                if let Some(score) = change.score {
                    vars.insert("score".into(), json!(score));
                }
                if let Some(d) = &change.started {
                    vars.insert("startedAt".into(), fuzzy(d));
                }
                if let Some(d) = &change.finished {
                    vars.insert("completedAt".into(), fuzzy(d));
                }
                if let Some(n) = &change.notes {
                    vars.insert("notes".into(), json!(n));
                }
                if let Some(p) = change.private {
                    vars.insert("private".into(), json!(p));
                }
                if let Some(h) = change.hidden {
                    vars.insert("hidden".into(), json!(h));
                }
                let query = "mutation($mediaId:Int,$status:MediaListStatus,$progress:Int,$repeat:Int,$score:Float,$startedAt:FuzzyDateInput,$completedAt:FuzzyDateInput,$notes:String,$private:Boolean,$hidden:Boolean){SaveMediaListEntry(mediaId:$mediaId,status:$status,progress:$progress,repeat:$repeat,score:$score,startedAt:$startedAt,completedAt:$completedAt,notes:$notes,private:$private,hiddenFromStatusLists:$hidden){id}}";
                anilist_post(
                    &self.http,
                    &self.anilist,
                    &json!({ "query": query, "variables": vars }),
                    Some(self.token()),
                    self.gate,
                )?;
                Ok(())
            }
            Provider::Mal => {
                let id = self.mal_id(target)?;
                let mut form: Vec<(&str, String)> = Vec::new();
                if let Some(s) = change.status {
                    form.push(("status", mal_status(s).into()));
                    form.push(("is_rewatching", (s == ListStatus::Rewatching).to_string()));
                }
                if let Some(p) = change.progress {
                    form.push(("num_watched_episodes", p.to_string()));
                }
                if let Some(r) = change.repeat {
                    form.push(("num_times_rewatched", r.to_string()));
                }
                if let Some(score) = change.score {
                    form.push(("score", (score.round() as u32).min(10).to_string()));
                }
                if let Some(d) = &change.started {
                    form.push(("start_date", d.clone()));
                }
                if let Some(d) = &change.finished {
                    form.push(("finish_date", d.clone()));
                }
                if let Some(n) = &change.notes {
                    form.push(("comments", n.clone()));
                }
                self.http
                    .patch_form(
                        &format!("{}/anime/{id}/my_list_status", self.mal),
                        &form,
                        self.token(),
                    )?
                    .ok()?;
                Ok(())
            }
        }
    }

    pub fn remove(&self, target: Target) -> Result<(), Error> {
        match self.account.provider {
            Provider::Anilist => {
                let Some(id) = self.fetch(target)?.list_id else {
                    return Ok(());
                };
                let query = "mutation($id:Int){DeleteMediaListEntry(id:$id){deleted}}";
                anilist_post(
                    &self.http,
                    &self.anilist,
                    &json!({ "query": query, "variables": { "id": id } }),
                    Some(self.token()),
                    self.gate,
                )?;
                Ok(())
            }
            Provider::Mal => {
                let id = self.mal_id(target)?;
                let reply = self.http.delete(
                    &format!("{}/anime/{id}/my_list_status", self.mal),
                    self.token(),
                )?;
                if reply.status == 404 {
                    return Ok(());
                }
                reply.ok()?;
                Ok(())
            }
        }
    }

    pub fn favourite(&self, media: i64) -> Result<bool, Error> {
        if self.account.provider != Provider::Anilist {
            return Err(Error::Unexpected("favourites are AniList only".into()));
        }
        let query = "query($page:Int){Viewer{favourites{anime(page:$page,perPage:50){pageInfo{hasNextPage} nodes{id}}}}}";
        for page in 1..=20 {
            let reply: Gql<ViewerData> = anilist_post(
                &self.http,
                &self.anilist,
                &json!({ "query": query, "variables": { "page": page } }),
                Some(self.token()),
                self.gate,
            )?
            .json()?;
            let Some(anime) = reply
                .data
                .and_then(|d| d.viewer)
                .and_then(|v| v.favourites)
                .and_then(|f| f.anime)
            else {
                return Ok(false);
            };
            if anime.nodes.iter().any(|n| n.id == media) {
                return Ok(true);
            }
            if anime.page_info.and_then(|p| p.has_next_page) != Some(true) {
                break;
            }
        }
        Ok(false)
    }

    pub fn toggle_favourite(&self, media: i64) -> Result<Option<bool>, Error> {
        if self.account.provider != Provider::Anilist {
            return Err(Error::Unexpected("favourites are AniList only".into()));
        }
        let query = "mutation($id:Int){ToggleFavourite(animeId:$id){anime(perPage:50){pageInfo{hasNextPage} nodes{id}}}}";
        let reply: Gql<ToggledData> = anilist_post(
            &self.http,
            &self.anilist,
            &json!({ "query": query, "variables": { "id": media } }),
            Some(self.token()),
            self.gate,
        )?
        .json()?;
        let Some(anime) = reply
            .data
            .and_then(|d| d.toggle_favourite)
            .and_then(|t| t.anime)
        else {
            return Ok(None);
        };
        if anime.nodes.iter().any(|n| n.id == media) {
            return Ok(Some(true));
        }
        Ok(match anime.page_info.and_then(|p| p.has_next_page) {
            Some(false) => Some(false),
            _ => None,
        })
    }

    pub fn set_favourite(&self, media: i64, on: bool) -> Result<(), Error> {
        // A retry after a lost reply may toggle back, so check when the toggle can't tell.
        let now = match self.toggle_favourite(media)? {
            Some(now) => now,
            None => self.favourite(media)?,
        };
        if now != on {
            self.toggle_favourite(media)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::sample;
    use crate::mock::Mock;

    fn writer<'a>(account: &'a Account, mock: &Mock) -> Writer<'a> {
        Writer::with_urls(account, &(), mock.base(), mock.base())
    }

    const ONE: &str = r#"{"data":{"MediaList":{"id":77,"status":"CURRENT","progress":5,"score":80,"repeat":0,"notes":"","private":false,"hiddenFromStatusLists":false,"updatedAt":5,"startedAt":{"year":2026,"month":1,"day":2},"completedAt":null,"media":{"id":1,"idMal":11,"episodes":12,"isAdult":false,"format":"TV","title":{"userPreferred":"A"},"coverImage":{"large":"c"}}}}}"#;

    #[test]
    fn anilist_fetches_one_entry_and_a_missing_one_is_none() {
        let mock = Mock::start(vec![
            ("POST /", 200, ONE),
            (
                "POST /",
                404,
                r#"{"errors":[{"message":"Not Found.","status":404}],"data":{"MediaList":null}}"#,
            ),
        ]);
        let account = sample(Provider::Anilist, "a");
        let w = writer(&account, &mock);
        let found = w
            .fetch(Target {
                media: 1,
                mal: Some(11),
            })
            .unwrap();
        assert_eq!(found.list_id, Some(77));
        let entry = found.entry.unwrap();
        assert_eq!(
            (entry.status, entry.progress, entry.score_raw),
            (ListStatus::Watching, 5, 80.0)
        );
        assert_eq!(entry.started.as_deref(), Some("2026-01-02"));
        assert_eq!(
            w.fetch(Target {
                media: 2,
                mal: None
            })
            .unwrap(),
            Remote {
                entry: None,
                list_id: None
            }
        );
        assert_eq!(mock.requests()[0].body["variables"]["media"], 1);
    }

    #[test]
    fn anilist_saves_only_the_fields_that_change() {
        let mock = Mock::start(vec![(
            "POST /",
            200,
            r#"{"data":{"SaveMediaListEntry":{"id":77}}}"#,
        )]);
        let account = sample(Provider::Anilist, "a");
        let change = Change {
            status: Some(ListStatus::Completed),
            progress: Some(12),
            finished: Some("2026-11-08".into()),
            score: Some(85.0),
            ..Change::default()
        };
        writer(&account, &mock)
            .send(
                Target {
                    media: 1,
                    mal: None,
                },
                &change,
            )
            .unwrap();
        let vars = &mock.requests()[0].body["variables"];
        assert_eq!(vars["mediaId"], 1);
        assert_eq!(vars["status"], "COMPLETED");
        assert_eq!(vars["progress"], 12);
        assert_eq!(vars["score"], 85.0);
        assert_eq!(
            vars["completedAt"],
            json!({"year": 2026, "month": 11, "day": 8})
        );
        assert!(
            vars.get("repeat").is_none()
                && vars.get("startedAt").is_none()
                && vars.get("notes").is_none()
        );
    }

    #[test]
    fn an_empty_change_sends_nothing() {
        let mock = Mock::start(vec![]);
        let account = sample(Provider::Anilist, "a");
        writer(&account, &mock)
            .send(
                Target {
                    media: 1,
                    mal: None,
                },
                &Change::default(),
            )
            .unwrap();
        assert!(mock.requests().is_empty());
    }

    #[test]
    fn mal_patches_a_form_and_maps_rewatching() {
        let mock = Mock::start(vec![(
            "PATCH /anime/11/my_list_status",
            200,
            r#"{"status":"completed"}"#,
        )]);
        let account = sample(Provider::Mal, "m");
        let change = Change {
            status: Some(ListStatus::Rewatching),
            progress: Some(3),
            score: Some(8.0),
            notes: Some("good & fun".into()),
            ..Change::default()
        };
        writer(&account, &mock)
            .send(
                Target {
                    media: 1,
                    mal: Some(11),
                },
                &change,
            )
            .unwrap();
        let sent = &mock.requests()[0];
        assert_eq!(sent.authorization.as_deref(), Some("Bearer secret-access"));
        assert_eq!(
            sent.raw,
            "status=completed&is_rewatching=true&num_watched_episodes=3&score=8&comments=good%20%26%20fun"
        );
    }

    #[test]
    fn mal_fetches_my_list_status_and_keeps_the_anilist_id() {
        let mock = Mock::start(vec![(
            "GET /anime/11?fields=my_list_status%7Bstart_date,finish_date,num_times_rewatched,comments%7D,num_episodes,nsfw,media_type",
            200,
            r#"{"id":11,"title":"A","num_episodes":12,"nsfw":"white","media_type":"tv","my_list_status":{"status":"on_hold","score":7,"num_episodes_watched":4,"is_rewatching":false,"updated_at":"2024-01-01T00:00:00+00:00"}}"#,
        )]);
        let account = sample(Provider::Mal, "m");
        let found = writer(&account, &mock)
            .fetch(Target {
                media: 1,
                mal: Some(11),
            })
            .unwrap();
        let entry = found.entry.unwrap();
        assert_eq!(
            (entry.media, entry.status, entry.progress),
            (1, ListStatus::Paused, 4)
        );
    }

    #[test]
    fn mal_without_a_list_status_is_none_and_a_negative_id_is_a_mal_id() {
        let mock = Mock::start(vec![(
            "GET /anime/22?fields=my_list_status%7Bstart_date,finish_date,num_times_rewatched,comments%7D,num_episodes,nsfw,media_type",
            200,
            r#"{"id":22,"title":"B","num_episodes":12}"#,
        )]);
        let account = sample(Provider::Mal, "m");
        let found = writer(&account, &mock)
            .fetch(Target {
                media: -22,
                mal: None,
            })
            .unwrap();
        assert_eq!(found.entry, None);
    }

    #[test]
    fn removing_uses_the_list_id_on_anilist_and_delete_on_mal() {
        let mock = Mock::start(vec![
            ("POST /", 200, ONE),
            (
                "POST /",
                200,
                r#"{"data":{"DeleteMediaListEntry":{"deleted":true}}}"#,
            ),
            ("DELETE /anime/11/my_list_status", 200, "{}"),
        ]);
        let anilist = sample(Provider::Anilist, "a");
        writer(&anilist, &mock)
            .remove(Target {
                media: 1,
                mal: Some(11),
            })
            .unwrap();
        let mal = sample(Provider::Mal, "m");
        writer(&mal, &mock)
            .remove(Target {
                media: 1,
                mal: Some(11),
            })
            .unwrap();
        assert_eq!(mock.requests()[1].body["variables"]["id"], 77);
        assert_eq!(mock.requests().len(), 3);
    }

    #[test]
    fn setting_a_favourite_toggles_back_when_it_lands_on_the_wrong_side() {
        let mock = Mock::start(vec![
            (
                "POST /",
                200,
                r#"{"data":{"ToggleFavourite":{"anime":{"pageInfo":{"hasNextPage":false},"nodes":[{"id":1}]}}}}"#,
            ),
            (
                "POST /",
                200,
                r#"{"data":{"ToggleFavourite":{"anime":{"pageInfo":{"hasNextPage":false},"nodes":[]}}}}"#,
            ),
        ]);
        let anilist = sample(Provider::Anilist, "a");
        writer(&anilist, &mock).set_favourite(1, false).unwrap();
        assert_eq!(mock.requests().len(), 2);
        let mock = Mock::start(vec![(
            "POST /",
            200,
            r#"{"data":{"ToggleFavourite":{"anime":{"pageInfo":{"hasNextPage":false},"nodes":[{"id":1}]}}}}"#,
        )]);
        writer(&anilist, &mock).set_favourite(1, true).unwrap();
        assert_eq!(mock.requests().len(), 1);
    }

    #[test]
    fn favourites_read_and_toggle_on_anilist_only() {
        let mock = Mock::start(vec![
            (
                "POST /",
                200,
                r#"{"data":{"Viewer":{"favourites":{"anime":{"pageInfo":{"hasNextPage":false},"nodes":[{"id":1}]}}}}}"#,
            ),
            (
                "POST /",
                200,
                r#"{"data":{"ToggleFavourite":{"anime":{"pageInfo":{"hasNextPage":false},"nodes":[]}}}}"#,
            ),
        ]);
        let anilist = sample(Provider::Anilist, "a");
        let w = writer(&anilist, &mock);
        assert!(w.favourite(1).unwrap());
        assert_eq!(w.toggle_favourite(1).unwrap(), Some(false));
        assert_eq!(mock.requests()[1].body["variables"]["id"], 1);
        let mal = sample(Provider::Mal, "m");
        assert!(writer(&mal, &mock).toggle_favourite(1).is_err());
    }

    #[test]
    fn a_dead_token_and_a_rate_limit_come_back_as_errors() {
        let mock = Mock::start(vec![
            (
                "PATCH /anime/11/my_list_status",
                401,
                r#"{"error":"invalid_token"}"#,
            ),
            ("POST /", 429, r#"{"errors":[{"status":429}]}"#),
        ]);
        let change = Change {
            progress: Some(2),
            ..Change::default()
        };
        let mal = sample(Provider::Mal, "m");
        assert_eq!(
            writer(&mal, &mock).send(
                Target {
                    media: 1,
                    mal: Some(11)
                },
                &change
            ),
            Err(Error::Rejected)
        );
        let anilist = sample(Provider::Anilist, "a");
        assert_eq!(
            writer(&anilist, &mock).send(
                Target {
                    media: 1,
                    mal: None
                },
                &change
            ),
            Err(Error::Limited(60))
        );
    }
}
