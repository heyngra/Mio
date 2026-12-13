use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rquickjs::loader::{Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{
    ArrayBuffer, CaughtError, Context, Ctx, Error, Exception, Function, Module, Object, Runtime,
};
use url::Url;

use crate::http::{self, Guards, Http};

#[derive(Default)]
pub struct ModuleStore {
    pub code: HashMap<String, String>,
    pub alias: HashMap<String, String>,
}

pub type Modules = Arc<Mutex<ModuleStore>>;
pub type Done = Box<dyn FnOnce(Result<String, String>) + Send>;

pub const ANITOMY_MODULE: &str = "anitomyscript";

#[derive(Debug, Clone)]
pub struct Config {
    pub memory_limit: usize,
    pub query_timeout: Duration,
    pub check_timeout: Duration,
    pub slice_limit: Duration,
    pub request_timeout: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            memory_limit: 64 << 20,
            query_timeout: Duration::from_secs(20),
            check_timeout: Duration::from_secs(10),
            slice_limit: Duration::from_secs(3),
            request_timeout: http::REQUEST_TIMEOUT,
        }
    }
}

pub enum Job {
    Load {
        entry: String,
        settings: String,
    },
    LoadBundle {
        entry: String,
        settings: String,
        modules: Modules,
    },
    Search {
        method: String,
        query: String,
    },
    Validate,
    SetSettings {
        settings: String,
    },
}

enum Msg {
    Job {
        key: String,
        job: Job,
        timeout: Duration,
        done: Done,
    },
    Forget {
        key: String,
    },
    FetchDone {
        ctx: u64,
        id: u32,
        result: Result<http::Response, String>,
    },
    SetTimer {
        ctx: u64,
        id: u32,
        ms: f64,
    },
    ClearTimer {
        ctx: u64,
        id: u32,
    },
    CallDone {
        ctx: u64,
        call: u32,
        ok: bool,
        text: String,
    },
    Stop,
}

#[derive(Clone)]
pub struct Handle {
    inner: Arc<Inner>,
}

struct Inner {
    tx: Sender<Msg>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
    }
}

impl Handle {
    pub fn spawn(config: Config, modules: Modules, guards: Arc<Guards>) -> Handle {
        let (tx, rx) = channel();
        let handle = Handle {
            inner: Arc::new(Inner { tx: tx.clone() }),
        };
        thread::Builder::new()
            .name("extensions".into())
            .spawn(move || {
                if let Err(e) = event_loop(config, modules, guards, tx, rx) {
                    eprintln!("extensions: the runtime stopped: {e}");
                }
            })
            .expect("can start the extension thread");
        handle
    }

    pub fn run(&self, key: &str, job: Job, timeout: Duration, done: Done) {
        let msg = Msg::Job {
            key: key.into(),
            job,
            timeout,
            done,
        };
        if let Err(std::sync::mpsc::SendError(Msg::Job { done, .. })) = self.inner.tx.send(msg) {
            done(Err("the extension runtime is not running".into()));
        }
    }

    pub fn forget(&self, key: &str) {
        let _ = self.inner.tx.send(Msg::Forget { key: key.into() });
    }
}

struct Pending {
    key: String,
    timeout: Duration,
    deadline: Instant,
    done: Done,
}

struct Source {
    context: Context,
    runtime: Runtime,
    id: u64,
    limits: Arc<Limits>,
}

#[derive(Default)]
struct Limits {
    queued: AtomicUsize,
    timers: AtomicUsize,
    fetches: AtomicUsize,
    gone: AtomicBool,
}

impl Limits {
    fn take(&self, count: &AtomicUsize, max: usize) -> bool {
        if count.fetch_add(1, Ordering::AcqRel) >= max {
            count.fetch_sub(1, Ordering::AcqRel);
            return false;
        }
        true
    }

    fn queue(&self) -> bool {
        self.take(&self.queued, MAX_QUEUED)
    }
}

fn give_back(count: &AtomicUsize) {
    let _ = count.try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1));
}

const MAX_QUEUED: usize = 4096;
const MAX_TIMERS: usize = 1024;
const MAX_FETCHES: usize = 16;
const MAX_REQUEST_BODY: usize = 1 << 20;
const MAX_LOG: usize = 500;
const LOG_WINDOW: Duration = Duration::from_secs(10);
const LOG_LINES: u32 = 100;
const IDLE_WINDOW: Duration = Duration::from_secs(60);
const IDLE_CPU: Duration = Duration::from_secs(1);
const IDLE_WAKES: u32 = 1200;
const MIN_TIMER_MS: f64 = 4.0;

struct Idle {
    since: Instant,
    cpu: Duration,
    wakes: u32,
}

struct Recipe {
    entry: String,
    settings: String,
    modules: Modules,
}

fn describe(ctx: &Ctx<'_>, error: Error) -> String {
    let text = CaughtError::from_error(ctx, error).to_string();
    text.lines()
        .next()
        .unwrap_or("unknown error")
        .trim()
        .to_string()
}

const TURN: Duration = Duration::from_millis(100);

struct Sandbox {
    config: Config,
    modules: Modules,
    tx: Sender<Msg>,
    fetch: Sender<Fetch>,
    epoch: Instant,
    slice_deadline: Arc<AtomicU64>,
    sources: HashMap<String, Source>,
    by_id: HashMap<u64, String>,
    recipes: HashMap<String, Recipe>,
    next_ctx: u64,
    timers: BinaryHeap<Reverse<(Instant, u64, u32)>>,
    active: HashSet<String>,
    idle: HashMap<u64, Idle>,
}

impl Sandbox {
    fn arm(&self) {
        self.arm_for(self.config.slice_limit);
    }

    fn arm_for(&self, duration: Duration) {
        let limit = self.epoch.elapsed() + duration;
        self.slice_deadline
            .store(limit.as_nanos() as u64, Ordering::Relaxed);
    }

    fn disarm(&self) {
        self.slice_deadline.store(u64::MAX, Ordering::Relaxed);
    }

    fn source(&self, ctx: u64) -> Option<&Source> {
        self.by_id.get(&ctx).and_then(|k| self.sources.get(k))
    }

    fn drop_source(&mut self, key: &str) {
        if let Some(source) = self.sources.remove(key) {
            source.limits.gone.store(true, Ordering::Release);
            self.by_id.remove(&source.id);
            self.idle.remove(&source.id);
            self.timers.retain(|Reverse((_, ctx, _))| *ctx != source.id);
        }
    }

    fn limits(&self, ctx: u64) -> Option<&Limits> {
        self.source(ctx).map(|s| &*s.limits)
    }

    fn charge(&mut self, ctx: u64, spent: Duration) {
        let Some(key) = self.by_id.get(&ctx).cloned() else {
            return;
        };
        if self.active.contains(&key) {
            self.idle.remove(&ctx);
            return;
        }
        let now = Instant::now();
        let idle = self.idle.entry(ctx).or_insert(Idle {
            since: now,
            cpu: Duration::ZERO,
            wakes: 0,
        });
        if now.duration_since(idle.since) > IDLE_WINDOW {
            *idle = Idle {
                since: now,
                cpu: Duration::ZERO,
                wakes: 0,
            };
        }
        idle.cpu += spent;
        idle.wakes += 1;
        if idle.cpu > IDLE_CPU || idle.wakes > IDLE_WAKES {
            eprintln!("extensions: {key} kept running with nothing to do and was stopped");
            self.drop_source(&key);
        }
    }

    fn create(&mut self, key: &str, modules: Modules) -> Result<(), String> {
        self.drop_source(key);
        let runtime = Runtime::new().map_err(|e| e.to_string())?;
        runtime.set_memory_limit(self.config.memory_limit);
        runtime.set_max_stack_size(512 * 1024);
        runtime.set_loader(Resolve, Load { modules });
        let (epoch, deadline) = (self.epoch, self.slice_deadline.clone());
        runtime.set_interrupt_handler(Some(Box::new(move || {
            epoch.elapsed().as_nanos() as u64 > deadline.load(Ordering::Relaxed)
        })));
        let context = Context::full(&runtime).map_err(|e| e.to_string())?;
        self.next_ctx += 1;
        let id = self.next_ctx;
        let limits = Arc::new(Limits::default());
        self.arm();
        let installed = context.with(|c| install(&c, id, key, &self.tx, &self.fetch, &limits));
        self.disarm();
        installed.map_err(|e| format!("setting up the sandbox failed: {e}"))?;
        self.sources.insert(
            key.to_string(),
            Source {
                context,
                runtime,
                id,
                limits,
            },
        );
        self.by_id.insert(id, key.to_string());
        Ok(())
    }

    fn call(&self, key: &str, call: u32, func: &str, a: String, b: String) -> Result<(), String> {
        let source = self
            .sources
            .get(key)
            .ok_or_else(|| format!("{key} is not loaded"))?;
        self.arm();
        let outcome = source.context.with(|c| {
            let run: Function = c.globals().get("__run").map_err(|e| describe(&c, e))?;
            run.call::<_, ()>((call, func, a, b))
                .map_err(|e| describe(&c, e))
        });
        self.disarm();
        outcome.map_err(|e| {
            if e.contains("interrupted") {
                "it ran for too long and was stopped".to_string()
            } else {
                e
            }
        })
    }

    fn start_job(&mut self, key: &str, job: Job, call: u32) -> Result<(), String> {
        match &job {
            Job::Load { entry, settings }
            | Job::LoadBundle {
                entry, settings, ..
            } => {
                let modules = match &job {
                    Job::LoadBundle { modules, .. } => modules.clone(),
                    _ => self.modules.clone(),
                };
                self.recipes.insert(
                    key.to_string(),
                    Recipe {
                        entry: entry.clone(),
                        settings: settings.clone(),
                        modules: modules.clone(),
                    },
                );
                self.create(key, modules)?;
            }
            Job::SetSettings { settings } => {
                if let Some(recipe) = self.recipes.get_mut(key) {
                    recipe.settings.clone_from(settings);
                }
            }
            Job::Search { .. } | Job::Validate => {}
        }
        if !self.sources.contains_key(key)
            && let Some(recipe) = self.recipes.get(key)
        {
            let (entry, settings, modules) = (
                recipe.entry.clone(),
                recipe.settings.clone(),
                recipe.modules.clone(),
            );
            self.create(key, modules)?;
            self.call(key, 0, "__init", entry, settings)?;
        }
        let (func, a, b) = match job {
            Job::Load { entry, settings }
            | Job::LoadBundle {
                entry, settings, ..
            } => ("__init", entry, settings),
            Job::Search { method, query } => ("__call", method, query),
            Job::Validate => ("__call", "validate".to_string(), String::new()),
            Job::SetSettings { settings } => ("__setSettings", settings, String::new()),
        };
        self.call(key, call, func, a, b)
    }

    fn fire_timer(&self, ctx: u64, id: u32) -> Duration {
        let Some(source) = self.source(ctx) else {
            return Duration::ZERO;
        };
        give_back(&source.limits.timers);
        let start = Instant::now();
        self.arm();
        source.context.with(|c| {
            let fire: rquickjs::Result<Function> = c.globals().get("__timerFire");
            if let Err(e) = fire.and_then(|f| f.call::<_, ()>((id,))) {
                eprintln!("extensions: a timer failed: {}", describe(&c, e));
            }
        });
        self.disarm();
        start.elapsed()
    }

    fn deliver(&self, ctx: u64, id: u32, result: Result<http::Response, String>) -> Duration {
        let Some(source) = self.source(ctx) else {
            return Duration::ZERO;
        };
        let start = Instant::now();
        self.arm();
        source.context.with(|c| {
            let outcome = (|| -> rquickjs::Result<()> {
                let done: Function = c.globals().get("__fetchDone")?;
                match result {
                    Ok(r) => {
                        let meta = serde_json::json!({
                            "status": r.status, "statusText": r.status_text, "url": r.url, "headers": r.headers,
                        });
                        let body = ArrayBuffer::new(c.clone(), r.body)?;
                        done.call::<_, ()>((id, true, meta.to_string(), body))
                    }
                    Err(message) => done.call::<_, ()>((id, false, message, rquickjs::Undefined)),
                }
            })();
            if let Err(e) = outcome {
                eprintln!("extensions: delivering a response failed: {}", describe(&c, e));
            }
        });
        self.disarm();
        start.elapsed()
    }

    fn run_pending_jobs(&self) -> Vec<(u64, Duration)> {
        let mut spent = Vec::new();
        for source in self.sources.values() {
            if !source.runtime.is_job_pending() {
                continue;
            }
            let start = Instant::now();
            let turn = start + TURN.min(self.config.slice_limit);
            source.context.with(|ctx| {
                while let Some(remaining) = turn.checked_duration_since(Instant::now()) {
                    if remaining.is_zero() {
                        break;
                    }
                    self.arm_for(remaining);
                    if ctx.drain_jobs().is_ok() {
                        break;
                    }
                }
            });
            spent.push((source.id, start.elapsed()));
        }
        self.disarm();
        spent
    }

    fn jobs_pending(&self) -> bool {
        self.sources.values().any(|s| s.runtime.is_job_pending())
    }
}

fn event_loop(
    config: Config,
    modules: Modules,
    guards: Arc<Guards>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
) -> Result<(), String> {
    let fetch = fetch_pool(Http::new(config.request_timeout), guards, &tx);
    let mut sandbox = Sandbox {
        config,
        modules,
        tx,
        fetch,
        epoch: Instant::now(),
        slice_deadline: Arc::new(AtomicU64::new(u64::MAX)),
        sources: HashMap::new(),
        by_id: HashMap::new(),
        recipes: HashMap::new(),
        next_ctx: 0,
        timers: BinaryHeap::new(),
        active: HashSet::new(),
        idle: HashMap::new(),
    };
    let mut next_call = 0u32;
    let mut calls: HashMap<u32, Pending> = HashMap::new();

    loop {
        let now = Instant::now();
        let mut wake = sandbox.timers.peek().map(|Reverse((at, _, _))| *at);
        if sandbox.jobs_pending() {
            wake = Some(now);
        }
        for call in calls.values() {
            wake = Some(wake.map_or(call.deadline, |w| w.min(call.deadline)));
        }
        let msg = match wake {
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(now)) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            },
            None => match rx.recv() {
                Ok(msg) => Some(msg),
                Err(_) => return Ok(()),
            },
        };

        if let Some(msg) = msg {
            match msg {
                Msg::Stop => return Ok(()),
                Msg::Forget { key } => {
                    sandbox.drop_source(&key);
                    sandbox.recipes.remove(&key);
                    let removed: Vec<_> = calls
                        .iter()
                        .filter(|(_, pending)| pending.key == key)
                        .map(|(id, _)| *id)
                        .collect();
                    for id in removed {
                        if let Some(pending) = calls.remove(&id) {
                            (pending.done)(Err(
                                "the extension changed while the request was running".into(),
                            ));
                        }
                    }
                }
                Msg::CallDone {
                    ctx,
                    call,
                    ok,
                    text,
                } => {
                    if let Some(limits) = sandbox.limits(ctx) {
                        give_back(&limits.queued);
                    }
                    let owner = sandbox.by_id.get(&ctx);
                    if calls.get(&call).is_some_and(|p| Some(&p.key) == owner)
                        && let Some(pending) = calls.remove(&call)
                    {
                        (pending.done)(if ok { Ok(text) } else { Err(text) });
                    }
                }
                Msg::SetTimer { ctx, id, ms } => {
                    if let Some(limits) = sandbox.limits(ctx) {
                        give_back(&limits.queued);
                        let ms = if ms.is_finite() {
                            ms.clamp(MIN_TIMER_MS, i32::MAX as f64)
                        } else {
                            MIN_TIMER_MS
                        };
                        sandbox.timers.push(Reverse((
                            Instant::now() + Duration::from_secs_f64(ms / 1000.0),
                            ctx,
                            id,
                        )));
                    }
                }
                Msg::ClearTimer { ctx, id } => {
                    if let Some(limits) = sandbox.limits(ctx) {
                        give_back(&limits.queued);
                        let before = sandbox.timers.len();
                        sandbox
                            .timers
                            .retain(|Reverse((_, c, t))| (*c, *t) != (ctx, id));
                        if let Some(limits) = sandbox.limits(ctx) {
                            for _ in sandbox.timers.len()..before {
                                give_back(&limits.timers);
                            }
                        }
                    }
                }
                Msg::FetchDone { ctx, id, result } => {
                    let spent = sandbox.deliver(ctx, id, result);
                    sandbox.active = calls.values().map(|c| c.key.clone()).collect();
                    sandbox.charge(ctx, spent);
                }
                Msg::Job {
                    key,
                    job,
                    timeout,
                    done,
                } => {
                    next_call += 1;
                    let call = next_call;
                    match sandbox.start_job(&key, job, call) {
                        Ok(()) => {
                            calls.insert(
                                call,
                                Pending {
                                    key,
                                    timeout,
                                    deadline: Instant::now() + timeout,
                                    done,
                                },
                            );
                        }
                        Err(e) => done(Err(e)),
                    }
                }
            }
        }

        sandbox.active = calls.values().map(|c| c.key.clone()).collect();
        let now = Instant::now();
        while let Some(Reverse((at, ctx, id))) = sandbox.timers.peek().copied() {
            if at > now {
                break;
            }
            sandbox.timers.pop();
            let spent = sandbox.fire_timer(ctx, id);
            sandbox.charge(ctx, spent);
        }

        for (ctx, spent) in sandbox.run_pending_jobs() {
            sandbox.charge(ctx, spent);
        }

        let now = Instant::now();
        let expired: Vec<String> = calls
            .values()
            .filter(|c| c.deadline <= now)
            .map(|c| c.key.clone())
            .collect();
        for key in expired {
            let stopped: Vec<u32> = calls
                .iter()
                .filter(|(_, c)| c.key == key)
                .map(|(id, _)| *id)
                .collect();
            for id in stopped {
                if let Some(pending) = calls.remove(&id) {
                    (pending.done)(Err(format!(
                        "{} did not answer within {} s",
                        pending.key,
                        pending.timeout.as_secs_f32().ceil()
                    )));
                }
            }
            sandbox.drop_source(&key);
        }
    }
}

type Fetch = (u64, Arc<str>, u32, http::Request, Arc<Limits>);

const FETCH_WORKERS: usize = 8;

fn fetch_pool(http: Http, guards: Arc<Guards>, done: &Sender<Msg>) -> Sender<Fetch> {
    let (tx, rx) = channel::<Fetch>();
    let rx = Arc::new(Mutex::new(rx));
    for _ in 0..FETCH_WORKERS {
        let (rx, http, guards, done) = (rx.clone(), http.clone(), guards.clone(), done.clone());
        thread::spawn(move || {
            loop {
                let next = rx.lock().unwrap().recv();
                let Ok((ctx, key, id, request, limits)) = next else {
                    return;
                };
                if limits.gone.load(Ordering::Acquire) {
                    continue;
                }
                let result = http
                    .send_as(&guards, &key, request)
                    .map_err(|e| e.to_string());
                give_back(&limits.fetches);
                let _ = done.send(Msg::FetchDone { ctx, id, result });
            }
        });
    }
    tx
}

fn install<'js>(
    c: &Ctx<'js>,
    id: u64,
    key: &str,
    tx: &Sender<Msg>,
    fetch: &Sender<Fetch>,
    limits: &Arc<Limits>,
) -> rquickjs::Result<()> {
    let host = Object::new(c.clone())?;

    let name = key.to_string();
    let budget = std::cell::Cell::new((Instant::now(), 0u32));
    host.set(
        "log",
        Function::new(c.clone(), move |level: String, message: String| {
            if level == "debug" || level == "trace" {
                return;
            }
            let (since, lines) = budget.get();
            let (since, lines) = if since.elapsed() > LOG_WINDOW {
                (Instant::now(), 0)
            } else {
                (since, lines)
            };
            budget.set((since, lines.saturating_add(1)));
            if lines >= LOG_LINES {
                if lines == LOG_LINES {
                    eprintln!("[{name}] too many log lines, dropping the rest for a while");
                }
                return;
            }
            let level: String = level
                .chars()
                .filter(char::is_ascii_alphabetic)
                .take(8)
                .collect();
            let message: String = message
                .chars()
                .take(MAX_LOG)
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .collect();
            eprintln!("[{name}] {level}: {message}");
        })?,
    )?;

    {
        let fetch = fetch.clone();
        let key: Arc<str> = Arc::from(key);
        let limits = limits.clone();
        host.set(
            "fetch",
            Function::new(
                c.clone(),
                move |c: Ctx<'js>,
                      request_id: u32,
                      url: String,
                      method: String,
                      headers: String,
                      body: Option<ArrayBuffer<'js>>|
                      -> rquickjs::Result<()> {
                    let bytes = body
                        .as_ref()
                        .and_then(|b| unsafe { b.as_bytes() })
                        .unwrap_or(&[]);
                    if bytes.len() > MAX_REQUEST_BODY {
                        return Err(Exception::throw_range(&c, "the request body is too large"));
                    }
                    if !limits.take(&limits.fetches, MAX_FETCHES) {
                        return Err(Exception::throw_range(&c, "too many requests at once"));
                    }
                    let body = bytes.to_vec();
                    let headers: Vec<(String, String)> =
                        serde_json::from_str(&headers).unwrap_or_default();
                    let request = http::Request {
                        method,
                        url,
                        headers,
                        body,
                    };
                    let _ = fetch.send((id, key.clone(), request_id, request, limits.clone()));
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let (tx, limits) = (tx.clone(), limits.clone());
        host.set(
            "setTimer",
            Function::new(
                c.clone(),
                move |c: Ctx<'js>, timer: u32, ms: f64| -> rquickjs::Result<()> {
                    if !limits.take(&limits.timers, MAX_TIMERS) {
                        return Err(Exception::throw_range(&c, "too many timers"));
                    }
                    if !limits.queue() {
                        give_back(&limits.timers);
                        return Err(Exception::throw_range(&c, "too many timer calls at once"));
                    }
                    let _ = tx.send(Msg::SetTimer {
                        ctx: id,
                        id: timer,
                        ms,
                    });
                    Ok(())
                },
            )?,
        )?;
    }
    {
        let (tx, limits) = (tx.clone(), limits.clone());
        host.set(
            "clearTimer",
            Function::new(c.clone(), move |timer: u32| {
                if limits.timers.load(Ordering::Acquire) > 0 && limits.queue() {
                    let _ = tx.send(Msg::ClearTimer { ctx: id, id: timer });
                }
            })?,
        )?;
    }
    {
        let (tx, limits) = (tx.clone(), limits.clone());
        host.set(
            "done",
            Function::new(c.clone(), move |call: u32, ok: bool, text: String| {
                if limits.queue() {
                    let _ = tx.send(Msg::CallDone {
                        ctx: id,
                        call,
                        ok,
                        text,
                    });
                }
            })?,
        )?;
    }
    host.set(
        "utf8Encode",
        Function::new(c.clone(), |c: Ctx<'js>, text: String| {
            ArrayBuffer::new(c, text.into_bytes())
        })?,
    )?;
    host.set(
        "utf8Decode",
        Function::new(
            c.clone(),
            |c: Ctx<'js>,
             buffer: ArrayBuffer<'js>,
             fatal: Option<bool>|
             -> rquickjs::Result<String> {
                let bytes = unsafe { buffer.as_bytes() }.unwrap_or(&[]);
                if fatal == Some(true) {
                    return std::str::from_utf8(bytes)
                        .map(|s| s.trim_start_matches('\u{feff}').to_string())
                        .map_err(|_| {
                            Exception::throw_type(&c, "The encoded data was not valid UTF-8")
                        });
                }
                Ok(String::from_utf8_lossy(bytes)
                    .trim_start_matches('\u{feff}')
                    .to_string())
            },
        )?,
    )?;
    host.set(
        "urlParse",
        Function::new(
            c.clone(),
            |href: String, base: Option<String>| -> Option<String> {
                parse_url(&href, base.as_deref())
            },
        )?,
    )?;
    host.set(
        "anitomy",
        Function::new(
            c.clone(),
            |c: Ctx<'js>, names: String| -> rquickjs::Result<String> {
                let names: Vec<String> = serde_json::from_str(&names).map_err(|_| {
                    Exception::throw_type(&c, "anitomyscript wants a string or an array of strings")
                })?;
                let parsed: Vec<serde_json::Value> =
                    names.iter().map(|n| crate::anitomy::parse(n)).collect();
                Ok(serde_json::Value::Array(parsed).to_string())
            },
        )?,
    )?;

    c.globals().set("__host", host)?;
    c.eval::<(), _>(include_str!("prelude.js"))?;
    Ok(())
}

fn parse_url(href: &str, base: Option<&str>) -> Option<String> {
    let url = match base {
        Some(base) => Url::parse(base).ok()?.join(href).ok()?,
        None => Url::parse(href).ok()?,
    };
    let origin = match url.scheme() {
        "http" | "https" | "ws" | "wss" | "ftp" => url.origin().ascii_serialization(),
        _ => "null".to_string(),
    };
    Some(
        serde_json::json!({
            "href": url.as_str(),
            "protocol": format!("{}:", url.scheme()),
            "username": url.username(),
            "password": url.password().unwrap_or(""),
            "host": match url.port() { Some(p) => format!("{}:{p}", url.host_str().unwrap_or("")), None => url.host_str().unwrap_or("").to_string() },
            "hostname": url.host_str().unwrap_or(""),
            "port": url.port().map(|p| p.to_string()).unwrap_or_default(),
            "pathname": url.path(),
            "search": url.query().filter(|q| !q.is_empty()).map(|q| format!("?{q}")).unwrap_or_default(),
            "hash": url.fragment().filter(|f| !f.is_empty()).map(|f| format!("#{f}")).unwrap_or_default(),
            "origin": origin,
        })
        .to_string(),
    )
}

struct Resolve;

impl Resolver for Resolve {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<rquickjs::loader::ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let resolved = resolve_specifier(base, name)
            .ok_or_else(|| Error::new_resolving_message(base, name, "cannot resolve the import"))?;
        let _ = ctx;
        Ok(resolved)
    }
}

pub fn resolve_specifier(base: &str, name: &str) -> Option<String> {
    if name == ANITOMY_MODULE {
        return Some(name.to_string());
    }
    if name.starts_with("http://") || name.starts_with("https://") {
        return Some(name.to_string());
    }
    if name.starts_with("./") || name.starts_with("../") || name.starts_with('/') {
        return Url::parse(base).ok()?.join(name).ok().map(String::from);
    }
    Some(format!("https://esm.sh/{name}"))
}

struct Load {
    modules: Modules,
}

impl Loader for Load {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<rquickjs::loader::ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        if name == ANITOMY_MODULE {
            return Module::declare(
                ctx.clone(),
                name,
                "export default globalThis.__anitomyscript;",
            );
        }
        let code = {
            let store = self.modules.lock().unwrap();
            let target = store.alias.get(name).map(String::as_str).unwrap_or(name);
            store.code.get(target).cloned()
        };
        match code {
            Some(code) => Module::declare(ctx.clone(), name, code),
            None => Err(Error::new_loading_message(
                name,
                "the module was not fetched",
            )),
        }
    }
}
