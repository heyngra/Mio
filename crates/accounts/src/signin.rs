use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::json;

use crate::account::{Account, Profile, Provider};
use crate::http::{Error, Http};

const SIGNIN_BASE: &str = "https://api.heyn.live/mio";
const WAIT: u32 = 25;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Started {
    pub session: String,
    pub login_url: String,
    pub user_code: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Poll {
    Pending { scanned: bool },
    SignedIn(Account),
    Denied(String),
    Failed(String),
}

#[derive(Deserialize)]
struct User {
    id: u64,
    name: String,
    #[serde(default)]
    avatar: Option<String>,
    #[serde(default)]
    site_url: String,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum RawPoll {
    Pending {
        scanned: bool,
    },
    SignedIn {
        access_token: String,
        expires_at: u64,
        #[serde(default)]
        refresh_token: Option<String>,
        user: User,
    },
    Denied {
        message: String,
    },
    Failed {
        message: String,
    },
}

#[derive(Deserialize)]
struct Refreshed {
    access_token: String,
    expires_at: u64,
    refresh_token: String,
}

#[derive(Clone)]
pub struct SignIn {
    http: Http,
    base: String,
}

impl Default for SignIn {
    fn default() -> Self {
        Self::new()
    }
}

impl SignIn {
    pub fn new() -> Self {
        Self::with_base(std::env::var("MIO_SIGNIN_URL").unwrap_or_else(|_| SIGNIN_BASE.into()))
    }

    pub(crate) fn with_base(base: impl Into<String>) -> Self {
        Self {
            http: Http::new(Duration::from_secs(u64::from(WAIT) + 15)),
            base: base.into().trim_end_matches('/').to_string(),
        }
    }

    fn url(&self, provider: Provider, path: &str) -> String {
        format!("{}/{}/{path}", self.base, provider.slug())
    }

    pub fn start(&self, provider: Provider) -> Result<Started, Error> {
        self.http
            .post_json(&self.url(provider, "login"), &json!({}), None)?
            .ok()?
            .json()
    }

    pub fn poll(&self, provider: Provider, session: &str, scanned: bool) -> Result<Poll, Error> {
        let reply = self.http.post_json(
            &self.url(provider, "poll"),
            &json!({ "session": session, "wait": WAIT, "scanned": scanned }),
            None,
        )?;
        if reply.status == 404 {
            return Err(Error::Expired);
        }
        Ok(match reply.ok()?.json::<RawPoll>()? {
            RawPoll::Pending { scanned } => Poll::Pending { scanned },
            RawPoll::SignedIn {
                access_token,
                expires_at,
                refresh_token,
                user,
            } => Poll::SignedIn(Account {
                provider,
                user_id: user.id,
                name: user.name,
                avatar: user.avatar,
                site_url: user.site_url,
                access_token,
                expires_at,
                refresh_token,
                profile: Profile::default(),
                synced_at: None,
            }),
            RawPoll::Denied { message } => Poll::Denied(message),
            RawPoll::Failed { message } => Poll::Failed(message),
        })
    }

    pub fn cancel(&self, provider: Provider, session: &str) {
        let _ = self.http.post_json(
            &self.url(provider, "cancel"),
            &json!({ "session": session }),
            None,
        );
    }

    pub fn refresh(&self, account: &Account) -> Result<Account, Error> {
        let Some(token) = account.refresh_token.as_deref() else {
            return Err(Error::Rejected);
        };
        let reply = self
            .http
            .post_json(
                &self.url(Provider::Mal, "refresh"),
                &json!({ "refresh_token": token }),
                None,
            )?
            .ok()?;
        let fresh: Refreshed = reply.json()?;
        Ok(Account {
            access_token: fresh.access_token,
            expires_at: fresh.expires_at,
            refresh_token: Some(fresh.refresh_token),
            ..account.clone()
        })
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::sample;
    use crate::mock::Mock;

    #[test]
    fn start_poll_and_sign_in() {
        let mock = Mock::start(vec![
            (
                "POST /anilist/login",
                200,
                r#"{"session":"s1","login_url":"https://x/mio/anilist/go/AB","user_code":"AB-CD","expires_in":600,"interval":5}"#,
            ),
            (
                "POST /anilist/poll",
                200,
                r#"{"status":"pending","scanned":true,"interval":5}"#,
            ),
            (
                "POST /anilist/poll",
                200,
                r#"{"status":"signed_in","access_token":"t","token_type":"Bearer","expires_at":99,"user":{"id":3,"name":"yuki","avatar":null,"site_url":"https://anilist.co/user/3"}}"#,
            ),
        ]);
        let client = SignIn::with_base(mock.base());
        let started = client.start(Provider::Anilist).unwrap();
        assert_eq!(started.user_code, "AB-CD");
        assert_eq!(
            client.poll(Provider::Anilist, "s1", false).unwrap(),
            Poll::Pending { scanned: true }
        );
        let Poll::SignedIn(account) = client.poll(Provider::Anilist, "s1", true).unwrap() else {
            panic!("not signed in");
        };
        assert_eq!(
            (account.name.as_str(), account.user_id, account.expires_at),
            ("yuki", 3, 99)
        );
        assert_eq!(account.refresh_token, None);
        let sent = mock.requests();
        assert_eq!(sent[2].body["session"], "s1");
        assert_eq!(sent[2].body["wait"], 25);
        assert_eq!(sent[2].body["scanned"], true);
    }

    #[test]
    fn mal_sign_in_keeps_the_refresh_token() {
        let mock = Mock::start(vec![(
            "POST /mal/poll",
            200,
            r#"{"status":"signed_in","access_token":"t","token_type":"Bearer","expires_at":99,"refresh_token":"r","user":{"id":4,"name":"m","site_url":""}}"#,
        )]);
        let Poll::SignedIn(account) = SignIn::with_base(mock.base())
            .poll(Provider::Mal, "s", false)
            .unwrap()
        else {
            panic!("not signed in");
        };
        assert_eq!(account.provider, Provider::Mal);
        assert_eq!(account.refresh_token.as_deref(), Some("r"));
    }

    #[test]
    fn denied_failed_and_expired() {
        let mock = Mock::start(vec![
            (
                "POST /mal/poll",
                200,
                r#"{"status":"denied","message":"Sign-in was cancelled on MyAnimeList."}"#,
            ),
            (
                "POST /mal/poll",
                200,
                r#"{"status":"failed","message":"no"}"#,
            ),
            (
                "POST /mal/poll",
                404,
                r#"{"error":{"code":"session_expired"}}"#,
            ),
        ]);
        let client = SignIn::with_base(mock.base());
        assert_eq!(
            client.poll(Provider::Mal, "s", false).unwrap(),
            Poll::Denied("Sign-in was cancelled on MyAnimeList.".into())
        );
        assert_eq!(
            client.poll(Provider::Mal, "s", false).unwrap(),
            Poll::Failed("no".into())
        );
        assert_eq!(client.poll(Provider::Mal, "s", false), Err(Error::Expired));
    }

    #[test]
    fn refresh_replaces_both_tokens_and_a_rejection_says_so() {
        let mock = Mock::start(vec![
            (
                "POST /mal/refresh",
                200,
                r#"{"access_token":"a2","token_type":"Bearer","expires_at":500,"refresh_token":"r2"}"#,
            ),
            (
                "POST /mal/refresh",
                401,
                r#"{"error":{"code":"mal_rejected"}}"#,
            ),
        ]);
        let client = SignIn::with_base(mock.base());
        let account = sample(Provider::Mal, "m");
        let fresh = client.refresh(&account).unwrap();
        assert_eq!(
            (
                fresh.access_token.as_str(),
                fresh.refresh_token.as_deref(),
                fresh.expires_at
            ),
            ("a2", Some("r2"), 500)
        );
        assert_eq!(fresh.name, "m");
        assert_eq!(mock.requests()[0].body["refresh_token"], "secret-refresh");
        assert_eq!(client.refresh(&fresh), Err(Error::Rejected));
    }

    #[test]
    fn a_dead_server_is_unreachable() {
        let client = SignIn::with_base("http://127.0.0.1:9");
        assert_eq!(client.start(Provider::Anilist), Err(Error::Unreachable));
    }
}
