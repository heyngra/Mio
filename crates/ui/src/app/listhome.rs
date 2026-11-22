use std::collections::HashSet;
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use mio_accounts::{Entry, ListStatus, Provider, Target, Writer};
use mio_anilist::Show;
use mio_anilist::pace::Priority;
use mio_store::WatchRecord;

use super::App;
use super::accountsui::Paced;

pub(crate) fn keep_alt_titles(entry: &mut Entry, old: &Entry) {
    if entry.title_english.is_empty() {
        entry.title_english.clone_from(&old.title_english);
    }
    if entry.title_native.is_empty() {
        entry.title_native.clone_from(&old.title_native);
    }
}

pub(crate) fn list_title(e: &Entry) -> String {
    use mio_anilist::TitleLanguage;
    let order = match mio_anilist::title_language() {
        TitleLanguage::Romaji => [&e.title, &e.title_english, &e.title_native],
        TitleLanguage::Native => [&e.title_native, &e.title_english, &e.title],
        TitleLanguage::English => [&e.title_english, &e.title, &e.title_native],
    };
    order
        .into_iter()
        .find(|t| !t.is_empty())
        .cloned()
        .unwrap_or_default()
}
use super::listwrite::list_key;
use crate::RailItem;
use crate::home::{Card, Cell, NextUp, Shelf, find_series};
use crate::overlays::{Kind as ToastKind, Toast};

const ASK_ACTIVE: usize = 40;
static SESSION_ORDER: LazyLock<RandomState> = LazyLock::new(RandomState::new);

const WEEK: i64 = 7 * 86_400;
const RECENT: i64 = 14 * 86_400;
const ASK_MAL_ONLY: usize = 20;
const SHELF_LIMIT: usize = 20;
const SEQUELS_TITLE: &str = "Sequels you missed";
const REFETCH_GAP: Duration = Duration::from_secs(60);

fn active(status: ListStatus) -> bool {
    matches!(status, ListStatus::Watching | ListStatus::Rewatching)
}

const JAPAN_DAY_END: i64 = 15 * 3600;

fn episode_date(aired: &str) -> Option<i64> {
    let at = mio_ui_state::find::parse_date(aired)?;
    Some(if aired.contains(['T', ' ']) {
        at
    } else {
        at + JAPAN_DAY_END
    })
}

fn aired_at(show: &Show, episode: u32, now: i64) -> Option<i64> {
    if let Some((aired, at)) = show.last_aired
        && aired == episode
    {
        return Some(at);
    }
    let dated = show.episode(episode).and_then(|e| episode_date(&e.aired));
    if show.last_aired.is_some() {
        return dated.filter(|at| *at <= now);
    }
    dated
        .or_else(|| show.next_airing.map(|at| at - WEEK))
        .filter(|at| *at <= now)
}

fn is_out(show: &Show) -> bool {
    matches!(show.status.as_str(), "FINISHED" | "RELEASING")
        && !matches!(show.format.as_str(), "MANGA" | "NOVEL" | "ONE_SHOT" | "")
}

impl App {
    fn entries_by_update(&self) -> Vec<&Entry> {
        let mut entries: Vec<&Entry> = self
            .primary_list()
            .map_or_else(Vec::new, |list| list.visible(self.show_adult()).collect());
        entries.sort_by_key(|e| std::cmp::Reverse(e.updated_at));
        entries
    }

    pub(super) fn list_show_of(&self, record: &WatchRecord) -> Option<(i64, u32)> {
        self.key_on_list(&record.key, find_series(&self.library, record))
    }

    pub(super) fn ask_list_shows(&self) {
        let entries = self.entries_by_update();
        let by = |wanted: fn(ListStatus) -> bool, limit: usize| {
            entries
                .iter()
                .filter(move |e| wanted(e.status))
                .take(limit)
                .map(|e| e.media)
        };
        let ids = by(active, ASK_ACTIVE)
            .chain(
                entries
                    .iter()
                    .filter(|e| e.status == ListStatus::Completed)
                    .map(|e| e.media),
            )
            .chain(
                entries
                    .iter()
                    .filter(|e| {
                        matches!(e.status, ListStatus::Paused | ListStatus::Dropped)
                            && e.progress > 0
                            && e.media > 0
                    })
                    .map(|e| e.media),
            )
            .chain(
                entries
                    .iter()
                    .filter(|e| e.media < 0)
                    .take(ASK_MAL_ONLY)
                    .map(|e| e.media),
            );
        for id in ids {
            self.meta.data.full(id);
        }
    }

    pub(super) fn mark_list_watched(&self, history: &mut [WatchRecord]) {
        for record in history {
            let Some((show, episode)) = self.list_show_of(record) else {
                continue;
            };
            if self
                .list_entry(show)
                .is_some_and(|e| active(e.status) && episode <= e.progress)
            {
                record.duration = mio_core::resume::watched_duration(record.duration);
                record.position = record.duration;
            }
        }
    }

    pub(super) fn finished_on_list(&self, series: usize) -> bool {
        let series = &self.library.series[series];
        let Some((show, number)) = series
            .episodes
            .iter()
            .rev()
            .find_map(|e| list_key(&self.meta.data, series, e))
        else {
            return false;
        };
        self.list_entry(show)
            .is_some_and(|e| e.status == ListStatus::Completed || e.progress >= number)
    }

    fn local_next(&self, history: &[WatchRecord]) -> Vec<NextUp> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for record in history.iter().filter(|r| r.key.parse_al().is_none()) {
            let Some(at) = find_series(&self.library, record) else {
                continue;
            };
            let Some((show, episode)) = self.list_show_of(record) else {
                continue;
            };
            if !seen.insert(show) || crate::home::watching(record) {
                continue;
            }
            let next = episode + 1;
            let series = &self.library.series[at];
            let file = series
                .episodes
                .iter()
                .find(|e| list_key(&self.meta.data, series, e) == Some((show, next)))
                .map(|e| (e.file.path.clone(), at));
            let meta = self.meta.data.by_id(show);
            let aired = meta.and_then(|s| s.aired());
            if file.is_none() && aired.is_none_or(|n| next > n) {
                continue;
            }
            out.push(NextUp {
                show,
                episode: next,
                title: meta.map_or_else(|| series.title.clone(), |s| s.title().to_owned()),
                name: meta
                    .and_then(|s| s.episode(next))
                    .map(|e| e.title.clone())
                    .unwrap_or_default(),
                file,
                at: record.updated_at,
            });
        }
        out
    }

    fn untouched_list_next(&self) -> Vec<NextUp> {
        self.entries_by_update()
            .into_iter()
            .filter(|e| active(e.status))
            .filter_map(|e| {
                let show = self.meta.data.by_id(e.media)?;
                let next = e.progress + 1;
                let aired = show.aired()?;
                (next <= aired).then(|| NextUp {
                    show: e.media,
                    episode: next,
                    title: show.title().to_owned(),
                    name: show
                        .episode(next)
                        .map(|ep| ep.title.clone())
                        .unwrap_or_default(),
                    file: None,
                    at: 0,
                })
            })
            .collect()
    }

    pub(super) fn merge_list_next(
        &self,
        streamed: Vec<NextUp>,
        history: &[WatchRecord],
    ) -> Vec<NextUp> {
        let mut merged: Vec<NextUp> = streamed
            .into_iter()
            .chain(self.local_next(history))
            .chain(self.untouched_list_next())
            .filter(|n| !self.list_watched(n.show, n.episode))
            .collect();
        merged.sort_by_key(|n| std::cmp::Reverse(n.at));
        let mut shown = HashSet::new();
        merged.retain(|n| shown.insert(n.show));
        merged
    }

    pub(super) fn announce_new_episodes(&mut self) {
        let mut known: std::collections::BTreeMap<i64, u32> = self
            .store
            .setting("announced_episodes")
            .ok()
            .flatten()
            .unwrap_or_default()
            .split(',')
            .filter_map(|pair| {
                let (show, episode) = pair.split_once(':')?;
                Some((show.parse().ok()?, episode.parse().ok()?))
            })
            .collect();
        let mut toasts = Vec::new();
        let mut changed = false;
        for entry in self
            .entries_by_update()
            .into_iter()
            .filter(|e| active(e.status))
        {
            let Some((show, last)) = self
                .meta
                .data
                .by_id(entry.media)
                .filter(|s| s.status == "RELEASING")
                .and_then(|s| Some((s, s.next_episode?.saturating_sub(1))))
            else {
                continue;
            };
            let before = known.get(&entry.media).copied();
            if last == 0 || before.is_some_and(|b| b >= last) {
                continue;
            }
            known.insert(entry.media, last);
            changed = true;
            if before.is_some() && last > entry.progress && self.prefs.episode_alerts {
                toasts.push(
                    Toast::new(
                        ToastKind::Info,
                        "tv",
                        format!("{} episode {last} is out", show.title()),
                    )
                    .logged(),
                );
            }
        }
        if changed {
            let text = known
                .iter()
                .map(|(show, episode)| format!("{show}:{episode}"))
                .collect::<Vec<_>>()
                .join(",");
            let result = self.store.set_setting("announced_episodes", &text);
            self.persisted("announced episodes", result);
        }
        for toast in toasts {
            self.push_toast(toast);
        }
    }

    pub(super) fn new_episodes_shelf(&self) -> Option<Shelf> {
        let now = mio_util::time::unix_now();
        let offset = crate::calendar::local_offset();
        let mut rows: Vec<(i64, i64, Card)> = Vec::new();
        for entry in self
            .entries_by_update()
            .into_iter()
            .filter(|e| active(e.status))
        {
            let Some(show) = self
                .meta
                .data
                .by_id(entry.media)
                .filter(|s| s.status == "RELEASING")
            else {
                continue;
            };
            let Some(next) = show.next_episode else {
                continue;
            };
            let last = next.saturating_sub(1);
            let count = last.saturating_sub(entry.progress);
            let Some(aired) = aired_at(show, last, now).filter(|at| now - at <= RECENT) else {
                continue;
            };
            if count == 0 {
                continue;
            }
            let meta = format!(
                "E{last} {}",
                crate::calendar::airs_label(aired, now, offset)
            );
            rows.push((
                -aired,
                entry.media,
                Card {
                    title: show.title().to_owned(),
                    art: show.title().to_owned(),
                    meta,
                    count: count as usize,
                    ..Card::default()
                },
            ));
        }
        if rows.is_empty() {
            return None;
        }
        rows.sort_by_key(|(at, ..)| *at);
        rows.truncate(SHELF_LIMIT);
        let (cells, cards) = rows
            .into_iter()
            .map(|(_, id, card)| (Cell::Show(id), card))
            .unzip();
        Some(Shelf {
            kind: crate::home::ShelfKind::NewEpisodes,
            title: "New episodes".into(),
            wide: false,
            tag: "",
            tag_icon: "",
            tag_accent: true,
            more: crate::home::More::Schedule,
            cells,
            cards,
        })
    }

    pub(super) fn planning_shelf(&self) -> Option<Shelf> {
        let mut planning: Vec<&Entry> = self
            .entries_by_update()
            .into_iter()
            .filter(|e| e.status == ListStatus::Planning && !e.hidden)
            .collect();
        planning.sort_by_key(|e| std::cmp::Reverse(e.created_at.unwrap_or(e.updated_at)));
        planning.truncate(SHELF_LIMIT);
        if planning.is_empty() {
            return None;
        }
        let cards = planning
            .iter()
            .map(|e| {
                let title = self
                    .meta
                    .data
                    .by_id(e.media)
                    .map_or_else(|| list_title(e), |s| s.title().to_owned());
                Card {
                    art: title.clone(),
                    title,
                    meta: e.format.clone().unwrap_or_default(),
                    ..Card::default()
                }
            })
            .collect();
        Some(Shelf {
            kind: crate::home::ShelfKind::Other,
            title: "Planning".into(),
            wide: false,
            tag: "",
            tag_icon: "",
            tag_accent: false,
            more: crate::home::More::Library,
            cells: planning.iter().map(|e| Cell::Show(e.media)).collect(),
            cards,
        })
    }

    fn watched_franchise(&self) -> HashSet<i64> {
        let mut pending: Vec<i64> = self
            .entries_by_update()
            .into_iter()
            .filter(|e| match e.status {
                ListStatus::Completed => true,
                ListStatus::Planning => false,
                _ => e.progress > 0,
            })
            .map(|e| e.media)
            .collect();
        let mut covered = HashSet::new();
        while let Some(id) = pending.pop() {
            if !covered.insert(id) {
                continue;
            }
            let Some(show) = self.meta.data.by_id(id) else {
                continue;
            };
            pending.extend(
                show.related
                    .iter()
                    .filter(|r| {
                        matches!(r.relation.as_str(), "PREQUEL" | "ALTERNATIVE") && r.show.id > 0
                    })
                    .map(|r| r.show.id),
            );
        }
        covered
    }

    fn missed_sequels(&self) -> Vec<Show> {
        let covered = self.watched_franchise();
        let Some(list) = self.primary_list() else {
            return Vec::new();
        };
        let mut sequels: Vec<Show> = Vec::new();
        let completed = self
            .entries_by_update()
            .into_iter()
            .filter(|e| e.status == ListStatus::Completed);
        for entry in completed {
            let Some(show) = self.meta.data.by_id(entry.media) else {
                continue;
            };
            for related in show.related.iter().filter(|r| r.relation == "SEQUEL") {
                let sequel = &related.show;
                if is_out(sequel)
                    && list.get(sequel.id).is_none()
                    && !covered.contains(&sequel.id)
                    && sequels.iter().all(|s| s.id != sequel.id)
                {
                    sequels.push(sequel.clone());
                }
            }
        }
        sequels.sort_by_cached_key(|s| SESSION_ORDER.hash_one(s.id));
        sequels
    }

    pub(super) fn open_missed_sequels(&mut self) {
        let sequels: Vec<Arc<Show>> = self.missed_sequels().into_iter().map(Arc::new).collect();
        for sequel in &sequels {
            self.meta.data.keep(sequel.clone());
        }
        self.open_shows_list(SEQUELS_TITLE, sequels);
    }

    pub(super) fn list_sequels_shelf(&mut self) -> Option<Shelf> {
        let mut sequels = self.missed_sequels();
        let more = if sequels.len() > SHELF_LIMIT {
            crate::home::More::Sequels
        } else {
            crate::home::More::None
        };
        sequels.truncate(SHELF_LIMIT);
        if sequels.is_empty() {
            return None;
        }
        let cards = sequels
            .iter()
            .map(|s| Card {
                title: s.title().to_owned(),
                art: s.title().to_owned(),
                meta: format!("Sequel, {}", s.format_label()),
                ..Card::default()
            })
            .collect();
        let cells = sequels.iter().map(|s| Cell::Show(s.id)).collect();
        for sequel in sequels {
            self.meta.data.keep(Arc::new(sequel));
        }
        Some(Shelf {
            kind: crate::home::ShelfKind::Other,
            title: SEQUELS_TITLE.into(),
            wide: false,
            tag: "",
            tag_icon: "",
            tag_accent: false,
            more,
            cells,
            cards,
        })
    }

    pub(super) fn accounts_forgotten(&mut self) {
        self.accounts.list = mio_accounts::Accounts::default();
        self.accounts.lists.clear();
        self.accounts.queue = mio_accounts::Queue::default();
        self.accounts.favourites.clear();
        self.accounts.refetched.clear();
        self.accounts.queue_timer.stop();
    }

    pub(super) fn open_library_planning(&mut self) {
        self.navigate(RailItem::Library);
        self.library_view.show_only(ListStatus::Planning);
        self.sync_library();
    }

    pub(super) fn refetch_entry(&mut self, show: i64) {
        let Some(provider) = self
            .accounts
            .list
            .primary
            .filter(|p| !self.accounts.list.is_signed_out(*p))
        else {
            return;
        };
        let Some(account) = self.accounts.list.get(provider).cloned() else {
            return;
        };
        let pending = self
            .accounts
            .queue
            .jobs
            .iter()
            .any(|j| j.media == show && j.provider == provider);
        if pending || (provider == Provider::Anilist && show < 0) {
            return;
        }
        let at = Instant::now();
        if self
            .accounts
            .refetched
            .get(&show)
            .is_some_and(|t| at.duration_since(*t) < REFETCH_GAP)
        {
            return;
        }
        self.accounts.refetched.insert(show, at);
        let mal = self
            .list_entry(show)
            .and_then(|e| e.mal)
            .or_else(|| self.meta.data.by_id(show).and_then(|s| s.id_mal));
        std::thread::Builder::new()
            .name("list-entry".into())
            .spawn(move || {
                let gate = Paced(Priority::Account);
                if let Ok(remote) = Writer::new(&account, &gate).fetch(Target { media: show, mal })
                {
                    super::post(move |app| app.entry_refetched(provider, show, remote.entry));
                }
            })
            .ok();
    }

    fn entry_refetched(&mut self, provider: Provider, show: i64, fresh: Option<Entry>) {
        if self
            .accounts
            .queue
            .jobs
            .iter()
            .any(|j| j.media == show && j.provider == provider)
        {
            return;
        }
        let Some(list) = self.accounts.lists.get_mut(&provider) else {
            return;
        };
        let at = list.entries.iter().position(|e| e.media == show);
        let changed = match (at, fresh) {
            (None, None) => false,
            (Some(at), None) => {
                list.entries.remove(at);
                true
            }
            (None, Some(entry)) => {
                list.entries.push(entry);
                true
            }
            (Some(at), Some(mut entry)) => {
                let slot = &mut list.entries[at];
                if entry.title.is_empty() {
                    entry.title.clone_from(&slot.title);
                    entry.cover.clone_from(&slot.cover);
                }
                keep_alt_titles(&mut entry, slot);
                if entry.format.is_none() {
                    entry.format.clone_from(&slot.format);
                }
                entry.created_at = entry.created_at.or(slot.created_at);
                let changed = *slot != entry;
                *slot = entry;
                changed
            }
        };
        if changed {
            if let Err(e) = list.save(&*self.store) {
                eprintln!("accounts: saving the list failed: {e:#}");
            }
            self.lists_touched();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 100 * 86_400;

    fn airing(next: i64, last: Option<(u32, i64)>) -> Show {
        Show {
            next_airing: Some(NOW + next),
            last_aired: last,
            ..Show::default()
        }
    }

    #[test]
    fn a_merge_without_alternative_titles_keeps_the_old_ones() {
        let old: Entry = serde_json::from_value(serde_json::json!({
            "media": 1, "mal": null, "status": "watching", "progress": 3, "episodes": 12,
            "score_raw": 0.0, "repeat": 0, "updated_at": 1,
            "title": "Sousou no Frieren", "title_english": "Frieren", "title_native": "葬送のフリーレン"
        }))
        .unwrap();
        let mut new = old.clone();
        new.progress = 4;
        new.title_english.clear();
        new.title_native.clear();
        keep_alt_titles(&mut new, &old);
        assert_eq!(new.title_english, "Frieren");
        assert_eq!(new.title_native, "葬送のフリーレン");
        assert_eq!(new.progress, 4);
    }

    #[test]
    fn a_weekly_show_aired_a_week_before_the_next_one() {
        assert_eq!(
            aired_at(&airing(86_400, None), 7, NOW),
            Some(NOW + 86_400 - WEEK)
        );
    }

    #[test]
    fn a_delayed_show_uses_the_real_airing_time() {
        let show = airing(30 * 86_400, Some((7, NOW - 2 * 86_400)));
        assert_eq!(aired_at(&show, 7, NOW), Some(NOW - 2 * 86_400));
    }

    #[test]
    fn a_delayed_show_without_the_real_time_has_no_date() {
        assert_eq!(aired_at(&airing(30 * 86_400, None), 7, NOW), None);
        assert_eq!(
            aired_at(&airing(30 * 86_400, Some((6, NOW - 86_400))), 7, NOW),
            None
        );
    }

    #[test]
    fn a_break_before_the_next_episode_keeps_the_real_airing_time() {
        let show = airing(3 * 86_400, Some((7, NOW - 11 * 86_400)));
        assert_eq!(aired_at(&show, 7, NOW), Some(NOW - 11 * 86_400));
        assert_eq!(aired_at(&show, 6, NOW), None);
    }

    #[test]
    fn an_episode_date_beats_the_weekly_guess() {
        let mut show = airing(86_400, None);
        show.episode_info.insert(
            7,
            mio_anilist::EpisodeInfo {
                aired: "1970-04-01".into(),
                ..Default::default()
            },
        );
        assert_eq!(aired_at(&show, 7, NOW), Some(90 * 86_400 + JAPAN_DAY_END));
    }

    #[test]
    fn an_older_episode_falls_back_to_its_own_date() {
        let mut show = airing(3 * 86_400, Some((7, NOW - 86_400)));
        show.episode_info.insert(
            6,
            mio_anilist::EpisodeInfo {
                aired: "1970-04-01T15:30:00".into(),
                ..Default::default()
            },
        );
        assert_eq!(
            aired_at(&show, 6, NOW),
            Some(90 * 86_400 + 15 * 3600 + 1800)
        );
    }
}
