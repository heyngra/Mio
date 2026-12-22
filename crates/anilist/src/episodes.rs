use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;

use crate::http::{Http, MAX_JSON};
use crate::model::{EpisodeInfo, fix_quotes, plain_description};

const ANIZIP: &str = "https://api.ani.zip/mappings";
const KITSU: &str = "https://kitsu.app/api/edge";
const KITSU_PAGE: u32 = 20;
const KITSU_PAGES: u32 = 10;
#[derive(Deserialize, Default)]
#[serde(default)]
struct AniZip {
    images: Vec<AniZipImage>,
    episodes: BTreeMap<String, AniZipEpisode>,
    mappings: serde_json::Map<String, Value>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AniZipImage {
    #[serde(rename = "coverType")]
    cover_type: String,
    url: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AniZipEpisode {
    title: BTreeMap<String, Option<String>>,
    overview: Option<String>,
    summary: Option<String>,
    image: Option<String>,
    runtime: Option<u32>,
    length: Option<u32>,
    airdate: Option<String>,
    #[serde(rename = "anidbEid")]
    anidb_eid: Option<u32>,
    #[serde(rename = "tvdbId")]
    tvdb_eid: Option<u32>,
    #[serde(rename = "seasonNumber")]
    season_number: Option<u32>,
    #[serde(rename = "absoluteEpisodeNumber")]
    absolute_number: Option<u32>,
}

fn anizip_url(id: i64) -> String {
    let base = std::env::var("MIO_ANIZIP_URL").unwrap_or_else(|_| ANIZIP.into());
    if id < 0 {
        format!("{base}?mal_id={}", -id)
    } else {
        format!("{base}?anilist_id={id}")
    }
}

#[derive(Default)]
pub struct Episodes {
    pub list: BTreeMap<u32, EpisodeInfo>,
    pub mappings: serde_json::Map<String, Value>,
    pub fanart: String,
    pub kitsu: BTreeMap<u32, EpisodeInfo>,
    opens_with_compilation: bool,
}

impl Episodes {
    pub fn drop_compilation(&mut self, count: Option<u32>) -> bool {
        let extra = self.opens_with_compilation && count == Some(self.list.len() as u32 - 1);
        if extra {
            self.list = std::mem::take(&mut self.list)
                .into_iter()
                .filter(|(number, _)| *number > 1)
                .map(|(number, info)| (number - 1, info))
                .collect();
        }
        extra
    }
}

fn opens_with_compilation(episodes: &BTreeMap<String, AniZipEpisode>) -> bool {
    let length = |n: u32| {
        episodes
            .get(&n.to_string())
            .and_then(|e| e.length)
            .map(u64::from)
    };
    let numbered = episodes.keys().filter(|k| k.parse::<u32>().is_ok()).count() as u32;
    let rest = (2..=numbered).map(length).sum::<Option<u64>>();
    match (numbered >= 3, length(1), rest) {
        (true, Some(whole), Some(rest)) => whole * 5 >= rest * 4 && whole * 5 <= rest * 6,
        _ => false,
    }
}

fn numbered_part(title: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    title
        .strip_prefix("Part ")
        .and_then(|rest| rest.split_once(" of "))
        .is_some_and(|(part, total)| digits(part) && digits(total))
}

pub fn episodes(http: &mut Http, id: i64, count: Option<u32>) -> Result<Episodes> {
    let Some(bytes) = http.get(&anizip_url(id), MAX_JSON)? else {
        return Ok(Default::default());
    };
    let mut found = parse_anizip(&bytes)?;
    let mismatched = tvdb_out_of_order(&found.list);
    let range = if mismatched {
        Some((1, count.or_else(|| found.list.keys().max().copied())))
    } else {
        kitsu_range(&found.list, count)
    };
    if let Some(kitsu) = found.mappings.get("kitsu_id").and_then(Value::as_i64)
        && let Some((first, last)) = range
    {
        match kitsu_episodes(http, kitsu, first, last) {
            Ok(episodes) => found.kitsu = episodes,
            Err(e) => eprintln!("mio: no Kitsu episodes for Kitsu {kitsu}: {e:#}"),
        }
    }
    if mismatched {
        eprintln!(
            "mio: ani.zip maps AniList {id} to TVDB episodes out of order, using Kitsu stills"
        );
        take_kitsu_images(&mut found.list, &found.kitsu);
    }
    Ok(found)
}

pub(crate) fn tvdb_out_of_order(list: &BTreeMap<u32, EpisodeInfo>) -> bool {
    let numbers: Vec<u32> = list.values().filter_map(|e| e.absolute_number).collect();
    let pairs = numbers.len().saturating_sub(1);
    let backwards = numbers.windows(2).filter(|pair| pair[1] <= pair[0]).count();
    backwards > 0 && backwards * 20 >= pairs
}

fn take_kitsu_images(list: &mut BTreeMap<u32, EpisodeInfo>, kitsu: &BTreeMap<u32, EpisodeInfo>) {
    for (number, info) in list.iter_mut() {
        info.image = kitsu
            .get(number)
            .map(|k| k.image.clone())
            .unwrap_or_default();
    }
}

fn kitsu_range(
    list: &BTreeMap<u32, EpisodeInfo>,
    count: Option<u32>,
) -> Option<(u32, Option<u32>)> {
    if list.is_empty() && count.is_none() {
        return Some((1, None));
    }
    let absent = (1..=count.unwrap_or(0)).filter(|n| !list.contains_key(n));
    let mut wanted = lacking(list);
    wanted.extend(absent);
    Some((*wanted.iter().min()?, Some(*wanted.iter().max()?)))
}

pub(crate) fn named(title: &str) -> Option<String> {
    let title = title.trim();
    let generic = title
        .strip_prefix("Episode")
        .is_some_and(|rest| rest.trim().parse::<u32>().is_ok());
    (!title.is_empty() && !generic).then(|| fix_quotes(title))
}

pub fn lacking(list: &BTreeMap<u32, EpisodeInfo>) -> Vec<u32> {
    let mut seen = HashMap::new();
    for info in list.values() {
        if !info.synopsis.is_empty() {
            *seen.entry(synopsis_key(&info.synopsis)).or_insert(0) += 1;
        }
    }
    list.iter()
        .filter(|(_, e)| {
            e.image.is_empty()
                || e.synopsis.is_empty()
                || seen.get(&synopsis_key(&e.synopsis)).is_some_and(|n| *n > 1)
        })
        .map(|(n, _)| *n)
        .collect()
}

pub fn synopsis_key(synopsis: &str) -> String {
    synopsis
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .take(80)
        .collect()
}

fn kitsu_episodes(
    http: &mut Http,
    id: i64,
    first: u32,
    last: Option<u32>,
) -> Result<BTreeMap<u32, EpisodeInfo>> {
    let base = std::env::var("MIO_KITSU_URL").unwrap_or_else(|_| KITSU.into());
    let mut episodes = BTreeMap::new();
    let mut offset = first.saturating_sub(1) / KITSU_PAGE * KITSU_PAGE;
    for _ in 0..KITSU_PAGES {
        let url = format!(
            "{base}/anime/{id}/episodes?sort=number&page%5Blimit%5D={KITSU_PAGE}&page%5Boffset%5D={offset}"
        );
        let Some(bytes) = http.get(&url, MAX_JSON)? else {
            break;
        };
        let (page, more) = parse_kitsu(&bytes)?;
        let reached = page
            .last_key_value()
            .is_some_and(|(n, _)| last.is_some_and(|last| *n >= last));
        episodes.extend(page);
        if !more || reached {
            break;
        }
        offset += KITSU_PAGE;
    }
    Ok(episodes)
}

fn parse_kitsu(bytes: &[u8]) -> Result<(BTreeMap<u32, EpisodeInfo>, bool)> {
    let value: Value =
        serde_json::from_slice(bytes).context("Kitsu answered with something else than JSON")?;
    let page = value["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|episode| {
            let attributes = &episode["attributes"];
            let number = u32::try_from(attributes["number"].as_u64()?).ok()?;
            let thumbnail = &attributes["thumbnail"];
            let image = ["original", "large"]
                .iter()
                .find_map(|size| thumbnail[*size].as_str().filter(|u| !u.is_empty()))
                .unwrap_or_default();
            let synopsis = ["synopsis", "description"]
                .iter()
                .find_map(|key| attributes[*key].as_str().filter(|s| !s.trim().is_empty()))
                .map(|s| plain_description(&fix_quotes(s)))
                .unwrap_or_default();
            let titles = &attributes["titles"];
            let title = [
                &titles["en_us"],
                &titles["en"],
                &titles["en_jp"],
                &attributes["canonicalTitle"],
            ]
            .iter()
            .find_map(|t| t.as_str().and_then(named))
            .unwrap_or_default();
            if title.is_empty() && image.is_empty() && synopsis.is_empty() {
                return None;
            }
            let info = EpisodeInfo {
                title,
                image: image.to_string(),
                synopsis,
                ..EpisodeInfo::default()
            };
            Some((number, info))
        })
        .collect();
    Ok((page, value["links"]["next"].is_string()))
}

pub fn mal_id(http: &mut Http, anilist_id: i64) -> Result<Option<i64>> {
    let Some(bytes) = http.get(&anizip_url(anilist_id), MAX_JSON)? else {
        return Ok(None);
    };
    let value: Value =
        serde_json::from_slice(&bytes).context("ani.zip answered with something else than JSON")?;
    Ok(value["mappings"]["mal_id"].as_i64())
}

fn parse_anizip(bytes: &[u8]) -> Result<Episodes> {
    let data: AniZip =
        serde_json::from_slice(bytes).context("ani.zip answered with something unexpected")?;
    let opens_with_compilation = opens_with_compilation(&data.episodes);
    let pick = |e: &AniZipEpisode, keys: &[&str]| {
        keys.iter()
            .find_map(|k| {
                e.title
                    .get(*k)
                    .cloned()
                    .flatten()
                    .as_deref()
                    .and_then(named)
            })
            .unwrap_or_default()
    };
    let list = data
        .episodes
        .into_iter()
        .filter_map(|(key, e)| {
            let number = key.parse::<u32>().ok()?;
            let synopsis = e
                .overview
                .clone()
                .or(e.summary.clone())
                .map(|s| plain_description(&fix_quotes(&s)))
                .unwrap_or_default();
            let order: &[&str] = if numbered_part(&pick(&e, &["en"])) {
                &["x-jat", "en", "ja"]
            } else {
                &["en", "x-jat", "ja"]
            };
            Some((
                number,
                EpisodeInfo {
                    title: pick(&e, order),
                    synopsis,
                    image: e.image.clone().unwrap_or_default(),
                    minutes: e.runtime.or(e.length).filter(|m| *m > 0),
                    aired: e.airdate.clone().unwrap_or_default(),
                    anidb_eid: e.anidb_eid,
                    tvdb_eid: e.tvdb_eid,
                    season_number: e.season_number,
                    absolute_number: e.absolute_number,
                    ..EpisodeInfo::default()
                },
            ))
        })
        .collect();
    Ok(Episodes {
        list,
        mappings: data.mappings,
        fanart: data
            .images
            .into_iter()
            .find(|image| image.cover_type == "Fanart")
            .map(|image| image.url)
            .unwrap_or_default(),
        kitsu: BTreeMap::new(),
        opens_with_compilation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tvdb(absolute: Option<u32>, image: &str) -> EpisodeInfo {
        EpisodeInfo {
            absolute_number: absolute,
            image: image.into(),
            ..EpisodeInfo::default()
        }
    }

    #[test]
    fn tvdb_numbers_that_run_backwards_mean_the_mapping_is_off() {
        let off_and_monster = BTreeMap::from([
            (10, tvdb(None, "")),
            (11, tvdb(Some(79), "tvdb/79.jpg")),
            (12, tvdb(Some(70), "tvdb/70.jpg")),
            (13, tvdb(Some(71), "tvdb/71.jpg")),
        ]);
        assert!(tvdb_out_of_order(&off_and_monster));
        let in_order = BTreeMap::from([
            (1, tvdb(Some(13), "a")),
            (2, tvdb(None, "")),
            (3, tvdb(Some(15), "c")),
        ]);
        assert!(!tvdb_out_of_order(&in_order));
        assert!(!tvdb_out_of_order(&BTreeMap::new()));
        let mut long: BTreeMap<u32, EpisodeInfo> =
            (1..=100).map(|n| (n, tvdb(Some(n + 50), "x"))).collect();
        long.insert(60, tvdb(Some(108), "x"));
        assert!(!tvdb_out_of_order(&long));
    }

    #[test]
    fn an_out_of_order_mapping_takes_kitsu_stills_and_drops_the_rest() {
        let mut list = BTreeMap::from([
            (11, tvdb(Some(79), "tvdb/79.jpg")),
            (12, tvdb(Some(70), "tvdb/70.jpg")),
            (13, tvdb(Some(71), "tvdb/71.jpg")),
        ]);
        let kitsu = BTreeMap::from([
            (11, tvdb(None, "kitsu/11.jpg")),
            (12, tvdb(None, "kitsu/12.jpg")),
        ]);
        take_kitsu_images(&mut list, &kitsu);
        assert_eq!(list[&11].image, "kitsu/11.jpg");
        assert_eq!(list[&12].image, "kitsu/12.jpg");
        assert_eq!(list[&13].image, "");
    }

    #[test]
    fn kitsu_pages_give_numbered_stills_and_descriptions_and_say_whether_more_follow() {
        let json = r#"{"data":[
            {"attributes":{"number":2,"thumbnail":{"original":"https://k/2.jpg"}}},
            {"attributes":{"number":3,"thumbnail":null,"synopsis":"Nadeko doesn`t go to school.\n\n(Source: Crunchyroll)"}},
            {"attributes":{"number":5,"thumbnail":null,"synopsis":" "}},
            {"attributes":{"number":null,"thumbnail":{"original":"https://k/x.jpg"}}},
            {"attributes":{"number":4,"thumbnail":{"original":"","large":"https://k/4l.jpg"}}}
        ],"links":{"next":"https://kitsu.app/api/edge/anime/1/episodes?page=2"}}"#;
        let (page, more) = parse_kitsu(json.as_bytes()).unwrap();
        let images: Vec<(u32, &str)> = page.iter().map(|(n, e)| (*n, e.image.as_str())).collect();
        assert_eq!(
            images,
            [(2, "https://k/2.jpg"), (3, ""), (4, "https://k/4l.jpg")]
        );
        assert_eq!(page[&3].synopsis, "Nadeko doesn't go to school.");
        assert!(page[&2].synopsis.is_empty());
        assert!(more);
        let (_, more) = parse_kitsu(br#"{"data":[],"links":{}}"#).unwrap();
        assert!(!more);
    }

    #[test]
    fn kitsu_episodes_without_a_title_still_or_description_are_dropped() {
        let json = r#"{"data":[
            {"id":"401234","type":"episodes","attributes":{"synopsis":null,"description":null,"titles":{},"canonicalTitle":null,"seasonNumber":1,"number":1,"relativeNumber":1,"airdate":"2019-05-18","length":24,"thumbnail":null}},
            {"id":"401235","type":"episodes","attributes":{"synopsis":"","description":"","titles":{"en_jp":"Episode 2"},"canonicalTitle":"Episode 2","seasonNumber":1,"number":2,"relativeNumber":2,"airdate":null,"length":24,"thumbnail":null}},
            {"id":"401236","type":"episodes","attributes":{"synopsis":null,"description":null,"titles":{"en_jp":"Koyomi Reverse Sono San","en_us":"Koyomi Reverse, Part 3"},"canonicalTitle":"Koyomi Reverse Sono San","number":3,"thumbnail":null}},
            {"id":"401237","type":"episodes","attributes":{"synopsis":null,"titles":{"en_jp":"Koyomi Reverse Sono Yon"},"canonicalTitle":"Koyomi Reverse Sono Yon","number":4,"thumbnail":null}}
        ],"meta":{"count":6},"links":{"first":"https://kitsu.app/api/edge/anime/42279/episodes?page%5Blimit%5D=20&page%5Boffset%5D=0"}}"#;
        let (page, more) = parse_kitsu(json.as_bytes()).unwrap();
        let titles: Vec<(u32, &str)> = page.iter().map(|(n, e)| (*n, e.title.as_str())).collect();
        assert_eq!(
            titles,
            [
                (3, "Koyomi Reverse, Part 3"),
                (4, "Koyomi Reverse Sono Yon")
            ]
        );
        assert!(!more);
    }

    #[test]
    fn kitsu_is_asked_for_every_counted_episode_ani_zip_lacks() {
        let info = |title: &str| EpisodeInfo {
            title: title.into(),
            image: "https://x/still.jpg".into(),
            synopsis: format!("{title} happens."),
            ..EpisodeInfo::default()
        };
        let empty = BTreeMap::new();
        assert_eq!(kitsu_range(&empty, Some(6)), Some((1, Some(6))));
        assert_eq!(kitsu_range(&empty, None), Some((1, None)));
        let three = BTreeMap::from([(1, info("A")), (2, info("B")), (3, info("C"))]);
        assert_eq!(kitsu_range(&three, Some(3)), None);
        assert_eq!(kitsu_range(&three, None), None);
        assert_eq!(kitsu_range(&three, Some(6)), Some((4, Some(6))));
    }

    #[test]
    fn numbered_placeholders_are_not_titles() {
        assert_eq!(named(" Episode 12 "), None);
        assert_eq!(named("Episode12"), None);
        assert_eq!(named(""), None);
        assert_eq!(named("Episode 1: Start"), Some("Episode 1: Start".into()));
        assert_eq!(named("Koyomi`s Reverse"), Some("Koyomi's Reverse".into()));
    }

    #[test]
    fn episodes_lack_a_still_a_description_or_one_of_their_own() {
        let info = |image: &str, synopsis: &str| EpisodeInfo {
            image: image.into(),
            synopsis: synopsis.into(),
            ..EpisodeInfo::default()
        };
        let list = BTreeMap::from([
            (1, info("a", "Nadeko draws.")),
            (2, info("", "Koyomi runs.")),
            (3, info("c", "")),
            (4, info("d", "Shinobu eats.")),
            (5, info("e", "nadeko DRAWS")),
        ]);
        assert_eq!(lacking(&list), [1, 2, 3, 5]);
    }

    #[test]
    fn anizip_episodes_take_english_titles_and_skip_specials() {
        let json = r#"{"episodes":{
            "1":{"title":{"ja":"冒険の終わり","en":"The Journey`s End","x-jat":"Bouken no Owari"},"overview":"The world celebrates.","image":"https://x/1.jpg","runtime":26,"length":30,"airdate":"2023-09-29","anidbEid":271,"tvdbId":9001,"seasonNumber":1,"absoluteEpisodeNumber":1},
            "2":{"title":{"x-jat":"Betsu ni"},"summary":"Magic.\nSource: Crunchyroll","length":24},
            "S1":{"title":{"en":"Special"}}
        },"mappings":{"anidb_id":17617,"thetvdb_id":424536,"imdb_id":"tt22248376"}}"#;
        let Episodes {
            list: episodes,
            mappings,
            ..
        } = parse_anizip(json.as_bytes()).unwrap();
        assert_eq!(episodes.len(), 2);
        let first = &episodes[&1];
        assert_eq!(first.title, "The Journey's End");
        assert_eq!(first.synopsis, "The world celebrates.");
        assert_eq!(first.minutes, Some(26));
        assert_eq!(first.aired, "2023-09-29");
        assert_eq!(
            (
                first.anidb_eid,
                first.tvdb_eid,
                first.season_number,
                first.absolute_number
            ),
            (Some(271), Some(9001), Some(1), Some(1))
        );
        assert_eq!(mappings["anidb_id"], 17617);
        assert_eq!(mappings["imdb_id"], "tt22248376");
        assert_eq!(episodes[&2].anidb_eid, None);
        assert_eq!(episodes[&2].title, "Betsu ni");
        assert_eq!(episodes[&2].synopsis, "Magic.");
        assert_eq!(episodes[&2].minutes, Some(24));
    }

    fn anizip_with_lengths(lengths: &[u32]) -> Episodes {
        let entries: Vec<String> = lengths
            .iter()
            .enumerate()
            .map(|(i, length)| {
                format!(
                    r#""{}":{{"title":{{"en":"E{i}"}},"length":{length}}}"#,
                    i + 1
                )
            })
            .collect();
        let json = format!(r#"{{"episodes":{{{}}}}}"#, entries.join(","));
        parse_anizip(json.as_bytes()).unwrap()
    }

    #[test]
    fn a_leading_compilation_of_the_parts_is_dropped() {
        let json = r#"{"episodes":{
            "1":{"title":{"en":"TV Special"},"runtime":25,"length":100,"tvdbId":5020935},
            "2":{"title":{"ja":"其ノ壹","en":"Part 1 of 4","x-jat":"Yotsugi Doll Sono Ichi"},"runtime":25,"length":25,"tvdbId":5087117},
            "3":{"title":{"ja":"其ノ貳","en":"Part 2 of 4","x-jat":"Yotsugi Doll Sono Ni"},"runtime":25,"length":25},
            "4":{"title":{"ja":"其ノ參","en":"Part 3 of 4","x-jat":"Yotsugi Doll Sono San"},"runtime":25,"length":25},
            "5":{"title":{"ja":"其ノ肆","en":"Part 4 of 4","x-jat":"Yotsugi Doll Sono Yon"},"length":35}
        }}"#;
        let mut found = parse_anizip(json.as_bytes()).unwrap();
        assert!(found.drop_compilation(Some(4)));
        assert_eq!(found.list.len(), 4);
        assert_eq!(found.list[&1].title, "Yotsugi Doll Sono Ichi");
        assert_eq!(found.list[&1].tvdb_eid, Some(5087117));
        assert_eq!(found.list[&4].title, "Yotsugi Doll Sono Yon");
        assert_eq!(found.list[&4].minutes, Some(35));
    }

    #[test]
    fn a_long_premiere_is_kept() {
        let mut same_count = anizip_with_lengths(&[75, 25, 25, 25]);
        assert!(!same_count.drop_compilation(Some(4)));
        assert_eq!(same_count.list.len(), 4);

        let mut extra_entry =
            anizip_with_lengths(&[85, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25]);
        assert!(!extra_entry.drop_compilation(Some(11)));
        assert_eq!(extra_entry.list[&1].title, "E0");
    }

    #[test]
    fn an_unknown_count_or_length_keeps_every_entry() {
        assert!(!anizip_with_lengths(&[100, 25, 25, 25, 25]).drop_compilation(None));
        let json = r#"{"episodes":{"1":{"length":100},"2":{"length":50},"3":{}}}"#;
        assert!(
            !parse_anizip(json.as_bytes())
                .unwrap()
                .drop_compilation(Some(2))
        );
    }

    #[test]
    fn only_numbered_parts_give_way_to_romaji() {
        assert!(numbered_part("Part 1 of 4"));
        assert!(!numbered_part("Part of Your World"));
        assert!(!numbered_part("Part Two of Three"));
    }
}
