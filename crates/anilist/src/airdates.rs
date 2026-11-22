use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::api::Airing;
use crate::jikan::{Jikan, aired_episode};
use crate::pace::Priority;
use crate::{Deliver, Event};

const KEPT: Duration = Duration::from_secs(6 * 3600);
const EVERY: usize = 5;

pub(crate) struct Job {
    pub token: u64,
    pub airings: Vec<Airing>,
}

#[derive(Default)]
struct Known(HashMap<i64, (Instant, Vec<(u32, i64)>)>);

impl Known {
    fn fresh(&self, mal: i64) -> Option<&Vec<(u32, i64)>> {
        self.0
            .get(&mal)
            .filter(|(at, _)| at.elapsed() < KEPT)
            .map(|(_, aired)| aired)
    }
}

pub(crate) fn needs_dates(airing: &Airing) -> bool {
    airing.show.id < 0 && airing.show.id_mal.is_some()
}

pub(crate) fn refine(airings: &[Airing], known: &HashMap<i64, Vec<(u32, i64)>>) -> Vec<Airing> {
    airings
        .iter()
        .filter_map(|airing| {
            let aired = airing
                .show
                .id_mal
                .filter(|_| needs_dates(airing))
                .and_then(|mal| known.get(&mal));
            let Some(aired) = aired else {
                return Some(airing.clone());
            };
            let episode = match aired_episode(aired, airing.at, airing.show.episodes) {
                None => return Some(airing.clone()),
                Some(episode) => episode?,
            };
            let mut airing = airing.clone();
            airing.episode = episode;
            if airing.show.next_airing == Some(airing.at) {
                airing.show.next_episode = Some(episode);
            }
            Some(airing)
        })
        .collect()
}

pub(crate) fn run(
    rx: Receiver<Job>,
    mut jikan: Jikan,
    deliver: Deliver,
    cancelled: Arc<Mutex<HashSet<u64>>>,
) {
    jikan.priority = Priority::Background;
    let mut known = Known::default();
    let mut next = rx.recv().ok();
    while let Some(job) = next.take() {
        let dropped = || {
            cancelled
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&job.token)
        };
        let mut wanted: Vec<i64> = Vec::new();
        for mal in job
            .airings
            .iter()
            .filter(|a| needs_dates(a))
            .filter_map(|a| a.show.id_mal)
        {
            if !wanted.contains(&mal) {
                wanted.push(mal);
            }
        }
        let mut fetched = 0;
        for mal in wanted {
            if let Some(newer) = rx.try_iter().last() {
                next = Some(newer);
                break;
            }
            if dropped() {
                break;
            }
            if known.fresh(mal).is_some() {
                continue;
            }
            match jikan.aired(mal) {
                Ok(aired) => {
                    known.0.insert(mal, (Instant::now(), aired));
                }
                Err(e) => {
                    eprintln!("mio: Jikan air dates for {mal}: {e:#}");
                    if crate::jikan::gives_up(&e) {
                        break;
                    }
                    continue;
                }
            }
            fetched += 1;
            if fetched % EVERY == 0 {
                send(&deliver, &job, &known, false);
            }
        }
        if next.is_none() {
            if !dropped() {
                send(&deliver, &job, &known, true);
            }
            next = rx.recv().ok();
        }
    }
}

fn send(deliver: &Deliver, job: &Job, known: &Known, done: bool) {
    let fresh: HashMap<i64, Vec<(u32, i64)>> = job
        .airings
        .iter()
        .filter_map(|a| a.show.id_mal)
        .filter_map(|mal| Some((mal, known.fresh(mal)?.clone())))
        .collect();
    deliver(Event::Schedule {
        token: job.token,
        airings: refine(&job.airings, &fresh),
        done,
        stale: false,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Show;

    #[test]
    fn known_air_dates_renumber_or_drop_jikan_slots_only() {
        let day = 86_400;
        let first = 19_629;
        let slot = |week: i64| (first + 7 * week) * day + 14 * 3600;
        let jikan = Show {
            id: -7,
            id_mal: Some(7),
            episodes: Some(12),
            next_airing: Some(slot(6)),
            next_episode: Some(7),
            ..Show::default()
        };
        let anilist = Show {
            id: 70,
            id_mal: Some(7),
            ..Show::default()
        };
        let airings = vec![
            Airing {
                episode: 5,
                at: slot(4),
                show: jikan.clone(),
            },
            Airing {
                episode: 7,
                at: slot(6),
                show: jikan,
            },
            Airing {
                episode: 3,
                at: slot(6),
                show: anilist,
            },
        ];
        let aired: Vec<(u32, i64)> = (1..=4)
            .map(|n| (n, first + 7 * (n as i64 - 1)))
            .chain([(5, first + 35)])
            .collect();
        let known = HashMap::from([(7, aired)]);
        let out = refine(&airings, &known);
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].episode, out[0].show.next_episode), (6, Some(6)));
        assert_eq!(out[1].episode, 3);
        assert_eq!(refine(&airings, &HashMap::new()).len(), 3);
    }
}
