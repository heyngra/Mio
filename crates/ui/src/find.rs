use crate::calendar::days_from_civil;
use mio_extensions::{Release, SEED_FLOOR, is_batch, pick_release};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sort {
    Seeders,
    Newest,
    Size,
}

impl Sort {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Sort::Seeders => "Seeders",
            Sort::Newest => "Newest",
            Sort::Size => "Size",
        }
    }

    pub(crate) fn next(self) -> Self {
        match self {
            Sort::Seeders => Sort::Newest,
            Sort::Newest => Sort::Size,
            Sort::Size => Sort::Seeders,
        }
    }
}

pub(crate) fn age_label(date: &str, now: i64) -> String {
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

pub(crate) fn parse_date(date: &str) -> Option<i64> {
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

pub(crate) fn count_label(n: u32) -> String {
    if n < 1000 {
        return n.to_string();
    }
    let text = format!("{:.1}", f64::from(n) / 1000.0);
    format!("{}k", text.trim_end_matches(".0"))
}

pub(crate) fn quality_label(resolution: Option<u32>) -> String {
    match resolution {
        Some(2160) => "4K".into(),
        Some(r) => format!("{r}p"),
        None => String::new(),
    }
}

pub(crate) fn decode_key(release: &Release) -> Option<&'static str> {
    use mio_extensions::Codec;
    match release.codec {
        Some(Codec::Av1) => Some("av1"),
        Some(Codec::Hevc) if release.ten_bit => Some("hevc10"),
        _ => None,
    }
}

pub(crate) fn may_stutter(probe: Option<bool>, learned: Option<bool>) -> bool {
    !probe.or(learned).unwrap_or(false)
}

pub(crate) fn chip_fits(res: u8, release: &Release) -> bool {
    match res {
        1 => release.resolution == Some(1080),
        2 => release.resolution == Some(720),
        3 => release.resolution == Some(2160),
        _ => true,
    }
}

pub(crate) fn settle(releases: &[Release], batch: bool, res: u8) -> (bool, u8) {
    let batch = batch || (!releases.is_empty() && releases.iter().all(is_batch));
    let scope: Vec<&Release> = releases.iter().filter(|r| is_batch(r) == batch).collect();
    let res = if res == 1 && !scope.is_empty() && !scope.iter().any(|r| r.resolution == Some(1080))
    {
        0
    } else {
        res
    };
    (batch, res)
}

pub(crate) struct Rows {
    pub(crate) shown: Vec<usize>,
    pub(crate) best: Option<usize>,
    pub(crate) last: Option<usize>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_rows(
    releases: &[Release],
    warns: &[bool],
    batch: bool,
    res: u8,
    dual: bool,
    floor: bool,
    sort: Sort,
    last: Option<(&str, Option<u32>)>,
) -> Rows {
    let mut rows: Vec<usize> = (0..releases.len())
        .filter(|&i| {
            let r = &releases[i];
            is_batch(r) == batch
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
    let best = rows
        .iter()
        .position(|&i| !warns[i] && releases[i].seeders >= SEED_FLOOR)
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

pub(crate) const DECODED: &str = "hw.";

pub(crate) fn load_decoded(
    store: &dyn mio_store::Store,
) -> std::collections::HashMap<String, bool> {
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

pub(crate) fn choice_of(release: &Release) -> Option<String> {
    let group = release.group.as_ref()?;
    Some(format!(
        "{group}|{}",
        release
            .resolution
            .map_or_else(String::new, |r| r.to_string())
    ))
}

pub(crate) struct UpNextPick {
    pub release: Release,
    pub change: bool,
}

pub(crate) fn choose_up_next(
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
    let (batch, res) = settle(releases, false, 1);
    let rows = layout_rows(
        releases,
        &warns,
        batch,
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

pub(crate) fn same_source(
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
