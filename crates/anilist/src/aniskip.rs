use anyhow::{Context, Result};
use mio_core::chapters::{Chapter, Skip};
use mio_http::Timeouts;
use serde::Deserialize;

use crate::http::Http;

const MAX_ANSWER: u64 = 256 << 10;
const LENGTH_TOLERANCE: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkipTime {
    pub kind: Skip,
    pub start: f64,
    pub end: f64,
    pub length: f64,
}

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    results: Vec<Found>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    interval: Interval,
    skip_type: String,
    episode_length: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Interval {
    start_time: f64,
    end_time: f64,
}

fn url(mal: i64, episode: u32, length: f64) -> String {
    format!(
        "https://api.aniskip.com/v2/skip-times/{mal}/{episode}?types=op&types=ed&episodeLength={length:.3}"
    )
}

fn parse(bytes: &[u8]) -> Result<Vec<SkipTime>> {
    let answer: Answer =
        serde_json::from_slice(bytes).context("AniSkip answered with something unexpected")?;
    Ok(answer
        .results
        .into_iter()
        .filter_map(|found| {
            let kind = match found.skip_type.as_str() {
                "op" => Skip::Opening,
                "ed" => Skip::Ending,
                _ => return None,
            };
            Some(SkipTime {
                kind,
                start: found.interval.start_time,
                end: found.interval.end_time,
                length: found.episode_length,
            })
        })
        .collect())
}

pub fn skip_times(mal: i64, episode: u32, length: f64) -> Result<Vec<SkipTime>> {
    let mut http = Http::new(mio_http::agent(Timeouts::new(3, 3, 8)));
    match http.get(&url(mal, episode, length), MAX_ANSWER)? {
        Some(bytes) => parse(&bytes),
        None => Ok(Vec::new()),
    }
}

pub fn skip_chapters(times: &[SkipTime], length: f64) -> Vec<Chapter> {
    let mut chapters: Vec<Chapter> = times
        .iter()
        .filter(|t| (t.length - length).abs() <= LENGTH_TOLERANCE && t.end > t.start)
        .map(|t| Chapter {
            title: match t.kind {
                Skip::Opening => "Opening",
                Skip::Ending => "Ending",
            }
            .into(),
            start: t.start,
            end: t.end,
        })
        .collect();
    chapters.sort_by(|a, b| a.start.total_cmp(&b.start));
    chapters
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_core::chapters::skip;

    const FOUND: &str = r#"{"found":true,"results":[
        {"interval":{"startTime":1324.62,"endTime":1414.62},"skipType":"ed","skipId":"a","episodeLength":1435.43},
        {"interval":{"startTime":64.2,"endTime":154.2},"skipType":"op","skipId":"b","episodeLength":1435.43},
        {"interval":{"startTime":10.0,"endTime":100.0},"skipType":"op","skipId":"c","episodeLength":1420.0},
        {"interval":{"startTime":0.0,"endTime":30.0},"skipType":"recap","skipId":"d","episodeLength":1435.43}
    ],"message":"Successfully found skip times","statusCode":200}"#;

    const MISSING: &str =
        r#"{"found":false,"results":[],"message":"No skip times found","statusCode":404}"#;

    #[test]
    fn openings_and_endings_are_read_and_other_kinds_dropped() {
        let times = parse(FOUND.as_bytes()).unwrap();
        assert_eq!(times.len(), 3);
        assert_eq!(times[0].kind, Skip::Ending);
        assert_eq!((times[1].start, times[1].end), (64.2, 154.2));
        assert!(parse(MISSING.as_bytes()).unwrap().is_empty());
        assert!(parse(b"<html>").is_err());
    }

    #[test]
    fn times_for_another_cut_of_the_episode_are_rejected() {
        let times = parse(FOUND.as_bytes()).unwrap();
        let chapters = skip_chapters(&times, 1433.0);
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].title, "Opening");
        assert_eq!(skip(&chapters, 100.0), Some((154.2, Skip::Opening)));
        assert_eq!(skip(&chapters, 1350.0), Some((1414.62, Skip::Ending)));
        assert!(skip_chapters(&times, 1300.0).is_empty());
    }

    #[test]
    fn the_request_asks_for_openings_and_endings_of_one_episode() {
        assert_eq!(
            url(52991, 3, 1435.4321),
            "https://api.aniskip.com/v2/skip-times/52991/3?types=op&types=ed&episodeLength=1435.432"
        );
    }
}
