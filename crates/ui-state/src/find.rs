use crate::calendar::days_from_civil;
use mio_extensions::{Release, SEED_FLOOR, is_batch, pick_release};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Seeders,
    Newest,
    Size,
}

impl Sort {
    pub fn label(self) -> &'static str {
        match self {
            Sort::Seeders => "Seeders",
            Sort::Newest => "Newest",
            Sort::Size => "Size",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Sort::Seeders => Sort::Newest,
            Sort::Newest => Sort::Size,
            Sort::Size => Sort::Seeders,
        }
    }
}

pub fn age_label(date: &str, now: i64) -> String {
    let Some(then) = parse_date(date) else {
        return String::new();
    };
    let secs = (now - then).max(0);
    match secs {
        0..=3599 => format!("{} min", (secs / 60).max(1)),
        3600..=86_399 => format!("{} h", secs / 3600),
        86_400..=1_209_599 => format!("{} d", secs / 86_400),
        1_209_600..=5_183_999 => format!("{} w", secs / 604_800),
        5_184_000..=62_207_999 => format!("{} mo", secs / 2_592_000),
        _ => format!("{} y", secs / 31_536_000),
    }
}

pub fn parse_date(date: &str) -> Option<i64> {
    let (day, time) = date.split_once(['T', ' ']).unwrap_or((date, ""));
    let mut parts = day.split('-');
    let (y, m, d) = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    let mut clock = time
        .trim_end_matches('Z')
        .split(['.', '+'])
        .next()
        .unwrap_or("")
        .split(':');
    let mut next = || {
        clock
            .next()
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0)
    };
    let (h, min, s) = (next(), next(), next());
    Some(days_from_civil(y, m, d) * 86_400 + h * 3600 + min * 60 + s)
}

pub fn count_label(n: u32) -> String {
    if n < 1000 {
        return n.to_string();
    }
    let text = format!("{:.1}", f64::from(n) / 1000.0);
    format!("{}k", text.trim_end_matches(".0"))
}

pub fn quality_label(resolution: Option<u32>) -> String {
    match resolution {
        Some(2160) => "4K".into(),
        Some(r) => format!("{r}p"),
        None => String::new(),
    }
}

pub fn decode_key(release: &Release) -> Option<&'static str> {
    use mio_extensions::Codec;
    match release.codec {
        Some(Codec::Av1) => Some("av1"),
        Some(Codec::Hevc) if release.ten_bit => Some("hevc10"),
        _ => None,
    }
}

pub fn may_stutter(probe: Option<bool>, learned: Option<bool>) -> bool {
    !probe.or(learned).unwrap_or(false)
}

pub fn chip_fits(res: u8, release: &Release) -> bool {
    match res {
        1 => release.resolution == Some(1080),
        2 => release.resolution == Some(720),
        3 => release.resolution == Some(2160),
        _ => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    All,
    Episode,
    Batch,
}

impl Scope {
    pub const SETTING: &str = "picker_scope";

    pub fn index(self) -> i32 {
        match self {
            Scope::All => 0,
            Scope::Episode => 1,
            Scope::Batch => 2,
        }
    }

    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Scope::Episode,
            2 => Scope::Batch,
            _ => Scope::All,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Scope::All => "all",
            Scope::Episode => "episode",
            Scope::Batch => "batch",
        }
    }

    pub fn from_id(id: &str) -> Self {
        match id {
            "episode" => Scope::Episode,
            "batch" => Scope::Batch,
            _ => Scope::All,
        }
    }

    pub fn holds(self, release: &Release) -> bool {
        match self {
            Scope::All => true,
            Scope::Episode => !is_batch(release),
            Scope::Batch => is_batch(release),
        }
    }
}

pub fn settle(releases: &[Release], scope: Scope, res: u8) -> (Scope, u8) {
    let scope = if scope == Scope::Episode && !releases.is_empty() && releases.iter().all(is_batch)
    {
        Scope::Batch
    } else {
        scope
    };
    let held: Vec<&Release> = releases.iter().filter(|r| scope.holds(r)).collect();
    let res = if res == 1 && !held.is_empty() && !held.iter().any(|r| r.resolution == Some(1080)) {
        0
    } else {
        res
    };
    (scope, res)
}

pub fn batch_range(title: &str) -> Option<(u32, u32)> {
    let mut runs = Vec::new();
    let mut start = None;
    for (i, c) in title.char_indices().chain([(title.len(), ' ')]) {
        match (c.is_ascii_digit(), start) {
            (true, None) => start = Some(i),
            (false, Some(from)) => {
                runs.push((from, i));
                start = None;
            }
            _ => {}
        }
    }
    runs.windows(2).find_map(|w| {
        let ((a0, a1), (b0, b1)) = (w[0], w[1]);
        if !matches!(title[a1..b0].trim(), "-" | "~" | "\u{2013}") || a1 - a0 > 4 || b1 - b0 > 4 {
            return None;
        }
        let (a, b) = (title[a0..a1].parse().ok()?, title[b0..b1].parse().ok()?);
        (a < b && b < 2000).then_some((a, b))
    })
}

pub fn batch_misses(title: &str, episodes: &[u32]) -> bool {
    batch_range(title).is_some_and(|(from, to)| !episodes.iter().any(|e| (from..=to).contains(e)))
}

pub struct Rows {
    pub shown: Vec<usize>,
    pub best: Option<usize>,
    pub last: Option<usize>,
}

#[allow(clippy::too_many_arguments)]
pub fn layout_rows(
    releases: &[Release],
    warns: &[bool],
    scope: Scope,
    res: u8,
    dual: bool,
    floor: bool,
    sort: Sort,
    last: Option<(&str, Option<u32>)>,
) -> Rows {
    let mut rows: Vec<usize> = (0..releases.len())
        .filter(|&i| {
            let r = &releases[i];
            scope.holds(r)
                && chip_fits(res, r)
                && (!dual || r.tags.iter().any(|t| t.eq_ignore_ascii_case("dual audio")))
                && (!floor || r.seeders >= SEED_FLOOR)
        })
        .collect();
    rows.sort_by(|&a, &b| {
        let (x, y) = (&releases[a], &releases[b]);
        warns[a].cmp(&warns[b]).then_with(|| match sort {
            Sort::Seeders => y.seeders.cmp(&x.seeders),
            Sort::Newest => parse_date(&y.date).cmp(&parse_date(&x.date)),
            Sort::Size => y.size.cmp(&x.size),
        })
    });
    let healthy = |i: usize| !warns[i] && releases[i].seeders >= SEED_FLOOR;
    let best = rows
        .iter()
        .position(|&i| healthy(i) && !is_batch(&releases[i]))
        .or_else(|| rows.iter().position(|&i| healthy(i)))
        .map(|at| {
            let best = rows.remove(at);
            rows.insert(0, best);
            best
        });
    let last = same_source(releases, rows.iter().copied(), last, |i| warns[i]).inspect(|&i| {
        rows.retain(|&r| r != i);
        rows.insert(0, i);
    });
    Rows {
        shown: rows,
        best,
        last,
    }
}

pub const DECODED: &str = "hw.";

pub fn load_decoded(store: &dyn mio_store::Store) -> std::collections::HashMap<String, bool> {
    store
        .settings_with_prefix(DECODED)
        .unwrap_or_default()
        .into_iter()
        .map(|(name, value)| {
            (
                name.strip_prefix(DECODED).unwrap_or(&name).to_owned(),
                value == "1",
            )
        })
        .collect()
}

pub fn choice_of(release: &Release) -> Option<String> {
    let group = release.group.as_ref()?;
    Some(format!(
        "{group}|{}",
        release
            .resolution
            .map_or_else(String::new, |r| r.to_string())
    ))
}

pub struct UpNextPick {
    pub release: Release,
    pub change: bool,
}

pub fn choose_up_next(
    releases: &[Release],
    auto: bool,
    last: Option<(&str, Option<u32>)>,
    warn: impl Fn(&Release) -> bool,
) -> Option<UpNextPick> {
    if auto {
        return pick_release(releases, last, warn).map(|release| UpNextPick {
            release,
            change: false,
        });
    }
    let warns: Vec<bool> = releases.iter().map(&warn).collect();
    if let Some(i) = same_source(releases, 0..releases.len(), last, |i| warns[i]) {
        return Some(UpNextPick {
            release: releases[i].clone(),
            change: true,
        });
    }
    let (scope, res) = settle(releases, Scope::Episode, 1);
    let rows = layout_rows(
        releases,
        &warns,
        scope,
        res,
        false,
        false,
        Sort::Seeders,
        None,
    );
    let top = releases.get(*rows.shown.first()?)?;
    (top.seeders > 0).then(|| UpNextPick {
        release: top.clone(),
        change: true,
    })
}

pub fn same_source(
    releases: &[Release],
    candidates: impl IntoIterator<Item = usize>,
    last: Option<(&str, Option<u32>)>,
    warn: impl Fn(usize) -> bool,
) -> Option<usize> {
    let (group, resolution) = last?;
    candidates
        .into_iter()
        .filter(|&i| {
            let r = &releases[i];
            r.seeders > 0
                && !warn(i)
                && r.group
                    .as_deref()
                    .is_some_and(|g| g.eq_ignore_ascii_case(group))
        })
        .max_by_key(|&i| {
            let r = &releases[i];
            (!is_batch(r), r.resolution == resolution, r.seeders)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_range_is_read_from_the_title() {
        assert_eq!(batch_range("[MTBB] Show - 01-12 (1080p)"), Some((1, 12)));
        assert_eq!(batch_range("Show 13 ~ 24 [BD 1080p]"), Some((13, 24)));
        assert_eq!(batch_range("Show (Season 1) [1080p][x265]"), None);
        assert_eq!(batch_range("Show 2019-2020"), None);
        assert_eq!(batch_range("Show 12-01"), None);
    }

    #[test]
    fn a_batch_misses_an_episode_outside_its_range() {
        assert!(batch_misses("[F] Show (01-03) (1080p) Batch", &[7]));
        assert!(!batch_misses("[F] Show (01-03) (1080p) Batch", &[2]));
        assert!(!batch_misses("[F] Show S2 01-12", &[19, 7]));
        assert!(!batch_misses("[F] Show Season 1 Batch", &[7]));
    }

    #[test]
    fn the_picker_tab_survives_a_round_trip() {
        for scope in [Scope::All, Scope::Episode, Scope::Batch] {
            assert_eq!(Scope::from_id(scope.id()), scope);
            assert_eq!(Scope::from_index(scope.index()), scope);
        }
        assert_eq!(Scope::from_id("garbage"), Scope::All);
    }
}
