use std::sync::LazyLock;

use mio_core::parse::{Kind, ParsedName, parse_filename};
use regex::Regex;
use serde_json::{Map, Value};

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static regex is valid")
}

static EXTENSION: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\.(mkv|mp4|avi|webm|mov|m4v|ts|m2ts|wmv|flv|ogv|mpg|mpeg|rmvb|srt|ass|ssa|vtt|torrent)$",
    )
});
static CHECKSUM: LazyLock<Regex> = LazyLock::new(|| re(r"[\[(]([0-9A-Fa-f]{8})[\])]"));
static VIDEO_TERM: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)^(?:[hx]\.?26[45]|hevc|avc|av1|xvid|divx|vp9|10-?bits?|8-?bits?|hi10p?|h264|h265)$")
});
static AUDIO_TERM: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:flac|aac(?:x\d)?|ac-?3|eac-?3|e-?ac-?3|dts(?:-?hd)?|truehd|mp3|opus|vorbis|ogg|dual-?audio|dd\+?\d?(?:\.\d)?|ddp\d?(?:\.\d)?|lpcm|pcm)$",
    )
});
static SOURCE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:blu-?ray|bd|bdrip|bd-?rip|brrip|br-?rip|bdmv|dvd(?:rip)?|dvd-?r|hdtv|tv|tvrip|web-?dl|web-?rip|webcast|web|vhs|hd-?dvd|laserdisc|ld|camrip|cam)$",
    )
});
static SUBTITLES: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:subs?|multi-?subs?|multiple-?subtitles?|multi-?sub|engsub|eng-?subs?|hardsub|softsub|hc|softsubs|sub-?bahasa|raw)$",
    )
});
static VERSION: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\d(?:v(\d{1,2}))\b"));

fn trim_token(token: &str) -> &str {
    token.trim_matches(|c: char| {
        matches!(c, '.' | ',' | '-' | '_' | '(' | ')' | '[' | ']' | '{' | '}')
    })
}

fn tokens(name: &str) -> Vec<String> {
    name.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '[' | ']' | '(' | ')' | '{' | '}' | '_' | ',' | '&' | '+' | '/'
            )
    })
    .flat_map(|part| {
        let mut pieces = Vec::new();
        let mut current = String::new();
        for segment in part.split('.') {
            let joined = if current.is_empty() {
                segment.to_string()
            } else {
                format!("{current}.{segment}")
            };
            if !current.is_empty() && VIDEO_TERM.is_match(&joined) {
                current = joined;
            } else {
                if !current.is_empty() {
                    pieces.push(std::mem::take(&mut current));
                }
                current = segment.to_string();
            }
        }
        if !current.is_empty() {
            pieces.push(current);
        }
        pieces
    })
    .map(|t| trim_token(&t).to_string())
    .filter(|t| !t.is_empty())
    .collect()
}

fn put(out: &mut Map<String, Value>, key: &str, mut values: Vec<String>) {
    values.dedup();
    match values.len() {
        0 => {}
        1 => {
            out.insert(key.into(), Value::String(values.remove(0)));
        }
        _ => {
            out.insert(
                key.into(),
                Value::Array(values.into_iter().map(Value::String).collect()),
            );
        }
    }
}

/// The episode number as the name writes it (with its leading zeros), or two digits.
fn literal_episode(name: &str, number: u32) -> String {
    name.split(|c: char| !c.is_ascii_digit())
        .find(|run| !run.is_empty() && run.parse::<u64>().ok() == Some(u64::from(number)))
        .map_or_else(|| format!("{number:02}"), str::to_owned)
}

static TRAILING_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(.*\S)\s+(\d{1,4}(?:\.\d)?)(?:\s?v(\d{1,2}))?(?:\s?-\s?(\d{1,4}))?$"));
static EP_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(.*?\S)[\s\-]ep\.?\s*(\d{1,4})(?:\s?-\s?(\d{1,4}))?(?:[.\s].*)?$"));
static NXNN: LazyLock<Regex> = LazyLock::new(|| re(r"^(.*?\S)\s+-?\s*\d{1,2}x(\d{1,4})(?:\s.*)?$"));
static HASH_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(.*?\S)\s+#(\d{1,4})(?:v(\d{1,2}))?(?:\s?-\s?(\d{1,4}))?(?:\s.*)?$"));
static DASH_DOT: LazyLock<Regex> = LazyLock::new(|| re(r"^(.*?\S)\s+-\s+(\d{1,4})\.[A-Za-z].*$"));
static PAREN_RANGE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(.*?\S)\s+-?\s*\((\d{1,4})-(\d{1,4})\)$"));
static BRACKET_EPISODE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\[(?:ep\.?\s?)?(\d{1,4})(?:[\s_]?of[\s_]?\d+)?\]"));
static E_COLON: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(.*?\S)\s+E(\d{1,4})(?::.*)?$"));
static BRACKET_ONLY: LazyLock<Regex> = LazyLock::new(|| re(r"\[([^\]]*)\]"));
static SEASON_LITERAL: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:^|[\s._\[(\-])(?:S|Season\s?)(\d{1,2})(?:E\d|[\s._\])\-]|$)"));

fn fallback_episode(title: &str) -> Option<(String, Vec<String>, Option<String>)> {
    let list = |a: &str, b: Option<&str>| {
        let mut v = vec![a.to_string()];
        v.extend(b.map(str::to_string));
        v
    };
    if let Some(c) = HASH_NUMBER.captures(title) {
        return Some((
            c[1].to_string(),
            list(&c[2], c.get(4).map(|m| m.as_str())),
            c.get(3).map(|m| m.as_str().to_string()),
        ));
    }
    if let Some(c) = PAREN_RANGE.captures(title) {
        return Some((c[1].to_string(), list(&c[2], Some(&c[3])), None));
    }
    if let Some(c) = DASH_DOT.captures(title) {
        return Some((c[1].to_string(), list(&c[2], None), None));
    }
    if let Some(c) = EP_SUFFIX.captures(title) {
        return Some((
            c[1].to_string(),
            list(&c[2], c.get(3).map(|m| m.as_str())),
            None,
        ));
    }
    if let Some(c) = NXNN.captures(title) {
        return Some((c[1].to_string(), list(&c[2], None), None));
    }
    if let Some(c) = E_COLON.captures(title) {
        return Some((c[1].to_string(), list(&c[2], None), None));
    }
    if let Some(c) = TRAILING_NUMBER.captures(title) {
        let head = c[1].to_string();
        return Some((
            head,
            list(&c[2], c.get(4).map(|m| m.as_str())),
            c.get(3).map(|m| m.as_str().to_string()),
        ));
    }
    None
}

fn bracket_only(name: &str) -> Option<(String, Option<String>)> {
    let inner: Vec<String> = BRACKET_ONLY
        .captures_iter(name)
        .map(|c| c[1].replace('_', " ").trim().to_string())
        .collect();
    if inner.len() < 3 {
        return None;
    }
    let is_tag = |t: &str| {
        t.chars().all(|c| c.is_ascii_digit())
            || t.len() == 8 && t.chars().all(|c| c.is_ascii_hexdigit())
            || VIDEO_TERM.is_match(t)
            || AUDIO_TERM.is_match(t)
            || SOURCE.is_match(t)
            || tokens(t).iter().any(|k| {
                k.to_ascii_lowercase().ends_with('p')
                    && k[..k.len() - 1].chars().all(|c| c.is_ascii_digit())
            })
    };
    let title = inner
        .iter()
        .skip(1)
        .find(|t| !t.is_empty() && !is_tag(t) && t.chars().any(|c| c.is_alphabetic()))?;
    let episode = inner
        .iter()
        .find(|t| t.len() <= 4 && !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()))
        .cloned();
    Some((title.clone(), episode))
}

pub fn parse(file_name: &str) -> Value {
    let parsed: ParsedName = parse_filename(file_name);
    let mut out = Map::new();

    let name = file_name.trim();
    let mut stem = name;
    if let Some(m) = EXTENSION.find(name) {
        out.insert(
            "file_extension".into(),
            Value::String(m.as_str()[1..].to_string()),
        );
        stem = &name[..m.start()];
    }
    out.insert("file_name".into(), Value::String(name.to_string()));

    let mut title = parsed.title.clone();
    let mut episode: Option<Vec<String>> = parsed.episode.as_ref().map(|e| {
        let mut v = vec![literal_episode(stem, e.number)];
        v.extend(e.last.map(|last| literal_episode(stem, last)));
        v
    });
    let mut version = parsed
        .episode
        .as_ref()
        .and_then(|e| e.version)
        .map(|v| v.to_string());
    if episode.is_none() && parsed.kind == Kind::Episode {
        if title.starts_with('[')
            && let Some((bracket_title, bracket_episode)) = bracket_only(stem)
        {
            title = bracket_title;
            episode = bracket_episode.map(|e| vec![e]);
        } else if let Some(c) = BRACKET_EPISODE.captures(stem) {
            episode = Some(vec![c[1].to_string()]);
        } else if let Some((head, numbers, v)) = fallback_episode(&title) {
            title = head;
            episode = Some(numbers);
            version = v;
        }
    }
    let title = title
        .trim_matches(|c: char| c.is_whitespace() || c == '-' || c == '.')
        .to_string();

    if !title.is_empty() {
        out.insert("anime_title".into(), Value::String(title));
    }
    if let Some(group) = &parsed.group {
        out.insert("release_group".into(), Value::String(group.clone()));
    }
    if let Some(season) = parsed.season {
        let literal = SEASON_LITERAL
            .captures(stem)
            .map(|c| c[1].to_string())
            .filter(|l| l.parse() == Ok(season));
        out.insert(
            "anime_season".into(),
            Value::String(literal.unwrap_or_else(|| season.to_string())),
        );
    }
    if let Some(year) = parsed.year {
        out.insert("anime_year".into(), Value::String(year.to_string()));
    }
    if let Some(resolution) = &parsed.resolution {
        let literal = tokens(stem).into_iter().find(|t| {
            let t = t.to_ascii_lowercase();
            (t.ends_with('p') || t.ends_with('i') || t.contains('x'))
                && t.chars().next().is_some_and(|c| c.is_ascii_digit())
                && t.trim_end_matches(['p', 'i'])
                    .replace('x', "")
                    .chars()
                    .all(|c| c.is_ascii_digit())
        });
        out.insert(
            "video_resolution".into(),
            Value::String(literal.unwrap_or_else(|| resolution.clone())),
        );
    }
    if let Kind::Special(label) = &parsed.kind {
        out.insert("anime_type".into(), Value::String(label.clone()));
    }
    put(&mut out, "episode_number", episode.unwrap_or_default());
    if let Some(version) = version.or_else(|| VERSION.captures(stem).map(|c| c[1].to_string())) {
        out.insert("release_version".into(), Value::String(version));
    }
    if let Some(c) = CHECKSUM.captures(stem) {
        out.insert("file_checksum".into(), Value::String(c[1].to_string()));
    }

    let (mut video, mut audio, mut source, mut subs) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for token in tokens(stem) {
        if VIDEO_TERM.is_match(&token) {
            video.push(token);
        } else if AUDIO_TERM.is_match(&token) {
            audio.push(token);
        } else if SOURCE.is_match(&token) {
            source.push(token);
        } else if SUBTITLES.is_match(&token) {
            subs.push(token);
        }
    }
    put(&mut out, "video_term", video);
    put(&mut out, "audio_term", audio);
    put(&mut out, "source", source);
    put(&mut out, "subtitles", subs);
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn typical_release_name() {
        let v = parse("[SubsPlease] Sousou no Frieren - 05 (1080p) [ABCD1234].mkv");
        assert_eq!(v["anime_title"], "Sousou no Frieren");
        assert_eq!(v["episode_number"], "05");
        assert_eq!(v["release_group"], "SubsPlease");
        assert_eq!(v["video_resolution"], "1080p");
        assert_eq!(v["file_checksum"], "ABCD1234");
        assert_eq!(v["file_extension"], "mkv");
    }

    #[test]
    fn unknown_fields_are_left_out() {
        let v = parse("Some Show");
        assert_eq!(v["anime_title"], "Some Show");
        for key in [
            "episode_number",
            "release_group",
            "video_resolution",
            "video_term",
            "audio_term",
        ] {
            assert!(v.get(key).is_none(), "{key} should be absent");
        }
        assert_eq!(v["file_name"], json!("Some Show"));
    }
}
