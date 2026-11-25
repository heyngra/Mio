use std::io::{self, Read};
use std::time::Duration;

use serde_json::Value;

const REPO: &str = "heyngra/Mio";
const AGENT: &str = concat!("mio-flasher/", env!("CARGO_PKG_VERSION"));
const SIGNING_START: &str = "2026-11-23";

#[derive(Clone, Debug)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub api_url: String,
    download_url: String,
}

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub prerelease: bool,
    pub date: String,
    pub legacy_unsigned: bool,
    pub image: Asset,
    pub sums: Option<Asset>,
    pub sig: Option<Asset>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ListError {
    Offline,
    Missing,
}

fn token() -> Option<String> {
    ["GH_TOKEN", "GITHUB_TOKEN"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|t| !t.trim().is_empty()))
}

fn repo() -> String {
    std::env::var("MIO_FLASHER_REPO").unwrap_or_else(|_| REPO.to_string())
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .into()
}

fn request(url: &str, accept: &str) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    let mut req = agent()
        .get(url)
        .header("User-Agent", AGENT)
        .header("Accept", accept)
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(token) = token() {
        req = req.header("Authorization", &format!("Bearer {}", token.trim()));
    }
    req.call()
}

pub fn list() -> Result<Vec<Release>, ListError> {
    let url = format!(
        "https://api.github.com/repos/{}/releases?per_page=30",
        repo()
    );
    let body = match request(&url, "application/vnd.github+json") {
        Ok(resp) => resp
            .into_body()
            .read_to_string()
            .map_err(|_| ListError::Offline)?,
        Err(ureq::Error::StatusCode(_)) => return Err(ListError::Missing),
        Err(_) => return Err(ListError::Offline),
    };
    let releases = parse(&body);
    if releases.is_empty() {
        Err(ListError::Missing)
    } else {
        Ok(releases)
    }
}

pub fn parse(body: &str) -> Vec<Release> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    items
        .iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false))
        .filter_map(|r| {
            let assets: Vec<Asset> = r["assets"]
                .as_array()?
                .iter()
                .filter_map(|a| {
                    Some(Asset {
                        name: a["name"].as_str()?.to_string(),
                        size: a["size"].as_u64().unwrap_or(0),
                        api_url: a["url"].as_str()?.to_string(),
                        download_url: a["browser_download_url"].as_str()?.to_string(),
                    })
                })
                .collect();
            let find = |name: &str| assets.iter().find(|a| a.name == name).cloned();
            let image = assets.iter().find(|a| a.name.ends_with(".img.xz"))?.clone();
            let tag = r["tag_name"].as_str()?;
            let published = r["published_at"].as_str().unwrap_or("");
            Some(Release {
                version: tag.trim_start_matches('v').to_string(),
                prerelease: r["prerelease"].as_bool().unwrap_or(false),
                date: crate::text::date(published),
                legacy_unsigned: published.split_once('T').is_some_and(|(day, time)| {
                    time.ends_with('Z')
                        && day.len() == 10
                        && day < SIGNING_START
                        && day.bytes().enumerate().all(|(i, b)| {
                            if i == 4 || i == 7 {
                                b == b'-'
                            } else {
                                b.is_ascii_digit()
                            }
                        })
                }),
                image,
                sums: find(crate::trust::SUMS),
                sig: find(crate::trust::SUMS_SIG),
            })
        })
        .collect()
}

pub fn latest(releases: &[Release]) -> Option<usize> {
    releases
        .iter()
        .position(|r| !r.prerelease)
        .or(if releases.is_empty() { None } else { Some(0) })
}

pub fn open(asset: &Asset) -> io::Result<Box<dyn Read + Send>> {
    let resp = if token().is_some() {
        request(&asset.api_url, "application/octet-stream")
    } else {
        request(&asset.download_url, "application/octet-stream")
    }
    .map_err(io::Error::other)?;
    Ok(Box::new(resp.into_body().into_reader()))
}

pub fn small(asset: &Asset) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    const MAX: u64 = 1 << 20;
    open(asset)?.take(MAX + 1).read_to_end(&mut out)?;
    if out.len() as u64 != asset.size || out.len() as u64 > MAX {
        return Err(io::Error::other("unexpected release metadata size"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = r#"[
      {"tag_name":"v0.4.0-rc.2","prerelease":true,"draft":false,"published_at":"2026-11-14T10:00:00Z",
       "assets":[{"name":"mio-0.4.0-rc.2.img.xz","size":431000000,"url":"https://api/1","browser_download_url":"https://dl/1"}]},
      {"tag_name":"v0.4.1","prerelease":false,"draft":true,"published_at":null,"assets":[]},
      {"tag_name":"v0.4.0","prerelease":false,"draft":false,"published_at":"2026-11-20T10:00:00Z",
       "assets":[{"name":"mio-0.4.0.img.xz","size":432013312,"url":"https://api/2","browser_download_url":"https://dl/2"},
                 {"name":"SHA256SUMS","size":500,"url":"https://api/3","browser_download_url":"https://dl/3"},
                 {"name":"SHA256SUMS.sig","size":64,"url":"https://api/4","browser_download_url":"https://dl/4"}]},
      {"tag_name":"v0.3.2","prerelease":false,"draft":false,"published_at":"2026-11-02T10:00:00Z","assets":[]}
    ]"#;

    #[test]
    fn releases_without_an_image_or_drafts_are_skipped() {
        let releases = parse(BODY);
        let versions: Vec<&str> = releases.iter().map(|r| r.version.as_str()).collect();
        assert_eq!(versions, ["0.4.0-rc.2", "0.4.0"]);
        assert_eq!(latest(&releases), Some(1));
        assert_eq!(releases[1].date, "20 Nov");
        assert!(releases[1].sig.is_some());
        assert!(releases[0].sums.is_none());
        assert!(releases[0].legacy_unsigned);
        let current = BODY.replace("2026-11-14T10:00:00Z", "2026-11-23T00:00:00Z");
        assert!(!parse(&current)[0].legacy_unsigned);
        assert!(parse("{\"message\":\"Not Found\"}").is_empty());
    }
}
