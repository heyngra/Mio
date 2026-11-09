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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Watched {
        episode: u32,
        total: Option<u32>,
    },
    Edit {
        change: Change,
        seen: Option<ListStatus>,
    },
    Remove,
    Favourite {
        on: bool,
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
    Sent(Option<Entry>),
    Skipped,
    Retry,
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
        let same = |j: &Job| j.provider == job.provider && j.media == job.media;
        match &job.kind {
            Kind::Watched { episode, .. } => {
                if let Some(old) = self
                    .jobs
                    .iter_mut()
                    .find(|j| same(j) && matches!(j.kind, Kind::Watched { .. }))
                {
                    if let Kind::Watched { episode: was, .. } = old.kind
                        && was >= *episode
                    {
                        return;
                    }
                    *old = job;
                    return;
                }
            }
            Kind::Favourite { .. } | Kind::Remove => {
                self.jobs.retain(|j| !(same(j) && j.kind == job.kind))
            }
            Kind::Edit { .. } => {}
        }
        self.jobs.push(job);
    }

    pub fn wake(&mut self) {
        for job in &mut self.jobs {
            job.next_at = 0;
        }
    }

    pub fn due(&self, now: u64) -> Vec<Job> {
        self.jobs
            .iter()
            .filter(|j| j.next_at <= now)
            .cloned()
            .collect()
    }

    pub fn settle(&mut self, job: &Job, outcome: &Outcome, now: u64) {
        let Some(at) = self.jobs.iter().position(|j| j == job) else {
            return;
        };
        match outcome {
            Outcome::Retry | Outcome::Rejected => {
                let held = &mut self.jobs[at];
                held.attempts += 1;
                let wait = 30u64.saturating_mul(1 << held.attempts.min(7)).min(3600);
                held.next_at = now
                    + if matches!(outcome, Outcome::Rejected) {
                        0
                    } else {
                        wait
                    };
            }
            _ => {
                self.jobs.remove(at);
            }
        }
        self.jobs
            .retain(|j| now.saturating_sub(j.created_at) < KEEP);
    }

    pub fn for_provider(&self, provider: Provider) -> usize {
        self.jobs.iter().filter(|j| j.provider == provider).count()
    }

    pub fn drop_provider(&mut self, provider: Provider) {
        self.jobs.retain(|j| j.provider != provider);
    }
}

pub fn run(writer: &Writer, job: &Job, today: &str) -> Outcome {
    match attempt(writer, job, today) {
        Ok(outcome) => outcome,
        Err(Error::Rejected) => Outcome::Rejected,
        Err(Error::Unreachable | Error::Limited(_)) => Outcome::Retry,
        Err(Error::Expired) => Outcome::Retry,
        Err(Error::Unexpected(why)) if job.attempts + 1 >= GIVE_UP => Outcome::Dropped(why),
        Err(Error::Unexpected(_)) => Outcome::Retry,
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
                    Ok(Outcome::Sent(Some(applied(remote, &change, job, *total))))
                }
                Decision::Ask(_) | Decision::Nothing => Ok(Outcome::Skipped),
            }
        }
        Kind::Edit { change, seen } => {
            let remote = writer.fetch(target)?.entry;
            let mut change = change.clone();
            if change.status.is_some() && remote.as_ref().map(|e| e.status) != *seen {
                change.status = None;
            }
            if change.is_empty() {
                return Ok(Outcome::Skipped);
            }
            writer.send(target, &change)?;
            Ok(Outcome::Sent(Some(applied(remote, &change, job, None))))
        }
        Kind::Remove => {
            writer.remove(target)?;
            Ok(Outcome::Sent(None))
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
            }),
            "2026-11-08",
        );
        assert!(matches!(outcome, Outcome::Sent(_)));
        let vars = &mock.requests()[1].body["variables"];
        assert!(vars.get("status").is_none());
        assert_eq!(vars["score"], 70.0);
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
        assert_eq!(queue.jobs[0].attempts, 1);
        assert_eq!(queue.jobs[0].next_at, 1060);
        assert!(queue.due(1000).is_empty());
        let mock = Mock::start(vec![("POST /", 401, "{}")]);
        let writer = Writer::for_test(&account, &mock.base());
        assert_eq!(run(&writer, &queued, "2026-11-08"), Outcome::Rejected);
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
        queue.settle(&done, &Outcome::Sent(None), 100 + KEEP);
        assert!(queue.jobs.is_empty());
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
