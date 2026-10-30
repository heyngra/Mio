use animeos_anilist::ArtKind;
use animeos_core::batch::Wanted;
use animeos_extensions::{Prefs, Release, SEED_FLOOR, SearchOutcome, SearchRequest, Status, build_query, choose};
use animeos_torrent::Link;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::torrents::Target;
use super::{App, post};
use crate::browser::human_size;
use crate::calendar::days_from_civil;
use crate::input::{Input, Key};
use crate::overlays::{Kind, Toast};
use crate::screen::{Action, Screen};
use crate::{Overlay, PickerSourceData, ReleaseData};

pub(super) const FIND: i32 = 4;

const RESOLUTION: &str = "1080";
const ROW: usize = 5;

const STOP_EPISODE: i32 = 0;
const STOP_BATCH: i32 = 1;
const STOP_1080: i32 = 2;
const STOP_720: i32 = 3;
const STOP_4K: i32 = 4;
const STOP_DUAL: i32 = 5;
const STOP_FLOOR: i32 = 6;
const STOP_SORT: i32 = 7;
const STOP_AUTO: i32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sort {
    Seeders,
    Newest,
    Size,
}

impl Sort {
    fn label(self) -> &'static str {
        match self {
            Sort::Seeders => "Seeders",
            Sort::Newest => "Newest",
            Sort::Size => "Size",
        }
    }

    fn next(self) -> Self {
        match self {
            Sort::Seeders => Sort::Newest,
            Sort::Newest => Sort::Size,
            Sort::Size => Sort::Seeders,
        }
    }
}

pub(super) struct Find {
    show: i64,
    title: String,
    cover: String,
    episode: u32,
    wanted: Wanted,
    auto: bool,
    batch: bool,
    res: u8,
    dual: bool,
    floor: bool,
    sort: Sort,
    token: u64,
    searching: bool,
    waiting: bool,
    offline: bool,
    outcome: SearchOutcome,
    asked: Vec<(String, String)>,
    shown: Vec<usize>,
    selected: usize,
    stop: Option<i32>,
}

fn age_label(date: &str, now: i64) -> String {
    let Some(then) = parse_date(date) else { return String::new() };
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

fn parse_date(date: &str) -> Option<i64> {
    let (day, time) = date.split_once(['T', ' ']).unwrap_or((date, ""));
    let mut parts = day.split('-');
    let (y, m, d) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    let mut clock = time.trim_end_matches('Z').split(['.', '+']).next().unwrap_or("").split(':');
    let mut next = || clock.next().and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let (h, min, s) = (next(), next(), next());
    Some(days_from_civil(y, m, d) * 86_400 + h * 3600 + min * 60 + s)
}

fn count_label(n: u32) -> String {
    if n < 1000 {
        return n.to_string();
    }
    let text = format!("{:.1}", f64::from(n) / 1000.0);
    format!("{}k", text.trim_end_matches(".0"))
}

fn quality_label(resolution: Option<u32>) -> String {
    match resolution {
        Some(2160) => "4K".into(),
        Some(r) => format!("{r}p"),
        None => String::new(),
    }
}

fn decode_key(release: &Release) -> Option<&'static str> {
    use animeos_extensions::Codec;
    match release.codec {
        Some(Codec::Av1) => Some("av1"),
        Some(Codec::Hevc) if release.ten_bit => Some("hevc10"),
        _ => None,
    }
}

impl Find {
    fn scope_matches(&self, r: &Release) -> bool {
        (r.kind.as_deref() == Some("batch")) == self.batch
    }

    fn lay_out(&mut self, warns: &[bool]) {
        let releases = &self.outcome.releases;
        let mut rows: Vec<usize> = (0..releases.len())
            .filter(|&i| {
                let r = &releases[i];
                self.scope_matches(r)
                    && match self.res {
                        1 => r.resolution == Some(1080),
                        2 => r.resolution == Some(720),
                        3 => r.resolution == Some(2160),
                        _ => true,
                    }
                    && (!self.dual || r.tags.iter().any(|t| t.eq_ignore_ascii_case("dual audio")))
                    && (!self.floor || r.seeders >= SEED_FLOOR)
            })
            .collect();
        rows.sort_by(|&a, &b| {
            let (x, y) = (&releases[a], &releases[b]);
            warns[a].cmp(&warns[b]).then_with(|| match self.sort {
                Sort::Seeders => y.seeders.cmp(&x.seeders),
                Sort::Newest => parse_date(&y.date).cmp(&parse_date(&x.date)),
                Sort::Size => y.size.cmp(&x.size),
            })
        });
        if let Some(at) = rows.iter().position(|&i| !warns[i] && releases[i].seeders >= SEED_FLOOR) {
            let best = rows.remove(at);
            rows.insert(0, best);
        }
        self.shown = rows;
        self.selected = self.selected.min(self.shown.len().saturating_sub(1));
    }
}

impl App {
    pub(super) fn has_sources(&self) -> bool {
        self.ext.sources.iter().any(|s| s.enabled && s.status == Status::Ready)
    }

    pub(super) fn enabled_source_names(&self) -> Vec<String> {
        self.ext
            .sources
            .iter()
            .filter(|s| s.enabled && s.status == Status::Ready)
            .map(|s| s.name.clone())
            .collect()
    }

    pub(super) fn find_next_missing(&self, index: usize) -> Option<(i64, u32)> {
        let series = self.library.series.get(index)?;
        let state = self.series.as_ref()?;
        let show = self.meta.series(series)?;
        let number_of = |e: &animeos_core::library::Episode| e.parsed.episode.as_ref().map(|n| n.number);
        let local: Vec<u32> = series.episodes.iter().filter_map(number_of).collect();
        let watched = series
            .episodes
            .iter()
            .zip(&state.states)
            .filter(|(_, s)| **s == animeos_core::resume::ResumeState::Watched)
            .filter_map(|(e, _)| number_of(e))
            .max()
            .unwrap_or(0);
        let count = show.episodes.or(show.next_episode.map(|n| n.saturating_sub(1))).unwrap_or(u32::MAX);
        let mut next = watched + 1;
        while local.contains(&next) && next < count {
            next += 1;
        }
        Some((show.id, next.min(count.max(1))))
    }

    fn decode_known(&self, key: &str) -> Option<bool> {
        self.store.setting(&format!("hw.{key}")).ok().flatten().map(|v| v == "1")
    }

    pub(super) fn learn_decoding(&mut self) {
        let Some((key, hardware)) = self.player.decode_report() else { return };
        if self.decode_known(&key) == Some(hardware) {
            return;
        }
        let _ = self.store.set_setting(&format!("hw.{key}"), if hardware { "1" } else { "0" });
    }

    fn release_warn(&self, release: &Release) -> bool {
        release.hard_to_decode && decode_key(release).is_none_or(|key| self.decode_known(key) != Some(true))
    }

    fn auto_key(show: i64) -> String {
        format!("find.auto.{show}")
    }

    fn last_key(show: i64) -> String {
        format!("find.last.{show}")
    }

    fn auto_on(&self, show: i64) -> bool {
        self.store.setting(&Self::auto_key(show)).ok().flatten().is_some_and(|v| v == "1")
    }

    fn last_choice(&self, show: i64) -> Option<(String, Option<u32>)> {
        let text = self.store.setting(&Self::last_key(show)).ok().flatten()?;
        let (group, res) = text.rsplit_once('|')?;
        Some((group.to_owned(), res.parse().ok()))
    }

    pub(super) fn open_find(&mut self, show: i64, episode: u32, auto: bool) {
        if self.ignore_input {
            return;
        }
        if !self.has_sources() {
            self.open_extensions_settings();
            return;
        }
        let Some(info) = self.meta.full(show) else { return };
        let (title, cover) = (info.title().to_owned(), info.cover.clone());
        let waiting = !info.full;
        let auto = auto && self.auto_on(show);
        let offline = cfg!(target_os = "linux") && matches!(self.status_info().link, crate::status::Link::Offline);
        self.find_cancel();
        let token = self.find_token();
        self.find = Some(Find {
            show,
            title,
            cover,
            episode,
            wanted: Wanted { episode, ..Wanted::default() },
            auto,
            batch: false,
            res: 1,
            dual: false,
            floor: false,
            sort: Sort::Seeders,
            token,
            searching: false,
            waiting,
            offline,
            outcome: SearchOutcome::default(),
            asked: Vec::new(),
            shown: Vec::new(),
            selected: 0,
            stop: None,
        });
        if !auto && let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(FIND);
        }
        if auto {
            self.push_toast(Toast::new(Kind::Info, "magnet", "Opening torrent").key("torrent-open"));
        }
        if !offline && !waiting {
            self.find_search();
        }
        self.sync_find();
    }

    pub(super) fn find_show_arrived(&mut self, id: i64) {
        let Some(find) = &mut self.find else { return };
        if find.show != id || !find.waiting || !self.meta.by_id(id).is_some_and(|s| s.full) {
            return;
        }
        find.waiting = false;
        if !find.offline {
            self.find_search();
        }
        self.sync_find();
    }

    fn find_token(&mut self) -> u64 {
        self.find_tokens += 1;
        self.find_tokens
    }

    fn find_cancel(&mut self) {
        self.find_token();
    }

    fn find_search(&mut self) {
        let Some(find) = &self.find else { return };
        let (show, episode) = (find.show, find.episode);
        let Some(info) = self.meta.by_id(show) else { return };
        let query = build_query(info, Some(episode), RESOLUTION);
        let wanted = Wanted {
            episode,
            absolute: query.absolute_episode.filter(|a| *a != episode),
            season: query.season,
            episode_count: query.episode_count,
        };
        let request = SearchRequest {
            movie: info.is_movie(),
            batch: true,
            query: Some(query),
            prefs: Prefs { resolution: RESOLUTION.into(), seed_floor: SEED_FLOOR },
        };
        let asked: Vec<(String, String)> = self
            .ext
            .sources
            .iter()
            .filter(|s| s.enabled && s.status == Status::Ready)
            .map(|s| (s.id.clone(), s.name.clone()))
            .collect();
        let token = self.find_token();
        if let Some(find) = &mut self.find {
            find.token = token;
            find.wanted = wanted;
            find.searching = true;
            find.asked = asked;
            find.outcome = SearchOutcome::default();
        }
        self.ext.engine.search_live(
            request,
            move |outcome| post(move |app| app.find_update(token, outcome, false)),
            move |outcome| post(move |app| app.find_update(token, outcome, true)),
        );
    }

    fn find_update(&mut self, token: u64, outcome: SearchOutcome, done: bool) {
        let warns: Vec<bool> = outcome.releases.iter().map(|r| self.release_warn(r)).collect();
        let Some(find) = &mut self.find else { return };
        if find.token != token {
            return;
        }
        find.outcome = outcome;
        find.searching = !done;
        if done {
            let answered: Vec<String> = find
                .asked
                .iter()
                .filter(|(id, _)| find.outcome.answered.contains(id))
                .map(|(_, name)| name.clone())
                .collect();
            if !answered.is_empty() {
                self.find_answered.insert(find.show, answered);
            }
        }
        find.lay_out(&warns);
        if find.auto && done {
            self.find_auto_play();
            return;
        }
        if self.sheet() == FIND {
            self.sync_find();
        }
    }

    fn find_auto_play(&mut self) {
        let Some(find) = &self.find else { return };
        let last = self.last_choice(find.show);
        let releases: Vec<Release> =
            find.outcome.releases.iter().filter(|r| find.scope_matches(r)).cloned().collect();
        let picked = choose(&releases, last.as_ref().map(|(g, r)| (g.as_str(), *r)), |r| self.release_warn(r));
        match picked.and_then(|i| releases.get(i)) {
            Some(release) => {
                let release = release.clone();
                self.find_play_release(&release);
            }
            None => {
                if let Some(find) = &mut self.find {
                    find.auto = false;
                    if let Some(ui) = self.ui() {
                        ui.global::<Overlay>().set_open(FIND);
                    }
                }
                self.sync_find();
            }
        }
    }

    fn find_play(&mut self, row: usize) {
        let release = self
            .find
            .as_ref()
            .and_then(|f| f.shown.get(row).and_then(|&i| f.outcome.releases.get(i)))
            .cloned();
        if let Some(release) = release {
            self.find_play_release(&release);
        }
    }

    fn find_play_release(&mut self, release: &Release) {
        let Some(find) = &self.find else { return };
        let Some(link) = Link::from_release(&release.link, &release.hash) else {
            self.push_toast(Toast::new(Kind::Warn, "magnet", "Could not open this torrent"));
            return;
        };
        let target = Target { show: find.show, title: find.title.clone(), wanted: find.wanted };
        let (show, resolution) = (find.show, release.resolution);
        if let Some(group) = &release.group {
            let text = format!("{group}|{}", resolution.map_or_else(String::new, |r| r.to_string()));
            let _ = self.store.set_setting(&Self::last_key(show), &text);
        }
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(0);
        }
        self.find = None;
        self.find_cancel();
        self.torrent_open_for(link, target);
        self.sync_overlays();
    }

    pub(super) fn find_closed(&mut self) {
        self.find_cancel();
        self.find = None;
    }

    pub(super) fn find_wifi(&mut self) {
        self.find_closed();
        self.close_sheet();
        self.open_wifi();
    }

    pub(super) fn find_set_scope(&mut self, batch: bool) {
        if let Some(find) = &mut self.find {
            find.batch = batch;
            find.selected = 0;
        }
        self.find_relayout();
    }

    pub(super) fn find_set_res(&mut self, res: u8) {
        if let Some(find) = &mut self.find {
            find.res = if find.res == res { 0 } else { res };
            find.selected = 0;
        }
        self.find_relayout();
    }

    pub(super) fn find_toggle_dual(&mut self) {
        if let Some(find) = &mut self.find {
            find.dual = !find.dual;
            find.selected = 0;
        }
        self.find_relayout();
    }

    pub(super) fn find_toggle_floor(&mut self) {
        if let Some(find) = &mut self.find {
            find.floor = !find.floor;
            find.selected = 0;
        }
        self.find_relayout();
    }

    pub(super) fn find_cycle_sort(&mut self) {
        if let Some(find) = &mut self.find {
            find.sort = find.sort.next();
            find.selected = 0;
        }
        self.find_relayout();
    }

    pub(super) fn find_toggle_auto(&mut self) {
        let Some(show) = self.find.as_ref().map(|f| f.show) else { return };
        let on = !self.auto_on(show);
        if let Err(e) = self.store.set_setting(&Self::auto_key(show), if on { "1" } else { "0" }) {
            eprintln!("animeos: cannot save the auto-pick choice: {e:#}");
        }
        self.sync_find();
    }

    pub(super) fn find_retry(&mut self) {
        let Some(find) = &self.find else { return };
        if find.offline || find.waiting {
            return;
        }
        self.find_search();
        self.sync_find();
    }

    fn find_relayout(&mut self) {
        let warns: Vec<bool> = self
            .find
            .as_ref()
            .map(|f| f.outcome.releases.iter().map(|r| self.release_warn(r)).collect())
            .unwrap_or_default();
        if let Some(find) = &mut self.find {
            find.lay_out(&warns);
        }
        self.sync_find();
    }

    pub(super) fn find_select(&mut self, row: usize) {
        if let Some(find) = &mut self.find {
            find.selected = row.min(find.shown.len().saturating_sub(1));
            find.stop = None;
        }
        self.sync_find();
    }

    pub(super) fn find_play_selected(&mut self) {
        let row = self.find.as_ref().map_or(0, |f| f.selected);
        self.find_play(row);
    }

    fn find_stop_activate(&mut self, stop: i32) {
        match stop {
            STOP_EPISODE => self.find_set_scope(false),
            STOP_BATCH => self.find_set_scope(true),
            STOP_1080 => self.find_set_res(1),
            STOP_720 => self.find_set_res(2),
            STOP_4K => self.find_set_res(3),
            STOP_DUAL => self.find_toggle_dual(),
            STOP_FLOOR => self.find_toggle_floor(),
            STOP_SORT => self.find_cycle_sort(),
            STOP_AUTO => self.find_toggle_auto(),
            _ => {}
        }
    }

    pub(super) fn input_find(&mut self, input: Input) -> bool {
        let Some(find) = &mut self.find else {
            self.close_sheet();
            return true;
        };
        let (rows, state) = (find.shown.len(), self.find_state());
        let find = self.find.as_mut().expect("checked above");
        match (find.stop, input.key) {
            (_, Key::Escape | Key::Backspace) => self.close_sheet(),
            (None, Key::Up) if find.selected == 0 => find.stop = Some(STOP_1080),
            (None, Key::Up) => find.selected -= 1,
            (None, Key::Down) => find.selected = (find.selected + 1).min(rows.saturating_sub(1)),
            (None, Key::PageUp) => find.selected = find.selected.saturating_sub(ROW),
            (None, Key::PageDown) => find.selected = (find.selected + ROW).min(rows.saturating_sub(1)),
            (None, Key::Home) => find.selected = 0,
            (None, Key::End) => find.selected = rows.saturating_sub(1),
            (None, Key::Enter | Key::Space) => match state {
                0 => self.find_play_selected(),
                2 => self.find_wifi(),
                _ => self.find_retry(),
            },
            (Some(stop), Key::Left) => find.stop = Some((stop - 1).max(0)),
            (Some(stop), Key::Right) => find.stop = Some((stop + 1).min(STOP_AUTO)),
            (Some(_), Key::Down) => find.stop = None,
            (Some(stop), Key::Enter | Key::Space) => self.find_stop_activate(stop),
            _ => {}
        }
        if self.sheet() == FIND {
            self.sync_find();
        }
        true
    }

    fn find_state(&self) -> i32 {
        let Some(find) = &self.find else { return 0 };
        let failed = find.outcome.failures.len();
        let all_failed = !find.searching && !find.asked.is_empty() && failed >= find.asked.len() && find.outcome.releases.is_empty();
        if find.offline || all_failed {
            2
        } else if !find.searching && !find.waiting && find.shown.is_empty() {
            1
        } else {
            0
        }
    }

    pub(super) fn sync_find(&mut self) {
        let Some(ui) = self.ui() else { return };
        let Some(find) = &self.find else { return };
        let state = self.find_state();
        let now = animeos_anilist::now();
        let names = |r: &Release| {
            r.sources
                .first()
                .map(|id| find.asked.iter().find(|(i, _)| i == id).map_or(id.clone(), |(_, n)| n.clone()))
                .unwrap_or_default()
        };
        let rows: Vec<ReleaseData> = find
            .shown
            .iter()
            .enumerate()
            .filter_map(|(row, &i)| {
                let r = find.outcome.releases.get(i)?;
                let warn = self.release_warn(r);
                Some(ReleaseData {
                    group: r.group.clone().unwrap_or_else(|| names(r)).into(),
                    name: r.title.clone().into(),
                    tags: ModelRc::new(VecModel::from(
                        r.tags
                            .iter()
                            .take(if row == 0 || warn { 2 } else { 3 })
                            .map(|t| SharedString::from(t.as_str()))
                            .collect::<Vec<_>>(),
                    )),
                    quality: quality_label(r.resolution).into(),
                    size: human_size(r.size).into(),
                    seeds: count_label(r.seeders).into(),
                    peers: count_label(r.leechers).into(),
                    age: age_label(&r.date, now).into(),
                    source: names(r).into(),
                    best: row == 0 && !warn && r.seeders >= SEED_FLOOR,
                    warn,
                })
            })
            .collect();
        let in_scope = find.outcome.releases.iter().filter(|r| find.scope_matches(r)).count();
        let n = find.asked.len();
        let extensions = if n == 1 { "1 extension".to_owned() } else { format!("{n} extensions") };
        let summary = if state == 2 {
            "No internet connection".to_owned()
        } else if find.searching || find.waiting {
            match in_scope {
                0 => format!("Searching {extensions}"),
                1 => format!("Searching {extensions} · 1 release"),
                m => format!("Searching {extensions} · {m} releases"),
            }
        } else {
            match in_scope {
                0 => format!("{extensions} searched · no releases"),
                1 => format!("{extensions} searched · 1 release"),
                m => format!("{extensions} searched · {m} releases"),
            }
        };
        let (empty_title, empty_hint) = if state == 2 {
            ("You're offline".to_owned(), "Connect to Wi-Fi to search for torrents".to_owned())
        } else {
            let what = if find.batch { "batches".to_owned() } else { format!("episode {}", find.episode) };
            let mut tries: Vec<&str> = Vec::new();
            if !find.batch {
                tries.push("Batch");
            }
            if find.res != 0 {
                tries.push("another resolution");
            }
            let floor = format!("turn off Hide fewer than {SEED_FLOOR} seeds");
            if find.floor {
                tries.push(&floor);
            }
            let hint = match tries.as_slice() {
                [] => String::new(),
                [one] => format!("Try {one}"),
                [a, b] => format!("Try {a} or {b}"),
                [a, b, c] => format!("Try {a}, {b}, or {c}"),
                _ => String::new(),
            };
            (format!("No releases for {what}"), hint)
        };
        let sources: Vec<PickerSourceData> = find
            .asked
            .iter()
            .map(|(id, name)| {
                let failed = find.outcome.failures.iter().any(|f| &f.source == id);
                PickerSourceData {
                    name: name.as_str().into(),
                    note: if failed { "· couldn't be reached" } else { "· no results" }.into(),
                    failed,
                }
            })
            .collect();
        let play = find
            .shown
            .get(find.selected)
            .and_then(|&i| find.outcome.releases.get(i))
            .map_or_else(
                || "Play".to_owned(),
                |r| {
                    let group = r.group.clone().unwrap_or_else(|| names(r));
                    let quality = quality_label(r.resolution);
                    [group, quality].iter().filter(|s| !s.is_empty()).fold("Play".to_owned(), |a, s| format!("{a} {s}"))
                },
            );
        let cover = self.meta.image(&find.cover, ArtKind::Cover);
        let g = ui.global::<Overlay>();
        g.set_picker_title(format!("{} · Episode {}", find.title, find.episode).into());
        g.set_picker_art(cover);
        g.set_picker_summary(summary.into());
        g.set_releases(ModelRc::new(VecModel::from(rows)));
        g.set_picker_play(play.into());
        g.set_picker_free(self.ram_free_text().into());
        g.set_picker_state(state);
        g.set_picker_scope(i32::from(find.batch));
        g.set_picker_scope_label(format!("Episode {}", find.episode).into());
        g.set_picker_res(i32::from(find.res));
        g.set_picker_dual(find.dual);
        g.set_picker_floor(find.floor);
        g.set_picker_floor_label(format!("Hide fewer than {SEED_FLOOR} seeds").into());
        g.set_picker_sort(find.sort.label().into());
        g.set_picker_auto(self.auto_on(find.show));
        g.set_picker_selected(find.selected as i32);
        g.set_picker_stop(find.stop.unwrap_or(-1));
        g.set_picker_empty_title(empty_title.into());
        g.set_picker_empty_hint(empty_hint.into());
        g.set_picker_sources(ModelRc::new(VecModel::from(sources)));
    }

    pub(super) fn open_extensions_settings(&mut self) {
        self.handle(Action::OpenSettings);
        let at = crate::settings::Category::ALL
            .iter()
            .position(|c| *c == crate::settings::Category::Extensions)
            .unwrap_or(0);
        self.settings.select_category(at);
        self.settings.in_page = true;
        self.screen = Screen::Settings;
        self.show_screen();
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    use super::with_app;
    let g = ui.global::<Overlay>();
    g.on_release_picked(|i| {
        with_app(|a| {
            a.find_select(i as usize);
            a.find_play_selected();
        });
    });
    g.on_play_selected(|| {
        with_app(App::find_play_selected);
    });
    g.on_auto_pick(|| {
        with_app(App::find_toggle_auto);
    });
    g.on_picker_scope_set(|i| {
        with_app(|a| a.find_set_scope(i == 1));
    });
    g.on_picker_res_set(|i| {
        with_app(|a| a.find_set_res(i as u8));
    });
    g.on_picker_dual_toggle(|| {
        with_app(App::find_toggle_dual);
    });
    g.on_picker_floor_toggle(|| {
        with_app(App::find_toggle_floor);
    });
    g.on_picker_sort_cycle(|| {
        with_app(App::find_cycle_sort);
    });
    g.on_picker_retry(|_| {
        with_app(App::find_retry);
    });
    g.on_picker_wifi(|| {
        with_app(App::find_wifi);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(group: &str, resolution: u32, seeders: u32) -> Release {
        Release {
            title: format!("[{group}] Show - 06 ({resolution}p)"),
            link: String::new(),
            hash: String::new(),
            seeders,
            leechers: 0,
            downloads: 0,
            size: 1 << 30,
            date: String::new(),
            accuracy: animeos_extensions::Accuracy::High,
            kind: None,
            sources: Vec::new(),
            group: Some(group.into()),
            resolution: Some(resolution),
            codec: None,
            ten_bit: false,
            tags: Vec::new(),
            hard_to_decode: false,
            best: false,
        }
    }

    #[test]
    fn auto_pick_prefers_last_group_and_resolution() {
        let mut list = vec![release("A", 1080, 900), release("B", 1080, 300), release("B", 720, 700)];
        list[0].best = true;
        assert_eq!(choose(&list, Some(("b", Some(1080))), |_| false), Some(1));
        assert_eq!(choose(&list, Some(("b", Some(480))), |_| false), Some(0));
        assert_eq!(choose(&list, None, |_| false), Some(0));
    }

    #[test]
    fn auto_pick_skips_what_may_stutter_and_what_has_no_seeds() {
        let mut list = vec![release("A", 1080, 900), release("B", 1080, 2), release("C", 1080, 50)];
        list[0].best = true;
        let warn = |r: &Release| r.group.as_deref() == Some("A");
        assert_eq!(choose(&list, None, warn), Some(2));
        assert_eq!(choose(&list, None, |_| true), None);
        let thin = vec![release("D", 1080, 1)];
        assert_eq!(choose(&thin, None, |_| false), Some(0));
    }

    #[test]
    fn dates_and_counts_read_short() {
        assert_eq!(parse_date("2024-01-02T03:04:05.000Z"), Some(1_704_164_645));
        assert_eq!(age_label("2024-01-02T03:04:05.000Z", 1_704_164_645 + 2 * 3600 + 5), "2 h");
        assert_eq!(age_label("", 5), "");
        assert_eq!(count_label(2100), "2.1k");
        assert_eq!(count_label(2000), "2k");
        assert_eq!(count_label(96), "96");
        assert_eq!(quality_label(Some(2160)), "4K");
    }
}
