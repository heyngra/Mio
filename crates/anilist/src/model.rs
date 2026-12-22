use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TitleLanguage {
    #[default]
    English,
    Romaji,
    Native,
}

impl TitleLanguage {
    pub const ALL: [TitleLanguage; 3] = [
        TitleLanguage::Romaji,
        TitleLanguage::English,
        TitleLanguage::Native,
    ];

    pub fn id(self) -> &'static str {
        match self {
            TitleLanguage::English => "english",
            TitleLanguage::Romaji => "romaji",
            TitleLanguage::Native => "native",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.id() == id)
    }

    pub fn name(self) -> &'static str {
        match self {
            TitleLanguage::English => "English",
            TitleLanguage::Romaji => "Romaji",
            TitleLanguage::Native => "Native",
        }
    }
}

static TITLES: AtomicU8 = AtomicU8::new(0);

pub fn set_title_language(language: TitleLanguage) {
    TITLES.store(language as u8, Ordering::Relaxed);
}

pub fn title_language() -> TitleLanguage {
    match TITLES.load(Ordering::Relaxed) {
        1 => TitleLanguage::Romaji,
        2 => TitleLanguage::Native,
        _ => TitleLanguage::English,
    }
}

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Show {
    pub id: i64,
    pub id_mal: Option<i64>,
    pub romaji: String,
    pub english: String,
    pub native: String,
    pub synonyms: Vec<String>,
    pub format: String,
    pub status: String,
    pub episodes: Option<u32>,
    pub duration: Option<u32>,
    pub season: String,
    pub year: Option<u32>,
    pub score: Option<u32>,
    pub popularity: Option<u32>,
    pub favourites: Option<u32>,
    pub genres: Vec<String>,
    pub studio: String,
    pub description: String,
    pub cover: String,
    pub banner: String,
    pub fanart: String,
    pub fanart_checked: bool,
    pub episode_info: BTreeMap<u32, EpisodeInfo>,
    pub fetched_at: i64,
    pub episodes_at: i64,
    pub kitsu_checked: bool,
    pub stills_checked: bool,
    pub jikan_details_checked: bool,
    #[serde(rename = "jikan_details_tried")]
    pub jikan_tried: i64,
    pub fillers_at: i64,
    pub next_episode: Option<u32>,
    pub next_airing: Option<i64>,
    pub last_aired: Option<(u32, i64)>,
    pub related: Vec<Related>,
    pub characters: Vec<Character>,
    pub full: bool,
    pub fallback: bool,
    pub mappings: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Related {
    pub relation: String,
    pub show: Show,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Character {
    pub name: String,
    pub role: String,
    pub image: String,
    pub voice: String,
}

pub fn relation_label(relation: &str) -> String {
    let mut label = relation.replace('_', " ").to_lowercase();
    if let Some(first) = label.get(..1) {
        label.replace_range(..1, &first.to_uppercase());
    }
    label
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EpisodeInfo {
    pub title: String,
    pub synopsis: String,
    pub image: String,
    pub minutes: Option<u32>,
    pub aired: String,
    pub anidb_eid: Option<u32>,
    pub tvdb_eid: Option<u32>,
    pub season_number: Option<u32>,
    pub absolute_number: Option<u32>,
    pub filler: bool,
    pub recap: bool,
}

impl Show {
    pub fn title(&self) -> &str {
        let language = title_language();
        if language == TitleLanguage::Romaji && !self.romaji.is_empty() {
            &self.romaji
        } else if language == TitleLanguage::Native && !self.native.is_empty() {
            &self.native
        } else if !self.english.is_empty() {
            &self.english
        } else if !self.romaji.is_empty() {
            &self.romaji
        } else {
            &self.native
        }
    }

    pub fn alt_titles(&self) -> String {
        let title = self.title();
        [&self.native, &self.romaji]
            .into_iter()
            .filter(|t| !t.is_empty() && t.as_str() != title)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn format_label(&self) -> &str {
        crate::format::label(&self.format)
    }

    pub fn season_label(&self) -> String {
        let mut season = String::new();
        let mut chars = self.season.chars();
        if let Some(first) = chars.next() {
            season.push(first);
            season.extend(chars.flat_map(char::to_lowercase));
        }
        match (season.is_empty(), self.year) {
            (false, Some(year)) => format!("{season} {year}"),
            (true, Some(year)) => year.to_string(),
            _ => String::new(),
        }
    }

    pub fn score_label(&self) -> String {
        self.score
            .filter(|s| *s > 0)
            .map_or_else(String::new, |s| format!("{:.1}", s as f32 / 10.0))
    }

    pub fn is_movie(&self) -> bool {
        self.format == "MOVIE"
    }

    pub fn aired(&self) -> Option<u32> {
        match self.status.as_str() {
            "RELEASING" => self
                .next_episode
                .map(|next| next.saturating_sub(1))
                .or(self.last_aired.map(|(episode, _)| episode)),
            "NOT_YET_RELEASED" => Some(0),
            _ => self.episodes,
        }
    }

    pub fn known_episodes(&self) -> Option<u32> {
        self.next_episode
            .map(|next| next.saturating_sub(1))
            .or(self.episodes)
    }

    pub(crate) fn mal_id(&self) -> Option<i64> {
        self.id_mal
            .or_else(|| {
                self.mappings
                    .get("mal_id")
                    .and_then(serde_json::Value::as_i64)
            })
            .or((self.id < 0).then_some(-self.id))
    }

    pub fn airing(&self) -> bool {
        matches!(self.status.as_str(), "RELEASING" | "NOT_YET_RELEASED")
    }

    pub fn episode(&self, number: u32) -> Option<&EpisodeInfo> {
        self.episode_info.get(&number)
    }

    pub fn depth(&self) -> u8 {
        if self.full {
            2
        } else if !self.description.is_empty() || !self.genres.is_empty() || self.score.is_some() {
            1
        } else {
            0
        }
    }

    pub fn supersedes(&self, old: &Show) -> bool {
        match self.depth().cmp(&old.depth()) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Less => false,
            std::cmp::Ordering::Equal if self.fallback != old.fallback => !self.fallback,
            std::cmp::Ordering::Equal => self.fetched_at >= old.fetched_at,
        }
    }

    pub fn with_news(&self, newer: &Show) -> Option<Show> {
        let fresher = newer.fetched_at > self.fetched_at
            && newer.depth() > 0
            && newer.fallback == self.fallback;
        let news = (
            &newer.status,
            newer.episodes,
            newer.next_episode,
            newer.next_airing,
            newer.score,
        );
        let ours = (
            &self.status,
            self.episodes,
            self.next_episode,
            self.next_airing,
            self.score,
        );
        let airing = fresher && news != ours;
        let episodes = self.older_episodes_than(newer);
        if !airing && !episodes {
            return None;
        }
        let mut merged = self.clone();
        if airing {
            merged.status = newer.status.clone();
            merged.episodes = newer.episodes;
            merged.next_episode = newer.next_episode;
            merged.next_airing = newer.next_airing;
            merged.score = newer.score;
            merged.popularity = newer.popularity.or(self.popularity);
            merged.favourites = newer.favourites.or(self.favourites);
        }
        if episodes {
            merged.take_episodes(newer);
        }
        Some(merged)
    }

    pub fn with_episodes_of(&self, older: &Show) -> Option<Show> {
        if !self.older_episodes_than(older) {
            return None;
        }
        let mut merged = self.clone();
        merged.take_episodes(older);
        Some(merged)
    }

    fn older_episodes_than(&self, other: &Show) -> bool {
        other.episodes_at > self.episodes_at || other.jikan_tried > self.jikan_tried
    }

    fn take_episodes(&mut self, other: &Show) {
        if other.episodes_at > self.episodes_at {
            let keep_flags = self.fillers_at >= other.fillers_at;
            let flags: Vec<_> = self
                .episode_info
                .iter()
                .filter(|(_, info)| info.filler || info.recap)
                .map(|(number, info)| (*number, info.filler, info.recap))
                .collect();
            self.episode_info = other.episode_info.clone();
            if keep_flags {
                for info in self.episode_info.values_mut() {
                    info.filler = false;
                    info.recap = false;
                }
                for (number, filler, recap) in flags {
                    let info = self.episode_info.entry(number).or_default();
                    info.filler = filler;
                    info.recap = recap;
                }
            }
            self.mappings = other.mappings.clone();
            self.episodes_at = other.episodes_at;
            self.kitsu_checked = other.kitsu_checked;
            self.stills_checked = other.stills_checked;
            self.fanart.clone_from(&other.fanart);
            self.fanart_checked = other.fanart_checked;
            self.jikan_details_checked = other.jikan_details_checked;
        } else {
            let described = other
                .episode_info
                .iter()
                .filter(|(_, i)| !i.title.is_empty() || !i.synopsis.is_empty());
            for (number, info) in described {
                let ours = self.episode_info.entry(*number).or_default();
                if ours.title.is_empty() {
                    ours.title = info.title.clone();
                }
                if ours.synopsis.is_empty() {
                    ours.synopsis = info.synopsis.clone();
                }
            }
        }
        if other.jikan_tried > self.jikan_tried {
            self.jikan_tried = other.jikan_tried;
            self.jikan_details_checked = other.jikan_details_checked;
        }
        if other.fillers_at > self.fillers_at {
            self.fillers_at = other.fillers_at;
            for (number, info) in &other.episode_info {
                let ours = self.episode_info.entry(*number).or_default();
                ours.filler = info.filler;
                ours.recap = info.recap;
            }
        }
    }
}

pub fn plain_description(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let is_tag = rest[start + 1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/');
        match rest[start..].find('>').filter(|_| is_tag) {
            Some(end) => {
                let tag = rest[start + 1..start + end].trim().to_ascii_lowercase();
                if tag.starts_with("br") || tag == "p" || tag == "/p" {
                    out.push('\n');
                }
                rest = &rest[start + end + 1..];
            }
            _ => {
                out.push('<');
                rest = &rest[start + 1..];
            }
        }
    }
    out.push_str(rest);
    let decoded = decode_entities(&out);
    let without_source = strip_notes(&decoded);
    let mut text = String::with_capacity(without_source.len());
    for paragraph in without_source
        .split('\n')
        .map(str::trim)
        .filter(|p| !p.is_empty() && !p.starts_with("Source:"))
    {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(paragraph);
    }
    text
}

fn strip_notes(text: &str) -> String {
    let mut out = text.to_string();
    for (open, close) in [
        ("(Source:", ')'),
        ("[Source:", ']'),
        ("[Written by MAL Rewrite", ']'),
    ] {
        while let Some(start) = out.find(open) {
            let end = out[start..]
                .find(close)
                .map_or(out.len(), |e| start + e + 1);
            out.replace_range(start..end, "");
        }
    }
    out.trim().to_string()
}

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    const NAMED: &[(&str, &str)] = &[
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&apos;", "'"),
        ("&#039;", "'"),
        ("&#39;", "'"),
        ("&nbsp;", " "),
        ("&mdash;", "—"),
        ("&ndash;", "–"),
        ("&hellip;", "…"),
        ("&rsquo;", "’"),
        ("&lsquo;", "‘"),
        ("&rdquo;", "”"),
        ("&ldquo;", "“"),
        ("&amp;", "&"),
    ];
    let mut out = text.to_string();
    for (entity, plain) in NAMED {
        out = out.replace(entity, plain);
    }
    out
}

pub fn fix_quotes(text: &str) -> String {
    text.replace('`', "'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_lose_tags_entities_and_the_source() {
        let html = "The adventure is over.<br><br>\n<i>Frieren</i> &amp; friends &mdash; &quot;elf&quot;.<br>\n(Source: Crunchyroll)";
        assert_eq!(
            plain_description(html),
            "The adventure is over. Frieren & friends — \"elf\"."
        );
        assert_eq!(
            plain_description("Another mummy is sighted.\nSource: Crunchyroll"),
            "Another mummy is sighted."
        );
        assert_eq!(
            plain_description("The Source: of it all."),
            "The Source: of it all."
        );
        assert_eq!(plain_description("a < b and c > d"), "a < b and c > d");
        assert_eq!(plain_description(""), "");
    }

    #[test]
    fn aired_counts_only_the_episodes_out_so_far() {
        let airing = Show {
            status: "RELEASING".into(),
            episodes: Some(12),
            next_episode: Some(9),
            ..Show::default()
        };
        assert_eq!(airing.aired(), Some(8));
        let paused = Show {
            status: "RELEASING".into(),
            episodes: Some(24),
            last_aired: Some((11, 1_000)),
            ..Show::default()
        };
        assert_eq!(paused.aired(), Some(11));
        let waiting = Show {
            status: "NOT_YET_RELEASED".into(),
            episodes: Some(12),
            ..Show::default()
        };
        assert_eq!(waiting.aired(), Some(0));
        let done = Show {
            status: "FINISHED".into(),
            episodes: Some(12),
            ..Show::default()
        };
        assert_eq!(done.aired(), Some(12));
    }

    #[test]
    fn a_thinner_copy_never_replaces_a_richer_one() {
        let full = Show {
            id: 1,
            full: true,
            description: "An elf.".into(),
            fetched_at: 10,
            next_episode: Some(5),
            ..Show::default()
        };
        let card = Show {
            id: 1,
            score: Some(80),
            genres: vec!["Drama".into()],
            fetched_at: 20,
            next_episode: Some(6),
            ..Show::default()
        };
        let stub = Show {
            id: 1,
            romaji: "Frieren".into(),
            fetched_at: 30,
            ..Show::default()
        };
        assert!(!card.supersedes(&full));
        assert!(!stub.supersedes(&card));
        assert!(card.supersedes(&stub));
        assert!(
            !Show {
                fetched_at: 5,
                ..card.clone()
            }
            .supersedes(&card)
        );
        let jikan = Show {
            fallback: true,
            fetched_at: 99,
            ..full.clone()
        };
        assert!(!jikan.supersedes(&full));
        assert!(full.supersedes(&jikan));
        let merged = full.with_news(&card).unwrap();
        assert_eq!(merged.next_episode, Some(6));
        assert_eq!(merged.description, "An elf.");
        assert!(merged.full);
        assert!(full.with_news(&stub).is_none());
        assert!(merged.with_news(&card).is_none());
    }

    fn titled(titles: &[(u32, &str)]) -> BTreeMap<u32, EpisodeInfo> {
        titles
            .iter()
            .map(|(n, t)| {
                (
                    *n,
                    EpisodeInfo {
                        title: (*t).into(),
                        ..EpisodeInfo::default()
                    },
                )
            })
            .collect()
    }

    #[test]
    fn episode_details_fetched_later_reach_a_fresher_copy() {
        let shown = Show {
            id: 1,
            full: true,
            fetched_at: 30,
            episodes_at: 10,
            episode_info: titled(&[(1, "Start"), (2, "")]),
            ..Show::default()
        };
        let episodes = Show {
            fetched_at: 20,
            episodes_at: 25,
            episode_info: titled(&[(1, "Start"), (2, ""), (3, "")]),
            ..shown.clone()
        };
        assert!(!episodes.supersedes(&shown));
        let merged = shown.with_news(&episodes).unwrap();
        assert_eq!(merged.episode_info.len(), 3);
        assert_eq!(merged.episodes_at, 25);
        assert_eq!(merged.fetched_at, 30);

        let mut details = Show {
            jikan_tried: 40,
            jikan_details_checked: true,
            episode_info: titled(&[(1, "Start"), (2, "Middle"), (3, "End")]),
            ..episodes.clone()
        };
        details.episode_info.get_mut(&2).unwrap().synopsis = "The middle.".into();
        let merged = merged.with_news(&details).unwrap();
        assert_eq!(merged.episode(2).unwrap().title, "Middle");
        assert_eq!(merged.episode(2).unwrap().synopsis, "The middle.");
        assert_eq!(merged.episode(3).unwrap().title, "End");
        assert!(merged.jikan_details_checked);
        assert!(merged.with_news(&details).is_none());
    }

    #[test]
    fn a_newer_copy_keeps_episodes_fetched_meanwhile() {
        let old = Show {
            id: 1,
            full: true,
            fetched_at: 20,
            episodes_at: 25,
            jikan_tried: 26,
            episode_info: titled(&[(1, "Start")]),
            ..Show::default()
        };
        let details = Show {
            fetched_at: 30,
            episodes_at: 10,
            jikan_tried: 0,
            episode_info: BTreeMap::new(),
            ..old.clone()
        };
        assert!(details.supersedes(&old));
        let kept = details.with_episodes_of(&old).unwrap();
        assert_eq!(kept.fetched_at, 30);
        assert_eq!(kept.episode(1).unwrap().title, "Start");
        assert!(old.with_episodes_of(&details).is_none());
    }

    #[test]
    fn newer_episode_titles_keep_newer_filler_flags() {
        let mut flagged = titled(&[(1, "Start"), (2, "Beach")]);
        flagged.get_mut(&2).unwrap().filler = true;
        let ours = Show {
            id: 1,
            episodes_at: 10,
            fillers_at: 50,
            episode_info: flagged,
            ..Show::default()
        };
        let mut stale = titled(&[(1, "Start"), (2, "Beach day"), (3, "Return")]);
        stale.get_mut(&1).unwrap().filler = true;
        let theirs = Show {
            id: 1,
            episodes_at: 40,
            fillers_at: 20,
            episode_info: stale,
            ..Show::default()
        };
        let merged = ours.with_episodes_of(&theirs).unwrap();
        assert_eq!(merged.episode(2).unwrap().title, "Beach day");
        assert!(!merged.episode(1).unwrap().filler);
        assert!(merged.episode(2).unwrap().filler);
        assert_eq!(merged.fillers_at, 50);
    }

    #[test]
    fn labels_follow_the_mockups() {
        let show = Show {
            romaji: "Sousou no Frieren".into(),
            english: "Frieren: Beyond Journey's End".into(),
            native: "葬送のフリーレン".into(),
            format: "TV".into(),
            season: "FALL".into(),
            year: Some(2023),
            score: Some(89),
            ..Show::default()
        };
        assert_eq!(show.title(), "Frieren: Beyond Journey's End");
        assert_eq!(show.alt_titles(), "葬送のフリーレン, Sousou no Frieren");
        assert_eq!(show.season_label(), "Fall 2023");
        assert_eq!(show.score_label(), "8.9");
        let bare = Show {
            romaji: "Bocchi".into(),
            ..Show::default()
        };
        assert_eq!(bare.title(), "Bocchi");
        assert_eq!(bare.alt_titles(), "");
        assert_eq!(bare.season_label(), "");
        assert_eq!(bare.score_label(), "");
    }
}
