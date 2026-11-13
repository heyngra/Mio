use super::*;

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Machine {
    pub(super) fingerprint: String,
    pub(super) token: String,
    pub(super) host: String,
}

pub(super) fn store_path() -> PathBuf {
    if let Some(path) = std::env::var_os("MIO_DEV_PAIRINGS") {
        return PathBuf::from(path);
    }
    crate::root()
        .join(".local")
        .join("dev")
        .join("pairings.json")
}

pub(super) fn load() -> Vec<Machine> {
    fs::read(store_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub(super) fn save(machines: &[Machine]) -> Result<(), String> {
    let path = store_path();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(machines).map_err(|e| e.to_string())?;
    write_private(&path, text.as_bytes())
}

pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        if path.exists() {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(fail)?;
        }
    }
    options
        .open(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(fail)
}

pub(super) fn remember(fingerprint: &str, token: Option<String>, host: &str) -> Result<(), String> {
    let mut machines = load();
    if token.is_some() {
        machines.retain(|m| m.host != host || m.fingerprint == fingerprint);
    }
    let old = machines
        .iter()
        .position(|m| m.fingerprint == fingerprint)
        .map(|i| machines.remove(i));
    let Some(token) = token.or(old.map(|m| m.token)) else {
        return Ok(());
    };
    machines.insert(
        0,
        Machine {
            fingerprint: fingerprint.to_owned(),
            token,
            host: host.to_owned(),
        },
    );
    save(&machines)
}

pub(super) fn alias(host: &str) -> String {
    match host {
        "vm" => VM_HOST.to_owned(),
        other => other.to_owned(),
    }
}

pub(super) fn default_host(machines: &[Machine]) -> String {
    let local = |m: &&Machine| m.host.starts_with("127.") || m.host.starts_with("localhost");
    machines
        .iter()
        .find(|m| !local(m))
        .or(machines.first())
        .map(|m| m.host.clone())
        .unwrap_or_default()
}
