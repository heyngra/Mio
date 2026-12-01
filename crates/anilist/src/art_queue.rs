use super::*;

pub(crate) enum ArtTry {
    Got(Picture),
    Missing,
    Wait(Instant),
    Again(Duration),
}

pub(crate) struct ArtJob {
    pub(crate) url: String,
    pub(crate) kind: ArtKind,
    pub(crate) tries: u32,
    pub(crate) asked: Instant,
}

#[derive(Default)]
pub(crate) struct ArtQueue {
    pub(crate) state: Mutex<ArtState>,
    pub(crate) ready: Condvar,
}

#[derive(Default)]
pub(crate) struct ArtState {
    pub(crate) asked: VecDeque<ArtJob>,
    pub(crate) owed: Vec<(Instant, ArtJob)>,
    pub(crate) closed: bool,
}

impl ArtState {
    pub(crate) fn newest_first(&mut self) -> Option<ArtJob> {
        let newest = self.asked.iter().map(|job| job.asked).max()?;
        let index = self
            .asked
            .iter()
            .position(|job| job.asked + ART_BURST >= newest)?;
        self.asked.remove(index)
    }
}

impl ArtQueue {
    pub(crate) fn lock(&self) -> MutexGuard<'_, ArtState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn ask(&self, url: String, kind: ArtKind) {
        self.lock().asked.push_back(ArtJob {
            url,
            kind,
            tries: 0,
            asked: Instant::now(),
        });
        self.ready.notify_one();
    }

    pub(crate) fn again(&self, job: ArtJob, at: Instant) {
        self.lock().owed.push((at, job));
        self.ready.notify_all();
    }

    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_all();
    }

    pub(crate) fn next(&self) -> Option<ArtJob> {
        let mut state = self.lock();
        loop {
            let time = Instant::now();
            let owed = std::mem::take(&mut state.owed);
            for (at, job) in owed {
                if at <= time {
                    state.asked.push_back(job);
                } else {
                    state.owed.push((at, job));
                }
            }
            if let Some(job) = state.newest_first() {
                return Some(job);
            }
            if state.closed {
                return None;
            }
            let until_due = state
                .owed
                .iter()
                .map(|(at, _)| at.saturating_duration_since(time))
                .min();
            state = match until_due {
                Some(wait) => {
                    self.ready
                        .wait_timeout(state, wait)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self
                    .ready
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }
}

struct Permits {
    free: Mutex<usize>,
    freed: Condvar,
}

static DECODE: Permits = Permits {
    free: Mutex::new(DECODE_THREADS),
    freed: Condvar::new(),
};

struct DecodePermit;

impl Drop for DecodePermit {
    fn drop(&mut self) {
        *DECODE.free.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        DECODE.freed.notify_one();
    }
}

fn decode_limited(bytes: &[u8], kind: ArtKind) -> anyhow::Result<(Picture, Vec<u8>)> {
    let mut free = DECODE.free.lock().unwrap_or_else(|e| e.into_inner());
    while *free == 0 {
        free = DECODE.freed.wait(free).unwrap_or_else(|e| e.into_inner());
    }
    *free -= 1;
    drop(free);
    let _permit = DecodePermit;
    art::decode(bytes, kind)
}

pub(crate) fn art_worker(
    store: &dyn Store,
    deliver: &Deliver,
    gate: &Gate,
    queue: &ArtQueue,
    saved: &AtomicU32,
    agent: mio_http::ureq::Agent,
) {
    let mut http = Http::new(agent);
    while let Some(job) = queue.next() {
        let (picture, missing) =
            match fetch_art(store, &mut http, gate, deliver, &job.url, job.kind) {
                ArtTry::Got(picture) => (Some(picture), false),
                ArtTry::Missing => (None, true),
                ArtTry::Wait(at) => {
                    queue.again(job, at.max(Instant::now() + ART_BURST));
                    continue;
                }
                ArtTry::Again(wait) if job.tries + 1 < ART_TRIES => {
                    let at = Instant::now() + wait.max(RETRY_FLOOR);
                    queue.again(
                        ArtJob {
                            tries: job.tries + 1,
                            ..job
                        },
                        at,
                    );
                    continue;
                }
                ArtTry::Again(_) => (None, false),
            };
        if picture.is_some() && saved.fetch_add(1, Ordering::Relaxed) % TRIM_EVERY == TRIM_EVERY - 1
        {
            trim_cache(store);
        }
        deliver(Event::Art {
            url: job.url,
            kind: job.kind,
            picture,
            missing,
        });
    }
}

pub(crate) fn fetch_art(
    store: &dyn Store,
    http: &mut Http,
    gate: &Gate,
    deliver: &Deliver,
    url: &str,
    kind: ArtKind,
) -> ArtTry {
    if let Some(bytes) = art::inline(url) {
        return match decode_limited(&bytes, kind) {
            Ok((picture, _)) => ArtTry::Got(picture),
            Err(e) => {
                eprintln!("mio: inline artwork: {e:#}");
                ArtTry::Missing
            }
        };
    }
    let name = art_blob(url, kind);
    if let Some(bytes) = store.blob(&name).ok().flatten()
        && let Ok((picture, _)) = decode_limited(&bytes, kind)
    {
        return ArtTry::Got(picture);
    }
    if let Some(bytes) = store.shared(SHARED_ART, &art_query(url, kind))
        && let Ok((picture, _)) = decode_limited(&bytes, kind)
    {
        if let Err(e) = store.set_blob(&name, &bytes) {
            eprintln!("mio: cannot cache artwork: {e:#}");
        }
        return ArtTry::Got(picture);
    }
    if let Some(at) = gate.reopens() {
        return ArtTry::Wait(at);
    }
    let generation = gate.generation();
    match http.image(url) {
        Ok(Some(bytes)) => match decode_limited(&bytes, kind) {
            Ok((picture, cached)) => {
                gate.ok();
                if let Err(e) = store.set_blob(&name, &cached) {
                    eprintln!("mio: cannot cache artwork: {e:#}");
                }
                store.share(SHARED_ART, &art_query(url, kind), &cached);
                ArtTry::Got(picture)
            }
            Err(e) => {
                eprintln!("mio: {url}: {e:#}");
                ArtTry::Missing
            }
        },
        Ok(None) => ArtTry::Missing,
        Err(e) if is_offline(&e) => {
            if gate.fail(generation) == Some(true) {
                deliver(Event::Offline);
            }
            ArtTry::Wait(gate.reopens().unwrap_or_else(Instant::now))
        }
        Err(e) if http::is_refused(&e) => {
            eprintln!("mio: {url}: {e:#}");
            ArtTry::Missing
        }
        Err(e) => {
            let wait = http::limited_until(&e).map_or(ART_RETRY, |until| {
                until.saturating_duration_since(Instant::now())
            });
            eprintln!("mio: {url}: {e:#}");
            ArtTry::Again(wait)
        }
    }
}
