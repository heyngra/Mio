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

#[derive(Debug, Clone)]
pub(super) struct Ask {
    show: i64,
    mal: Option<i64>,
    title: String,
    episodes: Option<u32>,
    changes: Vec<(Provider, Change, Option<ListStatus>)>,
    shown: bool,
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
    let day = crate::calendar::day_of(mio_anilist::now(), crate::calendar::local_offset());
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
        cover: String::new(),
        format: None,
    }
}

fn known_total(show: &Show) -> Option<u32> {
    show.episodes
        .filter(|n| *n > 0)
        .or_else(|| show.next_episode.map(|n| n.saturating_sub(1)))
}

fn season_neighbour<'a>(show: &'a Show, relation: &str) -> Option<&'a Show> {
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
    let mut cursor = first;
    for _ in 0..16 {
        let Some(prequel) = season_neighbour(cursor, "PREQUEL") else {
            break;
        };
        cursor = lookup(prequel.id)?;
        base += known_total(cursor)?;
    }
    let mut id = show;
    let mut left = number.checked_sub(base).filter(|n| *n > 0)?;
    for _ in 0..16 {
        let season = lookup(id)?;
        let total = known_total(season)?;
        if left <= total {
            return Some((id, left));
        }
        left -= total;
        id = season_neighbour(season, "SEQUEL")?.id;
    }
    None
}

pub(super) fn list_key(
    meta: &crate::meta::Meta,
    series: &mio_core::library::Series,
    episode: &mio_core::library::Episode,
) -> Option<(i64, u32)> {
    let (show, number) = meta.episode_key(series, episode)?.parse_al()?;
    map_episode(|id| meta.full(id), show, number)
}

impl App {
    fn signed_in(&self) -> Vec<Provider> {
        Provider::ALL
            .into_iter()
            .filter(|p| {
                self.accounts.list.get(*p).is_some() && !self.accounts.list.is_signed_out(*p)
            })
            .collect()
    }

    pub(super) fn key_on_list(
        &self,
        key: &mio_core::media::MediaKey,
        series: Option<usize>,
    ) -> Option<(i64, u32)> {
        if let Some(found) = key.parse_al() {
            return Some(found);
        }
        let series = self.library.series.get(series?)?;
        let episode = series.episodes.iter().find(|e| &e.file.key() == key)?;
        list_key(&self.meta, series, episode)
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
        let playing = self.playing.as_ref()?;
        let (show, episode) = self.key_on_list(&playing.key, playing.series)?;
        let meta = self.meta.by_id(show);
        Some(Played {
            show,
            episode,
            total: meta.and_then(|s| s.episodes),
            mal: meta.and_then(|s| s.id_mal),
            title: meta.map_or_else(|| playing.title.clone(), |s| s.title().to_string()),
        })
    }

    pub(super) fn watched_point(&mut self, position: f64, duration: f64) {
        let Some(playing) = self.playing.as_mut() else {
            return;
        };
        if !playing.chain_asked {
            playing.chain_asked = true;
            let (key, series) = (playing.key.clone(), playing.series);
            let _ = self.key_on_list(&key, series);
        }
        let Some(playing) = self.playing.as_mut() else {
            return;
        };
        if playing.listed || duration <= 0.0 {
            return;
        }
        let share = f64::from(self.prefs.mark_watched) / 100.0;
        let ending = mio_core::chapters::ending(&self.pstate.chapters)
            .map(|c| c.start)
            .filter(|s| *s > duration * 0.5);
        if position < duration * share && ending.is_none_or(|start| position < start) {
            return;
        }
        if self.prefs.private_mode {
            playing.listed = true;
            return;
        }
        match self.played_now() {
            Some(played) => {
                if let Some(playing) = self.playing.as_mut() {
                    playing.listed = true;
                }
                self.list_played(played);
            }
            None if position >= duration - UNSURE_LAST_SECONDS => {
                if let Some(playing) = self.playing.as_mut() {
                    playing.listed = true;
                    let (key, series) = (playing.key.clone(), playing.series);
                    let _ = self.key_for_write(&key, series);
                }
            }
            None => {}
        }
    }

    pub(super) fn list_played(&mut self, played: Played) {
        let mut asks = Vec::new();
        let day = today();
        for provider in self
            .signed_in()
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
                    self.cache_change(provider, &played, cached, &change);
                    self.queue_job(
                        provider,
                        played.show,
                        played.mal,
                        Kind::Watched {
                            episode: played.episode,
                            total: played.total,
                        },
                    );
                }
                Decision::Ask(change) => asks.push((provider, change, cached.map(|e| e.status))),
            }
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

    pub(super) fn show_ask(&mut self) {
        if self.screen == Screen::Player {
            return;
        }
        let Some(ask) = self.accounts.ask.as_mut().filter(|a| !a.shown) else {
            return;
        };
        ask.shown = true;
        let was = ask.changes[0].2.map_or("", ListStatus::label);
        let body = format!("{} · {was}", ask.title);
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
            self.cache_change(provider, &played, cached, &change);
            self.queue_job(
                provider,
                played.show,
                played.mal,
                Kind::Edit { change, seen },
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
        let title = cached.as_ref().map(|e| e.title.clone()).unwrap_or_default();
        let played = Played {
            show,
            episode: 0,
            total: cached.as_ref().and_then(|e| e.episodes),
            mal,
            title,
        };
        self.cache_change(provider, &played, cached, &change);
        self.queue_job(provider, show, mal, Kind::Edit { change, seen });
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
        if self.signed_in().contains(&Provider::Anilist) {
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
    ) {
        let Some(list) = self.accounts.lists.get_mut(&provider) else {
            return;
        };
        let mut entry =
            cached.unwrap_or_else(|| blank(played.show, played.mal, &played.title, played.total));
        change.apply(&mut entry);
        entry.updated_at = now();
        match list.entries.iter_mut().find(|e| e.media == entry.media) {
            Some(slot) => *slot = entry,
            None => list.entries.push(entry),
        }
        if let Err(e) = list.save(&*self.store) {
            eprintln!("accounts: saving the list failed: {e:#}");
        }
    }

    pub(super) fn lists_touched(&mut self) {
        self.apply_series_list();
        self.refresh_library_list();
        self.filter_anilist_results();
        self.rebuild_home();
        self.show_screen();
    }

    fn queue_job(&mut self, provider: Provider, media: i64, mal: Option<i64>, kind: Kind) {
        let mal = mal.or_else(|| {
            self.accounts
                .lists
                .values()
                .find_map(|l| l.get(media).and_then(|e| e.mal))
        });
        self.accounts.queue.push(Job {
            provider,
            media,
            mal,
            kind,
            created_at: now(),
            attempts: 0,
            next_at: 0,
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
        let signed = self.signed_in();
        let due: Vec<(Job, mio_accounts::Account)> = self
            .accounts
            .queue
            .due(at)
            .into_iter()
            .filter(|j| signed.contains(&j.provider))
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
                for (job, account) in due {
                    let writer = Writer::new(&account, &gate);
                    let outcome = run(&writer, &job, &day);
                    let stop = matches!(outcome, Outcome::Retry);
                    let _ = slint::invoke_from_event_loop(move || {
                        with_app(|app| app.queue_settled(job, outcome));
                    });
                    if stop {
                        break;
                    }
                }
                let _ = slint::invoke_from_event_loop(|| {
                    with_app(|app| {
                        app.accounts.sending = false;
                        app.drain_queue();
                    });
                });
            })
            .ok();
    }

    fn schedule_queue(&mut self) {
        let signed = self.signed_in();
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
        self.accounts.queue.settle(&job, &outcome, now());
        self.save_queue();
        match outcome {
            Outcome::Sent(Some(entry)) => {
                if let Some(list) = self.accounts.lists.get_mut(&job.provider) {
                    let mut entry = entry;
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
            Outcome::Rejected => self.account_rejected(job.provider),
            _ => {}
        }
    }

    pub(super) fn mark_watched_on_list(&mut self, show: i64, episode: u32) {
        if self.signed_in().is_empty() || self.prefs.private_mode {
            return;
        }
        let meta = self.meta.by_id(show);
        let played = Played {
            show,
            episode,
            total: meta.and_then(|s| s.episodes),
            mal: meta.and_then(|s| s.id_mal),
            title: meta.map_or_else(String::new, |s| s.title().to_string()),
        };
        self.list_played(played);
    }
}

fn outcome_name(outcome: &Outcome) -> &'static str {
    match outcome {
        Outcome::Sent(_) => "sent",
        Outcome::Skipped => "skipped",
        Outcome::Retry => "will retry",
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
        map_episode(|want| shows.iter().find(|s| s.id == want), id, number)
    }

    #[test]
    fn a_number_inside_the_season_stays_on_it() {
        assert_eq!(map(&[show(1, 12, &[])], 1, 12), Some((1, 12)));
    }

    #[test]
    fn an_absolute_number_walks_to_the_sequel() {
        let shows = [
            show(1, 12, &[("SEQUEL", 2)]),
            show(2, 13, &[("PREQUEL", 1), ("SEQUEL", 3)]),
            show(3, 10, &[("PREQUEL", 2)]),
        ];
        assert_eq!(map(&shows, 1, 14), Some((2, 2)));
        assert_eq!(map(&shows, 1, 30), Some((3, 5)));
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
