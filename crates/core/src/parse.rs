use std::sync::LazyLock;

use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EpisodeNumber {
    pub number: u32,
    pub last: Option<u32>,
    pub version: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Episode,
    Special(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedName {
    pub title: String,
    pub season: Option<u32>,
    pub episode: Option<EpisodeNumber>,
    pub group: Option<String>,
    pub resolution: Option<String>,
    pub year: Option<u32>,
    pub kind: Kind,
}

pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "avi", "webm", "mov", "m4v", "ts", "m2ts", "wmv", "flv", "ogv", "mpg", "mpeg",
];
pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "vtt", "sub", "idx", "sup"];
const BRACKET_CHARS: &str = "[](){}【】";

pub fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static regex is valid")
}

static BRACKETS: LazyLock<Regex> =
    LazyLock::new(|| re(r"\[[^\]]*\]|\([^)]*\)|\{[^}]*\}|【[^】]*】"));
static LEADING_GROUP: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*\[([^\]]*)\]"));
static CODEC_DOT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\b([hx])\.26([45])\b"));
static YEAR: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:19|20)\d{2}$"));
static CRC: LazyLock<Regex> = LazyLock::new(|| re(r"^[0-9A-Fa-f]{8}$"));
static BRACKET_EPISODE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(\d{1,4})(?:v(\d{1,2}))?$"));
static RESOLUTION: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(?:(\d{3,4})[pi]|(\d{3,4})x(\d{3,4})|(4k))$"));
static TECH: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:\d{3,4}[pi]|\d{3,4}x\d{3,4}|4k|x26[45]|h26[45]|hevc|avc|av1|10bits?|8bits?|hi10p?|web-?dl|webrip|bluray|blu-ray|bdrip|brrip|bd|bdmv|dvdrip|hdtv|flac|aac|ac3|eac3|dts)(?:[-_.].*)?$",
    )
});
static LEAD_SXE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^S\d{1,2}\s?E(\d{1,4}(?:\.\d{1,2})?)(?:v\d{1,2})?(?:[\s\-:\[(]|$)"));
static HALF: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:^|[\s\-])(?:S\d{1,2}\s?E|E|EP\.?\s?|Episode\s?)?(\d{1,3}\.5)(?:v\d{1,2})?(?:[\s\-\[(]|$)",
    )
});
static SEGMENT: LazyLock<Regex> = LazyLock::new(|| re(r"\s+-\s*|\s*-\s+"));
static MARKER: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:S\d{1,2}\s?)?(?:E|EP\.?|Episode|OVA|OAD|ONA|SP|Specials?|Extra|Recap)?\s*(?:\d{1,4}(?:\.\d)?)?(?:v\d{1,2})?$",
    )
});
static SXE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:^|\s)(?:S(\d{1,2})\s?)?E(\d{1,4})(?:v(\d{1,2}))?(?:\s?[-~]\s?E?(\d{1,4}))?(?:\s|-|:|$)",
    )
});
static CROSS: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:^|\s)(\d{1,2})x(\d{2,3})(?:v(\d{1,2}))?(?:\s|-|$)"));
static SPECIAL_DASH: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\s-\s+(?:(NCOP|NCED|OVA|OAD|SPECIALS?|SP|EXTRA|RECAP)\s*(\d{1,3})?|(OP|ED|PV|CM)\s*(\d{1,3}))(?:\s+-\s.*)?$",
    )
});
static SPECIAL_BARE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)\s(NCOP|NCED|OVA|OAD|SPECIALS?|EXTRA|RECAP)\s*(\d{1,3})?(?:\s+-\s.*)?$")
});
static EPISODE_WORD: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:^|\s)(?:episode|ep)\.?\s*(\d{1,4})(?:v(\d{1,2}))?(?:\s|$)"));
static DASH_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(?:^|\s)-\s*(\d{1,4})(?:v(\d{1,2}))?(?:\s?[-~]\s?(\d{1,4}))?(?:v\d{1,2})?(?:\s|$)")
});
static TITLE_WORD: LazyLock<Regex> =
    LazyLock::new(|| re(r"^\(\s*([A-Za-z][A-Za-z'-]+[A-Za-z])\s*\)$"));
static RELEASE_WORD: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:batch|censored|complete|dub|dubbed|dual|eng|english|fixed|hardsub|japanese|jpn|movie|multi|oad|ona|ova|proper|raw|remaster|remastered|remux|repack|softsub|specials?|subs?|subbed|tv|uncensored|uncut)$",
    )
});
static SEASON_SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\s+(?:(\d{1,2})(?:st|nd|rd|th)\s+season|season\s+(\d{1,2})|s(\d{1,2})(?:\+(?:ova|oad|ona|sp|specials?|movies?))?)$",
    )
});

struct Hit {
    end: usize,
    season: Option<u32>,
    kind: Kind,
    episode: Option<EpisodeNumber>,
}

pub fn parse_filename(file_name: &str) -> ParsedName {
    let stem = strip_extension(file_name.trim());
    let stem: String = stem
        .chars()
        .map(|c| match c {
            '_' => ' ',
            '\u{2013}' | '\u{2014}' => '-',
            c => c,
        })
        .collect();

    let mut parsed = ParsedName::default();

    let mut group_end = None;
    if let Some(caps) = LEADING_GROUP.captures(&stem) {
        let inner = caps[1].trim();
        if !inner.is_empty() && !is_tag(inner) {
            parsed.group = Some(inner.to_string());
            group_end = caps.get(0).map(|m| m.end());
        }
    }

    let mut bracket_episode = None;
    for m in BRACKETS.find_iter(&stem) {
        if Some(m.end()) == group_end {
            continue;
        }
        let inner = m
            .as_str()
            .trim_matches(|c| BRACKET_CHARS.contains(c))
            .trim();
        if YEAR.is_match(inner) {
            if parsed.year.is_none() {
                parsed.year = inner.parse().ok();
            }
            continue;
        }
        if parsed.resolution.is_none() {
            parsed.resolution = find_resolution(inner);
        }
        if bracket_episode.is_none()
            && let Some(c) = BRACKET_EPISODE.captures(inner)
        {
            bracket_episode = c[1].parse().ok().map(|number| EpisodeNumber {
                number,
                last: None,
                version: c.get(2).and_then(|v| v.as_str().parse().ok()),
            });
        }
    }

    let without_brackets = BRACKETS.replace_all(&stem, |caps: &regex::Captures<'_>| {
        if title_word(&caps[0]) {
            caps[0].to_string()
        } else {
            " ".to_string()
        }
    });
    let unbracketed = CODEC_DOT.replace_all(&without_brackets, "${1}26${2}");
    let mut core = collapse(&unbracketed);
    if !core.contains(' ') {
        core = collapse(&core.replace('.', " "));
    }

    if let Some(cut) = tech_start(&core) {
        if parsed.resolution.is_none() {
            parsed.resolution = find_resolution(&core[cut..]);
        }
        core.truncate(cut);
    }
    let core = core.trim();

    let (title_part, season, kind, episode) = match find_episode(core) {
        Some(hit) => (&core[..hit.end], hit.season, hit.kind, hit.episode),
        None => (core, None, Kind::Episode, bracket_episode),
    };

    let mut title = clean_title(title_part);
    let mut season = season;
    if let Some(m) = SEASON_SUFFIX.captures(&title) {
        let start = m.get(0).map_or(0, |m| m.start());
        if start > 0 {
            if season.is_none() {
                season = (1..=3)
                    .filter_map(|i| m.get(i))
                    .find_map(|v| v.as_str().parse().ok());
            }
            title = clean_title(&title[..start]);
        }
    }
    if title.is_empty() {
        title = collapse(&stem);
    }

    parsed.title = title;
    parsed.season = season;
    parsed.episode = episode;
    parsed.kind = kind;
    parsed
}

pub(crate) fn bare_words(file_name: &str) -> String {
    let stem = strip_extension(file_name.trim()).replace('_', " ");
    let unbracketed = BRACKETS.replace_all(&stem, " ");
    let mut core = collapse(&CODEC_DOT.replace_all(&unbracketed, "${1}26${2}"));
    if !core.contains(' ') {
        core = collapse(&core.replace('.', " "));
    }
    if let Some(cut) = tech_start(&core) {
        core.truncate(cut);
    }
    core.trim().to_lowercase()
}

pub fn leads_with_episode(file_name: &str) -> bool {
    LEAD_SXE.is_match(strip_extension(file_name.trim()))
}

pub fn half_episode(file_name: &str) -> Option<String> {
    let stem = strip_extension(file_name.trim()).replace('_', " ");
    let caps = HALF.captures(&stem)?;
    let number = caps.get(1)?.as_str().trim_start_matches('0');
    Some(if number.starts_with('.') {
        format!("0{number}")
    } else {
        number.to_string()
    })
}

pub fn episode_name(file_name: &str, series_title: &str) -> Option<String> {
    let stem = strip_extension(file_name.trim()).replace('_', " ");
    let unbracketed = BRACKETS.replace_all(&stem, " ");
    let mut core = collapse(&CODEC_DOT.replace_all(&unbracketed, "${1}26${2}"));
    if let Some(cut) = tech_start(&core) {
        core.truncate(cut);
    }
    let rest = without_title(&core, series_title);
    let name = SEGMENT
        .split(rest)
        .map(str::trim)
        .filter(|segment| !segment.is_empty() && !MARKER.is_match(segment))
        .collect::<Vec<_>>()
        .join(" - ");
    let name = clean_title(&name);
    let key = crate::library::series_key(&name);
    (crate::library::meaningful_title(&name) && key != crate::library::series_key(series_title))
        .then_some(name)
}

fn without_title<'a>(text: &'a str, title: &str) -> &'a str {
    let wanted = crate::library::series_key(title);
    if wanted.is_empty() {
        return text;
    }
    for (at, c) in text.char_indices() {
        if !(c.is_whitespace() || c == '-') {
            continue;
        }
        let head = crate::library::series_key(&text[..at]);
        if head == wanted {
            return &text[at..];
        }
        if head.len() > wanted.len() {
            break;
        }
    }
    text
}

fn strip_extension(name: &str) -> &str {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return name;
    };
    let ext = ext.to_ascii_lowercase();
    if VIDEO_EXTENSIONS.contains(&ext.as_str()) {
        return stem;
    }
    if SUBTITLE_EXTENSIONS.contains(&ext.as_str()) {
        if let Some((rest, lang)) = stem.rsplit_once('.') {
            let is_lang =
                (2..=3).contains(&lang.len()) && lang.chars().all(|c| c.is_ascii_alphabetic());
            if is_lang && rest.chars().any(|c| c.is_ascii_digit()) {
                return rest;
            }
        }
        return stem;
    }
    name
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_title(s: &str) -> String {
    collapse(s)
        .trim_matches(|c: char| c.is_whitespace() || c == '-')
        .to_string()
}

fn normalize_resolution(token: &str) -> Option<String> {
    let caps = RESOLUTION.captures(token)?;
    if let Some(p) = caps.get(1).or_else(|| caps.get(3)) {
        Some(format!("{}p", p.as_str()))
    } else {
        Some("4K".to_string())
    }
}

fn find_resolution(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .find_map(normalize_resolution)
}

fn is_tag(inner: &str) -> bool {
    inner.chars().all(|c| c.is_ascii_digit())
        || CRC.is_match(inner)
        || find_resolution(inner).is_some()
}

fn title_word(bracket: &str) -> bool {
    TITLE_WORD
        .captures(bracket)
        .is_some_and(|c| !TECH.is_match(&c[1]) && !RELEASE_WORD.is_match(&c[1]))
}

fn tech_start(core: &str) -> Option<usize> {
    let mut pos = 0;
    for (i, token) in core.split(' ').enumerate() {
        if i > 0 && TECH.is_match(token) {
            return Some(pos);
        }
        pos += token.len() + 1;
    }
    None
}

fn parse_u32(m: Option<regex::Match<'_>>) -> Option<u32> {
    m.and_then(|m| m.as_str().parse().ok())
}

fn find_episode(core: &str) -> Option<Hit> {
    [
        sxe(core),
        cross(core),
        special(core),
        episode_word(core),
        dash_number(core),
    ]
    .into_iter()
    .flatten()
    .min_by_key(|hit| hit.end)
}

fn ranged(number: u32, last: Option<u32>, version: Option<u32>) -> EpisodeNumber {
    EpisodeNumber {
        number,
        last: last.filter(|&l| l > number),
        version,
    }
}

fn sxe(core: &str) -> Option<Hit> {
    let caps = SXE.captures(core)?;
    let number = parse_u32(caps.get(2))?;
    let season = parse_u32(caps.get(1));
    let kind = if season == Some(0) {
        Kind::Special("SPECIAL".to_string())
    } else {
        Kind::Episode
    };
    Some(Hit {
        end: caps.get(0)?.start(),
        season,
        kind,
        episode: Some(ranged(
            number,
            parse_u32(caps.get(4)),
            parse_u32(caps.get(3)),
        )),
    })
}

fn cross(core: &str) -> Option<Hit> {
    let caps = CROSS.captures(core)?;
    let season = parse_u32(caps.get(1))?;
    Some(Hit {
        end: caps.get(0)?.start(),
        season: Some(season),
        kind: if season == 0 {
            Kind::Special("SPECIAL".to_string())
        } else {
            Kind::Episode
        },
        episode: Some(ranged(
            parse_u32(caps.get(2))?,
            None,
            parse_u32(caps.get(3)),
        )),
    })
}

fn special(core: &str) -> Option<Hit> {
    let dash = SPECIAL_DASH.captures(core).and_then(|c| {
        let label = c.get(1).or_else(|| c.get(3))?;
        let number = parse_u32(c.get(2).or_else(|| c.get(4)));
        Some((c.get(0)?.start(), label.as_str().to_string(), number))
    });
    let bare = SPECIAL_BARE.captures(core).and_then(|c| {
        let label = c.get(1)?;
        Some((
            c.get(0)?.start(),
            label.as_str().to_string(),
            parse_u32(c.get(2)),
        ))
    });
    let (end, label, number) = [dash, bare].into_iter().flatten().min_by_key(|h| h.0)?;
    let mut label = label.to_uppercase();
    if label == "SPECIALS" {
        label.truncate("SPECIAL".len());
    }
    Some(Hit {
        end,
        season: None,
        kind: Kind::Special(label),
        episode: number.map(|number| ranged(number, None, None)),
    })
}

fn episode_word(core: &str) -> Option<Hit> {
    let caps = EPISODE_WORD.captures(core)?;
    let number = parse_u32(caps.get(1))?;
    Some(Hit {
        end: caps.get(0)?.start(),
        season: None,
        kind: Kind::Episode,
        episode: Some(ranged(number, None, parse_u32(caps.get(2)))),
    })
}

fn dash_number(core: &str) -> Option<Hit> {
    let caps = DASH_NUMBER.captures(core)?;
    let number = parse_u32(caps.get(1))?;
    Some(Hit {
        end: caps.get(0)?.start(),
        season: None,
        kind: Kind::Episode,
        episode: Some(ranged(
            number,
            parse_u32(caps.get(3)),
            parse_u32(caps.get(2)),
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_episodes_are_read_from_the_name() {
        let cases = [
            (
                "S01E5.5 [OVA]-Marrying by Contesting [E4123DA3].mkv",
                Some("5.5"),
            ),
            ("[SubsPlease] Show - 05.5 (1080p).mkv", Some("5.5")),
            ("Show Episode 12.5.mkv", Some("12.5")),
            ("Show - 05 (1080p DD+ 5.1).mkv", None),
            ("Show - 05.mkv", None),
        ];
        for (name, want) in cases {
            assert_eq!(half_episode(name).as_deref(), want, "{name}");
        }
    }

    #[test]
    fn episode_names_drop_the_show_title_and_the_markers() {
        let cases = [
            (
                "S01E5.5 [OVA]-Marrying by Contesting [E4123DA3].mkv",
                "Link Click",
                Some("Marrying by Contesting"),
            ),
            (
                "[DB]Yamada-kun to 7-nin no Majo Mou Hitotsu no Suzaku-sai_-_OVA01_(10bit_DVD576p_x265).mkv",
                "Yamada-kun to 7-nin no Majo",
                Some("Mou Hitotsu no Suzaku-sai"),
            ),
            (
                "[DB]Yankee-kun na Yamada-kun to Megane-chan to Majo_-_SP_(10bit_BD1080p_x265).mkv",
                "Yamada-kun to 7-nin no Majo",
                Some("Yankee-kun na Yamada-kun to Megane-chan to Majo"),
            ),
            ("Show - OVA 2.mkv", "Show", None),
            ("Show - 05.5 - The Beach.mkv", "Show", Some("The Beach")),
        ];
        for (name, show, want) in cases {
            assert_eq!(episode_name(name, show).as_deref(), want, "{name}");
        }
    }

    #[test]
    fn a_season_and_episode_joined_by_an_x_are_read() {
        let parsed = parse_filename("Gurren Lagann 1x04 - Title [720p].mkv");
        assert_eq!(parsed.title, "Gurren Lagann");
        assert_eq!(parsed.season, Some(1));
        assert_eq!(parsed.episode.map(|e| e.number), Some(4));
        for name in ["Show 640x480.mkv", "Show 1920x1080.mkv", "Show x264.mkv"] {
            assert_eq!(parse_filename(name).episode, None, "{name}");
        }
    }

    #[test]
    fn recaps_are_specials() {
        assert_eq!(parse_filename("Show - Recap 2.mkv").kind, special("RECAP"));
    }

    fn special(label: &str) -> Kind {
        Kind::Special(label.to_string())
    }

    #[allow(clippy::too_many_arguments)]
    fn expect(
        title: &str,
        season: Option<u32>,
        episode: Option<(u32, Option<u32>, Option<u32>)>,
        group: &str,
        resolution: &str,
        year: Option<u32>,
        kind: Kind,
    ) -> ParsedName {
        let opt = |s: &str| (!s.is_empty()).then(|| s.to_string());
        ParsedName {
            title: title.to_string(),
            season,
            episode: episode.map(|(number, last, version)| EpisodeNumber {
                number,
                last,
                version,
            }),
            group: opt(group),
            resolution: opt(resolution),
            year,
            kind,
        }
    }

    fn ep(title: &str, n: u32) -> ParsedName {
        expect(
            title,
            None,
            Some((n, None, None)),
            "",
            "",
            None,
            Kind::Episode,
        )
    }

    #[test]
    fn table() {
        let cases: Vec<(&str, ParsedName)> = vec![
            (
                "[SubsPlease] Sousou no Frieren - 05 (1080p) [ABCD1234].mkv",
                expect(
                    "Sousou no Frieren",
                    None,
                    Some((5, None, None)),
                    "SubsPlease",
                    "1080p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Erai-raws] Title - 12 [1080p][Multiple Subtitle].mkv",
                expect(
                    "Title",
                    None,
                    Some((12, None, None)),
                    "Erai-raws",
                    "1080p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group] Title S02E05 [1080p HEVC].mkv",
                expect(
                    "Title",
                    Some(2),
                    Some((5, None, None)),
                    "Group",
                    "1080p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "Title - S02E05 - Episode name.mkv",
                expect(
                    "Title",
                    Some(2),
                    Some((5, None, None)),
                    "",
                    "",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "Title.S01E03.1080p.WEB-DL.x264-GRP.mkv",
                expect(
                    "Title",
                    Some(1),
                    Some((3, None, None)),
                    "",
                    "1080p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group] Title - 05v2 [BD 1080p FLAC]",
                expect(
                    "Title",
                    None,
                    Some((5, None, Some(2))),
                    "Group",
                    "1080p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group] Title - 01-12 (BD 1080p)",
                expect(
                    "Title",
                    None,
                    Some((1, Some(12), None)),
                    "Group",
                    "1080p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group] Title (2019) - 03",
                expect(
                    "Title",
                    None,
                    Some((3, None, None)),
                    "Group",
                    "",
                    Some(2019),
                    Kind::Episode,
                ),
            ),
            ("Title Episode 7", ep("Title", 7)),
            ("Title - 07 - Some Name", ep("Title", 7)),
            ("86 - 03.mkv", ep("86", 3)),
            (
                "[Group] 86 - 03 [720p].mkv",
                expect(
                    "86",
                    None,
                    Some((3, None, None)),
                    "Group",
                    "720p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group] Re:Zero kara Hajimeru Isekai Seikatsu - 25 [1080p].mkv",
                expect(
                    "Re:Zero kara Hajimeru Isekai Seikatsu",
                    None,
                    Some((25, None, None)),
                    "Group",
                    "1080p",
                    None,
                    Kind::Episode,
                ),
            ),
            ("Mob Psycho 100 - 04.mkv", ep("Mob Psycho 100", 4)),
            ("Steins;Gate 0 - 12.mkv", ep("Steins;Gate 0", 12)),
            ("K-On! - 03.mkv", ep("K-On!", 3)),
            (
                "Link Click S2 - 05.mkv",
                expect(
                    "Link Click",
                    Some(2),
                    Some((5, None, None)),
                    "",
                    "",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group] Title - NCOP1",
                expect(
                    "Title",
                    None,
                    Some((1, None, None)),
                    "Group",
                    "",
                    None,
                    special("NCOP"),
                ),
            ),
            (
                "[Group] Title - NCED2 [1080p].mkv",
                expect(
                    "Title",
                    None,
                    Some((2, None, None)),
                    "Group",
                    "1080p",
                    None,
                    special("NCED"),
                ),
            ),
            (
                "[Group] Title - OVA",
                expect("Title", None, None, "Group", "", None, special("OVA")),
            ),
            (
                "[Group] Title - OVA 2.mkv",
                expect(
                    "Title",
                    None,
                    Some((2, None, None)),
                    "Group",
                    "",
                    None,
                    special("OVA"),
                ),
            ),
            (
                "[Group] Title - SP2.mkv",
                expect(
                    "Title",
                    None,
                    Some((2, None, None)),
                    "Group",
                    "",
                    None,
                    special("SP"),
                ),
            ),
            (
                "Title Special 3.mkv",
                expect(
                    "Title",
                    None,
                    Some((3, None, None)),
                    "",
                    "",
                    None,
                    special("SPECIAL"),
                ),
            ),
            (
                "Title - Special.mkv",
                expect("Title", None, None, "", "", None, special("SPECIAL")),
            ),
            (
                "Title - S00E02.mkv",
                expect(
                    "Title",
                    Some(0),
                    Some((2, None, None)),
                    "",
                    "",
                    None,
                    special("SPECIAL"),
                ),
            ),
            (
                "Title 2nd Season - 05.mkv",
                expect(
                    "Title",
                    Some(2),
                    Some((5, None, None)),
                    "",
                    "",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "Title Season 3 - 08.mkv",
                expect(
                    "Title",
                    Some(3),
                    Some((8, None, None)),
                    "",
                    "",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group] Title 3rd Season - 08 (720p).mkv",
                expect(
                    "Title",
                    Some(3),
                    Some((8, None, None)),
                    "Group",
                    "720p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "Some Movie (2016).mkv",
                expect("Some Movie", None, None, "", "", Some(2016), Kind::Episode),
            ),
            (
                "Some Movie.mkv",
                expect("Some Movie", None, None, "", "", None, Kind::Episode),
            ),
            (
                "[Group] Title [05] [1080p].mkv",
                expect(
                    "Title",
                    None,
                    Some((5, None, None)),
                    "Group",
                    "1080p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group]_Title_-_05_[720p].mkv",
                expect(
                    "Title",
                    None,
                    Some((5, None, None)),
                    "Group",
                    "720p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "Some.Show.Name.S03E10.720p.HDTV.x264-GRP.mkv",
                expect(
                    "Some Show Name",
                    Some(3),
                    Some((10, None, None)),
                    "",
                    "720p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "Show.Name.S01E03.H.264.mkv",
                expect(
                    "Show Name",
                    Some(1),
                    Some((3, None, None)),
                    "",
                    "",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "Title S01E05-E06.mkv",
                expect(
                    "Title",
                    Some(1),
                    Some((5, Some(6), None)),
                    "",
                    "",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group] Title - 1000 [1080p].mkv",
                expect(
                    "Title",
                    None,
                    Some((1000, None, None)),
                    "Group",
                    "1080p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group] Title - 07 [2160p HEVC 10bit].mkv",
                expect(
                    "Title",
                    None,
                    Some((7, None, None)),
                    "Group",
                    "2160p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group] Title - 07 [4K AV1].mkv",
                expect(
                    "Title",
                    None,
                    Some((7, None, None)),
                    "Group",
                    "4K",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group] Title - 07 [1920x1080 x264].mkv",
                expect(
                    "Title",
                    None,
                    Some((7, None, None)),
                    "Group",
                    "1080p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group] Title - 07 [DEADBEEF].mkv",
                expect(
                    "Title",
                    None,
                    Some((7, None, None)),
                    "Group",
                    "",
                    None,
                    Kind::Episode,
                ),
            ),
            ("Title EP05.mkv", ep("Title", 5)),
            (
                "[Group] Title - 05 \u{2013} Episode Name [1080p].MKV",
                expect(
                    "Title",
                    None,
                    Some((5, None, None)),
                    "Group",
                    "1080p",
                    None,
                    Kind::Episode,
                ),
            ),
            (
                "[Group] \u{846c}\u{9001}\u{306e}\u{30d5}\u{30ea}\u{30fc}\u{30ec}\u{30f3} - 05 [1080p].mkv",
                expect(
                    "\u{846c}\u{9001}\u{306e}\u{30d5}\u{30ea}\u{30fc}\u{30ec}\u{30f3}",
                    None,
                    Some((5, None, None)),
                    "Group",
                    "1080p",
                    None,
                    Kind::Episode,
                ),
            ),
            ("Title - 05.en.srt", ep("Title", 5)),
            ("Ed Edd n Eddy - 05.mkv", ep("Ed Edd n Eddy", 5)),
            ("Title - Ed Edd - 05.mkv", ep("Title - Ed Edd", 5)),
            ("Title - 05 - Special Feature.mkv", ep("Title", 5)),
            (
                "Title: The Animation - 12 (END).mkv",
                ep("Title: The Animation", 12),
            ),
            ("Sword  Art   Online  -  03.mkv", ep("Sword Art Online", 3)),
        ];
        for (name, want) in cases {
            assert_eq!(parse_filename(name), want, "input: {name:?}");
        }
    }

    #[test]
    fn a_one_word_parenthetical_stays_in_the_title_and_release_tags_do_not() {
        let cases = [
            (
                "[MTBB] Nekomonogatari (Black) - 01v2 [9AD4CBD1].mkv",
                "Nekomonogatari (Black)",
            ),
            ("Nekomonogatari (Kuro) - 02.mkv", "Nekomonogatari (Kuro)"),
            ("[MTBB] Monogatari Series (BD 1080p)", "Monogatari Series"),
            ("Title (1080p) - 01.mkv", "Title"),
            ("Title (x265) - 01.mkv", "Title"),
            ("Title (HEVC) (Dual Audio) - 01.mkv", "Title"),
            ("Title (Dub) - 01.mkv", "Title"),
            ("Title (Uncensored) (WEB-DL) - 01.mkv", "Title"),
            ("Title (BDRip 10 bits) - 01.mkv", "Title"),
            ("Title (TV) - 01.mkv", "Title"),
            ("Title (JP) - 01.mkv", "Title"),
            ("Title (9AD4CBD1) - 01.mkv", "Title"),
            ("Title - 01 (White).mkv", "Title"),
            (
                "Watashi ga Koibito ni Nareru Wake Nai jan, Muri Muri! (\u{203b}Muri ja Nakatta!) (There's No Freaking Way I'll Be Your Lover! Unless...)",
                "Watashi ga Koibito ni Nareru Wake Nai jan, Muri Muri!",
            ),
            (
                "Link Click S01+OVA 1080p BDRip 10 bits DD+ x265-EMBER",
                "Link Click",
            ),
            (
                "Kono Kaisha ni Suki na Hito ga Imasu S01 1080p WEBRip DD+ x265-EMBER",
                "Kono Kaisha ni Suki na Hito ga Imasu",
            ),
            ("Yamada-kun to 7-nin no Majo", "Yamada-kun to 7-nin no Majo"),
        ];
        for (name, title) in cases {
            assert_eq!(parse_filename(name).title, title, "input: {name:?}");
        }
        let fruits = parse_filename("Fruits Basket (2019) - 03.mkv");
        assert_eq!(
            (fruits.title.as_str(), fruits.year),
            ("Fruits Basket", Some(2019))
        );
    }

    #[test]
    fn empty_and_degenerate_inputs_do_not_panic() {
        let inputs = [
            "",
            " ",
            ".",
            ".mkv",
            "-",
            " - ",
            "[]",
            "[][][]",
            "()",
            "[",
            "]",
            "[[[",
            "((]]",
            "[Group]",
            "[Group] ",
            "[Group].mkv",
            "- 05",
            "S01E01",
            "E5",
            "[1080p]",
            "99999999999999999999 - 99999999999999999999",
            "Title - 99999999999999999999",
            "\u{3000}\u{3000}",
        ];
        for input in inputs {
            let _ = parse_filename(input);
        }
        let long = "a".repeat(100_000);
        let _ = parse_filename(&long);
        let _ = parse_filename(&format!("[{long}] {long} - 05 ({long})"));
        let _ = parse_filename(&"[a]".repeat(20_000));
        let _ = parse_filename(&" - 1".repeat(20_000));
    }

    #[test]
    fn empty_input_has_empty_title() {
        assert_eq!(parse_filename(""), ParsedName::default());
    }

    #[test]
    fn bare_brackets_fall_back_to_the_raw_name() {
        let parsed = parse_filename("[]");
        assert_eq!(parsed.title, "[]");
        assert_eq!(parsed.episode, None);
    }

    #[test]
    fn group_only_name_has_group_and_raw_title() {
        let parsed = parse_filename("[Group].mkv");
        assert_eq!(parsed.group.as_deref(), Some("Group"));
        assert_eq!(parsed.episode, None);
    }

    #[test]
    fn leading_resolution_tag_is_not_a_group() {
        let parsed = parse_filename("[1080p] Title - 05.mkv");
        assert_eq!(parsed.group, None);
        assert_eq!(parsed.resolution.as_deref(), Some("1080p"));
        assert_eq!(parsed.title, "Title");
    }

    #[test]
    fn range_with_equal_or_lower_end_is_not_a_batch() {
        let parsed = parse_filename("Title - 05-03.mkv");
        assert_eq!(
            parsed.episode,
            Some(EpisodeNumber {
                number: 5,
                last: None,
                version: None
            })
        );
    }

    #[test]
    fn extension_is_case_insensitive_and_unknown_extension_is_kept() {
        assert_eq!(parse_filename("Title - 05.MP4").title, "Title");
        assert_eq!(
            parse_filename("Title - 05.MP4").episode.map(|e| e.number),
            Some(5)
        );
        assert_eq!(parse_filename("Vol.1").title, "Vol 1");
    }

    #[test]
    fn title_is_never_padded() {
        for name in [
            "  Title  - 05  ",
            "Title -  05",
            "-Title- - 05",
            "Title - 05 -",
        ] {
            let parsed = parse_filename(name);
            assert_eq!(parsed.title, parsed.title.trim(), "input: {name:?}");
            assert!(!parsed.title.contains("  "), "input: {name:?}");
        }
    }
}
