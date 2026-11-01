use crate::batch::BatchFile;
use crate::parse::{Kind, parse_filename};

const TEXT_SUBTITLES: &[&str] = &["srt", "ass", "ssa", "vtt"];
const SUB_FOLDERS: &[&str] = &["subs", "sub", "subtitles", "subtitle"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubMatch {
    pub index: usize,
    pub path: String,
    pub lang: Option<String>,
    pub title: String,
}

const LANGUAGES: &[(&str, &str, &str)] = &[
    ("en", "eng", "English"),
    ("ja", "jpn", "Japanese"),
    ("es", "spa", "Spanish"),
    ("fr", "fre", "French"),
    ("de", "ger", "German"),
    ("pt", "por", "Portuguese"),
    ("it", "ita", "Italian"),
    ("ru", "rus", "Russian"),
    ("ar", "ara", "Arabic"),
    ("zh", "chi", "Chinese"),
    ("ko", "kor", "Korean"),
    ("id", "ind", "Indonesian"),
    ("pl", "pol", "Polish"),
    ("tr", "tur", "Turkish"),
    ("vi", "vie", "Vietnamese"),
    ("th", "tha", "Thai"),
    ("nl", "dut", "Dutch"),
    ("sv", "swe", "Swedish"),
    ("cs", "cze", "Czech"),
    ("hu", "hun", "Hungarian"),
    ("uk", "ukr", "Ukrainian"),
    ("he", "heb", "Hebrew"),
];

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn extension_of(path: &str) -> Option<String> {
    name_of(path)
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
}

fn stem_of(path: &str) -> &str {
    let name = name_of(path);
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn without_language(stem: &str) -> &str {
    if let Some((rest, tag)) = stem.rsplit_once('.')
        && language_of(tag, true).is_some()
    {
        return rest;
    }
    stem
}

fn language_of(token: &str, code_ok: bool) -> Option<(&'static str, &'static str)> {
    let token = token.trim().to_ascii_lowercase();
    LANGUAGES.iter().find_map(|&(two, three, name)| {
        let named = token == name.to_ascii_lowercase()
            || token == three
            || (code_ok && token == two)
            || (token == "jp" && three == "jpn")
            || (token == "br" && three == "por")
            || (token == "pt-br" && three == "por");
        named.then_some((three, name))
    })
}

fn language_in(path: &str) -> Option<(&'static str, &'static str)> {
    let stem = stem_of(path);
    let mut tags: Vec<(String, bool)> = Vec::new();
    let mut rest = stem;
    while let Some(open) = rest.find(['[', '(']) {
        let close = rest[open..].find([']', ')']).map(|c| open + c);
        let Some(close) = close else { break };
        tags.push((rest[open + 1..close].to_owned(), true));
        rest = &rest[close + 1..];
    }
    let bare: String = {
        let mut out = String::new();
        let mut depth = 0u32;
        for c in stem.chars() {
            match c {
                '[' | '(' => depth += 1,
                ']' | ')' => depth = depth.saturating_sub(1),
                c if depth == 0 => out.push(c),
                _ => {}
            }
        }
        out
    };
    let segments: Vec<&str> = bare.split('.').collect();
    let last = segments.len().saturating_sub(1);
    for (i, segment) in segments.iter().enumerate() {
        tags.push((
            (*segment).to_owned(),
            i > 0 && (i == last || segments.len() > 2),
        ));
    }
    for (tag, code_ok) in &tags {
        if let Some(found) = language_of(tag, *code_ok) {
            return Some(found);
        }
        for word in tag.split([' ', '_', '-']).filter(|w| !w.is_empty()) {
            if let Some(found) = language_of(word, false) {
                return Some(found);
            }
        }
    }
    path.split('/')
        .rev()
        .skip(1)
        .find_map(|folder| language_of(folder, false))
}

fn title_of(path: &str, language: Option<(&str, &str)>) -> String {
    language.map_or_else(|| stem_of(path).to_owned(), |(_, name)| name.to_owned())
}

fn in_reach(dir: &str, video_dir: &str) -> bool {
    if dir == video_dir {
        return true;
    }
    let parent = dir_of(video_dir);
    [video_dir, parent].iter().any(|root| {
        let under = if root.is_empty() {
            Some(dir)
        } else {
            dir.strip_prefix(root).and_then(|r| r.strip_prefix('/'))
        };
        under.is_some_and(|under| {
            under
                .split('/')
                .next()
                .is_some_and(|first| SUB_FOLDERS.contains(&first.to_ascii_lowercase().as_str()))
        })
    })
}

fn numbered(path: &str) -> Option<(u32, Option<u32>)> {
    let parsed = parse_filename(name_of(path));
    let from = |p: crate::parse::ParsedName| {
        p.episode
            .filter(|_| p.kind == Kind::Episode)
            .map(|e| (e.number, p.season))
    };
    from(parsed).or_else(|| {
        let folder = dir_of(path).rsplit('/').next().unwrap_or("");
        (!folder.is_empty() && !SUB_FOLDERS.contains(&folder.to_ascii_lowercase().as_str()))
            .then(|| from(parse_filename(folder)))
            .flatten()
    })
}

pub fn subtitles_for(files: &[BatchFile], video: &BatchFile, video_count: usize) -> Vec<SubMatch> {
    let video_dir = dir_of(&video.path);
    let video_stem = squash(stem_of(&video.path));
    let wanted = numbered(&video.path);
    let mut out: Vec<SubMatch> = files
        .iter()
        .filter(|f| extension_of(&f.path).is_some_and(|e| TEXT_SUBTITLES.contains(&e.as_str())))
        .filter(|f| in_reach(dir_of(&f.path), video_dir))
        .filter(|f| {
            if squash(without_language(stem_of(&f.path))) == video_stem {
                return true;
            }
            match (numbered(&f.path), wanted) {
                (Some((episode, season)), Some((want, want_season))) => {
                    episode == want
                        && !matches!((season, want_season), (Some(a), Some(b)) if a != b)
                }
                (None, _) => video_count == 1,
                (Some(_), None) => false,
            }
        })
        .map(|f| {
            let language = language_in(&f.path);
            SubMatch {
                index: f.index,
                path: f.path.clone(),
                lang: language.map(|(code, _)| code.to_owned()),
                title: title_of(&f.path, language),
            }
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

pub fn decode_text(bytes: &[u8]) -> String {
    let text = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        utf16(rest, u16::from_le_bytes)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        utf16(rest, u16::from_be_bytes)
    } else {
        let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
        }
    };
    text.replace('\0', "")
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| unit([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(paths: &[&str]) -> Vec<BatchFile> {
        paths
            .iter()
            .enumerate()
            .map(|(index, p)| BatchFile {
                index,
                path: (*p).to_owned(),
                size: 1000,
            })
            .collect()
    }

    fn matched(all: &[BatchFile], video: &str) -> Vec<(String, Option<String>, String)> {
        let videos = all
            .iter()
            .filter(|f| extension_of(&f.path).is_some_and(|e| e == "mkv"))
            .count();
        let video = all
            .iter()
            .find(|f| f.path == video)
            .expect("the video is in the torrent");
        subtitles_for(all, video, videos)
            .into_iter()
            .map(|m| (m.path, m.lang, m.title))
            .collect()
    }

    #[test]
    fn a_batch_gives_each_video_its_own_subtitles_and_nothing_else() {
        let all = files(&[
            "Show/Show - 03.mkv",
            "Show/Show - 04.mkv",
            "Show/Show - 03.srt",
            "Show/Subs/Show - 03.eng.ass",
            "Show/Subs/Show - 04.eng.ass",
            "Show/Subs/Show - 03.jpn.ass",
            "Show/fonts/Roboto.ttf",
            "Show/Subs/fonts/Noto.otf",
            "Show/Subs/Show - 03.idx",
            "Show/Subs/Show - 03.sup",
        ]);
        let got = matched(&all, "Show/Show - 03.mkv");
        let paths: Vec<&str> = got.iter().map(|(p, _, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            [
                "Show/Show - 03.srt",
                "Show/Subs/Show - 03.eng.ass",
                "Show/Subs/Show - 03.jpn.ass"
            ]
        );
        assert_eq!(got[1].1.as_deref(), Some("eng"));
        assert_eq!(got[1].2, "English");
        assert_eq!(got[2].1.as_deref(), Some("jpn"));
        let four = matched(&all, "Show/Show - 04.mkv");
        assert_eq!(
            four.iter().map(|(p, _, _)| p.as_str()).collect::<Vec<_>>(),
            ["Show/Subs/Show - 04.eng.ass"]
        );
    }

    #[test]
    fn the_same_episode_matches_by_number_when_the_names_differ() {
        let all = files(&[
            "[Group] Show - 03 (1080p) [AB12CD34].mkv",
            "Subs/Show - 03.en.srt",
            "Subs/03_English.ass",
            "Subs/Show S02E03.srt",
            "Subs/Show - 05.srt",
        ]);
        let got = matched(&all, "[Group] Show - 03 (1080p) [AB12CD34].mkv");
        let paths: Vec<&str> = got.iter().map(|(p, _, _)| p.as_str()).collect();
        assert!(paths.contains(&"Subs/Show - 03.en.srt"), "{paths:?}");
        assert!(paths.contains(&"Subs/03_English.ass"), "{paths:?}");
        assert!(!paths.contains(&"Subs/Show - 05.srt"), "{paths:?}");
        assert_eq!(
            got.iter()
                .find(|(p, _, _)| p == "Subs/Show - 03.en.srt")
                .unwrap()
                .1
                .as_deref(),
            Some("eng")
        );
    }

    #[test]
    fn a_season_in_the_name_must_agree() {
        let all = files(&["Show S02E03.mkv", "Show S01E03.srt", "Show S02E03.eng.srt"]);
        let got = matched(&all, "Show S02E03.mkv");
        assert_eq!(
            got.iter().map(|(p, _, _)| p.as_str()).collect::<Vec<_>>(),
            ["Show S02E03.eng.srt"]
        );
    }

    #[test]
    fn a_folder_per_episode_under_subs_matches() {
        let all = files(&[
            "Show - 03.mkv",
            "Show - 04.mkv",
            "Subs/Show - 03/2_English.srt",
            "Subs/Show - 04/2_English.srt",
        ]);
        let got = matched(&all, "Show - 03.mkv");
        assert_eq!(
            got.iter().map(|(p, _, _)| p.as_str()).collect::<Vec<_>>(),
            ["Subs/Show - 03/2_English.srt"]
        );
        assert_eq!(got[0].1.as_deref(), Some("eng"));
    }

    #[test]
    fn the_one_video_of_a_torrent_owns_the_subtitles_that_name_no_episode() {
        let one = files(&[
            "Movie/Movie.mkv",
            "Movie/Subs/English.srt",
            "Movie/Subs/Spanish.srt",
        ]);
        let got = matched(&one, "Movie/Movie.mkv");
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].1.as_deref(), Some("eng"));
        assert_eq!(got[1].1.as_deref(), Some("spa"));
        let two = files(&["Movie.mkv", "Movie 2.mkv", "Subs/English.srt"]);
        assert!(matched(&two, "Movie.mkv").is_empty());
    }

    #[test]
    fn the_language_comes_from_the_name_in_every_usual_spelling() {
        let lang = |p: &str| language_in(p).map(|(code, _)| code);
        assert_eq!(lang("Show - 03.eng.ass"), Some("eng"));
        assert_eq!(lang("Show - 03.en.srt"), Some("eng"));
        assert_eq!(lang("Show - 03 [eng].ass"), Some("eng"));
        assert_eq!(lang("Show - 03 (en).ass"), Some("eng"));
        assert_eq!(lang("Show - 03.English.srt"), Some("eng"));
        assert_eq!(lang("Subs/Spanish/Show - 03.srt"), Some("spa"));
        assert_eq!(lang("Show - 03.pt-BR.srt"), Some("por"));
        assert_eq!(lang("Show - 03.srt"), None);
        assert_eq!(lang("It - 03.srt"), None);
        assert_eq!(title_of("Show - 03.forced.srt", None), "Show - 03.forced");
    }

    #[test]
    fn text_comes_out_of_utf8_utf16_and_old_encodings() {
        assert_eq!(
            decode_text("\u{FEFF}1\nHello ひらがな\n".as_bytes()),
            "1\nHello ひらがな\n"
        );
        let mut le = vec![0xFF, 0xFE];
        le.extend("Hi ひ".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode_text(&le), "Hi ひ");
        let mut be = vec![0xFE, 0xFF];
        be.extend("Hi ひ".encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(decode_text(&be), "Hi ひ");
        assert_eq!(decode_text(&[b'c', b'a', b'f', 0xE9]), "café");
        assert_eq!(decode_text(b"a\0b"), "ab");
    }
}
