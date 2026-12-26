use std::collections::HashMap;
use std::sync::LazyLock;

use mio_core::parse::{parse_filename, re};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Default)]
pub enum Accuracy {
    #[default]
    Unknown,
    Low,
    Medium,
    High,
}

impl Accuracy {
    fn parse(value: Option<&Value>) -> Accuracy {
        match value.and_then(Value::as_str) {
            Some("high") => Accuracy::High,
            Some("medium") => Accuracy::Medium,
            Some("low") => Accuracy::Low,
            _ => Accuracy::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Codec {
    Hevc,
    Avc,
    Av1,
}

impl Codec {
    pub fn label(self) -> &'static str {
        match self {
            Codec::Hevc => "HEVC",
            Codec::Avc => "AVC",
            Codec::Av1 => "AV1",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Raw {
    pub title: String,
    pub link: String,
    pub hash: String,
    pub seeders: u32,
    pub leechers: u32,
    pub downloads: u32,
    pub size: u64,
    pub date: String,
    pub accuracy: Accuracy,
    pub kind: Option<String>,
}

fn int(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_f64().map(|f| f.max(0.0) as u64))
            .unwrap_or(0),
        Some(Value::String(s)) => s
            .trim()
            .parse::<f64>()
            .map(|f| f.max(0.0) as u64)
            .unwrap_or(0),
        _ => 0,
    }
}

fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn peers(value: Option<&Value>) -> u32 {
    let n = int(value);
    if n >= 30_000 { 0 } else { n as u32 }
}

pub fn parse_raw(value: &Value) -> Option<Raw> {
    let m = value.as_object()?;
    let mut raw = Raw {
        title: text(m.get("title")),
        link: text(m.get("link")),
        hash: text(m.get("hash")),
        seeders: peers(m.get("seeders")),
        leechers: peers(m.get("leechers")),
        downloads: int(m.get("downloads")).min(u32::MAX as u64) as u32,
        size: int(m.get("size")),
        date: text(m.get("date")),
        accuracy: Accuracy::parse(m.get("accuracy")),
        kind: m.get("type").and_then(Value::as_str).map(str::to_string),
    };
    raw.hash = info_hash(&raw.hash, &raw.link);
    if raw.link.is_empty() && raw.hash.is_empty() {
        return None;
    }
    Some(raw)
}

fn base32(text: &str) -> Option<String> {
    let mut bits = 0u32;
    let mut acc = 0u64;
    let mut out = Vec::new();
    for c in text.bytes() {
        let v = match c.to_ascii_uppercase() {
            c @ b'A'..=b'Z' => c - b'A',
            c @ b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        acc = (acc << 5) | u64::from(v);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    (out.len() == 20).then(|| out.iter().map(|b| format!("{b:02x}")).collect())
}

fn normalize_hash(candidate: &str) -> Option<String> {
    let c = candidate.trim();
    if c.len() == 40 && c.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(c.to_ascii_lowercase());
    }
    if c.len() == 32 {
        return base32(c);
    }
    None
}

pub fn info_hash(hash: &str, link: &str) -> String {
    if let Some(h) = normalize_hash(hash) {
        return h;
    }
    if let Some(rest) = link.strip_prefix("magnet:")
        && let Some(btih) = rest
            .split(['?', '&'])
            .find_map(|p| p.strip_prefix("xt=urn:btih:"))
        && let Some(h) = normalize_hash(btih)
    {
        return h;
    }
    normalize_hash(link).unwrap_or_default()
}

static HEVC: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\b(?:hevc|x\.?265|h\.?265)\b"));
static AVC: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\b(?:avc|x\.?264|h\.?264)\b"));
static AV1: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bav1\b"));
static TEN_BIT: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\b(?:10[ ._-]?bits?|hi10p?|main[ ._-]?10)\b"));
static DUAL_AUDIO: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\bdual[ ._-]?(?:audio|dub)\b|\bmulti[ ._-]?audio\b"));
static MULTI_SUB: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\bmulti(?:ple)?[ ._-]?(?:subs?|subtitles?)\b|\bmsubs?\b"));
static WEB_DL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bweb[ ._-]?dl\b"));
static WEB_RIP: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bweb[ ._-]?rip\b"));
static BLURAY: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\b(?:blu[ ._-]?ray|bdrip|bd[ ._-]?rip|bdmv|bd)\b"));

pub const SEED_FLOOR: u32 = 5;

pub fn choose(
    releases: &[Release],
    last: Option<(&str, Option<u32>)>,
    warn: impl Fn(&Release) -> bool,
) -> Option<usize> {
    choose_fitting(releases, last, &warn)
        .or_else(|| choose_alive(releases, &warn))
        .or_else(|| releases.iter().position(|r| r.seeders > 0))
}

pub fn choose_fitting(
    releases: &[Release],
    last: Option<(&str, Option<u32>)>,
    warn: impl Fn(&Release) -> bool,
) -> Option<usize> {
    let fits = |r: &Release| !warn(r) && r.seeders >= SEED_FLOOR;
    if let Some((group, resolution)) = last
        && let Some(i) = releases.iter().position(|r| {
            fits(r)
                && r.group
                    .as_deref()
                    .is_some_and(|g| g.eq_ignore_ascii_case(group))
                && r.resolution == resolution
        })
    {
        return Some(i);
    }
    releases
        .iter()
        .position(|r| r.best && r.seeders > 0 && !warn(r))
        .or_else(|| releases.iter().position(fits))
}

pub fn choose_alive(releases: &[Release], warn: impl Fn(&Release) -> bool) -> Option<usize> {
    releases.iter().position(|r| r.seeders > 0 && !warn(r))
}

pub fn is_batch(release: &Release) -> bool {
    release.kind.as_deref() == Some("batch")
}

pub fn pick_release(
    releases: &[Release],
    last: Option<(&str, Option<u32>)>,
    warn: impl Fn(&Release) -> bool,
) -> Option<Release> {
    for stutter in [false, true] {
        let scopes = [false, true].map(|batch| -> Vec<Release> {
            releases
                .iter()
                .filter(|r| is_batch(r) == batch && warn(r) == stutter)
                .cloned()
                .collect()
        });
        for fitting in [true, false] {
            for scope in &scopes {
                let at = if fitting {
                    choose_fitting(scope, last, |_| false)
                } else {
                    choose_alive(scope, |_| false)
                };
                if let Some(i) = at {
                    return Some(scope[i].clone());
                }
            }
        }
    }
    None
}

#[derive(Debug, Clone, Serialize)]
pub struct Release {
    pub title: String,
    pub link: String,
    pub hash: String,
    pub seeders: u32,
    pub leechers: u32,
    pub downloads: u32,
    pub size: u64,
    pub date: String,
    pub accuracy: Accuracy,
    pub kind: Option<String>,
    pub sources: Vec<String>,
    pub group: Option<String>,
    pub resolution: Option<u32>,
    pub codec: Option<Codec>,
    pub ten_bit: bool,
    pub tags: Vec<String>,
    pub hard_to_decode: bool,
    pub best: bool,
}

fn analyse(raw: &Raw) -> Release {
    let parsed = parse_filename(&raw.title);
    let title = &raw.title;
    let codec = if AV1.is_match(title) {
        Some(Codec::Av1)
    } else if HEVC.is_match(title) {
        Some(Codec::Hevc)
    } else if AVC.is_match(title) {
        Some(Codec::Avc)
    } else {
        None
    };
    let ten_bit = TEN_BIT.is_match(title);
    let mut tags = Vec::new();
    if DUAL_AUDIO.is_match(title) {
        tags.push("Dual audio".to_string());
    }
    if ten_bit {
        tags.push("10-bit".to_string());
    }
    if let Some(codec) = codec {
        tags.push(codec.label().to_string());
    }
    if MULTI_SUB.is_match(title) {
        tags.push("Multi-sub".to_string());
    }
    if WEB_DL.is_match(title) {
        tags.push("WEB-DL".to_string());
    } else if WEB_RIP.is_match(title) {
        tags.push("WEBRip".to_string());
    } else if BLURAY.is_match(title) {
        tags.push("BD".to_string());
    }
    let resolution = parsed.resolution.as_deref().and_then(|r| {
        if r.eq_ignore_ascii_case("4k") {
            Some(2160)
        } else {
            r.trim_end_matches(['p', 'i']).parse().ok()
        }
    });
    Release {
        title: raw.title.clone(),
        link: raw.link.clone(),
        hash: raw.hash.clone(),
        seeders: raw.seeders,
        leechers: raw.leechers,
        downloads: raw.downloads,
        size: raw.size,
        date: raw.date.clone(),
        accuracy: raw.accuracy,
        kind: raw.kind.clone(),
        sources: Vec::new(),
        group: parsed.group,
        resolution,
        codec,
        ten_bit,
        tags,
        hard_to_decode: codec == Some(Codec::Av1) || (codec == Some(Codec::Hevc) && ten_bit),
        best: false,
    }
}

#[derive(Debug, Clone)]
pub struct Prefs {
    pub resolution: String,
    pub seed_floor: u32,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            resolution: String::new(),
            seed_floor: 5,
        }
    }
}

fn trackers(magnet: &str) -> impl Iterator<Item = &str> {
    magnet
        .strip_prefix("magnet:?")
        .unwrap_or_default()
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .filter(|(key, value)| (*key == "tr" || key.starts_with("tr.")) && !value.is_empty())
        .map(|(_, value)| value)
}

fn add_trackers(link: &mut String, other: &str) {
    if !link.starts_with("magnet:?") {
        return;
    }
    let plain = |tracker: &str| {
        tracker
            .to_ascii_lowercase()
            .replace("%3a", ":")
            .replace("%2f", "/")
    };
    let mut known: Vec<String> = trackers(link).map(plain).collect();
    for tracker in trackers(other) {
        let key = plain(tracker);
        if !known.contains(&key) {
            link.push_str("&tr=");
            link.push_str(tracker);
            known.push(key);
        }
    }
}

pub fn merge(answers: Vec<(String, Vec<Raw>)>, prefs: &Prefs) -> Vec<Release> {
    let mut releases: Vec<Release> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for (source, results) in answers {
        for raw in results {
            let mut release = analyse(&raw);
            release.sources = vec![source.clone()];
            let key = if release.hash.is_empty() {
                release.link.clone()
            } else {
                release.hash.clone()
            };
            match index.get(&key) {
                None => {
                    index.insert(key, releases.len());
                    releases.push(release);
                }
                Some(&at) => {
                    let existing = &mut releases[at];
                    if (release.accuracy, release.seeders) > (existing.accuracy, existing.seeders) {
                        std::mem::swap(existing, &mut release);
                    }
                    existing.seeders = existing.seeders.max(release.seeders);
                    existing.leechers = existing.leechers.max(release.leechers);
                    existing.downloads = existing.downloads.max(release.downloads);
                    let opens =
                        |link: &str| link.starts_with("magnet:") || link.starts_with("http");
                    if !opens(&existing.link) && opens(&release.link) {
                        existing.link = release.link.clone();
                    }
                    add_trackers(&mut existing.link, &release.link);
                    if existing.size == 0 {
                        existing.size = release.size;
                    }
                    if existing.date.is_empty() {
                        existing.date = release.date.clone();
                    }
                    if existing.kind.is_none() {
                        existing.kind = release.kind.clone();
                    }
                    for s in release.sources {
                        if !existing.sources.contains(&s) {
                            existing.sources.push(s);
                        }
                    }
                }
            }
        }
    }
    releases.sort_by(|a, b| {
        b.accuracy
            .cmp(&a.accuracy)
            .then(b.seeders.cmp(&a.seeders))
            .then(a.hard_to_decode.cmp(&b.hard_to_decode))
            .then(a.title.cmp(&b.title))
    });
    let wanted: Option<u32> = prefs.resolution.trim_end_matches('p').parse().ok();
    if let Some(best) = releases
        .iter_mut()
        .find(|r| r.seeders >= prefs.seed_floor && wanted.is_none_or(|w| r.resolution == Some(w)))
    {
        best.best = true;
    }
    releases
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const H1: &str = "dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c";

    fn raw(title: &str, hash: &str, seeders: u32, accuracy: &str) -> Raw {
        parse_raw(&json!({ "title": title, "link": format!("magnet:?xt=urn:btih:{hash}"), "hash": hash, "seeders": seeders, "accuracy": accuracy }))
            .unwrap()
    }

    #[test]
    fn hashes_come_from_the_field_the_magnet_or_a_bare_link() {
        assert_eq!(info_hash(&H1.to_uppercase(), ""), H1);
        assert_eq!(
            info_hash("", &format!("magnet:?dn=x&xt=urn:btih:{H1}&tr=y")),
            H1
        );
        assert_eq!(info_hash("", H1), H1);
        assert_eq!(
            info_hash("", "https://source.example/download/1.torrent"),
            ""
        );
        assert_eq!(
            info_hash("", "magnet:?xt=urn:btih:3WBFL3G4PSSV7MF37AJSHWDQMLNR63I4"),
            H1
        );
    }

    #[test]
    fn lenient_reading_of_what_sources_return() {
        let r = parse_raw(&json!({ "title": "T", "link": "magnet:?xt=urn:btih:".to_string() + H1, "seeders": "12", "leechers": 40000,
            "size": 1.5e9, "date": "2024-01-02T00:00:00.000Z", "accuracy": "high", "type": "batch" }))
        .unwrap();
        assert_eq!((r.seeders, r.leechers, r.size), (12, 0, 1_500_000_000));
        assert_eq!(r.hash, H1);
        assert_eq!(r.accuracy, Accuracy::High);
        assert_eq!(r.kind.as_deref(), Some("batch"));
        assert!(parse_raw(&json!({ "title": "no link" })).is_none());
        assert!(parse_raw(&json!("not an object")).is_none());
    }

    #[test]
    fn tags_and_decode_flags() {
        let r = analyse(&raw(
            "[Sokudo] Mashle - 05 [1080p BD HEVC 10-bit][Dual Audio][Multi-Sub]",
            H1,
            10,
            "high",
        ));
        assert_eq!(r.group.as_deref(), Some("Sokudo"));
        assert_eq!(r.resolution, Some(1080));
        assert_eq!(r.codec, Some(Codec::Hevc));
        assert!(r.ten_bit && r.hard_to_decode);
        assert_eq!(r.tags, ["Dual audio", "10-bit", "HEVC", "Multi-sub", "BD"]);
        let web = analyse(&raw(
            "Show.S01E05.1080p.WEB-DL.AAC2.0.H.264-GRP",
            H1,
            10,
            "low",
        ));
        assert_eq!(web.codec, Some(Codec::Avc));
        assert_eq!(web.tags, ["AVC", "WEB-DL"]);
        assert!(!web.hard_to_decode);
        let av1 = analyse(&raw("[X] Show - 01 (1080p AV1)", H1, 10, "low"));
        assert!(av1.hard_to_decode);
        assert!(!analyse(&raw("[X] Show - 01 (1080p HEVC)", H1, 10, "low")).hard_to_decode);
    }

    #[test]
    fn duplicates_merge_and_the_order_is_accuracy_then_seeders() {
        let h2 = "ee8255ecdc7ca55fb0bbf81323d87062db1f6d1c";
        let h3 = "ff8255ecdc7ca55fb0bbf81323d87062db1f6d1c";
        let a = vec![
            raw("[G] Show - 01 (720p)", H1, 100, "low"),
            raw("[G] Show - 01 (1080p)", h2, 8, "medium"),
        ];
        let b = vec![
            raw("[G] Show - 01 (720p) copy", H1, 20, "high"),
            raw("[G] Show - 01 (1080p AV1)", h3, 8, "medium"),
        ];
        let merged = merge(
            vec![("a".into(), a), ("b".into(), b)],
            &Prefs {
                resolution: "1080".into(),
                seed_floor: 5,
            },
        );
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].hash, H1);
        assert_eq!(merged[0].title, "[G] Show - 01 (720p) copy");
        assert_eq!(merged[0].seeders, 100);
        assert_eq!(merged[0].sources, ["b", "a"]);
        assert_eq!(merged[1].hash, h2);
        assert_eq!(merged[2].hash, h3);
        assert_eq!(merged.iter().filter(|r| r.best).count(), 1);
        assert!(merged[1].best);
    }

    #[test]
    fn duplicates_keep_the_trackers_of_every_source() {
        let bare = format!("magnet:?xt=urn:btih:{H1}");
        let linked = |link: &str, accuracy: &str| {
            let mut raw = raw("[G] Show - 01", H1, 10, accuracy);
            raw.link = link.to_string();
            vec![raw]
        };
        let one = format!("{bare}&tr=udp%3A%2F%2Fone.example%3A80%2Fannounce");
        let both = format!(
            "{bare}&tr=udp://one.example:80/announce&tr.1=udp://two.example:80/announce&tr="
        );
        let file = "https://source.example/1.torrent";
        let two = "&tr=udp://two.example:80/announce";
        let cases = [
            (vec![bare.as_str(), one.as_str()], one.clone()),
            (vec![one.as_str(), bare.as_str()], one.clone()),
            (vec![one.as_str(), both.as_str()], format!("{one}{two}")),
            (
                vec![bare.as_str(), one.as_str(), both.as_str()],
                format!("{one}{two}"),
            ),
            (vec![H1, one.as_str()], one.clone()),
            (vec![file, one.as_str()], file.to_string()),
            (vec![bare.as_str(), file], bare.clone()),
        ];
        for (links, want) in cases {
            for accuracies in [["high", "low", "low"], ["low", "low", "low"]] {
                let answers = links
                    .iter()
                    .zip(accuracies)
                    .map(|(link, accuracy)| (link.to_string(), linked(link, accuracy)))
                    .collect();
                let merged = merge(answers, &Prefs::default());
                assert_eq!(merged.len(), 1);
                assert_eq!(merged[0].link, want, "{links:?}");
            }
        }
        let swapped = merge(
            vec![
                ("a".into(), linked(&one, "low")),
                ("b".into(), linked(&bare, "high")),
            ],
            &Prefs::default(),
        );
        assert_eq!(swapped[0].sources, ["b", "a"]);
        assert_eq!(swapped[0].link, one);
    }

    #[test]
    fn best_needs_the_seed_floor_and_the_resolution() {
        let one = vec![raw("[G] Show - 01 (1080p)", H1, 4, "high")];
        let merged = merge(
            vec![("a".into(), one)],
            &Prefs {
                resolution: "1080".into(),
                seed_floor: 5,
            },
        );
        assert!(!merged[0].best);
        let any = merge(
            vec![("a".into(), vec![raw("[G] Show - 01 (480p)", H1, 50, "low")])],
            &Prefs::default(),
        );
        assert!(any[0].best);
    }

    #[test]
    fn a_release_with_no_seeders_is_never_picked() {
        let silent = analyse(&raw("[A] Show - 01 (1080p)", H1, 0, "high"));
        assert_eq!(choose(std::slice::from_ref(&silent), None, |_| false), None);
        let heard = analyse(&raw("[B] Show - 01 (1080p)", H1, 3, "high"));
        assert_eq!(choose(&[silent, heard], None, |_| false), Some(1));
    }
}
