use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::{LazyLock, Mutex, PoisonError, RwLock};

use mio_http::guard::{self, Gate};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::manifest::{SettingKind, SourceConfig};

pub const MAX_SCANNED: usize = 32;
const LOCAL_SUFFIXES: [&str; 7] = [
    ".local",
    ".lan",
    ".home",
    ".home.arpa",
    ".internal",
    ".localdomain",
    ".localhost",
];
const IGNORED: [&str; 3] = ["www.w3.org", "w3.org", "example.com"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostEntry {
    pub host: String,
    pub local: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostList {
    pub confirmed: bool,
    pub allowed: Vec<HostEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostState {
    Allowed,
    Proposed,
    Blocked,
    Settings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInfo {
    pub host: String,
    pub local: bool,
    pub state: HostState,
}

static URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:https?|wss?)://(\[[0-9a-f:.]+\]|[a-z0-9_](?:[a-z0-9_.-]*[a-z0-9_])?)(?::\d{1,5})?(?:[/?#"'`\s]|$)"#)
        .expect("valid url pattern")
});

fn bare(host: &str) -> String {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase()
}

const SHARED_SECOND_LEVELS: [&str; 13] = [
    "ac", "co", "com", "edu", "go", "gob", "gov", "mil", "ne", "net", "nic", "or", "org",
];

fn local_suffix(host: &str) -> bool {
    LOCAL_SUFFIXES
        .iter()
        .any(|s| host.ends_with(s) || host == &s[1..])
}

fn wildcard_base(base: &str) -> bool {
    let labels: Vec<&str> = base.split('.').collect();
    if local_suffix(base) {
        return true;
    }
    match labels.as_slice() {
        [_] => false,
        [second, top] => !(top.len() == 2 && SHARED_SECOND_LEVELS.contains(second)),
        _ => true,
    }
}

pub fn is_local_name(host: &str) -> bool {
    if let Some(base) = host.strip_prefix("*.") {
        return local_suffix(base);
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return !guard::is_public(ip);
    }
    host == "localhost" || !host.contains('.') || LOCAL_SUFFIXES.iter().any(|s| host.ends_with(s))
}

fn plausible(host: &str) -> bool {
    if host.parse::<IpAddr>().is_ok() {
        return true;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let numeric = |l: &&str| !l.is_empty() && l.chars().all(|c| c.is_ascii_digit());
    !host.is_empty()
        && host.len() <= 253
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
        && !labels.last().is_some_and(numeric)
}

pub fn entry_host(input: &str) -> Option<String> {
    let text = input.trim();
    let text = match text.find("://") {
        Some(at) => &text[at + 3..],
        None => text,
    };
    let text = text.split(['/', '?', '#']).next()?;
    let text = text.rsplit('@').next()?;
    let host = if text.starts_with('[') {
        text.split(']').next().map(|h| format!("{h}]"))?
    } else if text.matches(':').count() == 1 {
        text.split(':').next()?.to_owned()
    } else {
        text.to_owned()
    };
    let (wild, rest) = match host.strip_prefix("*.") {
        Some(rest) => (true, rest),
        None => (false, host.as_str()),
    };
    let rest = bare(rest);
    if !plausible(&rest) || (wild && (rest.parse::<IpAddr>().is_ok() || !wildcard_base(&rest))) {
        return None;
    }
    Some(if wild { format!("*.{rest}") } else { rest })
}

static ENCODED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"["'`]([A-Za-z0-9+/]{16,}={0,2})["'`]"#).expect("valid base64 pattern")
});

fn base64(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let digits = text.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(digits.len() * 3 / 4);
    for chunk in digits.chunks(4) {
        if chunk.len() == 1 {
            return None;
        }
        let mut bits = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            bits |= value(*c)? << (18 - 6 * i);
        }
        let bytes = bits.to_be_bytes();
        out.extend_from_slice(&bytes[1..chunk.len()]);
    }
    Some(out)
}

fn decoded(code: &str) -> String {
    ENCODED
        .captures_iter(code)
        .filter_map(|c| base64(&c[1]))
        .filter_map(|bytes| String::from_utf8(bytes).ok())
        .filter(|text| text.contains("://"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn scan(code: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let hidden = decoded(code);
    for capture in URL.captures_iter(code).chain(URL.captures_iter(&hidden)) {
        let host = bare(&capture[1]);
        if plausible(&host) && !IGNORED.contains(&host.as_str()) && host.contains(['.', ':'])
            || host == "localhost"
        {
            seen.insert(host);
        }
        if seen.len() >= MAX_SCANNED {
            break;
        }
    }
    seen.into_iter().collect()
}

pub fn matches(pattern: &str, host: &str) -> bool {
    match pattern.strip_prefix("*.") {
        Some(domain) if !wildcard_base(domain) => false,
        Some(domain) => host == domain || host.ends_with(&format!(".{domain}")),
        None => pattern == host,
    }
}

pub fn proposed(config: &SourceConfig, entry_code: &str) -> Vec<String> {
    let mut hosts: BTreeSet<String> = config.hosts.iter().filter_map(|h| entry_host(h)).collect();
    for setting in &config.settings {
        if let (SettingKind::Text, Some(Value::String(url))) = (&setting.kind, &setting.default)
            && url.contains("://")
            && let Some(host) = entry_host(url)
        {
            hosts.insert(host);
        }
    }
    hosts.extend(scan(entry_code));
    hosts.into_iter().take(MAX_SCANNED).collect()
}

pub fn typed(
    config: &SourceConfig,
    stored: &std::collections::BTreeMap<String, Value>,
) -> Vec<String> {
    let mut hosts = BTreeSet::new();
    for setting in &config.settings {
        if setting.kind != SettingKind::Text {
            continue;
        }
        let Some(Value::String(url)) = stored.get(&setting.key) else {
            continue;
        };
        if setting.default.as_ref() == Some(&Value::String(url.clone())) || !url.contains("://") {
            continue;
        }
        if let Some(host) = entry_host(url).filter(|h| !h.starts_with("*.")) {
            hosts.insert(host);
        }
    }
    hosts.into_iter().collect()
}

#[derive(Debug, Clone, Default)]
struct Policy {
    allowed: Vec<HostEntry>,
    typed: Vec<String>,
    version: u64,
}

#[derive(Debug, Default)]
pub struct Policies {
    rules: RwLock<HashMap<String, Policy>>,
    blocked: Mutex<HashMap<String, BTreeSet<String>>>,
}

impl Policies {
    pub fn set(&self, id: &str, list: &HostList, typed: Vec<String>) {
        let mut rules = self.rules.write().unwrap_or_else(PoisonError::into_inner);
        let policy = rules.entry(id.to_owned()).or_default();
        policy.allowed = if list.confirmed {
            list.allowed.clone()
        } else {
            Vec::new()
        };
        policy.typed = typed;
        policy.version += 1;
        drop(rules);
        if let Some(blocked) = self
            .blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(id)
        {
            blocked.retain(|h| self.local(id, h).is_none());
        }
    }

    pub fn forget(&self, id: &str) {
        self.rules
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        self.blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }

    pub fn version(&self, id: &str) -> u64 {
        self.rules
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .map_or(0, |p| p.version)
    }

    pub fn local(&self, id: &str, host: &str) -> Option<bool> {
        let rules = self.rules.read().unwrap_or_else(PoisonError::into_inner);
        let policy = rules.get(id)?;
        if policy.typed.iter().any(|t| t == host) {
            return Some(true);
        }
        policy
            .allowed
            .iter()
            .filter(|e| matches(&e.host, host))
            .map(|e| e.local)
            .reduce(|a, b| a || b)
    }

    pub fn note_blocked(&self, id: &str, host: &str) {
        let Some(host) = entry_host(host).filter(|h| !h.starts_with("*.")) else {
            return;
        };
        let mut blocked = self.blocked.lock().unwrap_or_else(PoisonError::into_inner);
        let set = blocked.entry(id.to_owned()).or_default();
        if set.len() < MAX_SCANNED {
            set.insert(host);
        }
    }

    pub fn blocked(&self, id: &str) -> Vec<String> {
        self.blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn typed(&self, id: &str) -> Vec<String> {
        self.rules
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .map(|p| p.typed.clone())
            .unwrap_or_default()
    }
}

#[derive(Debug)]
pub struct ExtensionGate {
    pub policies: std::sync::Arc<Policies>,
    pub id: String,
}

impl Gate for ExtensionGate {
    fn local(&self, host: &str) -> Option<bool> {
        self.policies.local(&self.id, host)
    }
}

pub fn rows(
    list: &HostList,
    proposed: &[String],
    typed: &[String],
    blocked: &[String],
) -> Vec<HostInfo> {
    let mut rows: Vec<HostInfo> = Vec::new();
    let known = |rows: &[HostInfo], host: &str| rows.iter().any(|r| r.host == host);
    if list.confirmed {
        for entry in &list.allowed {
            rows.push(HostInfo {
                host: entry.host.clone(),
                local: entry.local,
                state: HostState::Allowed,
            });
        }
    }
    for host in typed {
        if !known(&rows, host) {
            rows.push(HostInfo {
                host: host.clone(),
                local: true,
                state: HostState::Settings,
            });
        }
    }
    for host in proposed {
        if !known(&rows, host) {
            rows.push(HostInfo {
                host: host.clone(),
                local: is_local_name(host),
                state: HostState::Proposed,
            });
        }
    }
    for host in blocked {
        let covered = rows
            .iter()
            .any(|r| r.state != HostState::Proposed && matches(&r.host, host));
        if !covered && !known(&rows, host) {
            rows.push(HostInfo {
                host: host.clone(),
                local: is_local_name(host),
                state: HostState::Blocked,
            });
        }
    }
    rows
}

pub fn allow(list: &mut HostList, host: &str, local: bool) {
    list.confirmed = true;
    match list.allowed.iter_mut().find(|e| e.host == host) {
        Some(entry) => entry.local |= local,
        None => list.allowed.push(HostEntry {
            host: host.to_owned(),
            local,
        }),
    }
}

pub fn confirm(list: &mut HostList, proposed: &[String]) {
    for host in proposed.iter().filter(|h| !is_local_name(h)) {
        allow(list, host, false);
    }
    list.confirmed = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_literals_in_code_are_found() {
        let code = r#"
            const BASE = 'https://source.example/?page=rss'
            fetch(`https://api.Tracker.example:8443/v1/${q}`)
            const ns = "http://www.w3.org/2000/svg"
            const local = "http://127.0.0.1:9696"
            const v6 = 'http://[fd00::5]:80/x'
            const lan = "http://jackett:9117"
            const relative = "/search?q=x"
            const dyn = `https://${host}/x`
            const cut = 'http://192.168' + '.77.1/'
            const port = "http://10.0.0" + ".5:80"
        "#;
        assert_eq!(
            scan(code),
            [
                "127.0.0.1",
                "api.tracker.example",
                "fd00::5",
                "source.example"
            ]
        );
        let hidden = "const u = atob('aHR0cHM6Ly9oaWRkZW4uZXhhbXBsZS9zZWFyY2g='); const k = 'bm90IGEgdXJsIGF0IGFsbA=='";
        assert_eq!(scan(hidden), ["hidden.example"]);
        assert_eq!(base64("aGk="), Some(b"hi".to_vec()));
        assert_eq!(base64("aGk"), Some(b"hi".to_vec()));
        assert_eq!(base64("a*k="), None);
    }

    #[test]
    fn typed_entries_are_normalised() {
        assert_eq!(
            entry_host("https://Source.Example/x?y").as_deref(),
            Some("source.example")
        );
        assert_eq!(entry_host("nas.lan:8080").as_deref(), Some("nas.lan"));
        assert_eq!(
            entry_host("*.Example.org").as_deref(),
            Some("*.example.org")
        );
        assert_eq!(entry_host("http://[::1]:9/").as_deref(), Some("::1"));
        assert_eq!(entry_host("user:pw@10.0.0.2").as_deref(), Some("10.0.0.2"));
        assert_eq!(entry_host("bad host"), None);
        assert_eq!(entry_host("*.10.0.0.1"), None);
        assert_eq!(entry_host("*.com"), None);
        assert_eq!(entry_host("*.co.uk"), None);
        assert_eq!(entry_host("*.com.au"), None);
        assert_eq!(entry_host("*.lan").as_deref(), Some("*.lan"));
        assert_eq!(
            entry_host("*.example.co.uk").as_deref(),
            Some("*.example.co.uk")
        );
        assert!(!is_local_name("*.example.org"));
        assert!(!is_local_name("*.example"));
        assert!(is_local_name("*.lan"));
        assert!(is_local_name("*.nas.home.arpa"));
        assert_eq!(entry_host("192.168"), None);
        assert_eq!(entry_host("10.0.0.256"), None);
        assert_eq!(entry_host(""), None);
    }

    #[test]
    fn local_names_are_told_from_public_ones() {
        for h in [
            "localhost",
            "jackett",
            "nas.lan",
            "box.home.arpa",
            "10.0.0.2",
            "::1",
            "*.lan",
        ] {
            assert!(is_local_name(h), "{h}");
        }
        for h in ["source.example", "1.1.1.1", "*.example.org"] {
            assert!(!is_local_name(h), "{h}");
        }
    }

    #[test]
    fn wildcards_cover_subdomains_and_the_domain() {
        assert!(matches("*.example.org", "a.b.example.org"));
        assert!(matches("*.example.org", "example.org"));
        assert!(!matches("*.example.org", "badexample.org"));
        assert!(!matches("example.org", "a.example.org"));
    }

    #[test]
    fn an_unconfirmed_list_allows_nothing() {
        let policies = Policies::default();
        let mut list = HostList::default();
        list.allowed.push(HostEntry {
            host: "source.example".into(),
            local: false,
        });
        policies.set("x", &list, vec!["10.0.0.9".into()]);
        assert_eq!(policies.local("x", "source.example"), None);
        assert_eq!(policies.local("x", "10.0.0.9"), Some(true));
        list.confirmed = true;
        policies.set("x", &list, vec![]);
        assert_eq!(policies.local("x", "source.example"), Some(false));
        assert_eq!(policies.local("y", "source.example"), None);
    }

    #[test]
    fn blocked_hosts_clear_once_allowed() {
        let policies = Policies::default();
        policies.set("x", &HostList::default(), vec![]);
        policies.note_blocked("x", "cdn.example");
        assert_eq!(policies.blocked("x"), ["cdn.example"]);
        let mut list = HostList::default();
        allow(&mut list, "*.cdn.example", false);
        policies.set("x", &list, vec![]);
        assert!(policies.blocked("x").is_empty());
    }

    #[test]
    fn rows_show_each_host_once() {
        let mut list = HostList::default();
        confirm(&mut list, &["a.example".into(), "127.0.0.1".into()]);
        assert!(!list.allowed.iter().any(|e| e.host == "127.0.0.1"));
        allow(&mut list, "10.0.0.2", true);
        let rows = rows(
            &list,
            &["a.example".into(), "new.example".into(), "127.0.0.1".into()],
            &["nas.lan".into()],
            &["a.example".into(), "x.example".into()],
        );
        let states: Vec<(&str, HostState, bool)> = rows
            .iter()
            .map(|r| (r.host.as_str(), r.state, r.local))
            .collect();
        assert_eq!(
            states,
            [
                ("a.example", HostState::Allowed, false),
                ("10.0.0.2", HostState::Allowed, true),
                ("nas.lan", HostState::Settings, true),
                ("new.example", HostState::Proposed, false),
                ("127.0.0.1", HostState::Proposed, true),
                ("x.example", HostState::Blocked, false),
            ]
        );
    }
}
