use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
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

use crate::http::{self, Http};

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
    Load { entry: String, settings: String },
    Search { method: String, query: String },
    Validate,
    SetSettings { settings: String },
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
    pub fn spawn(config: Config, modules: Modules) -> Handle {
        let (tx, rx) = channel();
        let handle = Handle {
            inner: Arc::new(Inner { tx: tx.clone() }),
        };
        thread::Builder::new()
            .name("extensions".into())
            .spawn(move || {
                if let Err(e) = event_loop(config, modules, tx, rx) {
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
    id: u64,
}

fn describe(ctx: &Ctx<'_>, error: Error) -> String {
    let text = CaughtError::from_error(ctx, error).to_string();
    text.lines()
        .next()
        .unwrap_or("unknown error")
        .trim()
        .to_string()
}

fn event_loop(
    config: Config,
    modules: Modules,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
) -> Result<(), String> {
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(config.memory_limit);
    runtime.set_max_stack_size(512 * 1024);
    runtime.set_loader(Resolve, Load { modules });

    let epoch = Instant::now();
    let slice_deadline = Arc::new(AtomicU64::new(u64::MAX));
    {
        let slice_deadline = slice_deadline.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            epoch.elapsed().as_nanos() as u64 > slice_deadline.load(Ordering::Relaxed)
        })));
    }
    let arm = |slice_deadline: &AtomicU64| {
        let limit = epoch.elapsed() + config.slice_limit;
        slice_deadline.store(limit.as_nanos() as u64, Ordering::Relaxed);
    };

    let fetch = fetch_pool(Http::new(config.request_timeout), &tx);
    let mut sources: HashMap<String, Source> = HashMap::new();
    let mut by_id: HashMap<u64, String> = HashMap::new();
    let mut next_ctx = 0u64;
    let mut next_call = 0u32;
    let mut calls: HashMap<u32, Pending> = HashMap::new();
    let mut timers: BinaryHeap<Reverse<(Instant, u64, u32)>> = BinaryHeap::new();
    let mut cancelled: std::collections::HashSet<(u64, u32)> = Default::default();

    loop {
        let now = Instant::now();
        let mut wake = timers.peek().map(|Reverse((at, _, _))| *at);
        if runtime.is_job_pending() {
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
                    if let Some(source) = sources.remove(&key) {
                        by_id.remove(&source.id);
                    }
                }
                Msg::CallDone {
                    ctx,
                    call,
                    ok,
                    text,
                } => {
                    // Only the extension a call was made to may answer it.
                    let owner = by_id.get(&ctx);
                    if calls.get(&call).is_some_and(|p| Some(&p.key) == owner)
                        && let Some(pending) = calls.remove(&call)
                    {
                        (pending.done)(if ok { Ok(text) } else { Err(text) });
                    }
                }
                Msg::SetTimer { ctx, id, ms } => {
                    cancelled.remove(&(ctx, id));
                    // from_secs_f64 panics on NaN, infinity and overflow; i32::MAX ms is what browsers allow.
                    let ms = if ms.is_finite() {
                        ms.clamp(0.0, i32::MAX as f64)
                    } else {
                        0.0
                    };
                    timers.push(Reverse((
                        Instant::now() + Duration::from_secs_f64(ms / 1000.0),
                        ctx,
                        id,
                    )));
                }
                Msg::ClearTimer { ctx, id } => {
                    cancelled.insert((ctx, id));
                }
                Msg::FetchDone { ctx, id, result } => {
                    if let Some(source) = by_id.get(&ctx).and_then(|k| sources.get(k)) {
                        arm(&slice_deadline);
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
                    }
                }
                Msg::Job {
                    key,
                    job,
                    timeout,
                    done,
                } => {
                    next_call += 1;
                    let call = next_call;
                    let started = start_job(
                        &runtime,
                        &mut sources,
                        &mut by_id,
                        &mut next_ctx,
                        &key,
                        job,
                        call,
                        &tx,
                        &fetch,
                        &slice_deadline,
                        &arm,
                    );
                    match started {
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

        let now = Instant::now();
        while let Some(Reverse((at, ctx, id))) = timers.peek().copied() {
            if at > now {
                break;
            }
            timers.pop();
            if cancelled.remove(&(ctx, id)) {
                continue;
            }
            if let Some(source) = by_id.get(&ctx).and_then(|k| sources.get(k)) {
                arm(&slice_deadline);
                source.context.with(|c| {
                    let fire: rquickjs::Result<Function> = c.globals().get("__timerFire");
                    if let Err(e) = fire.and_then(|f| f.call::<_, ()>((id,))) {
                        eprintln!("extensions: a timer failed: {}", describe(&c, e));
                    }
                });
            }
        }

        // Each job gets its own slice, but the queue only runs for one slice per turn: a job that
        // keeps queueing jobs must not starve messages; what is left runs on the next turn.
        let turn = Instant::now() + config.slice_limit;
        while Instant::now() < turn {
            arm(&slice_deadline);
            if let Ok(false) = runtime.execute_pending_job() {
                break;
            }
        }
        slice_deadline.store(u64::MAX, Ordering::Relaxed);

        let now = Instant::now();
        let expired: Vec<u32> = calls
            .iter()
            .filter(|(_, c)| c.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            if let Some(pending) = calls.remove(&id) {
                (pending.done)(Err(format!(
                    "{} did not answer within {} s",
                    pending.key,
                    pending.timeout.as_secs_f32().ceil()
                )));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn start_job(
    runtime: &Runtime,
    sources: &mut HashMap<String, Source>,
    by_id: &mut HashMap<u64, String>,
    next_ctx: &mut u64,
    key: &str,
    job: Job,
    call: u32,
    tx: &Sender<Msg>,
    fetch: &Sender<Fetch>,
    slice_deadline: &AtomicU64,
    arm: &dyn Fn(&AtomicU64),
) -> Result<(), String> {
    if let Job::Load { .. } = job {
        if let Some(old) = sources.remove(key) {
            by_id.remove(&old.id);
        }
        *next_ctx += 1;
        let id = *next_ctx;
        let context = Context::full(runtime).map_err(|e| e.to_string())?;
        arm(slice_deadline);
        context
            .with(|c| install(&c, id, key, tx, fetch))
            .map_err(|e| format!("setting up the sandbox failed: {e}"))?;
        sources.insert(key.to_string(), Source { context, id });
        by_id.insert(id, key.to_string());
    }
    let source = sources
        .get(key)
        .ok_or_else(|| format!("{key} is not loaded"))?;
    let (func, a, b) = match job {
        Job::Load { entry, settings } => ("__init", entry, settings),
        Job::Search { method, query } => ("__call", method, query),
        Job::Validate => ("__call", "validate".to_string(), String::new()),
        Job::SetSettings { settings } => ("__setSettings", settings, String::new()),
    };
    arm(slice_deadline);
    let outcome = source.context.with(|c| {
        let run: Function = c.globals().get("__run").map_err(|e| describe(&c, e))?;
        run.call::<_, ()>((call, func, a, b))
            .map_err(|e| describe(&c, e))
    });
    slice_deadline.store(u64::MAX, Ordering::Relaxed);
    outcome.map_err(|e| {
        if e.contains("interrupted") {
            "it ran for too long and was stopped".to_string()
        } else {
            e
        }
    })
}

type Fetch = (u64, u32, http::Request);

const FETCH_WORKERS: usize = 8;

/// Extensions' requests run on a few shared threads; they stop when the event loop drops the sender.
fn fetch_pool(http: Http, done: &Sender<Msg>) -> Sender<Fetch> {
    let (tx, rx) = channel::<Fetch>();
    let rx = Arc::new(Mutex::new(rx));
    for _ in 0..FETCH_WORKERS {
        let (rx, http, done) = (rx.clone(), http.clone(), done.clone());
        thread::spawn(move || {
            loop {
                let next = rx.lock().unwrap().recv();
                let Ok((ctx, id, request)) = next else { return };
                let result = http.send(request).map_err(|e| e.to_string());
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
) -> rquickjs::Result<()> {
    let host = Object::new(c.clone())?;

    let name = key.to_string();
    host.set(
        "log",
        Function::new(c.clone(), move |level: String, message: String| {
            if level == "debug" || level == "trace" {
                return;
            }
            eprintln!("[{name}] {level}: {message}");
        })?,
    )?;

    {
        let fetch = fetch.clone();
        host.set(
            "fetch",
            Function::new(
                c.clone(),
                move |request_id: u32,
                      url: String,
                      method: String,
                      headers: String,
                      body: Option<ArrayBuffer<'_>>| {
                    let headers: Vec<(String, String)> =
                        serde_json::from_str(&headers).unwrap_or_default();
                    let body = body
                        .and_then(|b| unsafe { b.as_bytes() }.map(<[u8]>::to_vec))
                        .unwrap_or_default();
                    let request = http::Request {
                        method,
                        url,
                        headers,
                        body,
                    };
                    let _ = fetch.send((id, request_id, request));
                },
            )?,
        )?;
    }
    {
        let tx = tx.clone();
        host.set(
            "setTimer",
            Function::new(c.clone(), move |timer: u32, ms: f64| {
                let _ = tx.send(Msg::SetTimer {
                    ctx: id,
                    id: timer,
                    ms,
                });
            })?,
        )?;
    }
    {
        let tx = tx.clone();
        host.set(
            "clearTimer",
            Function::new(c.clone(), move |timer: u32| {
                let _ = tx.send(Msg::ClearTimer { ctx: id, id: timer });
            })?,
        )?;
    }
    {
        let tx = tx.clone();
        host.set(
            "done",
            Function::new(c.clone(), move |call: u32, ok: bool, text: String| {
                let _ = tx.send(Msg::CallDone {
                    ctx: id,
                    call,
                    ok,
                    text,
                });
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
