use std::time::Duration;

use anyhow::Result;
use mio_store::Store;
use serde::{Deserialize, Serialize};

use crate::account::Provider;
use crate::http::Error;
use crate::list::{Entry, ListStatus};
use crate::rules::{Change, Decision, decide};
use crate::write::{Target, Writer};

const KEY: &str = "account_queue";
const KEEP: u64 = 30 * 86_400;
const GIVE_UP: u32 = 6;
const LONGEST_WAIT: u64 = 3600;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Watched {
        episode: u32,
        total: Option<u32>,
    },
    Edit {
        change: Change,
        seen: Option<ListStatus>,
        #[serde(default)]
        raise_only: bool,
    },
    Remove,
    Favourite {
        on: bool,
    },
    Revert {
        before: Option<Box<Entry>>,
        wrote: Vec<(ListStatus, u32)>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub provider: Provider,
    pub media: i64,
    pub mal: Option<i64>,
    pub kind: Kind,
    pub created_at: u64,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub next_at: u64,
    #[serde(default)]
    pub retries: u32,
}

impl Job {
    pub fn target(&self) -> Target {
        Target {
            media: self.media,
            mal: self.mal,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Sent(Option<Box<Entry>>),
    Skipped,
    Conflict(Box<Entry>),
    Retry,
    Wait(u64),
    Failed,
    Rejected,
    Dropped(String),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Queue {
    pub jobs: Vec<Job>,
}

impl Queue {
    pub fn load(store: &dyn Store) -> Self {
        store
            .setting(KEY)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, store: &dyn Store) -> Result<()> {
        if self.jobs.is_empty() {
            return store.remove_setting(KEY);
        }
        store.set_setting(KEY, &serde_json::to_string(self)?)
    }

    pub fn push(&mut self, job: Job) {
        const MAX_JOBS: usize = 512;
        let same = |j: &Job| j.provider == job.provider && j.media == job.media;
        match &job.kind {
            Kind::Watched { episode, .. } => {
                if self.jobs.iter().any(|j| {
                    same(j)
                        && matches!(j.kind, Kind::Watched { episode: was, .. } if was >= *episode)
                }) {
                    return;
                }
                self.jobs
                    .retain(|j| !(same(j) && matches!(j.kind, Kind::Watched { .. })));
            }
            Kind::Remove => self.jobs.retain(|j| {
                !(same(j)
                    && matches!(
                        j.kind,
                        Kind::Watched { .. } | Kind::Edit { .. } | Kind::Remove
                    ))
            }),
            Kind::Favourite { .. } => self.jobs.retain(|j| !(same(j) && j.kind == job.kind)),
            Kind::Edit { .. } => self
                .jobs
                .retain(|j| !(same(j) && matches!(j.kind, Kind::Edit { .. }))),
            Kind::Revert { .. } => {}
        }
        if self.jobs.len() >= MAX_JOBS {
            self.jobs.remove(0);
        }
        self.jobs.push(job);
    }

    pub fn wake(&mut self) {
        for job in &mut self.jobs {
            job.next_at = 0;
        }
    }

    pub fn due(&self, now: u64) -> Vec<Job> {
        let mut first = std::collections::HashSet::new();
        self.jobs
            .iter()
            .filter(|j| first.insert((j.provider, j.media)))
            .filter(|j| j.next_at <= now)
            .cloned()
            .collect()
    }

    pub fn settle(&mut self, job: &Job, outcome: &Outcome, now: u64) -> Vec<Job> {
        let Some(at) = self.jobs.iter().position(|j| j == job) else {
            return Vec::new();
        };
        let backoff = |n| {
            mio_util::backoff::delay(Duration::from_secs(30), Duration::from_secs(3600), n)
                .as_secs()
        };
        match outcome {
            Outcome::Retry => {
                let held = &mut self.jobs[at];
                held.retries += 1;
                held.next_at = now + backoff(held.retries);
            }
            Outcome::Wait(secs) => {
                let provider = self.jobs[at].provider;
                let until = now + (*secs).clamp(1, LONGEST_WAIT);
                for held in self.jobs.iter_mut().filter(|j| j.provider == provider) {
                    held.next_at = held.next_at.max(until);
                }
            }
            Outcome::Failed => {
                let held = &mut self.jobs[at];
                held.attempts += 1;
                held.next_at = now + backoff(held.attempts);
            }
            Outcome::Rejected => self.jobs[at].next_at = now,
            _ => {
                self.jobs.remove(at);
            }
        }
        let (kept, expired) = std::mem::take(&mut self.jobs)
            .into_iter()
            .partition(|j| now.saturating_sub(j.created_at) < KEEP);
        self.jobs = kept;
        expired
    }

    pub fn drop_provider(&mut self, provider: Provider) {
        self.jobs.retain(|j| j.provider != provider);
    }
}

pub fn run(writer: &Writer, job: &Job, today: &str) -> Outcome {
    match attempt(writer, job, today) {
        Ok(outcome) => outcome,
        Err(Error::Rejected) => Outcome::Rejected,
        Err(Error::Unexpected(why)) if job.attempts + 1 >= GIVE_UP => Outcome::Dropped(why),
        Err(Error::Unexpected(_)) => Outcome::Failed,
        Err(Error::Limited(secs)) if secs > 0 => Outcome::Wait(secs),
        Err(Error::Unreachable | Error::Expired | Error::Limited(_) | Error::Server(_)) => {
            Outcome::Retry
        }
    }
}

fn attempt(writer: &Writer, job: &Job, today: &str) -> Result<Outcome, Error> {
    let target = job.target();
    match &job.kind {
        Kind::Watched { episode, total } => {
            let remote = writer.fetch(target)?.entry;
            match decide(remote.as_ref(), *episode, *total, today) {
                Decision::Write(change) => {
                    writer.send(target, &change)?;
                    Ok(Outcome::Sent(Some(Box::new(applied(
                        remote, &change, job, *total,
                    )))))
                }
                Decision::Ask(_) => {
                    Ok(remote.map_or(Outcome::Skipped, |e| Outcome::Conflict(Box::new(e))))
                }
                Decision::Nothing => Ok(Outcome::Skipped),
            }
        }
        Kind::Edit {
            change,
            seen,
            raise_only,
        } => {
            let remote = writer.fetch(target)?.entry;
            let mut change = change.clone();
            let conflict = change.status.is_some() && remote.as_ref().map(|e| e.status) != *seen;
            if conflict {
                change.status = None;
            }
            if *raise_only
                && let (Some(progress), Some(remote)) = (change.progress, remote.as_ref())
                && progress <= remote.progress
            {
                change.progress = None;
            }
            if change.is_empty() {
                return Ok(match remote {
                    Some(e) if conflict => Outcome::Conflict(Box::new(e)),
                    _ => Outcome::Skipped,
                });
            }
            writer.send(target, &change)?;
            let entry = Box::new(applied(remote, &change, job, None));
            Ok(if conflict {
                Outcome::Conflict(entry)
            } else {
                Outcome::Sent(Some(entry))
            })
        }
        Kind::Remove => {
            writer.remove(target)?;
            Ok(Outcome::Sent(None))
        }
        Kind::Revert { before, wrote } => {
            let remote = writer.fetch(target)?.entry;
            let ours = remote
                .as_ref()
                .is_some_and(|r| wrote.contains(&(r.status, r.progress)));
            if !ours {
                return Ok(remote.map_or(Outcome::Skipped, |e| Outcome::Conflict(Box::new(e))));
            }
            let Some(before) = before else {
                writer.remove(target)?;
                return Ok(Outcome::Sent(None));
            };
            let change = Change {
                status: Some(before.status),
                progress: Some(before.progress),
                repeat: Some(before.repeat),
                started: Some(before.started.clone().unwrap_or_default()),
                finished: Some(before.finished.clone().unwrap_or_default()),
                ..Change::default()
            };
            writer.send(target, &change)?;
            Ok(Outcome::Sent(Some(Box::new(applied(
                remote, &change, job, None,
            )))))
        }
        Kind::Favourite { on } => {
            writer.set_favourite(job.media, *on)?;
            Ok(Outcome::Sent(None))
        }
    }
}

fn applied(remote: Option<Entry>, change: &Change, job: &Job, total: Option<u32>) -> Entry {
    let mut entry = remote.unwrap_or(Entry {
        media: job.media,
        mal: job.mal,
        status: ListStatus::Watching,
        progress: 0,
        episodes: total,
        score_raw: 0.0,
        repeat: 0,
        started: None,
        finished: None,
        notes: String::new(),
        private: false,
        hidden: false,
        adult: false,
        updated_at: 0,
        created_at: None,
        title: String::new(),
        title_english: String::new(),
        title_native: String::new(),
        cover: String::new(),
        format: None,
    });
    change.apply(&mut entry);
    entry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::sample;
    use crate::mock::Mock;
    use mio_store::MemoryStore;

    fn job(kind: Kind) -> Job {
        Job {
            provider: Provider::Anilist,
            media: 1,
            mal: Some(11),
            kind,
            created_at: 100,
            attempts: 0,
            next_at: 0,
            retries: 0,
        }
    }

    fn entry_reply(status: &str, progress: u32) -> String {
        format!(
            r#"{{"data":{{"MediaList":{{"id":77,"status":"{status}","progress":{progress},"score":0,"repeat":0,"notes":"","private":false,"hiddenFromStatusLists":false,"updatedAt":5,"startedAt":null,"completedAt":null,"media":{{"id":1,"idMal":11,"episodes":12,"isAdult":false,"format":"TV","title":{{"userPreferred":"A"}},"coverImage":{{"large":"c"}}}}}}}}}}"#
        )
    }

    fn leak(s: String) -> &'static str {
        Box::leak(s.into_boxed_str())
    }

    fn revert_to(progress: u32) -> Kind {
        let Outcome::Sent(Some(before)) = ({
            let mock = Mock::start(vec![
                ("POST /", 200, leak(entry_reply("CURRENT", 0))),
                (
                    "POST /",
                    200,
                    r#"{"data":{"SaveMediaListEntry":{"id":77}}}"#,
                ),
            ]);
            let account = sample(Provider::Anilist, "a");
            let writer = Writer::for_test(&account, &mock.base());
            run(
                &writer,
                &job(Kind::Watched {
                    episode: progress,
                    total: Some(12),
                }),
                "2026-11-08",
            )
        }) else {
            panic!()
        };
        Kind::Revert {
            before: Some(before),
            wrote: vec![(ListStatus::Watching, 5), (ListStatus::Watching, 6)],
        }
    }

    #[test]
    fn a_revert_undoes_only_what_this_device_wrote() {
        let kind = revert_to(4);
        let mock = Mock::start(vec![
            ("POST /", 200, leak(entry_reply("CURRENT", 7))),
            ("POST /", 200, leak(entry_reply("CURRENT", 6))),
            (
                "POST /",
                200,
                r#"{"data":{"SaveMediaListEntry":{"id":77}}}"#,
            ),
        ]);
        let account = sample(Provider::Anilist, "a");
        let writer = Writer::for_test(&account, &mock.base());
        let Outcome::Conflict(remote) = run(&writer, &job(kind.clone()), "2026-11-08") else {
            panic!()
        };
        assert_eq!(remote.progress, 7);
        let Outcome::Sent(Some(entry)) = run(&writer, &job(kind), "2026-11-08") else {
            panic!()
        };
        assert_eq!(entry.progress, 4);
        assert_eq!(mock.requests().len(), 3);
        assert_eq!(mock.requests()[2].body["variables"]["progress"], 4);
    }

    #[test]
    fn only_the_oldest_job_of_a_show_is_due() {
        let mut queue = Queue::default();
        let mut first = job(Kind::Watched {
            episode: 5,
            total: None,
        });
        first.next_at = 100;
        queue.jobs.push(first);
        queue.jobs.push(job(Kind::Remove));
        assert!(queue.due(50).is_empty());
        assert_eq!(queue.due(100).len(), 1);
    }

    #[test]
    fn a_queued_seven_meeting_a_remote_nine_writes_nothing() {
        let mock = Mock::start(vec![("POST /", 200, leak(entry_reply("CURRENT", 9)))]);
        let account = sample(Provider::Anilist, "a");
        let writer = Writer::for_test(&account, &mock.base());
        let outcome = run(
            &writer,
            &job(Kind::Watched {
                episode: 7,
                total: Some(12),
            }),
            "2026-11-08",
        );
        assert_eq!(outcome, Outcome::Skipped);
        assert_eq!(mock.requests().len(), 1);
    }

    #[test]
    fn a_list_paused_elsewhere_comes_back_as_a_conflict() {
        let mock = Mock::start(vec![
            ("POST /", 200, leak(entry_reply("PAUSED", 3))),
            ("POST /", 200, leak(entry_reply("PAUSED", 3))),
        ]);
        let account = sample(Provider::Anilist, "a");
        let writer = Writer::for_test(&account, &mock.base());
        let watched = run(
            &writer,
            &job(Kind::Watched {
                episode: 4,
                total: Some(12),
            }),
            "2026-11-08",
        );
        assert!(matches!(watched, Outcome::Conflict(e) if e.status == ListStatus::Paused));
        let edit = run(
            &writer,
            &job(Kind::Edit {
                change: Change {
                    status: Some(ListStatus::Completed),
                    ..Change::default()
                },
                seen: Some(ListStatus::Watching),
                raise_only: false,
            }),
            "2026-11-08",
        );
        assert!(matches!(edit, Outcome::Conflict(e) if e.status == ListStatus::Paused));
        assert_eq!(mock.requests().len(), 2);
    }

    #[test]
    fn a_queued_seven_over_a_remote_five_is_sent_and_cached() {
        let mock = Mock::start(vec![
            ("POST /", 200, leak(entry_reply("CURRENT", 5))),
            (
                "POST /",
                200,
                r#"{"data":{"SaveMediaListEntry":{"id":77}}}"#,
            ),
        ]);
        let account = sample(Provider::Anilist, "a");
        let writer = Writer::for_test(&account, &mock.base());
        let Outcome::Sent(Some(entry)) = run(
            &writer,
            &job(Kind::Watched {
                episode: 7,
                total: Some(12),
            }),
            "2026-11-08",
        ) else {
            panic!()
        };
        assert_eq!(entry.progress, 7);
        assert_eq!(mock.requests()[1].body["variables"]["progress"], 7);
    }

    #[test]
    fn an_edited_status_applies_only_if_the_remote_status_is_unchanged() {
        let mock = Mock::start(vec![
            ("POST /", 200, leak(entry_reply("DROPPED", 5))),
            (
                "POST /",
                200,
                r#"{"data":{"SaveMediaListEntry":{"id":77}}}"#,
            ),
        ]);
        let account = sample(Provider::Anilist, "a");
        let writer = Writer::for_test(&account, &mock.base());
        let change = Change {
            status: Some(ListStatus::Watching),
            score: Some(70.0),
            ..Change::default()
        };
        let outcome = run(
            &writer,
            &job(Kind::Edit {
                change,
                seen: Some(ListStatus::Planning),
                raise_only: false,
            }),
            "2026-11-08",
        );
        assert!(matches!(outcome, Outcome::Conflict(e) if e.score_raw == 70.0));
        let vars = &mock.requests()[1].body["variables"];
        assert!(vars.get("status").is_none());
        assert_eq!(vars["score"], 70.0);
    }

    #[test]
    fn a_busy_local_pacer_waits_out_its_block() {
        struct Busy;
        impl crate::list::Gate for Busy {
            fn take(&self) -> bool {
                false
            }
            fn limited(&self, _secs: u64) {}
            fn blocked_for(&self) -> u64 {
                40
            }
        }
        let account = sample(Provider::Anilist, "a");
        let writer = Writer::gated_for_test(&account, &Busy, "http://127.0.0.1:9");
        let queued = job(Kind::Watched {
            episode: 2,
            total: None,
        });
        assert_eq!(run(&writer, &queued, "2026-11-08"), Outcome::Wait(40));
    }

    #[test]
    fn network_trouble_retries_with_backoff_and_a_dead_token_waits() {
        let account = sample(Provider::Anilist, "a");
        let writer = Writer::for_test(&account, "http://127.0.0.1:9");
        let queued = job(Kind::Watched {
            episode: 2,
            total: None,
        });
        let outcome = run(&writer, &queued, "2026-11-08");
        assert_eq!(outcome, Outcome::Retry);
        let mut queue = Queue::default();
        queue.push(queued.clone());
        queue.settle(&queued, &outcome, 1000);
        assert_eq!(queue.jobs[0].attempts, 0);
        assert_eq!(queue.jobs[0].retries, 1);
        assert_eq!(queue.jobs[0].next_at, 1060);
        assert!(queue.due(1000).is_empty());
        let mock = Mock::start(vec![("POST /", 401, "{}")]);
        let writer = Writer::for_test(&account, &mock.base());
        assert_eq!(run(&writer, &queued, "2026-11-08"), Outcome::Rejected);
    }

    #[test]
    fn a_mal_rate_limit_holds_every_mal_job_for_the_wait() {
        let mock = Mock::start(vec![(
            "GET /anime/11?fields=my_list_status%7Bstart_date,finish_date,num_times_rewatched,comments%7D,num_episodes,nsfw,media_type,alternative_titles",
            429,
            "{}",
        )]);
        let account = sample(Provider::Mal, "m");
        let writer = Writer::for_test(&account, &mock.base());
        let mal = Job {
            provider: Provider::Mal,
            ..job(Kind::Watched {
                episode: 2,
                total: None,
            })
        };
        let outcome = run(&writer, &mal, "2026-11-08");
        assert_eq!(outcome, Outcome::Wait(60));
        let other = Job {
            media: 2,
            ..mal.clone()
        };
        let anilist = job(Kind::Remove);
        let mut queue = Queue::default();
        queue.push(mal.clone());
        queue.push(other);
        queue.push(anilist);
        queue.settle(&mal, &Outcome::Wait(90), 1000);
        assert_eq!(queue.jobs[0].next_at, 1090);
        assert_eq!(queue.jobs[1].next_at, 1090);
        assert_eq!(queue.jobs[2].next_at, 0);
        assert_eq!(queue.jobs[0].retries, 0);
    }

    #[test]
    fn a_later_episode_replaces_an_earlier_one_and_old_jobs_expire() {
        let mut queue = Queue::default();
        queue.push(job(Kind::Watched {
            episode: 3,
            total: None,
        }));
        queue.push(job(Kind::Watched {
            episode: 2,
            total: None,
        }));
        queue.push(job(Kind::Watched {
            episode: 5,
            total: None,
        }));
        assert_eq!(queue.jobs.len(), 1);
        assert_eq!(
            queue.jobs[0].kind,
            Kind::Watched {
                episode: 5,
                total: None
            }
        );
        queue.push(job(Kind::Favourite { on: true }));
        queue.push(job(Kind::Favourite { on: true }));
        assert_eq!(queue.jobs.len(), 2);
        let done = queue.jobs[1].clone();
        let expired = queue.settle(&done, &Outcome::Sent(None), 100 + KEEP);
        assert!(queue.jobs.is_empty());
        assert_eq!(expired.len(), 1);
    }

    #[test]
    fn a_newer_episode_goes_last_and_a_remove_clears_earlier_episodes() {
        let watched = |episode| {
            job(Kind::Watched {
                episode,
                total: None,
            })
        };
        let mut queue = Queue::default();
        queue.push(watched(3));
        queue.push(job(Kind::Remove));
        assert_eq!(queue.jobs, vec![job(Kind::Remove)]);
        queue.push(watched(4));
        assert_eq!(queue.jobs, vec![job(Kind::Remove), watched(4)]);
        queue.push(job(Kind::Favourite { on: true }));
        queue.push(watched(5));
        assert_eq!(
            queue.jobs,
            vec![
                job(Kind::Remove),
                job(Kind::Favourite { on: true }),
                watched(5)
            ]
        );
    }

    #[test]
    fn only_real_errors_count_toward_giving_up() {
        let mut queue = Queue::default();
        let queued = job(Kind::Remove);
        queue.push(queued.clone());
        for _ in 0..20 {
            let held = queue.jobs[0].clone();
            queue.settle(&held, &Outcome::Retry, 1000);
        }
        assert_eq!(queue.jobs[0].attempts, 0);
        assert!(queue.jobs[0].next_at <= 1000 + 3600);
        let mock = Mock::start(vec![("DELETE /", 503, "{}"), ("POST /", 503, "{}")]);
        let account = sample(Provider::Anilist, "a");
        let writer = Writer::for_test(&account, &mock.base());
        let held = Job {
            attempts: GIVE_UP,
            ..queued
        };
        assert_eq!(run(&writer, &held, "2026-11-08"), Outcome::Retry);
    }

    #[test]
    fn moving_to_watching_never_lowers_the_remote_progress() {
        let mock = Mock::start(vec![
            ("POST /", 200, leak(entry_reply("PLANNING", 6))),
            (
                "POST /",
                200,
                r#"{"data":{"SaveMediaListEntry":{"id":77}}}"#,
            ),
        ]);
        let account = sample(Provider::Anilist, "a");
        let writer = Writer::for_test(&account, &mock.base());
        let change = Change {
            status: Some(ListStatus::Watching),
            progress: Some(2),
            ..Change::default()
        };
        let outcome = run(
            &writer,
            &job(Kind::Edit {
                change,
                seen: Some(ListStatus::Planning),
                raise_only: true,
            }),
            "2026-11-08",
        );
        let Outcome::Sent(Some(entry)) = outcome else {
            panic!()
        };
        assert_eq!(entry.progress, 6);
        let vars = &mock.requests()[1].body["variables"];
        assert!(vars.get("progress").is_none());
    }

    #[test]
    fn saved_through_the_store_and_cleared_when_empty() {
        let store = MemoryStore::new();
        let mut queue = Queue::default();
        queue.push(job(Kind::Remove));
        queue.save(&store).unwrap();
        assert_eq!(Queue::load(&store), queue);
        queue.drop_provider(Provider::Anilist);
        queue.save(&store).unwrap();
        assert_eq!(store.setting(KEY).unwrap(), None);
    }
}
