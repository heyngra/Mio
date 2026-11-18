use std::time::Duration;

use mio_accounts::{
    Change, Decision, Entry, Job, Kind, ListStatus, Outcome, Provider, Queue, Writer, decide, now,
    run,
};
use mio_anilist::Show;
use mio_anilist::pace::Priority;

use super::accountsui::Paced;
use super::{App, with_app};
use crate::overlays::{Kind as ToastKind, Toast};
use crate::screen::{Action, Screen};

const RETRY_FLOOR: u64 = 1;
const UNSURE_LAST_SECONDS: f64 = 5.0;
const PLAYED_BEFORE_MARK: f64 = 15.0;
const UNDO_HOLD: u64 = 20;
const UNDO_SHOWN_HOLD: u64 = 12;
const UNDO_TOAST: Duration = Duration::from_secs(10);

pub(super) fn played_needed(duration: f64) -> f64 {
    PLAYED_BEFORE_MARK.min(duration / 2.0)
}

#[derive(Debug, Clone)]
pub(super) struct Ask {
    show: i64,
    mal: Option<i64>,
    title: String,
    episodes: Option<u32>,
    changes: Vec<(Provider, Change, Option<ListStatus>)>,
    shown: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Undo {
    show: i64,
    mal: Option<i64>,
    episode: u32,
    title: String,
    before: Vec<UndoEntry>,
    played: Vec<mio_core::media::MediaKey>,
    shown: bool,
}

#[derive(Debug, Clone)]
struct UndoEntry {
    provider: Provider,
    was: Option<Entry>,
    wrote: Vec<(ListStatus, u32)>,
    replaced: Vec<Job>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Played {
    pub show: i64,
    pub episode: u32,
    pub total: Option<u32>,
    pub mal: Option<i64>,
    pub title: String,
}

pub(super) fn today() -> String {
    let day = crate::calendar::day_of(mio_util::time::unix_now(), crate::calendar::local_offset());
    let (y, m, d) = crate::calendar::civil(day);
    format!("{y:04}-{m:02}-{d:02}")
}

fn blank(show: i64, mal: Option<i64>, title: &str, episodes: Option<u32>) -> Entry {
    Entry {
        media: show,
        mal,
        status: ListStatus::Watching,
        progress: 0,
        episodes,
        score_raw: 0.0,
        repeat: 0,
        started: None,
        finished: None,
        notes: String::new(),
        private: false,
        hidden: false,
        adult: false,
        updated_at: now(),
        created_at: None,
        title: title.to_string(),
        title_english: String::new(),
        title_native: String::new(),
        cover: String::new(),
        format: None,
    }
}

fn known_total(show: &Show) -> Option<u32> {
    show.episodes
        .filter(|n| *n > 0)
        .or_else(|| show.next_episode.map(|n| n.saturating_sub(1)))
}

pub(super) fn season_neighbour<'a>(show: &'a Show, relation: &str) -> Option<&'a Show> {
    show.related
        .iter()
        .find(|r| {
            r.relation == relation && matches!(r.show.format.as_str(), "TV" | "TV_SHORT" | "ONA")
        })
        .map(|r| &r.show)
}

pub(super) fn map_episode<'a>(
    lookup: impl Fn(i64) -> Option<&'a Show>,
    show: i64,
    number: u32,
    season: Option<u32>,
) -> Option<(i64, u32)> {
    let first = lookup(show)?;
    let total = known_total(first)?;
    if number <= total {
        return Some((show, number));
    }
    if let Some((episode, _)) = first
        .episode_info
        .iter()
        .find(|(e, i)| i.absolute_number == Some(number) && **e <= total)
    {
        return Some((show, *episode));
    }
    let mut base = 0;
    let mut index = 1;
    let mut cursor = first;
    for _ in 0..16 {
        let Some(prequel) = season_neighbour(cursor, "PREQUEL") else {
            break;
        };
        cursor = lookup(prequel.id)?;
        base += known_total(cursor)?;
        index += 1;
    }
    let last = season.unwrap_or(index).max(index);
    let mut id = show;
    let mut left = number.checked_sub(base).filter(|n| *n > 0)?;
    for _ in 0..16 {
        let entry = lookup(id)?;
        let total = known_total(entry)?;
        if left <= total {
            return Some((id, left));
        }
        if index >= last {
            return None;
        }
        left -= total;
        index += 1;
        id = season_neighbour(entry, "SEQUEL")?.id;
    }
    None
}

pub(super) fn list_key(
    meta: &crate::meta::Meta,
    series: &mio_core::library::Series,
    episode: &mio_core::library::Episode,
) -> Option<(i64, u32)> {
    let (show, number) = meta.episode_key(series, episode)?.parse_al()?;
    map_episode(|id| meta.full(id), show, number, episode.parsed.season)
}

impl App {
    pub(super) fn key_on_list(
        &self,
        key: &mio_core::media::MediaKey,
        series: Option<usize>,
    ) -> Option<(i64, u32)> {
        if let Some(found) = key.parse_al() {
            return Some(found);
        }
        let series = self.library.series.get(series?)?;
        let episode = series.episodes.iter().find(|e| e.file.is_key(key))?;
        list_key(&self.meta.data, series, episode)
    }

    pub(super) fn key_for_write(
        &self,
        key: &mio_core::media::MediaKey,
        series: Option<usize>,
    ) -> Option<(i64, u32)> {
        let found = self.key_on_list(key, series);
        if found.is_none() {
            eprintln!(
                "accounts: not sure which list entry {} is, writing nothing",
                key.0
            );
        }
        found
    }

    pub(super) fn played_now(&self) -> Option<Played> {
        let playing = self.live.playing.as_ref()?;
        let (show, episode) = self.key_on_list(&playing.key, playing.series)?;
        let meta = self.meta.data.by_id(show);
        Some(Played {
            show,
            episode,
            total: meta.and_then(|s| s.episodes),
            mal: meta.and_then(|s| s.id_mal),
            title: meta.map_or_else(|| playing.title.clone(), |s| s.title().to_string()),
        })
    }

    pub(super) fn watched_point(&mut self, position: f64, duration: f64) {
        let Some(playing) = self.live.playing.as_mut() else {
            return;
        };
        if !playing.chain_asked {
            playing.chain_asked = true;
            let (key, series) = (playing.key.clone(), playing.series);
            let _ = self.key_on_list(&key, series);
        }
        let Some(playing) = self.live.playing.as_mut() else {
            return;
        };
        if playing.listed || duration <= 0.0 {
            return;
        }
        let share = f64::from(self.prefs.mark_watched) / 100.0;
        let ending = mio_core::chapters::ending(&self.view.skips)
            .map(|c| c.start)
            .filter(|s| *s > duration * 0.5);
        let runs = self.player.runs();
        let need = played_needed(duration);
        let reached = mio_core::resume::played_to(&runs, duration * share, need)
            || ending.is_some_and(|start| mio_core::resume::played_to(&runs, start, need));
        if !reached {
            return;
        }
        if self.prefs.private_mode {
            playing.listed = true;
            return;
        }
        match self.played_now() {
            Some(played) => {
                if let Some(playing) = self.live.playing.as_mut() {
                    playing.listed = true;
                }
                self.list_played(played, true);
            }
            None if position >= duration - UNSURE_LAST_SECONDS => {
                if let Some(playing) = self.live.playing.as_mut() {
                    playing.listed = true;
                    let (key, series) = (playing.key.clone(), playing.series);
                    let _ = self.key_for_write(&key, series);
                }
            }
            None => {}
        }
    }

    pub(super) fn list_played(&mut self, played: Played, auto: bool) {
        let mut asks = Vec::new();
        let mut before = Vec::new();
        let day = today();
        for provider in self
            .list_accounts()
            .into_iter()
            .filter(|p| *p != Provider::Anilist || played.show > 0)
        {
            let cached = self
                .accounts
                .lists
                .get(&provider)
                .and_then(|l| l.get(played.show))
                .cloned();
            let decision = decide(cached.as_ref(), played.episode, played.total, &day);
            let label = match &decision {
                Decision::Nothing => "nothing",
                Decision::Write(_) => "write",
                Decision::Ask(_) => "ask",
            };
            eprintln!(
                "accounts: {} episode {} of {}: {label}",
                provider.slug(),
                played.episode,
                played.show
            );
            match decision {
                Decision::Nothing => {}
                Decision::Write(change) => {
                    let replaced = self
                        .accounts
                        .queue
                        .jobs
                        .iter()
                        .filter(|j| {
                            j.provider == provider
                                && j.media == played.show
                                && matches!(j.kind, Kind::Watched { .. })
                        })
                        .cloned()
                        .collect();
                    let was = cached.clone();
                    let wrote = self.cache_change(provider, &played, cached, &change);
                    before.push(UndoEntry {
                        provider,
                        was,
                        wrote: wrote.into_iter().collect(),
                        replaced,
                    });
                    self.queue_job_at(
                        provider,
                        played.show,
                        played.mal,
                        Kind::Watched {
                            episode: played.episode,
                            total: played.total,
                        },
                        if auto { now() + UNDO_HOLD } else { 0 },
                    );
                }
                Decision::Ask(change) => asks.push((provider, change, cached.map(|e| e.status))),
            }
        }
        if auto && !before.is_empty() {
            self.hold_undo(&played, before);
        }
        if asks.is_empty() {
            self.lists_touched();
            return;
        }
        self.accounts.ask = Some(Ask {
            show: played.show,
            mal: played.mal,
            title: played.title.clone(),
            episodes: played.total,
            changes: asks,
            shown: false,
        });
        self.show_ask();
        self.lists_touched();
    }

    fn hold_undo(&mut self, played: &Played, before: Vec<UndoEntry>) {
        let key = self.live.playing.as_ref().map(|p| p.key.clone());
        let (before, mut keys) = match self.accounts.undo.take() {
            Some(undo) if undo.show == played.show && !undo.shown => {
                let mut merged = undo.before;
                for entry in before {
                    match merged.iter_mut().find(|m| m.provider == entry.provider) {
                        Some(old) => old.wrote.extend(entry.wrote),
                        None => merged.push(entry),
                    }
                }
                (merged, undo.played)
            }
            _ => (before, Vec::new()),
        };
        if let Some(key) = key
            && !keys.contains(&key)
        {
            keys.push(key);
        }
        self.accounts.undo = Some(Undo {
            show: played.show,
            mal: played.mal,
            episode: played.episode,
            title: played.title.clone(),
            before,
            played: keys,
            shown: false,
        });
        self.show_undo();
    }

    pub(super) fn show_undo(&mut self) {
        if self.screen == Screen::Player {
            return;
        }
        let Some(undo) = self.accounts.undo.as_mut().filter(|u| !u.shown) else {
            return;
        };
        undo.shown = true;
        let (show, title) = (
            undo.show,
            format!("Episode {} marked watched", undo.episode),
        );
        let body = undo.title.clone();
        let at = now();
        let until = at + UNDO_SHOWN_HOLD;
        for job in &mut self.accounts.queue.jobs {
            if job.media == show && matches!(job.kind, Kind::Watched { .. }) && job.next_at > at {
                job.next_at = until;
            }
        }
        self.save_queue();
        self.drain_queue();
        let mut toast = Toast::new(ToastKind::Info, "check", title)
            .action("Undo", Action::ListUndo)
            .lasting(UNDO_TOAST)
            .key("list-undo");
        if !body.is_empty() {
            toast = toast.body(body);
        }
        self.push_toast(toast);
    }

    pub(super) fn list_undo(&mut self) {
        let Some(undo) = self.accounts.undo.take() else {
            return;
        };
        eprintln!(
            "accounts: undoing episode {} of {}",
            undo.episode, undo.show
        );
        for entry in undo.before {
            let provider = entry.provider;
            self.accounts.queue.jobs.retain(|j| {
                !(j.provider == provider
                    && j.media == undo.show
                    && matches!(j.kind, Kind::Watched { .. }))
            });
            for job in entry.replaced {
                self.accounts.queue.push(job);
            }
            if let Some(list) = self.accounts.lists.get_mut(&provider) {
                match &entry.was {
                    Some(was) => match list.entries.iter_mut().find(|e| e.media == undo.show) {
                        Some(slot) => *slot = was.clone(),
                        None => list.entries.push(was.clone()),
                    },
                    None => list.entries.retain(|e| e.media != undo.show),
                }
                if let Err(e) = list.save(&*self.store) {
                    eprintln!("accounts: saving the list failed: {e:#}");
                }
            }
            if entry.wrote.is_empty() {
                continue;
            }
            let mal = entry.was.as_ref().and_then(|e| e.mal).or(undo.mal);
            let kind = Kind::Revert {
                before: entry.was.map(Box::new),
                wrote: entry.wrote,
            };
            self.queue_job(provider, undo.show, mal, kind);
        }
        self.save_queue();
        self.drain_queue();
        self.unmark_played(&undo.played);
        self.lists_touched();
    }

    fn unmark_played(&mut self, keys: &[mio_core::media::MediaKey]) {
        for key in keys {
            let Ok(Some(mut record)) = self.store.watch(key) else {
                continue;
            };
            if record.duration <= 0.0
                || record.position < mio_core::resume::watched_from(record.duration)
            {
                continue;
            }
            record.position =
                mio_core::resume::saved_position(record.duration, record.duration, false);
            record.updated_at = mio_util::time::unix_now();
            self.persisted("progress", self.store.save_watch(&record));
        }
        if !keys.is_empty() {
            self.refresh_after_playback();
        }
    }

    pub(super) fn show_ask(&mut self) {
        if self.screen == Screen::Player {
            return;
        }
        let Some(ask) = self.accounts.ask.as_mut().filter(|a| !a.shown) else {
            return;
        };
        ask.shown = true;
        let was = ask.changes[0].2.map_or("", ListStatus::label);
        let body = format!("{}, {was}", ask.title);
        eprintln!("accounts: asking to move {} to Watching", ask.show);
        self.push_toast(
            Toast::new(ToastKind::Info, "list-plus", "Move to Watching?")
                .body(body)
                .action("Yes", Action::ListMove)
                .dismiss_label("No"),
        );
    }

    pub(super) fn list_move(&mut self) {
        let Some(ask) = self.accounts.ask.take() else {
            return;
        };
        let played = Played {
            show: ask.show,
            episode: 0,
            total: ask.episodes,
            mal: ask.mal,
            title: ask.title,
        };
        for (provider, change, seen) in ask.changes {
            let cached = self
                .accounts
                .lists
                .get(&provider)
                .and_then(|l| l.get(played.show))
                .cloned();
            let mut shown = change.clone();
            if let (Some(entry), Some(progress)) = (&cached, shown.progress) {
                shown.progress = Some(progress.max(entry.progress));
            }
            self.cache_change(provider, &played, cached, &shown);
            self.queue_job(
                provider,
                played.show,
                played.mal,
                Kind::Edit {
                    change,
                    seen,
                    raise_only: true,
                },
            );
        }
        self.lists_touched();
    }

    pub(super) fn list_edit(
        &mut self,
        provider: Provider,
        show: i64,
        mal: Option<i64>,
        change: Change,
    ) {
        let cached = self
            .accounts
            .lists
            .get(&provider)
            .and_then(|l| l.get(show))
            .cloned();
        let seen = cached.as_ref().map(|e| e.status);
        let title = cached
            .as_ref()
            .map(super::listhome::list_title)
            .unwrap_or_default();
        let played = Played {
            show,
            episode: 0,
            total: cached.as_ref().and_then(|e| e.episodes),
            mal,
            title,
        };
        self.cache_change(provider, &played, cached, &change);
        self.queue_job(
            provider,
            show,
            mal,
            Kind::Edit {
                change,
                seen,
                raise_only: false,
            },
        );
        self.lists_touched();
    }

    pub(super) fn list_remove(&mut self, provider: Provider, show: i64, mal: Option<i64>) {
        if let Some(list) = self.accounts.lists.get_mut(&provider) {
            list.entries.retain(|e| e.media != show);
            let _ = list.save(&*self.store);
        }
        self.queue_job(provider, show, mal, Kind::Remove);
        self.lists_touched();
    }

    pub(super) fn list_favourite(&mut self, show: i64, on: bool) {
        if self.list_accounts().contains(&Provider::Anilist) {
            self.accounts.favourites.insert(show, on);
            self.queue_job(Provider::Anilist, show, None, Kind::Favourite { on });
        }
    }

    fn cache_change(
        &mut self,
        provider: Provider,
        played: &Played,
        cached: Option<Entry>,
        change: &Change,
    ) -> Option<(ListStatus, u32)> {
        let Some(list) = self.accounts.lists.get_mut(&provider) else {
            return None;
        };
        let mut entry =
            cached.unwrap_or_else(|| blank(played.show, played.mal, &played.title, played.total));
        change.apply(&mut entry);
        entry.updated_at = now();
        let wrote = (entry.status, entry.progress);
        match list.entries.iter_mut().find(|e| e.media == entry.media) {
            Some(slot) => *slot = entry,
            None => list.entries.push(entry),
        }
        if let Err(e) = list.save(&*self.store) {
            eprintln!("accounts: saving the list failed: {e:#}");
        }
        Some(wrote)
    }

    pub(super) fn lists_touched(&mut self) {
        self.apply_series_list();
        self.refresh_library_list();
        self.filter_anilist_results();
        self.rebuild_home();
        self.show_screen();
    }

    fn queue_job(&mut self, provider: Provider, media: i64, mal: Option<i64>, kind: Kind) {
        self.queue_job_at(provider, media, mal, kind, 0);
    }

    fn queue_job_at(
        &mut self,
        provider: Provider,
        media: i64,
        mal: Option<i64>,
        kind: Kind,
        next_at: u64,
    ) {
        let mal = mal.or_else(|| {
            self.accounts
                .lists
                .values()
                .find_map(|l| l.get(media).and_then(|e| e.mal))
        });
        self.accounts
            .written
            .entry(provider)
            .or_default()
            .insert(media);
        if matches!(kind, Kind::Favourite { .. }) {
            self.accounts.favourite_tapped.insert(media);
        }
        self.accounts.queue.push(Job {
            provider,
            media,
            mal,
            kind,
            created_at: now(),
            attempts: 0,
            next_at,
            retries: 0,
        });
        self.save_queue();
        self.drain_queue();
    }

    pub(super) fn save_queue(&self) {
        if let Err(e) = self.accounts.queue.save(&*self.store) {
            eprintln!("accounts: saving the queue failed: {e:#}");
        }
    }

    pub(super) fn load_queue(&mut self) {
        self.accounts.queue = Queue::load(&*self.store);
    }

    pub(super) fn network_back(&mut self) {
        self.accounts.queue.wake();
        self.drain_queue();
    }

    pub(super) fn drain_queue(&mut self) {
        if self.accounts.sending {
            return;
        }
        let at = now();
        let signed = self.list_accounts();
        let held = self
            .overlays
            .has_toast("list-undo")
            .then(|| self.accounts.undo.as_ref().map(|u| u.show))
            .flatten();
        let due: Vec<(Job, mio_accounts::Account)> = self
            .accounts
            .queue
            .due(at)
            .into_iter()
            .filter(|j| signed.contains(&j.provider))
            .filter(|j| {
                held != Some(j.media) || !matches!(j.kind, Kind::Watched { .. })
            })
            .filter_map(|j| self.accounts.list.get(j.provider).cloned().map(|a| (j, a)))
            .collect();
        if due.is_empty() {
            self.schedule_queue();
            return;
        }
        self.accounts.sending = true;
        let day = today();
        std::thread::Builder::new()
            .name("account-writes".into())
            .spawn(move || {
                let gate = Paced(Priority::Account);
                let client = mio_accounts::SignIn::new();
                let mut fresh: std::collections::HashMap<Provider, mio_accounts::Account> =
                    std::collections::HashMap::new();
                let refresh = |account: &mio_accounts::Account| {
                    let renewed = client.refresh(account).ok()?;
                    let saved = renewed.clone();
                    super::post(move |app| app.account_refreshed(saved));
                    Some(renewed)
                };
                for (job, account) in due {
                    let mut account = fresh.remove(&job.provider).unwrap_or(account);
                    if account.wants_refresh(now())
                        && let Some(renewed) = refresh(&account)
                    {
                        account = renewed;
                    }
                    let mut outcome = run(&Writer::new(&account, &gate), &job, &day);
                    if matches!(outcome, Outcome::Rejected)
                        && account.refresh_token.is_some()
                        && let Some(renewed) = refresh(&account)
                    {
                        account = renewed;
                        outcome = run(&Writer::new(&account, &gate), &job, &day);
                    }
                    fresh.insert(job.provider, account);
                    let stop = matches!(
                        outcome,
                        Outcome::Retry | Outcome::Wait(_) | Outcome::Rejected
                    );
                    super::post(move |app| app.queue_settled(job, outcome));
                    if stop {
                        break;
                    }
                }
                super::post(|app| {
                    app.accounts.sending = false;
                    app.drain_queue();
                });
            })
            .ok();
    }

    fn schedule_queue(&mut self) {
        let signed = self.list_accounts();
        let at = now();
        let next = self
            .accounts
            .queue
            .jobs
            .iter()
            .filter(|j| signed.contains(&j.provider))
            .map(|j| j.next_at.saturating_sub(at).max(RETRY_FLOOR))
            .min();
        match next {
            Some(wait) => self.accounts.queue_timer.start(
                slint::TimerMode::SingleShot,
                Duration::from_secs(wait),
                || {
                    with_app(App::drain_queue);
                },
            ),
            None => self.accounts.queue_timer.stop(),
        }
    }

    fn queue_settled(&mut self, job: Job, outcome: Outcome) {
        eprintln!(
            "accounts: {} write for {} {:?}",
            job.provider.slug(),
            job.media,
            outcome_name(&outcome)
        );
        let replaced = !self.accounts.queue.jobs.contains(&job);
        let expired = self.accounts.queue.settle(&job, &outcome, now());
        self.save_queue();
        for old in &expired {
            self.toast_not_saved(old);
        }
        if matches!(outcome, Outcome::Sent(_) | Outcome::Conflict(_)) {
            self.accounts
                .written
                .entry(job.provider)
                .or_default()
                .insert(job.media);
        }
        match outcome {
            Outcome::Conflict(entry) => {
                let title = self.job_title(&job);
                let kept = format!("Kept as {}", entry.status.label());
                let body = if title.is_empty() {
                    kept
                } else {
                    format!("{title} · {kept}")
                };
                self.push_toast(
                    Toast::new(
                        ToastKind::Warn,
                        "triangle-alert",
                        format!("Changed on {}", job.provider.name()),
                    )
                    .body(body)
                    .logged(),
                );
                if !replaced {
                    self.list_entry_landed(job.provider, *entry);
                }
            }
            Outcome::Sent(Some(entry)) if !replaced => {
                self.list_entry_landed(job.provider, *entry);
            }
            Outcome::Rejected => self.account_rejected(job.provider),
            Outcome::Dropped(_) => self.toast_not_saved(&job),
            _ => {}
        }
    }

    fn toast_not_saved(&mut self, job: &Job) {
        let title = self.job_title(job);
        let mut toast = Toast::new(
            ToastKind::Warn,
            "triangle-alert",
            format!("{} update not saved", job.provider.name()),
        )
        .logged();
        if !title.is_empty() {
            toast = toast.body(title);
        }
        self.push_toast(toast);
    }

    fn job_title(&self, job: &Job) -> String {
        self.accounts
            .lists
            .get(&job.provider)
            .and_then(|l| l.get(job.media))
            .map(super::listhome::list_title)
            .filter(|t| !t.is_empty())
            .or_else(|| {
                self.meta
                    .data
                    .by_id(job.media)
                    .map(|s| s.title().to_string())
            })
            .unwrap_or_default()
    }

    fn list_entry_landed(&mut self, provider: Provider, mut entry: mio_accounts::Entry) {
        if let Some(list) = self.accounts.lists.get_mut(&provider) {
            match list.entries.iter_mut().find(|e| e.media == entry.media) {
                Some(slot) => {
                    if entry.title.is_empty() {
                        entry.title.clone_from(&slot.title);
                        entry.cover.clone_from(&slot.cover);
                    }
                    *slot = entry;
                }
                None => list.entries.push(entry),
            }
            let _ = list.save(&*self.store);
        }
        self.lists_touched();
    }

    pub(super) fn mark_watched_on_list(&mut self, show: i64, episode: u32) {
        if self.list_accounts().is_empty() || self.prefs.private_mode {
            return;
        }
        let meta = self.meta.data.by_id(show);
        let played = Played {
            show,
            episode,
            total: meta.and_then(|s| s.episodes),
            mal: meta.and_then(|s| s.id_mal),
            title: meta.map_or_else(String::new, |s| s.title().to_string()),
        };
        self.list_played(played, false);
    }
}

fn outcome_name(outcome: &Outcome) -> &'static str {
    match outcome {
        Outcome::Sent(_) => "sent",
        Outcome::Skipped => "skipped",
        Outcome::Conflict(_) => "skipped, changed elsewhere",
        Outcome::Retry => "will retry",
        Outcome::Wait(_) => "rate limited",
        Outcome::Failed => "failed",
        Outcome::Rejected => "rejected",
        Outcome::Dropped(_) => "dropped",
    }
}

#[cfg(test)]
mod tests {
    use mio_anilist::{EpisodeInfo, Related};

    use super::*;

    fn show(id: i64, episodes: u32, links: &[(&str, i64)]) -> Show {
        Show {
            id,
            episodes: Some(episodes),
            format: "TV".into(),
            related: links
                .iter()
                .map(|(relation, other)| Related {
                    relation: (*relation).into(),
                    show: Show {
                        id: *other,
                        format: "TV".into(),
                        ..Show::default()
                    },
                })
                .collect(),
            ..Show::default()
        }
    }

    fn map(shows: &[Show], id: i64, number: u32) -> Option<(i64, u32)> {
        map_in(shows, id, number, None)
    }

    fn map_in(shows: &[Show], id: i64, number: u32, season: Option<u32>) -> Option<(i64, u32)> {
        map_episode(
            |want| shows.iter().find(|s| s.id == want),
            id,
            number,
            season,
        )
    }

    #[test]
    fn a_number_inside_the_season_stays_on_it() {
        assert_eq!(map(&[show(1, 12, &[])], 1, 12), Some((1, 12)));
    }

    #[test]
    fn a_parsed_season_walks_to_the_sequel() {
        let shows = [
            show(1, 12, &[("SEQUEL", 2)]),
            show(2, 13, &[("PREQUEL", 1), ("SEQUEL", 3)]),
            show(3, 10, &[("PREQUEL", 2)]),
        ];
        assert_eq!(map_in(&shows, 1, 14, Some(2)), Some((2, 2)));
        assert_eq!(map_in(&shows, 1, 30, Some(3)), Some((3, 5)));
        assert_eq!(map_in(&shows, 1, 30, Some(2)), None);
    }

    #[test]
    fn a_number_past_the_end_never_writes_to_the_sequel() {
        let shows = [
            show(1, 12, &[("SEQUEL", 2)]),
            show(2, 13, &[("PREQUEL", 1)]),
        ];
        assert_eq!(map(&shows, 1, 13), None);
        assert_eq!(map_in(&shows, 1, 13, Some(1)), None);
        assert_eq!(map(&shows, 2, 27), None);
    }

    #[test]
    fn a_later_season_subtracts_what_came_before() {
        let shows = [
            show(1, 12, &[("SEQUEL", 2)]),
            show(2, 13, &[("PREQUEL", 1)]),
        ];
        assert_eq!(map(&shows, 2, 14), Some((2, 2)));
    }

    #[test]
    fn the_episode_table_gives_the_season_number() {
        let mut season = show(2, 13, &[]);
        season.episode_info.insert(
            2,
            EpisodeInfo {
                absolute_number: Some(14),
                ..EpisodeInfo::default()
            },
        );
        assert_eq!(map(&[season], 2, 14), Some((2, 2)));
    }

    #[test]
    fn an_unsure_mapping_is_nothing() {
        let unknown = [show(1, 12, &[("SEQUEL", 2)])];
        assert_eq!(map(&unknown, 1, 14), None);
        assert_eq!(map(&[show(1, 12, &[])], 1, 13), None);
        assert_eq!(map(&[], 1, 1), None);
    }
}
