use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use crate::account::{Account, Profile, Provider};
use crate::http::{Error, Http};

const ANILIST: &str = "https://graphql.anilist.co";
const MAL: &str = "https://api.myanimelist.net/v2";
const VIEWER: &str = "{ Viewer { mediaListOptions { scoreFormat } options { displayAdultContent } statistics { anime { episodesWatched minutesWatched } } } }";

pub(crate) fn anilist_url() -> String {
    std::env::var("MIO_ANILIST_URL").unwrap_or_else(|_| ANILIST.into())
}

pub(crate) fn mal_url() -> String {
    std::env::var("MIO_MAL_URL").unwrap_or_else(|_| MAL.into())
}

#[derive(Deserialize)]
struct AniListReply {
    data: Option<AniListData>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AniListData {
    viewer: Viewer,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Viewer {
    media_list_options: Option<ListOptions>,
    options: Option<Options>,
    statistics: Option<Statistics>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListOptions {
    score_format: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Options {
    display_adult_content: Option<bool>,
}

#[derive(Deserialize)]
struct Statistics {
    anime: Option<AnimeStats>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnimeStats {
    episodes_watched: Option<u64>,
    minutes_watched: Option<u64>,
}

#[derive(Deserialize)]
struct MalUser {
    anime_statistics: Option<MalStats>,
}

#[derive(Deserialize)]
struct MalStats {
    num_episodes: Option<u64>,
    num_days: Option<f64>,
}

pub fn fetch_profile(account: &Account) -> Result<Profile, Error> {
    fetch_from(account, &anilist_url(), &mal_url())
}

fn fetch_from(account: &Account, anilist: &str, mal: &str) -> Result<Profile, Error> {
    let http = Http::new(Duration::from_secs(20));
    let token = Some(account.access_token.as_str());
    match account.provider {
        Provider::Anilist => {
            let reply: AniListReply = http
                .post_json(anilist, &json!({ "query": VIEWER }), token)?
                .ok()?
                .json()?;
            let viewer = reply
                .data
                .ok_or_else(|| Error::Unexpected("no data".into()))?
                .viewer;
            let stats = viewer.statistics.and_then(|s| s.anime);
            Ok(Profile {
                score_format: viewer.media_list_options.and_then(|o| o.score_format),
                show_adult: viewer.options.and_then(|o| o.display_adult_content),
                episodes: stats.as_ref().and_then(|s| s.episodes_watched),
                days: stats
                    .and_then(|s| s.minutes_watched)
                    .map(|m| m as f64 / 1440.0),
            })
        }
        Provider::Mal => {
            let user: MalUser = http
                .get(&format!("{mal}/users/@me?fields=anime_statistics"), token)?
                .ok()?
                .json()?;
            let stats = user.anime_statistics;
            Ok(Profile {
                score_format: Some("POINT_10".into()),
                show_adult: None,
                episodes: stats.as_ref().and_then(|s| s.num_episodes),
                days: stats.and_then(|s| s.num_days),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::sample;
    use crate::mock::Mock;

    #[test]
    fn anilist_viewer_options_and_statistics() {
        let mock = Mock::start(vec![(
            "POST /",
            200,
            r#"{"data":{"Viewer":{"mediaListOptions":{"scoreFormat":"POINT_5"},"options":{"displayAdultContent":true},"statistics":{"anime":{"episodesWatched":412,"minutesWatched":11808}}}}}"#,
        )]);
        let profile = fetch_from(&sample(Provider::Anilist, "a"), &mock.base(), "unused").unwrap();
        assert_eq!(profile.score_format.as_deref(), Some("POINT_5"));
        assert_eq!(profile.show_adult, Some(true));
        assert_eq!(profile.episodes, Some(412));
        assert!((profile.days.unwrap() - 8.2).abs() < 1e-9);
        let sent = &mock.requests()[0];
        assert_eq!(sent.authorization.as_deref(), Some("Bearer secret-access"));
        assert!(sent.body["query"].as_str().unwrap().contains("scoreFormat"));
    }

    #[test]
    fn mal_statistics_and_a_dead_token() {
        let mock = Mock::start(vec![
            (
                "GET /users/@me?fields=anime_statistics",
                200,
                r#"{"id":1,"name":"m","anime_statistics":{"num_episodes":409,"num_days":8.1}}"#,
            ),
            (
                "GET /users/@me?fields=anime_statistics",
                401,
                r#"{"error":"invalid_token"}"#,
            ),
        ]);
        let account = sample(Provider::Mal, "m");
        let profile = fetch_from(&account, "unused", &mock.base()).unwrap();
        assert_eq!((profile.episodes, profile.days), (Some(409), Some(8.1)));
        assert_eq!(profile.score_format.as_deref(), Some("POINT_10"));
        assert_eq!(
            fetch_from(&account, "unused", &mock.base()),
            Err(Error::Rejected)
        );
    }
}
