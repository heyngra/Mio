use anyhow::{Context, Result, bail};
use serde::Deserialize;

pub const FEED: &str = "https://api.github.com/repos/heyngra/Mio";
pub const FEED_SETTING: &str = "update_feed";
pub const CHANNEL_SETTING: &str = "update_channel";
pub const NOTE_LINES: usize = 3;
const LISTED: usize = 30;
pub const BUNDLE: [&str; 5] = [
    "manifest.json",
    "manifest.sig",
    "vmlinuz",
    "initrd.img",
    "root.img",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub published: String,
    pub base: String,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Channel {
    #[default]
    Stable,
    Candidate,
    Beta,
}

impl Channel {
    pub const ALL: [Channel; 3] = [Channel::Stable, Channel::Candidate, Channel::Beta];

    pub fn id(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Candidate => "rc",
            Channel::Beta => "beta",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.id() == id.trim())
    }

    pub fn label(self) -> &'static str {
        match self {
            Channel::Stable => "Stable",
            Channel::Candidate => "Release candidate",
            Channel::Beta => "Beta",
        }
    }

    pub fn noun(self) -> &'static str {
        match self {
            Channel::Stable => "stable release",
            Channel::Candidate => "release candidate",
            Channel::Beta => "beta",
        }
    }

    pub fn of(version: &str) -> Option<Self> {
        let v = semver::Version::parse(version.trim().trim_start_matches(['v', 'V'])).ok()?;
        Self::classify(&v)
    }

    fn classify(v: &semver::Version) -> Option<Self> {
        if v.pre.is_empty() {
            return Some(Self::Stable);
        }
        let first = v.pre.as_str().split('.').next()?;
        match first.trim_end_matches(|c: char| c.is_ascii_digit()) {
            s if s.eq_ignore_ascii_case("rc") => Some(Self::Candidate),
            s if s.eq_ignore_ascii_case("beta") => Some(Self::Beta),
            _ => None,
        }
    }

    pub fn takes(self, version: &str) -> bool {
        Self::of(version).is_some_and(|c| c <= self)
    }
}

pub trait Feed {
    fn latest(&self, channel: Channel) -> Result<Release>;
}

pub struct GitHub {
    pub base: String,
}

impl GitHub {
    pub fn new(setting: Option<&str>) -> Self {
        let base = setting
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(FEED);
        Self {
            base: base.trim_end_matches('/').to_owned(),
        }
    }
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct Latest {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}

pub fn parse_release(json: &[u8]) -> Result<Release> {
    let latest: Latest = serde_json::from_slice(json).context("the release feed is not valid")?;
    if latest.accepted_version(Channel::Stable).is_none() {
        bail!("the feed has no stable release");
    }
    release_of(latest)
}

impl Latest {
    fn accepted_version(&self, channel: Channel) -> Option<semver::Version> {
        let version =
            semver::Version::parse(self.tag_name.trim().trim_start_matches(['v', 'V'])).ok()?;
        let kind = Channel::classify(&version)?;
        (!self.draft && kind <= channel && !(self.prerelease && kind == Channel::Stable))
            .then_some(version)
    }
}

pub fn pick_release(json: &[u8], channel: Channel) -> Result<Release> {
    let list: Vec<Latest> =
        serde_json::from_slice(json).context("the release feed is not valid")?;
    let mut taken: Vec<(semver::Version, Latest)> = list
        .into_iter()
        .filter_map(|r| Some((r.accepted_version(channel)?, r)))
        .collect();
    taken.sort_by(|a, b| b.0.cmp_precedence(&a.0));
    let mut first_error = None;
    for (_, latest) in taken {
        match release_of(latest) {
            Ok(release) => return Ok(release),
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    Err(first_error.unwrap_or_else(|| anyhow::anyhow!("the feed has no {}", channel.noun())))
}

fn release_of(latest: Latest) -> Result<Release> {
    let mut base = None;
    let mut size = 0;
    for name in BUNDLE {
        let asset = latest
            .assets
            .iter()
            .find(|a| a.name == name)
            .with_context(|| format!("the release has no {name}"))?;
        let Some(dir) = asset
            .browser_download_url
            .strip_suffix(name)
            .map(|d| d.trim_end_matches('/'))
        else {
            bail!("the release's {name} has an unexpected address");
        };
        if base.get_or_insert(dir) != &dir {
            bail!("the release's files are not in one place");
        }
        if !name.starts_with("manifest.") {
            size += asset.size;
        }
    }
    Ok(Release {
        version: latest
            .tag_name
            .trim_start_matches(['v', 'V'])
            .trim()
            .to_owned(),
        notes: latest.body.unwrap_or_default().replace("\r\n", "\n"),
        published: latest
            .published_at
            .unwrap_or_default()
            .get(..10)
            .unwrap_or_default()
            .to_owned(),
        base: base.unwrap_or_default().to_owned(),
        size,
    })
}

impl Feed for GitHub {
    fn latest(&self, channel: Channel) -> Result<Release> {
        if channel == Channel::Stable {
            let body = self.fetch(&format!("{}/releases/latest", self.base))?;
            return parse_release(&body);
        }
        let body = self.fetch(&format!("{}/releases?per_page={LISTED}", self.base))?;
        pick_release(&body, channel)
    }
}

impl GitHub {
    fn fetch(&self, url: &str) -> Result<Vec<u8>> {
        let response = crate::quick_agent()
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .call()
            .with_context(|| format!("cannot reach {url}"))?;
        Ok(crate::answered(response)
            .with_context(|| format!("cannot reach {url}"))?
            .with_config()
            .limit(4 << 20)
            .read_to_vec()?)
    }
}

pub fn is_newer(candidate: &str, running: &str) -> bool {
    let parse = |v: &str| semver::Version::parse(v.trim().trim_start_matches(['v', 'V']));
    parse(candidate)
        .is_ok_and(|new| parse(running).map_or(true, |now| new.cmp_precedence(&now).is_gt()))
}

pub fn reason(error: &anyhow::Error) -> String {
    let refused = error.chain().any(|cause| {
        let io_refused = |e: &std::io::Error| e.kind() == std::io::ErrorKind::ConnectionRefused;
        match cause.downcast_ref::<ureq::Error>() {
            Some(ureq::Error::ConnectionFailed | ureq::Error::Timeout(ureq::Timeout::Connect)) => {
                true
            }
            Some(ureq::Error::Io(e)) => io_refused(e),
            _ => cause
                .downcast_ref::<std::io::Error>()
                .is_some_and(io_refused),
        }
    });
    if refused {
        return "Update server not reachable".into();
    }
    let offline = error.chain().any(|cause| {
        cause
            .downcast_ref::<ureq::Error>()
            .is_some_and(|e| mio_http::reach(e) != mio_http::Reach::Other)
    });
    if offline {
        return "No connection".into();
    }
    let text = error.to_string();
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

pub const DEV_VERSION: &str = "0.0.0";

pub fn is_dev(version: &str) -> bool {
    version.trim().trim_start_matches(['v', 'V']) == DEV_VERSION
}

pub fn version_in(os_release: &str) -> Option<String> {
    os_release.lines().find_map(|line| {
        let value = line.strip_prefix("IMAGE_VERSION=")?;
        Some(value.trim().trim_matches(['"', '\'']).to_owned()).filter(|v| !v.is_empty())
    })
}

pub fn running_version() -> String {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|text| version_in(&text))
        .unwrap_or_else(|| DEV_VERSION.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryLine {
    pub inline_markdown: String,
    pub plain: String,
}

pub struct ReleaseSummary {
    pub headline: String,
    pub intro: String,
    pub bullets: Vec<SummaryLine>,
}

pub fn release_summary(notes: &str, max: usize) -> ReleaseSummary {
    use crate::markdown::BlockKind;

    let mut blocks = crate::markdown::parse(notes).into_iter().peekable();
    let headline = blocks
        .next_if(|b| b.kind == BlockKind::Heading1)
        .map(|b| b.plain.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let intro = blocks
        .next_if(|b| b.kind == BlockKind::Paragraph && !b.plain.trim_start().starts_with('•'))
        .map(|b| b.plain.trim().to_owned())
        .unwrap_or_default();
    let bullets = blocks
        .filter(|b| {
            matches!(
                b.kind,
                BlockKind::Bullet
                    | BlockKind::Ordered
                    | BlockKind::TaskChecked
                    | BlockKind::TaskUnchecked
            ) || (b.kind == BlockKind::Paragraph && b.plain.trim_start().starts_with('•'))
        })
        .flat_map(|b| {
            let plain_lines: Vec<String> = b
                .plain
                .lines()
                .map(|l| {
                    l.trim()
                        .trim_start_matches(['-', '*', '•'])
                        .trim()
                        .to_owned()
                })
                .filter(|l| !l.is_empty())
                .collect();
            if plain_lines.len() == 1 {
                let plain = plain_lines.into_iter().next().unwrap_or_default();
                let inline_markdown = b
                    .inline_markdown
                    .trim()
                    .trim_start_matches('•')
                    .trim()
                    .to_owned();
                vec![SummaryLine {
                    inline_markdown,
                    plain,
                }]
            } else {
                plain_lines
                    .into_iter()
                    .map(|plain| SummaryLine {
                        inline_markdown: String::new(),
                        plain,
                    })
                    .collect()
            }
        })
        .take(max)
        .collect();
    ReleaseSummary {
        headline,
        intro,
        bullets,
    }
}

pub fn first_summary_lines(notes: &str, max: usize) -> Vec<SummaryLine> {
    release_summary(notes, max).bullets
}

pub fn first_lines(notes: &str, max: usize) -> Vec<String> {
    first_summary_lines(notes, max)
        .into_iter()
        .map(|s| s.plain)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dev_build_is_older_than_every_release() {
        assert!(is_newer(DEV_VERSION, "0.0.0-spike"));
        assert!(is_newer("0.0.1", DEV_VERSION));
        assert!(is_newer("v0.1.0-rc.1", DEV_VERSION));
        assert!(is_newer("0.5.0", ""));
        assert!(is_newer("0.5.0", "dev"));
    }

    #[test]
    fn only_a_strictly_newer_release_counts() {
        assert!(is_newer("0.5.0", "0.4.2"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.4.2", "0.4.2"));
        assert!(!is_newer("v0.4.2", "0.4.2"));
        assert!(!is_newer("0.4.1", "0.4.2"));
        assert!(is_newer("0.5.0", "0.5.0-rc1"));
        assert!(!is_newer("0.5.0-rc1", "0.5.0"));
        assert!(is_newer("0.5.0-rc2", "0.5.0-rc1"));
        assert!(is_newer("0.5.0-rc.10", "0.5.0-rc.9"));
        assert!(!is_newer("0.5.0-rc.9", "0.5.0-rc.10"));
        assert!(!is_newer("0.5.0+two", "0.5.0+one"));
    }

    #[test]
    fn a_tag_that_is_not_a_version_is_never_offered() {
        assert!(!is_newer("nightly", DEV_VERSION));
        assert!(!is_newer("1.2", DEV_VERSION));
        assert!(!is_newer("1.2.3.4", DEV_VERSION));
    }

    #[test]
    fn versions_fall_into_channels() {
        assert_eq!(Channel::of("0.5.0"), Some(Channel::Stable));
        assert_eq!(Channel::of("v0.5.0+build.3"), Some(Channel::Stable));
        assert_eq!(Channel::of("0.5.0-rc.1"), Some(Channel::Candidate));
        assert_eq!(Channel::of("0.5.0-RC2"), Some(Channel::Candidate));
        assert_eq!(Channel::of("0.5.0-beta.2"), Some(Channel::Beta));
        assert_eq!(Channel::of("0.5.0-alpha"), None);
        assert_eq!(Channel::of("0.5.0-nightly.1"), None);
        assert_eq!(Channel::of("0.5.0-rcustom"), None);
        assert_eq!(Channel::of("nightly"), None);
        assert!(Channel::Stable.takes("0.5.0"));
        assert!(!Channel::Stable.takes("0.5.0-rc.1"));
        assert!(Channel::Candidate.takes("0.5.0"));
        assert!(Channel::Candidate.takes("0.5.0-rc.1"));
        assert!(!Channel::Candidate.takes("0.5.0-beta.1"));
        assert!(Channel::Beta.takes("0.5.0-beta.1"));
        assert!(!Channel::Beta.takes("nightly"));
        for c in Channel::ALL {
            assert_eq!(Channel::from_id(c.id()), Some(c));
        }
        assert_eq!(Channel::from_id("nope"), None);
    }

    fn listed(tag: &str, draft: bool) -> serde_json::Value {
        let base = format!("https://example.com/download/{tag}");
        serde_json::json!({
            "tag_name": tag,
            "draft": draft,
            "prerelease": tag.contains('-'),
            "published_at": "2026-11-14T10:00:00Z",
            "assets": BUNDLE.iter().map(|name| serde_json::json!({
                "name": name,
                "size": 10,
                "browser_download_url": format!("{base}/{name}"),
            })).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn stable_rejects_drafts_and_mislabelled_previews() {
        let mut preview = listed("v0.6.0", false);
        preview["prerelease"] = true.into();
        for item in [
            preview,
            listed("v0.6.0", true),
            listed("v0.6.0-rc.1", false),
        ] {
            assert!(parse_release(item.to_string().as_bytes()).is_err());
        }
    }

    #[test]
    fn each_channel_picks_the_newest_release_it_takes() {
        let list = serde_json::json!([
            listed("v0.6.0", true),
            listed("v0.5.1-beta.1", false),
            listed("v0.5.0", false),
            listed("v0.5.1-rc.1", false),
            listed("v0.5.1-alpha.3", false),
            listed("v0.4.2", false),
            listed("nightly", false),
        ])
        .to_string();
        let pick = |c| pick_release(list.as_bytes(), c).unwrap().version;
        assert_eq!(pick(Channel::Stable), "0.5.0");
        assert_eq!(pick(Channel::Candidate), "0.5.1-rc.1");
        assert_eq!(
            pick(Channel::Beta),
            "0.5.1-rc.1",
            "an rc outranks the betas before it"
        );

        let list = serde_json::json!([listed("v0.5.1-beta.2", false), listed("v0.5.0", false)])
            .to_string();
        assert_eq!(
            pick_release(list.as_bytes(), Channel::Beta)
                .unwrap()
                .version,
            "0.5.1-beta.2"
        );
        assert_eq!(
            pick_release(list.as_bytes(), Channel::Candidate)
                .unwrap()
                .version,
            "0.5.0"
        );
    }

    #[test]
    fn an_incomplete_release_is_skipped_and_an_empty_channel_says_so() {
        let mut broken = listed("v0.5.1-rc.1", false);
        broken["assets"] = serde_json::json!([]);
        let list = serde_json::json!([broken, listed("v0.5.0", false)]).to_string();
        assert_eq!(
            pick_release(list.as_bytes(), Channel::Candidate)
                .unwrap()
                .version,
            "0.5.0"
        );
        let list = serde_json::json!([listed("v0.5.1-beta.1", false)]).to_string();
        let err = pick_release(list.as_bytes(), Channel::Candidate).unwrap_err();
        assert_eq!(reason(&err), "The feed has no release candidate");
        let list = serde_json::json!([broken]).to_string();
        let err = pick_release(list.as_bytes(), Channel::Beta).unwrap_err();
        assert!(err.to_string().contains("manifest.json"), "{err}");
    }

    #[test]
    fn the_store_setting_overrides_the_github_feed() {
        assert_eq!(GitHub::new(None).base, FEED);
        assert_eq!(GitHub::new(Some("  ")).base, FEED);
        assert_eq!(
            GitHub::new(Some("http://10.0.2.2:8090/")).base,
            "http://10.0.2.2:8090"
        );
    }

    #[test]
    fn errors_read_as_a_short_reason() {
        let offline = anyhow::Error::from(ureq::Error::HostNotFound).context("cannot reach x");
        assert_eq!(reason(&offline), "No connection");
        let refused = anyhow::Error::from(ureq::Error::ConnectionFailed).context("cannot reach x");
        assert_eq!(reason(&refused), "Update server not reachable");
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/feed", closed.local_addr().unwrap());
        drop(closed);
        let real = ureq::get(&url).call().unwrap_err();
        let real = anyhow::Error::from(real).context("cannot reach x");
        assert_eq!(reason(&real), "Update server not reachable");
        assert_eq!(
            reason(&anyhow::anyhow!("the release has no root.img")),
            "The release has no root.img"
        );
    }

    #[test]
    fn the_running_version_comes_from_os_release() {
        let text = "ID=debian\nIMAGE_VERSION=\"0.4.2\"\n";
        assert_eq!(version_in(text).as_deref(), Some("0.4.2"));
        assert_eq!(version_in("ID=debian\n"), None);
    }

    #[test]
    fn card_intro_is_optional_and_separate_from_list_items() {
        let notes = "# Oh god!\nFinally a new update! A lot has changed,\nbut most importantly...\n\nMore details.\n\n## Changes\n- One\n- Two\n- Three\n- Four";
        let summary = release_summary(notes, NOTE_LINES);
        assert_eq!(summary.headline, "Oh god!");
        assert_eq!(
            summary.intro,
            "Finally a new update! A lot has changed, but most importantly..."
        );
        assert_eq!(first_lines(notes, NOTE_LINES), ["One", "Two", "Three"]);
        let plain = release_summary("Just **one** paragraph.", NOTE_LINES);
        assert_eq!(plain.intro, "Just one paragraph.");
        assert!(plain.headline.is_empty() && plain.bullets.is_empty());
        assert_eq!(
            first_lines("• Still a bullet", NOTE_LINES),
            ["Still a bullet"]
        );
    }

    #[test]
    fn only_a_leading_title_becomes_the_card_headline() {
        let summary = release_summary(
            "\n# **Movie night** is back!\n\n## Changes\n- One\n- Two\n- Three\n- Four",
            NOTE_LINES,
        );
        assert_eq!(summary.headline, "Movie night is back!");
        assert_eq!(summary.bullets.len(), 3);
        assert_eq!(summary.bullets[0].plain, "One");
        assert_eq!(summary.bullets[2].plain, "Three");
        assert!(
            release_summary("## What's new\n- One\n# Later", NOTE_LINES)
                .headline
                .is_empty()
        );
        let title = release_summary("# Just a title", NOTE_LINES);
        assert_eq!(title.headline, "Just a title");
        assert!(title.bullets.is_empty());
    }

    #[test]
    fn release_notes_become_short_bullets() {
        let notes = "## What's new\r\n- **Speed menu**\n* `SFTP` shares\n\n• [Gamepad](https://example.com)\n- Fourth";
        assert_eq!(
            first_lines(notes, 3),
            ["Speed menu", "SFTP shares", "Gamepad"]
        );
    }

    #[test]
    fn only_zero_version_is_a_dev_image() {
        assert!(is_dev(DEV_VERSION));
        assert!(is_dev("v0.0.0"));
        assert!(is_dev(" 0.0.0 "));
        assert!(!is_dev("0.0.1"));
        assert!(!is_dev("0.5.0-beta.1"));
        assert!(!is_dev(""));
    }
}
