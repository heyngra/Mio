use super::*;

pub(crate) enum ArtTry {
    Got { picture: Picture, stored: bool },
    Missing,
    Wait(Instant),
    Again(Duration),
}

const MAX_ASKED_ART: usize = 256;
const DECODE_BYTE_BUDGET: usize = 128 << 20;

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
        let newest = self.asked.back()?.asked;
        let index = self
            .asked
            .iter()
            .rposition(|job| job.asked + ART_BURST < newest)
            .map_or(0, |i| i + 1);
        if index < self.asked.len() {
            self.asked.remove(index)
        } else {
            self.asked.pop_back()
        }
    }
}

impl ArtQueue {
    pub(crate) fn lock(&self) -> MutexGuard<'_, ArtState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn ask(&self, url: String, kind: ArtKind) {
        let mut state = self.lock();
        if let Some(pos) = state
            .asked
            .iter()
            .position(|job| job.kind == kind && job.url == url)
        {
            if let Some(mut job) = state.asked.remove(pos) {
                job.asked = Instant::now();
                state.asked.push_back(job);
            }
            self.ready.notify_one();
            return;
        }
        while state.asked.len() >= MAX_ASKED_ART {
            state.asked.pop_front();
        }
        state.asked.push_back(ArtJob {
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
            let mut i = 0;
            while i < state.owed.len() {
                if state.owed[i].0 <= time {
                    let (_, mut job) = state.owed.swap_remove(i);
                    job.asked = time;
                    state.asked.push_back(job);
                } else {
                    i += 1;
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

struct DecodeBudget {
    free: usize,
    in_use_bytes: usize,
}

struct Permits {
    state: Mutex<DecodeBudget>,
    freed: Condvar,
}

static DECODE: Permits = Permits {
    state: Mutex::new(DecodeBudget {
        free: DECODE_THREADS,
        in_use_bytes: 0,
    }),
    freed: Condvar::new(),
};

struct DecodePermit {
    bytes: usize,
}

impl Drop for DecodePermit {
    fn drop(&mut self) {
        let mut budget = DECODE.state.lock().unwrap_or_else(|e| e.into_inner());
        budget.free += 1;
        budget.in_use_bytes = budget.in_use_bytes.saturating_sub(self.bytes);
        DECODE.freed.notify_all();
    }
}

fn acquire_decode_permit(bytes: &[u8], kind: ArtKind) -> DecodePermit {
    let est = art::estimated_decode_bytes(bytes, kind);
    let mut budget = DECODE.state.lock().unwrap_or_else(|e| e.into_inner());
    while budget.free == 0
        || (budget.free < DECODE_THREADS
            && budget.in_use_bytes.saturating_add(est) > DECODE_BYTE_BUDGET)
    {
        budget = DECODE.freed.wait(budget).unwrap_or_else(|e| e.into_inner());
    }
    budget.free -= 1;
    budget.in_use_bytes = budget.in_use_bytes.saturating_add(est);
    DecodePermit { bytes: est }
}

fn decode_limited(bytes: &[u8], kind: ArtKind) -> anyhow::Result<(Picture, Vec<u8>)> {
    let _permit = acquire_decode_permit(bytes, kind);
    art::decode(bytes, kind)
}

fn decode_picture_limited(bytes: &[u8], kind: ArtKind) -> anyhow::Result<Picture> {
    let _permit = acquire_decode_permit(bytes, kind);
    art::decode_picture(bytes, kind)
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
        let (picture, missing, stored) =
            match fetch_art(store, &mut http, gate, deliver, &job.url, job.kind) {
                ArtTry::Got { picture, stored } => (Some(picture), false, stored),
                ArtTry::Missing => (None, true, false),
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
                ArtTry::Again(_) => (None, false, false),
            };
        deliver(Event::Art {
            url: job.url,
            kind: job.kind,
            picture,
            missing,
        });
        if stored && saved.fetch_add(1, Ordering::Relaxed) % TRIM_EVERY == TRIM_EVERY - 1 {
            trim_cache(store);
        }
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
        return match decode_picture_limited(&bytes, kind) {
            Ok(picture) => ArtTry::Got {
                picture,
                stored: false,
            },
            Err(e) => {
                eprintln!("mio: inline artwork: {e:#}");
                ArtTry::Missing
            }
        };
    }
    let name = art_blob(url, kind);
    if let Some(bytes) = store.blob(&name).ok().flatten()
        && let Ok(picture) = decode_picture_limited(&bytes, kind)
    {
        return ArtTry::Got {
            picture,
            stored: false,
        };
    }
    if let Some(bytes) = store.shared(SHARED_ART, &art_query(url, kind))
        && let Ok(picture) = decode_picture_limited(&bytes, kind)
    {
        let stored = match store.set_blob(&name, &bytes) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("mio: cannot cache artwork: {e:#}");
                false
            }
        };
        return ArtTry::Got { picture, stored };
    }
    if let Some(at) = gate.reopens() {
        return ArtTry::Wait(at);
    }
    let generation = gate.generation();
    match http.image(url) {
        Ok(Some(bytes)) => match decode_limited(&bytes, kind) {
            Ok((picture, cached)) => {
                gate.ok();
                let stored = match store.set_blob(&name, &cached) {
                    Ok(()) => true,
                    Err(e) => {
                        eprintln!("mio: cannot cache artwork: {e:#}");
                        false
                    }
                };
                store.share(SHARED_ART, &art_query(url, kind), &cached);
                ArtTry::Got { picture, stored }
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
