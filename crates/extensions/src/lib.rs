pub mod anitomy;
pub mod hosts;
pub mod http;
pub mod loader;
mod manifest;
mod query;
mod rank;
pub mod repository;
pub mod runtime;

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use mio_store::Store;
use serde_json::Value;

pub use hosts::{HostInfo, HostState};
pub use manifest::{Setting, SettingKind, SettingOption, SourceConfig};
pub use query::{TorrentQuery, build as build_query};
pub use rank::{
    Accuracy, Codec, Prefs, Release, SEED_FLOOR, choose, choose_alive, choose_fitting, is_batch,
    pick_release,
};

use loader::{Bundle, Hosts, Loader};
use runtime::{Handle, Job, ModuleStore, Modules};

const CACHE_TTL: Duration = Duration::from_secs(90);
const REPOSITORIES_SETTING: &str = "ext.repositories";
const INSTALL_WORKERS: usize = 4;
const MAX_REPOSITORIES: usize = 16;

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
    pub hosts: Vec<HostInfo>,
    pub hosts_confirmed: bool,
}

impl SourceInfo {
    pub fn hosts_pending(&self) -> bool {
        !self.hosts_confirmed
            || self
                .hosts
                .iter()
                .any(|h| matches!(h.state, HostState::Proposed | HostState::Blocked))
    }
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
    pub failed: Vec<RepositoryFailure>,
    pub source_failures: Vec<Failure>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RepositoryFailure {
    pub link: String,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct SearchRequest {
    pub query: Option<TorrentQuery>,
    pub movie: bool,
    pub batch: bool,
    pub prefs: Prefs,
}

#[derive(Debug, Clone, PartialEq)]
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
    proposed: Vec<String>,
    worker: Option<String>,
}

#[derive(Default)]
struct Reloaded {
    ready: usize,
    failures: Vec<Failure>,
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    cache: HashMap<String, (Instant, String)>,
    staging: HashMap<String, (SourceConfig, String)>,
}

struct Shared {
    store: Arc<dyn Store>,
    runtime: Handle,
    guards: Arc<http::Guards>,
    loader: Loader,
    options: Options,
    state: Mutex<State>,
    refresh: Mutex<()>,
    worker_id: AtomicU64,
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
        let guards = Arc::new(http::Guards::default());
        let runtime = Handle::spawn(options.runtime.clone(), modules.clone(), guards.clone());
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
                guards,
                loader,
                options,
                state: Mutex::new(State::default()),
                refresh: Mutex::new(()),
                worker_id: AtomicU64::new(0),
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

    fn host_list(&self, id: &str) -> hosts::HostList {
        self.shared
            .store
            .setting(&format!("ext.hosts.{id}"))
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn apply_hosts(&self, config: &SourceConfig, worker: &str) {
        let stored = Loader::stored_settings(&*self.shared.store, &config.id);
        self.shared.guards.policies.set(
            worker,
            &self.host_list(&config.id),
            hosts::typed(config, &stored),
        );
    }

    fn change_hosts(&self, id: &str, change: impl FnOnce(&mut hosts::HostList, &[String])) {
        let mut state = self.shared.state.lock().unwrap();
        state
            .cache
            .retain(|key, _| !key.starts_with(&format!("{id}\n")));
        let Some(entry) = state.entries.iter().find(|e| e.config.id == id) else {
            return;
        };
        let mut list = self.host_list(id);
        change(&mut list, &entry.proposed);
        if let Err(e) = self.shared.store.set_setting(
            &format!("ext.hosts.{id}"),
            &serde_json::to_string(&list).unwrap_or_default(),
        ) {
            eprintln!("extensions: cannot save the hosts of {id}: {e}");
        }
        if let Some(worker) = &entry.worker {
            self.apply_hosts(&entry.config, worker);
        }
        if let Some((config, worker)) = state.staging.get(id) {
            self.apply_hosts(config, worker);
        }
    }

    pub fn confirm_hosts(&self, id: &str) {
        self.change_hosts(id, hosts::confirm);
    }

    pub fn allow_host(&self, id: &str, host: &str) {
        self.change_hosts(id, |list, _| {
            hosts::allow(list, host, hosts::is_local_name(host))
        });
    }

    pub fn add_host(&self, id: &str, input: &str) -> Result<String, String> {
        let host = hosts::entry_host(input).ok_or_else(|| "Not a host name".to_string())?;
        self.change_hosts(id, |list, _| hosts::allow(list, &host, true));
        Ok(host)
    }

    pub fn remove_host(&self, id: &str, host: &str) {
        self.change_hosts(id, |list, _| {
            list.confirmed = true;
            list.allowed.retain(|e| e.host != host);
        });
    }

    fn info(&self, entry: &Entry) -> SourceInfo {
        let c = &entry.config;
        let list = self.host_list(&c.id);
        let policies = &self.shared.guards.policies;
        let typed = entry
            .worker
            .as_ref()
            .map(|key| policies.typed(key))
            .unwrap_or_default();
        let blocked = entry
            .worker
            .as_ref()
            .map(|key| policies.blocked(key))
            .unwrap_or_default();
        let host_rows = hosts::rows(&list, &entry.proposed, &typed, &blocked);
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
            hosts: host_rows,
            hosts_confirmed: list.confirmed,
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

    pub fn set_settings(&self, id: &str, mut values: BTreeMap<String, Value>) {
        let mut state = self.shared.state.lock().unwrap();
        state
            .cache
            .retain(|key, _| !key.starts_with(&format!("{id}\n")));
        let entry = state.entries.iter().find(|e| e.config.id == id);
        if let Some(entry) = entry {
            values.retain(|key, value| {
                entry
                    .config
                    .settings
                    .iter()
                    .find(|s| s.key == *key)
                    .is_none_or(|s| s.default.as_ref() != Some(value))
            });
        }
        if let Err(e) = self
            .shared
            .store
            .set_setting(&format!("ext.settings.{id}"), &json_map(&values))
        {
            eprintln!("extensions: cannot save the settings of {id}: {e}");
        }
        if let Some(entry) = entry
            && let Some(worker) = &entry.worker
        {
            self.apply_hosts(&entry.config, worker);
            let effective =
                serde_json::Value::Object(manifest::effective_settings(&entry.config, &values))
                    .to_string();
            self.shared.runtime.run(
                worker,
                Job::SetSettings {
                    settings: effective,
                },
                Duration::from_secs(5),
                Box::new(|_| {}),
            );
        }
        if let Some((config, worker)) = state.staging.get(id) {
            self.apply_hosts(config, worker);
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
            let result = this.load_repository(&link);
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
            let report = {
                let _refresh = this.shared.refresh.lock().unwrap();
                this.repositories()
                    .into_iter()
                    .take(MAX_REPOSITORIES)
                    .map(|link| {
                        let spec = loader::normalize_spec(&link);
                        let configs = this
                            .shared
                            .loader
                            .installed(&spec)
                            .map(Ok)
                            .unwrap_or_else(|| this.shared.loader.sources_cached(&spec));
                        let result = configs.map_err(|e| format!("{e:#}")).and_then(|configs| {
                            this.check_capacity(&spec, &configs)?;
                            let count = configs.len();
                            this.reload(&spec, configs);
                            Ok(count)
                        });
                        (link, result)
                    })
                    .collect()
            };
            cached(report);
            done(this.check_all());
        });
    }

    pub fn remove_repository(&self, link: &str) {
        let spec = loader::normalize_spec(link);
        let mut state = self.shared.state.lock().unwrap();
        let mut list = self.repositories();
        list.retain(|l| loader::normalize_spec(l) != spec);
        self.save_repositories(&list);
        let removed: Vec<_> = state
            .entries
            .iter()
            .filter(|entry| entry.repository == spec)
            .map(|entry| entry.config.id.clone())
            .collect();
        for id in removed {
            if let Some((_, worker)) = state.staging.remove(&id) {
                self.drop_worker(&worker);
            }
        }
        state.entries.retain(|e| {
            if e.repository != spec {
                return true;
            }
            self.forget_source(e);
            false
        });
        state.cache.clear();
        match self.shared.loader.save_installed(&spec, &[]) {
            Ok(obsolete) if !obsolete.is_empty() => {
                let this = self.clone();
                thread::spawn(move || {
                    let _refresh = this.shared.refresh.lock().unwrap();
                    if !this.registered(&spec)
                        && let Err(e) = this.shared.loader.prune_bundles(&obsolete)
                    {
                        eprintln!("extensions: cannot clean old bundles: {e:#}");
                    }
                });
            }
            Err(e) => eprintln!("extensions: cannot save the removed repository: {e:#}"),
            _ => {}
        }
    }

    fn drop_worker(&self, worker: &str) {
        self.shared.runtime.forget(worker);
        self.shared.guards.forget(worker);
    }

    fn forget_source(&self, entry: &Entry) {
        if let Some(worker) = &entry.worker {
            self.drop_worker(worker);
        }
        for key in ["hosts", "settings", "enabled"] {
            let _ = self
                .shared
                .store
                .remove_setting(&format!("ext.{key}.{}", entry.config.id));
        }
    }

    pub fn check_updates(&self, done: impl FnOnce(UpdateReport) + Send + 'static) {
        let this = self.clone();
        thread::spawn(move || done(this.check_all()));
    }

    fn check_all(&self) -> UpdateReport {
        let _refresh = self.shared.refresh.lock().unwrap();
        let mut report = UpdateReport::default();
        for (at, link) in self.repositories().into_iter().enumerate() {
            let result = if at < MAX_REPOSITORIES {
                self.check_repository(&link, &mut report)
            } else {
                Err(format!(
                    "only {MAX_REPOSITORIES} repositories can be checked at once"
                ))
            };
            if let Err(message) = result {
                eprintln!("extensions: {link}: {message}");
                report.failed.push(RepositoryFailure { link, message });
            }
        }
        report
    }

    fn registered(&self, spec: &str) -> bool {
        self.repositories()
            .iter()
            .any(|link| loader::normalize_spec(link) == spec)
    }

    fn check_capacity(&self, spec: &str, configs: &[SourceConfig]) -> Result<(), String> {
        let state = self.shared.state.lock().unwrap();
        let elsewhere: Vec<&str> = state
            .entries
            .iter()
            .filter(|entry| entry.repository != spec)
            .map(|entry| entry.config.id.as_str())
            .collect();
        let new = configs
            .iter()
            .filter(|config| !elsewhere.contains(&config.id.as_str()))
            .count();
        if elsewhere.len() + new > loader::MAX_SOURCES {
            return Err(format!(
                "Mio can load up to {} extensions",
                loader::MAX_SOURCES
            ));
        }
        Ok(())
    }

    fn check_repository(&self, link: &str, report: &mut UpdateReport) -> Result<(), String> {
        let spec = loader::normalize_spec(link);
        let fresh = self
            .shared
            .loader
            .sources_fresh(&spec)
            .map_err(|e| format!("{e:#}"))?;
        self.check_capacity(&spec, &fresh)?;
        let (gained, changed) = {
            let mut state = self.shared.state.lock().unwrap();
            if !self.registered(&spec) {
                return Ok(());
            }
            let before = state.entries.len();
            state.entries.retain(|e| {
                let keep = e.repository != spec || fresh.iter().any(|c| c.id == e.config.id);
                if !keep {
                    self.forget_source(e);
                }
                keep
            });
            report.removed += before - state.entries.len();
            let (mut gained, mut changed) = (Vec::new(), Vec::new());
            for config in fresh {
                match state.entries.iter().find(|e| e.config.id == config.id) {
                    None => gained.push(config),
                    Some(entry)
                        if entry.repository == spec
                            && (entry.config.version != config.version
                                || matches!(entry.status, Status::Failed(_))) =>
                    {
                        changed.push(config)
                    }
                    Some(_) => {}
                }
            }
            (gained, changed)
        };
        let updated = self.reload(&spec, changed);
        let added = self.reload(&spec, gained);
        report.updated += updated.ready;
        report.added += added.ready;
        report.source_failures.extend(updated.failures);
        report.source_failures.extend(added.failures);
        Ok(())
    }

    fn load_repository(&self, link: &str) -> Result<Vec<SourceInfo>, String> {
        let _refresh = self.shared.refresh.lock().unwrap();
        let spec = loader::normalize_spec(link);
        let configs = self
            .shared
            .loader
            .sources(&spec)
            .map_err(|e| format!("{e:#}"))?;
        self.check_capacity(&spec, &configs)?;
        {
            let _state = self.shared.state.lock().unwrap();
            if !self.registered(&spec) {
                let mut list = self.repositories();
                if list.len() >= MAX_REPOSITORIES {
                    return Err(format!(
                        "Mio can load up to {MAX_REPOSITORIES} repositories"
                    ));
                }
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

    fn reload(&self, spec: &str, mut configs: Vec<SourceConfig>) -> Reloaded {
        {
            let mut state = self.shared.state.lock().unwrap();
            if !self.registered(spec) {
                return Reloaded::default();
            }
            configs.retain(|config| {
                let Some(entry) = state
                    .entries
                    .iter()
                    .find(|entry| entry.config.id == config.id)
                else {
                    return true;
                };
                if entry.repository != spec {
                    eprintln!(
                        "extensions: {spec} skips {}: another repository has that id",
                        config.id
                    );
                    return false;
                }
                true
            });
            for config in &configs {
                if state
                    .entries
                    .iter()
                    .all(|entry| entry.config.id != config.id)
                {
                    state.entries.push(Entry {
                        config: config.clone(),
                        repository: spec.to_owned(),
                        status: if config.supported() {
                            Status::Loading
                        } else {
                            Status::Unsupported
                        },
                        proposed: Vec::new(),
                        worker: None,
                    });
                }
            }
        }
        let mut loaded = Reloaded::default();
        for group in configs.chunks(INSTALL_WORKERS) {
            thread::scope(|scope| {
                let workers: Vec<_> = group
                    .iter()
                    .map(|config| {
                        let task = scope.spawn(move || self.reload_source(spec, config));
                        (config, task)
                    })
                    .collect();
                for (config, task) in workers {
                    match task
                        .join()
                        .unwrap_or_else(|_| Err("the extension loader stopped".into()))
                    {
                        Ok(true) => loaded.ready += 1,
                        Ok(false) => {}
                        Err(message) => loaded.failures.push(Failure {
                            source: config.id.clone(),
                            name: config.name.clone(),
                            message,
                        }),
                    }
                }
            });
        }
        let save = {
            let state = self.shared.state.lock().unwrap();
            if !self.registered(spec) {
                return loaded;
            }
            let installed: Vec<_> = state
                .entries
                .iter()
                .filter(|entry| entry.repository == spec)
                .map(|entry| entry.config.clone())
                .collect();
            self.shared.loader.save_installed(spec, &installed)
        };
        if let Err(e) = save.and_then(|obsolete| self.shared.loader.prune_bundles(&obsolete)) {
            eprintln!("extensions: cannot save the installed versions: {e:#}");
        }
        loaded
    }

    fn reload_source(&self, spec: &str, config: &SourceConfig) -> Result<bool, String> {
        if !config.supported() {
            let mut state = self.shared.state.lock().unwrap();
            if let Some(entry) = state
                .entries
                .iter_mut()
                .find(|e| e.repository == spec && e.config.id == config.id)
            {
                if let Some(worker) = entry.worker.take() {
                    self.drop_worker(&worker);
                }
                entry.config = config.clone();
                entry.status = Status::Unsupported;
                entry.proposed.clear();
            }
            return Ok(false);
        }
        let serial = self.shared.worker_id.fetch_add(1, Ordering::Relaxed);
        let worker = format!("{}@{serial}", config.id);
        let bundle = self
            .shared
            .loader
            .stage_bundle(config)
            .map_err(|e| format!("{e:#}"));
        let outcome = bundle.and_then(|staged| {
            let settings = {
                let mut state = self.shared.state.lock().unwrap();
                if !self.registered(spec) {
                    return Ok(None);
                }
                state
                    .staging
                    .insert(config.id.clone(), (config.clone(), worker.clone()));
                self.apply_hosts(config, &worker);
                self.effective_json(config)
            };
            let proposed = self.load_source(config, &worker, &staged.bundle, settings.clone())?;
            if staged.downloaded {
                self.shared
                    .loader
                    .keep_bundle(config, &staged.bundle)
                    .map_err(|e| format!("cannot save the extension bundle: {e:#}"))?;
            }
            Ok(Some((proposed, settings)))
        });
        let mut state = self.shared.state.lock().unwrap();
        state.staging.remove(&config.id);
        let Some(at) = state
            .entries
            .iter()
            .position(|e| e.repository == spec && e.config.id == config.id)
        else {
            self.drop_worker(&worker);
            return Ok(false);
        };
        match outcome {
            Ok(Some((proposed, previous_settings))) => {
                let current_settings = self.effective_json(config);
                if current_settings != previous_settings {
                    self.shared.runtime.run(
                        &worker,
                        Job::SetSettings {
                            settings: current_settings,
                        },
                        self.shared.options.runtime.check_timeout,
                        Box::new(|_| {}),
                    );
                }
                let entry = &mut state.entries[at];
                if let Some(previous) = entry.worker.replace(worker) {
                    self.drop_worker(&previous);
                }
                entry.config = config.clone();
                entry.status = Status::Ready;
                entry.proposed = proposed;
                state
                    .cache
                    .retain(|key, _| !key.starts_with(&format!("{}\n", config.id)));
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(e) => {
                self.drop_worker(&worker);
                let entry = &mut state.entries[at];
                if entry.worker.is_none() {
                    entry.status = Status::Failed(e.clone());
                }
                eprintln!("extensions: {} could not be loaded: {e}", config.id);
                Err(e)
            }
        }
    }

    fn effective_json(&self, config: &SourceConfig) -> String {
        serde_json::Value::Object(manifest::effective_settings(
            config,
            &Loader::stored_settings(&*self.shared.store, &config.id),
        ))
        .to_string()
    }

    fn load_source(
        &self,
        config: &SourceConfig,
        worker: &str,
        bundle: &Bundle,
        settings: String,
    ) -> Result<Vec<String>, String> {
        let code: Vec<&str> = bundle
            .modules
            .get(&bundle.entry)
            .into_iter()
            .chain(
                bundle
                    .modules
                    .iter()
                    .filter(|(name, _)| **name != bundle.entry)
                    .map(|(_, code)| code),
            )
            .map(String::as_str)
            .collect();
        let proposed = hosts::proposed(config, &code.join("\n"));
        let modules = Arc::new(Mutex::new(ModuleStore {
            code: bundle.modules.clone(),
            alias: bundle.alias.clone(),
        }));
        let (tx, rx) = channel();
        self.shared.runtime.run(
            worker,
            Job::LoadBundle {
                entry: bundle.entry.clone(),
                settings,
                modules,
            },
            self.shared.options.runtime.check_timeout,
            Box::new(move |r| drop(tx.send(r))),
        );
        rx.recv()
            .map_err(|_| "the extension thread stopped".to_string())??;
        Ok(self.probe_hosts(config, worker, proposed))
    }

    fn probe_hosts(
        &self,
        config: &SourceConfig,
        worker: &str,
        mut proposed: Vec<String>,
    ) -> Vec<String> {
        if self.host_list(&config.id).confirmed {
            return proposed;
        }
        let (tx, rx) = channel();
        self.shared.runtime.run(
            worker,
            Job::Validate,
            self.shared.options.runtime.check_timeout,
            Box::new(move |r| drop(tx.send(r))),
        );
        let _ = rx.recv();
        for host in self.shared.guards.policies.blocked(worker) {
            if !proposed.contains(&host) && proposed.len() < hosts::MAX_SCANNED {
                proposed.push(host);
            }
        }
        proposed.sort();
        proposed
    }

    pub fn validate(&self, id: &str, done: impl FnOnce(Result<bool, String>) + Send + 'static) {
        let worker = self
            .shared
            .state
            .lock()
            .unwrap()
            .entries
            .iter()
            .find(|entry| entry.config.id == id)
            .and_then(|entry| entry.worker.clone());
        let Some(worker) = worker else {
            done(Err("the extension is not loaded".into()));
            return;
        };
        self.shared.runtime.run(
            &worker,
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
        let targets: Vec<(String, String, String)> = {
            let state = self.shared.state.lock().unwrap();
            state
                .entries
                .iter()
                .filter(|e| {
                    e.status == Status::Ready
                        && self.enabled(&e.config.id)
                        && self.host_list(&e.config.id).confirmed
                })
                .filter_map(|e| {
                    Some((
                        e.config.id.clone(),
                        e.config.name.clone(),
                        e.worker.clone()?,
                    ))
                })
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
        let order: Vec<String> = targets.iter().map(|(id, _, _)| id.clone()).collect();
        let pending = Arc::new(Mutex::new(Pending {
            remaining: targets.len() * methods.len(),
            tallies: targets
                .iter()
                .map(|(id, name, _)| {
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

        for (id, _, worker) in &targets {
            for method in &methods {
                let key = format!("{id}\n{worker}\n{method}\n{query_json}");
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
                    worker,
                    Job::Search {
                        method: method.to_string(),
                        query: query_json.clone(),
                    },
                    self.shared.options.runtime.query_timeout,
                    Box::new(move |result| {
                        if let Ok(text) = &result {
                            const MAX_CACHE: usize = 64;
                            let cache = &mut this.shared.state.lock().unwrap().cache;
                            cache.retain(|_, (at, _)| at.elapsed() <= CACHE_TTL);
                            while cache.len() >= MAX_CACHE {
                                let Some(oldest) = cache
                                    .iter()
                                    .min_by_key(|(_, (at, _))| *at)
                                    .map(|(k, _)| k.clone())
                                else {
                                    break;
                                };
                                cache.remove(&oldest);
                            }
                            cache.insert(key, (Instant::now(), text.clone()));
                        }
                        finish(source, method_name, result);
                    }),
                );
            }
        }
    }
}
