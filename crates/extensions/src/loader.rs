use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use anyhow::{Result, anyhow, bail};
use mio_core::parse::re;
use mio_store::Store;
use mio_store::{load_json, save_json};
use mio_util::hash::fnv64;
use regex::Regex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use url::Url;

use mio_http::{guard, ureq};

use crate::http::Http;
use crate::manifest::{Index, SourceConfig, parse_index};
use crate::runtime::{ANITOMY_MODULE, resolve_specifier};

const MAX_MODULES: usize = 64;
const MAX_BUNDLE_BYTES: usize = 16 << 20;
const MAX_DEPTH: usize = 3;
const MAX_INDEXES: usize = 24;
const MAX_INDEX_BYTES: usize = 16 << 20;
pub(crate) const MAX_SOURCES: usize = 64;
const MAX_ALTERNATIVES: usize = 8;

fn has_scheme(spec: &str) -> bool {
    spec.starts_with("gh:")
        || spec.starts_with("npm:")
        || spec.starts_with("http://")
        || spec.starts_with("https://")
}

pub fn normalize_spec(spec: &str) -> String {
    let spec = spec.trim();
    if let Some(rest) = spec
        .strip_prefix("https://github.com/")
        .or_else(|| spec.strip_prefix("http://github.com/"))
    {
        let parts: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
        if parts.len() >= 2 {
            let (user, repo) = (parts[0], parts[1].trim_end_matches(".git"));
            if parts.len() >= 4 && (parts[2] == "tree" || parts[2] == "blob") {
                return format!("gh:{user}/{repo}@{}/{}", parts[3], parts[4..].join("/"))
                    .trim_end_matches('/')
                    .to_string();
            }
            if parts.len() == 2 {
                return format!("gh:{user}/{repo}");
            }
        }
    }
    spec.to_string()
}

fn last_segment_has_extension(path: &str) -> bool {
    path.rsplit('/').next().is_some_and(|s| s.contains('.'))
}

pub fn join_spec(base: &str, rel: &str) -> String {
    let rel = rel.trim();
    if has_scheme(rel) {
        return normalize_spec(rel);
    }
    let rel = rel.trim_start_matches("./");
    if base.starts_with("gh:") || base.starts_with("npm:") {
        let (scheme, rest) = base.split_once(':').unwrap();
        let mut parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
        let fixed = if scheme == "gh" || parts.first().is_some_and(|p| p.starts_with('@')) {
            2
        } else {
            1
        };
        if parts.len() > fixed && last_segment_has_extension(parts[parts.len() - 1]) {
            parts.pop();
        }
        for piece in rel.split('/') {
            match piece {
                "" | "." => {}
                ".." => {
                    if parts.len() > fixed {
                        parts.pop();
                    }
                }
                other => parts.push(other),
            }
        }
        return format!("{scheme}:{}", parts.join("/"));
    }
    let Ok(mut url) = Url::parse(base) else {
        return rel.to_string();
    };
    if !url.path().ends_with('/') && !last_segment_has_extension(url.path()) {
        url.set_path(&format!("{}/", url.path()));
    }
    url.join(rel)
        .map(String::from)
        .unwrap_or_else(|_| rel.to_string())
}

#[derive(Debug, Clone)]
pub struct Hosts {
    pub raw_github: String,
    pub jsdelivr: String,
    pub unpkg: String,
    pub esm: String,
}

impl Default for Hosts {
    fn default() -> Self {
        Self {
            raw_github: "https://raw.githubusercontent.com".into(),
            jsdelivr: "https://cdn.jsdelivr.net".into(),
            unpkg: "https://unpkg.com".into(),
            esm: "https://esm.sh".into(),
        }
    }
}

fn variants(path: &str) -> Vec<String> {
    let path = path.trim_matches('/');
    let ext = path
        .rsplit('/')
        .next()
        .and_then(|s| s.rsplit_once('.'))
        .map(|(_, e)| e.to_ascii_lowercase());
    if matches!(ext.as_deref(), Some("js" | "mjs" | "cjs" | "json")) {
        return vec![path.to_string()];
    }
    if path.is_empty() {
        return vec!["index.js".into()];
    }
    vec![
        format!("{path}.js"),
        path.to_string(),
        format!("{path}/index.js"),
    ]
}

fn candidates(spec: &str, file_variants: bool, hosts: &Hosts) -> Vec<String> {
    let spec = normalize_spec(spec);
    let pick = |path: &str| {
        if file_variants {
            variants(path)
        } else {
            vec![path.trim_matches('/').to_string()]
        }
    };
    if let Some(rest) = spec.strip_prefix("gh:") {
        let mut parts = rest.splitn(3, '/');
        let (user, repo_ref, path) = (
            parts.next().unwrap_or(""),
            parts.next().unwrap_or(""),
            parts.next().unwrap_or(""),
        );
        let (repo, git_ref) = repo_ref
            .split_once('@')
            .map_or((repo_ref, None), |(r, g)| (r, Some(g)));
        let mut out = Vec::new();
        for file in pick(path) {
            out.push(format!(
                "{}/{user}/{repo}/{}/{file}",
                hosts.raw_github,
                git_ref.unwrap_or("HEAD")
            ));
        }
        for file in pick(path) {
            let at = git_ref.map(|g| format!("@{g}")).unwrap_or_default();
            out.push(format!("{}/gh/{user}/{repo}{at}/{file}", hosts.jsdelivr));
        }
        for file in pick(path) {
            out.push(format!("{}/gh/{user}/{repo_ref}/{file}", hosts.esm));
        }
        return out;
    }
    if let Some(rest) = spec.strip_prefix("npm:") {
        let mut parts: Vec<&str> = rest.split('/').collect();
        let package = if parts[0].starts_with('@') && parts.len() > 1 {
            let scope = parts.remove(0);
            format!("{scope}/{}", parts.remove(0))
        } else {
            parts.remove(0).to_string()
        };
        let path = parts.join("/");
        let mut out = Vec::new();
        let hosts = [
            format!("{}/npm", hosts.jsdelivr),
            hosts.unpkg.clone(),
            hosts.esm.clone(),
        ];
        for host in hosts {
            if path.is_empty() && !file_variants {
                out.push(format!("{host}/{package}"));
                continue;
            }
            for file in pick(&path) {
                out.push(format!("{host}/{package}/{file}"));
            }
        }
        return out;
    }
    if let Ok(url) = Url::parse(&spec) {
        if !file_variants {
            return vec![spec];
        }
        return variants(url.path())
            .into_iter()
            .map(|path| {
                let mut u = url.clone();
                u.set_path(&format!("/{path}"));
                u.to_string()
            })
            .collect();
    }
    vec![spec]
}

pub fn index_candidates(spec: &str, hosts: &Hosts) -> Vec<String> {
    let spec = normalize_spec(spec);
    let path_is_json = |p: &str| {
        p.split(['?', '#'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .ends_with(".json")
    };
    if path_is_json(&spec) {
        return candidates(&spec, false, hosts);
    }
    candidates(
        &format!("{}/index.json", spec.trim_end_matches('/')),
        false,
        hosts,
    )
}

pub fn module_candidates(spec: &str, hosts: &Hosts) -> Vec<String> {
    candidates(spec, true, hosts)
}

fn fetch_first_with(
    urls: &[String],
    get: impl Fn(&str) -> Result<Option<String>>,
) -> Result<(String, String)> {
    let mut problems = Vec::new();
    for url in urls {
        match get(url) {
            Ok(Some(body)) if !body.trim().is_empty() => return Ok((url.clone(), body)),
            Ok(Some(_)) => problems.push(format!("{url}: empty")),
            Ok(None) => problems.push(format!("{url}: not found")),
            Err(e) => problems.push(format!("{url}: {e}")),
        }
    }
    bail!("could not fetch it ({})", problems.join("; "))
}

static IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r#"(?:^|[;}\s])(?:import|export)\s*(?:[\w$*{}\s,]*?\sfrom\s*)?["']([^"'\n]+)["']|import\s*\(\s*["']([^"'\n]+)["']\s*\)"#,
    )
});

static BLOCK_COMMENT: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)/\*.*?\*/"));

pub fn imports(code: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let code = BLOCK_COMMENT.replace_all(code, " ");
    IMPORT
        .captures_iter(&code)
        .filter_map(|c| {
            c.get(1)
                .or_else(|| c.get(2))
                .map(|m| m.as_str().to_string())
        })
        .filter(|s| seen.insert(s.clone()))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Fresh,
    Fallback,
    Cached,
}

#[derive(Default)]
struct Collection {
    sources: Vec<SourceConfig>,
    active: Vec<String>,
    complete: Vec<String>,
    fetched: HashMap<String, String>,
    local: Vec<String>,
    indexes: usize,
    bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bundle {
    pub version: String,
    pub entry: String,
    pub modules: HashMap<String, String>,
    pub alias: HashMap<String, String>,
}

pub(crate) struct StagedBundle {
    pub bundle: Bundle,
    pub downloaded: bool,
}

pub struct Loader {
    pub http: Http,
    pub hosts: Hosts,
    pub store: Arc<dyn Store>,
}

impl Loader {
    fn blob_json<T: DeserializeOwned>(&self, name: &str) -> Option<T> {
        load_json(&*self.store, name)
    }

    fn save_blob<T: Serialize>(&self, name: &str, value: &T) {
        save_json(&*self.store, name, value)
    }

    pub fn sources(&self, spec: &str) -> Result<Vec<SourceConfig>> {
        self.sources_with(spec, Mode::Fallback)
    }

    pub fn sources_fresh(&self, spec: &str) -> Result<Vec<SourceConfig>> {
        self.sources_with(spec, Mode::Fresh)
    }

    pub fn sources_cached(&self, spec: &str) -> Result<Vec<SourceConfig>> {
        self.sources_with(spec, Mode::Cached)
    }

    fn sources_with(&self, spec: &str, cached: Mode) -> Result<Vec<SourceConfig>> {
        let normalized = normalize_spec(spec);
        let local = index_candidates(&normalized, &self.hosts)
            .into_iter()
            .filter_map(|url| url.parse::<ureq::http::Uri>().ok())
            .filter_map(|uri| guard::host_of(&uri))
            .collect();
        let mut collected = Collection {
            local,
            ..Collection::default()
        };
        self.collect(&normalized, cached, &mut collected)?;
        for spec in &collected.complete {
            if let Some(body) = collected.fetched.remove(spec) {
                self.save_blob(&Self::index_name(spec), &body);
            }
        }
        let mut ids = HashSet::new();
        collected.sources.retain(|s| ids.insert(s.id.clone()));
        Ok(collected.sources)
    }

    fn index_name(spec: &str) -> String {
        format!("ext-index-{:016x}", fnv64(spec))
    }

    fn installed_name(spec: &str) -> String {
        format!("ext-installed-{:016x}", fnv64(spec))
    }

    pub(crate) fn installed(&self, spec: &str) -> Option<Vec<SourceConfig>> {
        self.blob_json(&Self::installed_name(spec))
    }

    pub(crate) fn save_installed(
        &self,
        spec: &str,
        configs: &[SourceConfig],
    ) -> Result<Vec<String>> {
        let previous = self.installed(spec);
        if previous.as_deref() == Some(configs) {
            return Ok(Vec::new());
        }
        let bytes = serde_json::to_vec(configs)?;
        self.store.set_blob(&Self::installed_name(spec), &bytes)?;
        let kept: HashSet<_> = configs.iter().map(Self::versioned_bundle_name).collect();
        Ok(previous
            .unwrap_or_default()
            .iter()
            .map(Self::versioned_bundle_name)
            .filter(|name| !kept.contains(name))
            .collect())
    }

    pub(crate) fn prune_bundles(&self, obsolete: &[String]) -> Result<()> {
        if !obsolete.is_empty() {
            self.store.flush()?;
            for name in obsolete {
                self.store.trim_blobs(name, 0)?;
            }
        }
        Ok(())
    }

    fn index(&self, spec: &str, cached: Mode, collected: &mut Collection) -> Result<Index> {
        if collected.indexes >= MAX_INDEXES {
            bail!("the repository exceeds the limit of {MAX_INDEXES} linked indexes");
        }
        collected.indexes += 1;
        let name = Self::index_name(spec);
        let parse = |body: &str, bytes: &mut usize| -> Result<Index> {
            *bytes += body.len();
            if *bytes > MAX_INDEX_BYTES {
                bail!(
                    "the repository indexes are larger than {} MiB",
                    MAX_INDEX_BYTES >> 20
                );
            }
            parse_index(body)
        };
        if cached == Mode::Cached {
            let body: String = self
                .blob_json(&name)
                .ok_or_else(|| anyhow!("nothing is stored for it"))?;
            return parse(&body, &mut collected.bytes);
        }
        if let Some(body) = collected.fetched.get(spec) {
            return parse_index(body);
        }
        match fetch_first_with(&index_candidates(spec, &self.hosts), |url| {
            self.http.get_public_text(url, &collected.local)
        }) {
            Ok((_, body)) => {
                let index = parse(&body, &mut collected.bytes)?;
                collected.fetched.insert(spec.to_owned(), body);
                Ok(index)
            }
            Err(e) => {
                let stored: Option<String> = if cached == Mode::Fallback {
                    self.blob_json(&name)
                } else {
                    None
                };
                match stored {
                    Some(body) => parse(&body, &mut collected.bytes),
                    None => Err(e),
                }
            }
        }
    }

    fn collect(&self, spec: &str, cached: Mode, collected: &mut Collection) -> Result<()> {
        if collected.complete.iter().any(|s| s == spec) {
            return Ok(());
        }
        if collected.active.len() > MAX_DEPTH {
            bail!("the repository links to indexes more than {MAX_DEPTH} levels deep");
        }
        if collected.active.iter().any(|s| s == spec) {
            bail!("linked indexes point back to {spec}");
        }
        collected.active.push(spec.to_owned());
        let checkpoint = (collected.sources.len(), collected.complete.len());
        let result = self.collect_index(spec, cached, collected);
        collected.active.pop();
        if result.is_ok() {
            collected.complete.push(spec.to_owned());
        } else {
            collected.sources.truncate(checkpoint.0);
            collected.complete.truncate(checkpoint.1);
        }
        result
    }

    fn collect_index(&self, spec: &str, cached: Mode, collected: &mut Collection) -> Result<()> {
        let (sources, pointers) = match self
            .index(spec, cached, collected)
            .map_err(|e| anyhow!("{spec}: {e}"))?
        {
            Index::Sources(s) => (s, vec![]),
            Index::Repositories(p) => (vec![], p),
            Index::Mixed(s, p) => (s, p),
        };
        if sources.len() + collected.sources.len() > MAX_SOURCES {
            bail!("the repository exceeds the limit of {MAX_SOURCES} sources");
        }
        if pointers.len() > MAX_INDEXES {
            bail!("the repository exceeds the limit of {MAX_INDEXES} linked indexes");
        }
        for mut source in sources {
            if source.main.len() > MAX_ALTERNATIVES || source.update.len() > MAX_ALTERNATIVES {
                bail!(
                    "{} has more than {MAX_ALTERNATIVES} alternative locations",
                    source.name
                );
            }
            source.update = source.update.iter().map(|u| join_spec(spec, u)).collect();
            if source.update.is_empty() {
                source.update = vec![spec.to_string()];
            }
            let base = source.update[0].clone();
            source.main = source.main.iter().map(|m| join_spec(&base, m)).collect();
            collected.sources.push(source);
        }
        for fallbacks in pointers {
            if fallbacks.len() > MAX_ALTERNATIVES {
                bail!("a linked index has more than {MAX_ALTERNATIVES} alternative locations");
            }
            let mut result = Err(anyhow!("missing linked index"));
            for pointer in fallbacks {
                result = self.collect(&join_spec(spec, &pointer), cached, collected);
                if result.is_ok() {
                    break;
                }
            }
            result?;
        }
        Ok(())
    }

    fn bundle_name(config: &SourceConfig) -> String {
        let key = format!(
            "{}\n{}",
            config.update.first().map(String::as_str).unwrap_or(""),
            config.id
        );
        format!("ext-code-{:016x}", fnv64(&key))
    }

    fn versioned_bundle_name(config: &SourceConfig) -> String {
        let key = format!("{}\n{}", Self::bundle_name(config), config.version);
        format!("ext-code-version-{:016x}", fnv64(&key))
    }

    pub fn bundle(&self, config: &SourceConfig) -> Result<Bundle> {
        let name = Self::bundle_name(config);
        let cached: Option<Bundle> = self.blob_json(&name);
        if let Some(bundle) = &cached
            && bundle.version == config.version
        {
            return Ok(bundle.clone());
        }
        match self.fetch_bundle(config) {
            Ok(bundle) => {
                self.save_blob(&name, &bundle);
                Ok(bundle)
            }
            Err(e) => match cached {
                Some(old) => {
                    eprintln!(
                        "extensions: {} {}: {e}; using the cached version {}",
                        config.id, config.version, old.version
                    );
                    Ok(old)
                }
                None => Err(e),
            },
        }
    }

    pub(crate) fn stage_bundle(&self, config: &SourceConfig) -> Result<StagedBundle> {
        let name = Self::bundle_name(config);
        for name in [Self::versioned_bundle_name(config), name] {
            let cached: Option<Bundle> = self.blob_json(&name);
            if let Some(bundle) = cached.filter(|bundle| bundle.version == config.version) {
                return Ok(StagedBundle {
                    bundle,
                    downloaded: false,
                });
            }
        }
        self.fetch_bundle(config).map(|bundle| StagedBundle {
            bundle,
            downloaded: true,
        })
    }

    pub(crate) fn keep_bundle(&self, config: &SourceConfig, bundle: &Bundle) -> Result<()> {
        let bytes = serde_json::to_vec(bundle)?;
        self.store
            .set_blob(&Self::versioned_bundle_name(config), &bytes)
    }

    fn fetch_bundle(&self, config: &SourceConfig) -> Result<Bundle> {
        if config.main.is_empty() {
            bail!("the manifest names no code");
        }
        if config.main.len() > MAX_ALTERNATIVES || config.update.len() > MAX_ALTERNATIVES {
            bail!(
                "{} has more than {MAX_ALTERNATIVES} alternative locations",
                config.name
            );
        }
        let local: Vec<String> = config
            .update
            .iter()
            .flat_map(|spec| index_candidates(spec, &self.hosts))
            .filter_map(|url| url.parse::<ureq::http::Uri>().ok())
            .filter_map(|uri| guard::host_of(&uri))
            .collect();
        let get = |url: &str| self.http.get_public_text(url, &local);
        let mut errors = Vec::new();
        let mut entry = None;
        for spec in &config.main {
            match fetch_first_with(&module_candidates(spec, &self.hosts), get) {
                Ok(found) => {
                    entry = Some(found);
                    break;
                }
                Err(e) => errors.push(format!("{spec}: {e}")),
            }
        }
        let Some((entry_url, code)) = entry else {
            bail!("{}", errors.join("; "))
        };

        let mut modules = HashMap::new();
        let mut alias = HashMap::new();
        let mut total = code.len();
        let mut queried = HashSet::new();
        modules.insert(entry_url.clone(), code.clone());
        let mut queue = vec![(entry_url.clone(), code)];
        while let Some((base, code)) = queue.pop() {
            for specifier in imports(&code) {
                let Some(resolved) = resolve_specifier(&base, &specifier) else {
                    continue;
                };
                if resolved == ANITOMY_MODULE
                    || modules.contains_key(&resolved)
                    || alias.contains_key(&resolved)
                    || !queried.insert(resolved.clone())
                {
                    continue;
                }
                if queried.len() >= MAX_MODULES {
                    bail!("{} imports more than {MAX_MODULES} modules", config.id);
                }
                match fetch_first_with(&module_candidates(&resolved, &self.hosts), get) {
                    Ok((url, body)) => {
                        if url != resolved {
                            alias.insert(resolved, url.clone());
                        }
                        if !modules.contains_key(&url) {
                            total += body.len();
                            if total > MAX_BUNDLE_BYTES {
                                bail!(
                                    "{} is larger than {} MiB",
                                    config.id,
                                    MAX_BUNDLE_BYTES >> 20
                                );
                            }
                            modules.insert(url.clone(), body.clone());
                            queue.push((url, body));
                        }
                    }
                    Err(e) => eprintln!("extensions: {}: import {specifier}: {e}", config.id),
                }
            }
        }
        Ok(Bundle {
            version: config.version.clone(),
            entry: entry_url,
            modules,
            alias,
        })
    }

    pub fn stored_settings(store: &dyn Store, id: &str) -> BTreeMap<String, serde_json::Value> {
        store
            .setting(&format!("ext.settings.{id}"))
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_join_and_resolve_to_hosts() {
        assert_eq!(
            join_spec("gh:u/r/extensions", "sources/search"),
            "gh:u/r/extensions/sources/search"
        );
        assert_eq!(join_spec("gh:u/r/dir/index.json", "../x.js"), "gh:u/r/x.js");
        assert_eq!(join_spec("npm:pkg", "a/b"), "npm:pkg/a/b");
        assert_eq!(
            join_spec("https://h/dir/index.json", "x.js"),
            "https://h/dir/x.js"
        );
        assert_eq!(join_spec("https://h/dir", "x.js"), "https://h/dir/x.js");
        assert_eq!(
            join_spec("gh:u/r", "https://elsewhere/x.js"),
            "https://elsewhere/x.js"
        );
        assert_eq!(normalize_spec("https://github.com/u/r"), "gh:u/r");
        assert_eq!(
            normalize_spec("https://github.com/u/r/tree/dev/sub/dir"),
            "gh:u/r@dev/sub/dir"
        );

        let hosts = Hosts::default();
        let gh = module_candidates("gh:u/r/dir/main", &hosts);
        assert_eq!(
            gh[0],
            "https://raw.githubusercontent.com/u/r/HEAD/dir/main.js"
        );
        assert!(gh.contains(&"https://cdn.jsdelivr.net/gh/u/r/dir/main.js".to_string()));
        let npm = module_candidates("npm:@s/pkg@1/dist/x.js", &hosts);
        assert_eq!(npm[0], "https://cdn.jsdelivr.net/npm/@s/pkg@1/dist/x.js");
        assert_eq!(npm[1], "https://unpkg.com/@s/pkg@1/dist/x.js");
        assert_eq!(
            module_candidates("https://h/a/b.js", &hosts),
            ["https://h/a/b.js"]
        );
        assert_eq!(
            index_candidates("gh:u/r/dir", &hosts)[0],
            "https://raw.githubusercontent.com/u/r/HEAD/dir/index.json"
        );
        assert_eq!(
            index_candidates("https://h/x/index.json", &hosts),
            ["https://h/x/index.json"]
        );
    }

    #[test]
    fn imports_are_found() {
        let code = "import A from './a.js'\nimport { b } from \"../b.js\";\nexport * from './c.js'\nimport './d.js'\nconst e = await import('./e.js')\nconst s = 'not an import';\nimport x,{y} from 'bare'";
        assert_eq!(
            imports(code),
            ["./a.js", "../b.js", "./c.js", "./d.js", "./e.js", "bare"]
        );
    }
}
