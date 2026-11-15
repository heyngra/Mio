pub mod anitomy;
pub mod http;
pub mod loader;
mod manifest;
mod query;
mod rank;
pub mod repository;
pub mod runtime;

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use mio_store::Store;
use serde_json::Value;

pub use manifest::{Setting, SettingKind, SettingOption, SourceConfig};
pub use query::{TorrentQuery, build as build_query};
pub use rank::{
    Accuracy, Codec, Prefs, Release, SEED_FLOOR, choose, choose_alive, choose_fitting, is_batch,
    pick_release,
};

use loader::{Hosts, Loader};
use runtime::{Handle, Job, ModuleStore, Modules};

const CACHE_TTL: Duration = Duration::from_secs(90);
const REPOSITORIES_SETTING: &str = "ext.repositories";

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub runtime: runtime::Config,
    pub hosts: Hosts,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Unsupported,
    Loading,
    Ready,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct SourceInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub icon: String,
    pub kind: String,
    pub accuracy: Option<String>,
    pub speed: Option<String>,
    pub media: Option<String>,
    pub languages: Vec<String>,
    pub nsfw: bool,
    pub unregulated: bool,
    pub deprecated: bool,
    pub repository: String,
    pub enabled: bool,
    pub status: Status,
    pub settings: Vec<Setting>,
    pub values: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RepositoryInfo {
    pub link: String,
    pub name: String,
    pub address: String,
    pub sources: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpdateReport {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub failed: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchRequest {
    pub query: Option<TorrentQuery>,
    pub movie: bool,
    pub batch: bool,
    pub prefs: Prefs,
}

#[derive(Debug, Clone)]
pub struct Failure {
    pub source: String,
    pub name: String,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct SearchOutcome {
    pub releases: Vec<Release>,
    pub answered: Vec<String>,
    pub failures: Vec<Failure>,
    pub unreachable: Option<String>,
}

struct Entry {
    config: SourceConfig,
    repository: String,
    status: Status,
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    cache: HashMap<String, (Instant, String)>,
}

struct Shared {
    store: Arc<dyn Store>,
    runtime: Handle,
    modules: Modules,
    loader: Loader,
    options: Options,
    state: Mutex<State>,
}

#[derive(Clone)]
pub struct Extensions {
    shared: Arc<Shared>,
}

fn json_map(values: &BTreeMap<String, Value>) -> String {
    serde_json::to_string(values).unwrap_or_else(|_| "{}".into())
}

impl Extensions {
    pub fn start(store: Arc<dyn Store>, options: Options) -> Extensions {
        let modules: Modules = Arc::new(Mutex::new(ModuleStore::default()));
        let runtime = Handle::spawn(options.runtime.clone(), modules.clone());
        let http = http::Http::new(options.runtime.request_timeout);
        let loader = Loader {
            http,
            hosts: options.hosts.clone(),
            store: store.clone(),
        };
        Extensions {
            shared: Arc::new(Shared {
                store,
                runtime,
                modules,
                loader,
                options,
                state: Mutex::new(State::default()),
            }),
        }
    }

    pub fn repositories(&self) -> Vec<String> {
        self.shared
            .store
            .setting(REPOSITORIES_SETTING)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn repository_info(&self) -> Vec<RepositoryInfo> {
        let state = self.shared.state.lock().unwrap();
        self.repositories()
            .into_iter()
            .map(|link| {
                let spec = loader::normalize_spec(&link);
                RepositoryInfo {
                    sources: state
                        .entries
                        .iter()
                        .filter(|e| e.repository == spec)
                        .count(),
                    name: repository::name(&link),
                    address: repository::address(&link),
                    link,
                }
            })
            .collect()
    }

    fn save_repositories(&self, list: &[String]) {
        if let Err(e) = self.shared.store.set_setting(
            REPOSITORIES_SETTING,
            &serde_json::to_string(list).unwrap_or_default(),
        ) {
            eprintln!("extensions: cannot save the repository list: {e}");
        }
    }

    fn enabled(&self, id: &str) -> bool {
        self.shared
            .store
            .setting(&format!("ext.enabled.{id}"))
            .ok()
            .flatten()
            .is_none_or(|v| v != "0")
    }

    fn values(&self, config: &SourceConfig) -> BTreeMap<String, Value> {
        let stored = Loader::stored_settings(&*self.shared.store, &config.id);
        manifest::effective_settings(config, &stored)
            .into_iter()
            .collect()
    }

    fn info(&self, entry: &Entry) -> SourceInfo {
        let c = &entry.config;
        SourceInfo {
            id: c.id.clone(),
            name: c.name.clone(),
            version: c.version.clone(),
            description: c.description.clone(),
            icon: c.icon.clone(),
            kind: c.kind.clone(),
            accuracy: c.accuracy.clone(),
            speed: c.speed.clone(),
            media: c.media.clone(),
            languages: c.languages.clone(),
            nsfw: c.nsfw,
            unregulated: c.unregulated,
            deprecated: c.deprecated,
            repository: entry.repository.clone(),
            enabled: self.enabled(&c.id),
            status: entry.status.clone(),
            settings: c.settings.clone(),
            values: self.values(c),
        }
    }

    pub fn sources(&self) -> Vec<SourceInfo> {
        let state = self.shared.state.lock().unwrap();
        state.entries.iter().map(|e| self.info(e)).collect()
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) {
        if let Err(e) = self.shared.store.set_setting(
            &format!("ext.enabled.{id}"),
            if enabled { "1" } else { "0" },
        ) {
            eprintln!("extensions: cannot save the switch of {id}: {e}");
        }
    }

    pub fn set_settings(&self, id: &str, values: BTreeMap<String, Value>) {
        if let Err(e) = self
            .shared
            .store
            .set_setting(&format!("ext.settings.{id}"), &json_map(&values))
        {
            eprintln!("extensions: cannot save the settings of {id}: {e}");
        }
        let config = {
            let mut state = self.shared.state.lock().unwrap();
            state
                .cache
                .retain(|key, _| !key.starts_with(&format!("{id}\n")));
            state
                .entries
                .iter()
                .find(|e| e.config.id == id)
                .map(|e| e.config.clone())
        };
        if let Some(config) = config {
            let effective =
                serde_json::Value::Object(manifest::effective_settings(&config, &values))
                    .to_string();
            self.shared.runtime.run(
                id,
                Job::SetSettings {
                    settings: effective,
                },
                Duration::from_secs(5),
                Box::new(|_| {}),
            );
        }
    }

    pub fn add_repository(
        &self,
        link: &str,
        done: impl FnOnce(Result<Vec<SourceInfo>, String>) + Send + 'static,
    ) {
        let this = self.clone();
        let link = link.trim().to_string();
        thread::spawn(move || {
            let result = this.load_repository(&link, true);
            done(result);
        });
    }

    pub fn restore(
        &self,
        cached: impl FnOnce(Vec<(String, Result<usize, String>)>) + Send + 'static,
        done: impl FnOnce(UpdateReport) + Send + 'static,
    ) {
        let this = self.clone();
        thread::spawn(move || {
            let report = this
                .repositories()
                .into_iter()
                .map(|link| {
                    let spec = loader::normalize_spec(&link);
                    let r = this
                        .shared
                        .loader
                        .sources_cached(&spec)
                        .map_err(|e| format!("{e:#}"))
                        .map(|configs| {
                            let count = configs.len();
                            this.reload(&spec, configs);
                            count
                        });
                    (link, r)
                })
                .collect();
            cached(report);
            done(this.check_all());
        });
    }

    pub fn remove_repository(&self, link: &str) {
        let spec = loader::normalize_spec(link);
        let mut list = self.repositories();
        list.retain(|l| loader::normalize_spec(l) != spec);
        self.save_repositories(&list);
        let mut state = self.shared.state.lock().unwrap();
        state.entries.retain(|e| {
            let keep = e.repository != spec;
            if !keep {
                self.shared.runtime.forget(&e.config.id);
            }
            keep
        });
    }

    pub fn check_updates(&self, done: impl FnOnce(UpdateReport) + Send + 'static) {
        let this = self.clone();
        thread::spawn(move || done(this.check_all()));
    }

    fn check_all(&self) -> UpdateReport {
        let mut report = UpdateReport::default();
        for link in self.repositories() {
            match self.check_repository(&link) {
                Ok((added, updated, removed)) => {
                    report.added += added;
                    report.updated += updated;
                    report.removed += removed;
                }
                Err(e) => {
                    eprintln!("extensions: {link}: {e}");
                    report.failed.push(link);
                }
            }
        }
        report
    }

    fn check_repository(&self, link: &str) -> Result<(usize, usize, usize), String> {
        let spec = loader::normalize_spec(link);
        let fresh = self
            .shared
            .loader
            .sources_fresh(&spec)
            .map_err(|e| format!("{e:#}"))?;
        let removed = {
            let mut state = self.shared.state.lock().unwrap();
            let before = state.entries.len();
            state.entries.retain(|e| {
                let keep = e.repository != spec || fresh.iter().any(|c| c.id == e.config.id);
                if !keep {
                    self.shared.runtime.forget(&e.config.id);
                }
                keep
            });
            before - state.entries.len()
        };
        let (gained, changed) = {
            let state = self.shared.state.lock().unwrap();
            let (mut gained, mut changed) = (Vec::new(), Vec::new());
            for config in fresh {
                match state.entries.iter().find(|e| e.config.id == config.id) {
                    None => gained.push(config),
                    Some(entry) if entry.config.version != config.version => changed.push(config),
                    Some(_) => {}
                }
            }
            (gained, changed)
        };
        let updated = self.reload(&spec, changed);
        let added = self.reload(&spec, gained);
        Ok((added, updated, removed))
    }

    fn load_repository(&self, link: &str, remember: bool) -> Result<Vec<SourceInfo>, String> {
        let spec = loader::normalize_spec(link);
        let configs = self
            .shared
            .loader
            .sources(&spec)
            .map_err(|e| format!("{e:#}"))?;
        if remember {
            let mut list = self.repositories();
            if !list.iter().any(|l| loader::normalize_spec(l) == spec) {
                list.push(link.to_string());
                self.save_repositories(&list);
            }
        }
        self.reload(&spec, configs);
        let state = self.shared.state.lock().unwrap();
        Ok(state
            .entries
            .iter()
            .filter(|e| e.repository == spec)
            .map(|e| self.info(e))
            .collect())
    }

    fn reload(&self, spec: &str, mut configs: Vec<SourceConfig>) -> usize {
        {
            let mut state = self.shared.state.lock().unwrap();
            configs.retain(|c| {
                let taken = state
                    .entries
                    .iter()
                    .any(|e| e.config.id == c.id && e.repository != spec);
                if taken {
                    eprintln!(
                        "extensions: {spec} skips {}: another repository has that id",
                        c.id
                    );
                }
                !taken
            });
            for config in &configs {
                state.entries.retain(|e| e.config.id != config.id);
                let status = if config.supported() {
                    Status::Loading
                } else {
                    Status::Unsupported
                };
                state.entries.push(Entry {
                    config: config.clone(),
                    repository: spec.to_string(),
                    status,
                });
            }
        }
        let workers: Vec<_> = configs
            .into_iter()
            .filter(SourceConfig::supported)
            .map(|config| {
                let this = self.clone();
                thread::spawn(move || {
                    let status = match this.load_source(&config) {
                        Ok(()) => Status::Ready,
                        Err(e) => {
                            eprintln!("extensions: {} could not be loaded: {e}", config.id);
                            Status::Failed(e)
                        }
                    };
                    let ready = status == Status::Ready;
                    let mut state = this.shared.state.lock().unwrap();
                    if let Some(entry) = state.entries.iter_mut().find(|e| e.config.id == config.id)
                    {
                        entry.status = status;
                    }
                    ready
                })
            })
            .collect();
        workers
            .into_iter()
            .filter_map(|worker| worker.join().ok())
            .filter(|ready| *ready)
            .count()
    }

    fn load_source(&self, config: &SourceConfig) -> Result<(), String> {
        let bundle = self
            .shared
            .loader
            .bundle(config)
            .map_err(|e| format!("{e:#}"))?;
        {
            let mut store = self.shared.modules.lock().unwrap();
            store.code.extend(bundle.modules);
            store.alias.extend(bundle.alias);
        }
        let settings = serde_json::Value::Object(manifest::effective_settings(
            config,
            &Loader::stored_settings(&*self.shared.store, &config.id),
        ))
        .to_string();
        let (tx, rx) = channel();
        self.shared.runtime.run(
            &config.id,
            Job::Load {
                entry: bundle.entry,
                settings,
            },
            self.shared.options.runtime.check_timeout,
            Box::new(move |r| drop(tx.send(r))),
        );
        rx.recv()
            .map_err(|_| "the extension thread stopped".to_string())?
            .map(|_| ())
    }

    pub fn validate(&self, id: &str, done: impl FnOnce(Result<bool, String>) + Send + 'static) {
        self.shared.runtime.run(
            id,
            Job::Validate,
            self.shared.options.runtime.check_timeout,
            Box::new(move |r| done(r.map(|t| t == "true"))),
        );
    }

    fn report(&self, outcome: &SearchOutcome, query_json: &str) {
        for f in &outcome.failures {
            mio_util::throttle::eprint(&format!(
                "extensions: {} search failed: {}",
                f.name, f.message
            ));
        }
        let Some(reason) = &outcome.unreachable else {
            return;
        };
        mio_util::throttle::eprint(&format!("extensions: the search reached no site: {reason}"));
        let tail = format!(
            "
{query_json}"
        );
        self.shared
            .state
            .lock()
            .unwrap()
            .cache
            .retain(|key, _| !key.ends_with(&tail));
    }

    pub fn search(
        &self,
        request: SearchRequest,
        done: impl FnOnce(SearchOutcome) + Send + 'static,
    ) {
        self.search_live(request, |_| {}, done);
    }

    pub fn search_live(
        &self,
        request: SearchRequest,
        update: impl Fn(SearchOutcome) + Send + Sync + 'static,
        done: impl FnOnce(SearchOutcome) + Send + 'static,
    ) {
        let Some(query) = request.query.clone() else {
            thread::spawn(move || done(SearchOutcome::default()));
            return;
        };
        let query_json = serde_json::to_string(&query).unwrap_or_default();
        let mut methods = vec!["single"];
        if request.movie {
            methods.push("movie");
        }
        if request.batch {
            methods.push("batch");
        }
        let targets: Vec<(String, String)> = {
            let state = self.shared.state.lock().unwrap();
            state
                .entries
                .iter()
                .filter(|e| e.status == Status::Ready && self.enabled(&e.config.id))
                .map(|e| (e.config.id.clone(), e.config.name.clone()))
                .collect()
        };
        if targets.is_empty() {
            thread::spawn(move || done(SearchOutcome::default()));
            return;
        }

        struct Tally {
            name: String,
            remaining: usize,
            answers: Vec<(String, String)>,
            errors: Vec<String>,
        }
        struct Pending {
            remaining: usize,
            tallies: BTreeMap<String, Tally>,
            done: Option<Box<dyn FnOnce(SearchOutcome) + Send>>,
        }
        impl Pending {
            fn outcome(&self, order: &[String], prefs: &Prefs) -> SearchOutcome {
                let mut outcome = SearchOutcome::default();
                let mut answers = Vec::new();
                for id in order {
                    let Some(t) = self.tallies.get(id).filter(|t| t.remaining == 0) else {
                        continue;
                    };
                    if t.answers.is_empty() {
                        outcome.failures.push(Failure {
                            source: id.clone(),
                            name: t.name.clone(),
                            message: t.errors.first().cloned().unwrap_or_default(),
                        });
                        continue;
                    }
                    outcome.answered.push(id.clone());
                    let mut raws = Vec::new();
                    for (method, text) in &t.answers {
                        let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) else {
                            continue;
                        };
                        for item in &items {
                            if let Some(mut raw) = rank::parse_raw(item) {
                                if method == "batch" && raw.kind.is_none() {
                                    raw.kind = Some("batch".into());
                                }
                                raws.push(raw);
                            }
                        }
                    }
                    answers.push((id.clone(), raws));
                }
                outcome.releases = rank::merge(answers, prefs);
                outcome
            }
        }
        let order: Vec<String> = targets.iter().map(|(id, _)| id.clone()).collect();
        let pending = Arc::new(Mutex::new(Pending {
            remaining: targets.len() * methods.len(),
            tallies: targets
                .iter()
                .map(|(id, name)| {
                    (
                        id.clone(),
                        Tally {
                            name: name.clone(),
                            remaining: methods.len(),
                            answers: vec![],
                            errors: vec![],
                        },
                    )
                })
                .collect(),
            done: Some(Box::new(done)),
        }));
        let prefs = request.prefs.clone();
        let before = http::reach();

        let finish = {
            let pending = pending.clone();
            let this = self.clone();
            let query_json = query_json.clone();
            move |id: String, method: String, result: Result<String, String>| {
                let mut p = pending.lock().unwrap();
                let mut source_done = false;
                if let Some(t) = p.tallies.get_mut(&id) {
                    match result {
                        Ok(text) => t.answers.push((method, text)),
                        Err(e) => t.errors.push(format!("{method}: {e}")),
                    }
                    t.remaining -= 1;
                    source_done = t.remaining == 0;
                }
                p.remaining -= 1;
                if p.remaining > 0 {
                    if source_done {
                        let partial = p.outcome(&order, &prefs);
                        drop(p);
                        update(partial);
                    }
                    return;
                }
                let mut outcome = p.outcome(&order, &prefs);
                if outcome.releases.is_empty() {
                    outcome.unreachable = http::unreachable_since(before);
                }
                this.report(&outcome, &query_json);
                if let Some(done) = p.done.take() {
                    drop(p);
                    done(outcome);
                }
            }
        };
        let finish = Arc::new(finish);

        for (id, _) in &targets {
            for method in &methods {
                let key = format!("{id}\n{method}\n{query_json}");
                let cached = {
                    let state = self.shared.state.lock().unwrap();
                    state
                        .cache
                        .get(&key)
                        .filter(|(at, _)| at.elapsed() <= CACHE_TTL)
                        .map(|(_, text)| text.clone())
                };
                if let Some(text) = cached {
                    let finish = finish.clone();
                    let (id, method) = (id.clone(), method.to_string());
                    thread::spawn(move || finish(id, method, Ok(text)));
                    continue;
                }
                let this = self.clone();
                let finish = finish.clone();
                let (source, method_name) = (id.clone(), method.to_string());
                self.shared.runtime.run(
                    id,
                    Job::Search {
                        method: method.to_string(),
                        query: query_json.clone(),
                    },
                    self.shared.options.runtime.query_timeout,
                    Box::new(move |result| {
                        if let Ok(text) = &result {
                            let cache = &mut this.shared.state.lock().unwrap().cache;
                            cache.retain(|_, (at, _)| at.elapsed() <= CACHE_TTL);
                            cache.insert(key, (Instant::now(), text.clone()));
                        }
                        finish(source, method_name, result);
                    }),
                );
            }
        }
    }
}
