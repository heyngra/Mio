use std::fmt;

use anyhow::Result;
use mio_store::Store;
use serde::{Deserialize, Serialize};

const KEY: &str = "accounts";
const REFRESH_AHEAD: u64 = 7 * 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Anilist,
    Mal,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::Anilist, Provider::Mal];

    pub fn slug(self) -> &'static str {
        match self {
            Provider::Anilist => "anilist",
            Provider::Mal => "mal",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Provider::Anilist => "AniList",
            Provider::Mal => "MyAnimeList",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Provider::Anilist => 0,
            Provider::Mal => 1,
        }
    }

    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub score_format: Option<String>,
    #[serde(default)]
    pub show_adult: Option<bool>,
    #[serde(default)]
    pub episodes: Option<u64>,
    #[serde(default)]
    pub days: Option<f64>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub provider: Provider,
    pub user_id: u64,
    pub name: String,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub site_url: String,
    pub access_token: String,
    pub expires_at: u64,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub profile: Profile,
    #[serde(default)]
    pub synced_at: Option<u64>,
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Account")
            .field("provider", &self.provider)
            .field("user_id", &self.user_id)
            .field("name", &self.name)
            .field("expires_at", &self.expires_at)
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "…"))
            .field("profile", &self.profile)
            .finish_non_exhaustive()
    }
}

impl Account {
    pub fn expired(&self, now: u64) -> bool {
        self.expires_at <= now
    }

    pub fn wants_refresh(&self, now: u64) -> bool {
        self.provider == Provider::Mal
            && self.refresh_token.is_some()
            && self.expires_at <= now + REFRESH_AHEAD
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Accounts {
    #[serde(default)]
    pub anilist: Option<Account>,
    #[serde(default)]
    pub mal: Option<Account>,
    #[serde(default)]
    pub primary: Option<Provider>,
    #[serde(default)]
    pub signed_out: Vec<Provider>,
}

impl Accounts {
    pub fn load(store: &dyn Store) -> Self {
        store
            .setting(KEY)
            .ok()
            .flatten()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, store: &dyn Store) -> Result<()> {
        if self.anilist.is_none() && self.mal.is_none() {
            return store.remove_setting(KEY);
        }
        store.set_setting(KEY, &serde_json::to_string(self)?)
    }

    pub fn get(&self, provider: Provider) -> Option<&Account> {
        match provider {
            Provider::Anilist => self.anilist.as_ref(),
            Provider::Mal => self.mal.as_ref(),
        }
    }

    pub fn get_mut(&mut self, provider: Provider) -> Option<&mut Account> {
        match provider {
            Provider::Anilist => self.anilist.as_mut(),
            Provider::Mal => self.mal.as_mut(),
        }
    }

    pub fn put(&mut self, account: Account) {
        let provider = account.provider;
        self.signed_out.retain(|p| *p != provider);
        match provider {
            Provider::Anilist => self.anilist = Some(account),
            Provider::Mal => self.mal = Some(account),
        }
        if self.primary.is_none_or(|p| self.get(p).is_none()) {
            self.primary = Some(provider);
        }
    }

    pub fn remove(&mut self, provider: Provider) {
        match provider {
            Provider::Anilist => self.anilist = None,
            Provider::Mal => self.mal = None,
        }
        self.signed_out.retain(|p| *p != provider);
        if self.primary == Some(provider) {
            self.primary = Provider::ALL.into_iter().find(|p| self.get(*p).is_some());
        }
    }

    pub fn mark_signed_out(&mut self, provider: Provider) {
        if self.get(provider).is_some() && !self.signed_out.contains(&provider) {
            self.signed_out.push(provider);
        }
    }

    pub fn is_signed_out(&self, provider: Provider) -> bool {
        self.signed_out.contains(&provider)
    }

    pub fn set_primary(&mut self, provider: Provider) {
        if self.get(provider).is_some() {
            self.primary = Some(provider);
        }
    }

    pub fn primary(&self) -> Option<&Account> {
        self.primary.and_then(|p| self.get(p))
    }

    pub fn is_empty(&self) -> bool {
        self.anilist.is_none() && self.mal.is_none()
    }
}

#[cfg(test)]
pub(crate) fn sample(provider: Provider, name: &str) -> Account {
    Account {
        provider,
        user_id: 7,
        name: name.into(),
        avatar: None,
        site_url: String::new(),
        access_token: "secret-access".into(),
        expires_at: 1_000_000,
        refresh_token: (provider == Provider::Mal).then(|| "secret-refresh".into()),
        profile: Profile::default(),
        synced_at: None,
    }
}

#[cfg(test)]
mod tests {
    use mio_store::MemoryStore;

    use super::*;

    #[test]
    fn the_first_account_becomes_primary_and_stays() {
        let mut accounts = Accounts::default();
        accounts.put(sample(Provider::Mal, "m"));
        accounts.put(sample(Provider::Anilist, "a"));
        assert_eq!(accounts.primary, Some(Provider::Mal));
        accounts.set_primary(Provider::Anilist);
        assert_eq!(accounts.primary().unwrap().name, "a");
    }

    #[test]
    fn removing_the_primary_hands_it_to_the_other() {
        let mut accounts = Accounts::default();
        accounts.put(sample(Provider::Anilist, "a"));
        accounts.put(sample(Provider::Mal, "m"));
        accounts.remove(Provider::Anilist);
        assert_eq!(accounts.primary, Some(Provider::Mal));
        accounts.remove(Provider::Mal);
        assert_eq!(accounts.primary, None);
        accounts.set_primary(Provider::Mal);
        assert_eq!(accounts.primary, None);
    }

    #[test]
    fn signing_in_again_clears_signed_out() {
        let mut accounts = Accounts::default();
        accounts.put(sample(Provider::Anilist, "a"));
        accounts.mark_signed_out(Provider::Anilist);
        accounts.mark_signed_out(Provider::Mal);
        assert!(accounts.is_signed_out(Provider::Anilist));
        assert!(!accounts.is_signed_out(Provider::Mal));
        accounts.put(sample(Provider::Anilist, "a"));
        assert!(!accounts.is_signed_out(Provider::Anilist));
    }

    #[test]
    fn saved_and_loaded_through_the_store_and_cleared_when_empty() {
        let store = MemoryStore::default();
        let mut accounts = Accounts::default();
        accounts.put(sample(Provider::Mal, "m"));
        accounts.save(&store).unwrap();
        assert_eq!(Accounts::load(&store), accounts);
        accounts.remove(Provider::Mal);
        accounts.save(&store).unwrap();
        assert_eq!(store.setting(KEY).unwrap(), None);
        assert_eq!(Accounts::load(&store), Accounts::default());
    }

    #[test]
    fn debug_never_shows_tokens() {
        let text = format!("{:?}", sample(Provider::Mal, "m"));
        assert!(!text.contains("secret"));
    }

    #[test]
    fn mal_refreshes_a_week_ahead_and_anilist_never() {
        let mal = sample(Provider::Mal, "m");
        assert!(!mal.wants_refresh(1_000_000 - REFRESH_AHEAD - 1));
        assert!(mal.wants_refresh(1_000_000 - REFRESH_AHEAD));
        assert!(!sample(Provider::Anilist, "a").wants_refresh(999_999));
        assert!(mal.expired(1_000_000));
    }
}
