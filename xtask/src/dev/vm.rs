use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const VM_HOST: &str = "127.0.0.1:17878";

#[derive(Serialize, Deserialize)]
struct VmKeys {
    cert: String,
    key: String,
    fingerprint: String,
    token: String,
}

fn dir() -> PathBuf {
    crate::root().join(".local").join("dev")
}

fn keys() -> Result<VmKeys, String> {
    let path = dir().join("vm-keys.json");
    if let Some(k) = fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<VmKeys>(&b).ok())
    {
        return Ok(k);
    }
    let c = rcgen::generate_simple_self_signed(vec!["mio.local".into()])
        .map_err(|e| format!("cannot make the VM certificate: {e}"))?;
    let k = VmKeys {
        cert: mio_dev::to_hex(c.cert.der()),
        key: mio_dev::to_hex(&c.signing_key.serialize_der()),
        fingerprint: mio_dev::pin::fingerprint(c.cert.der()),
        token: super::random_hex(32)?,
    };
    fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    fs::write(
        &path,
        serde_json::to_vec_pretty(&k).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(k)
}

pub fn seed() -> Result<&'static str, String> {
    let k = keys()?;
    let paired = serde_json::to_string(&[mio_dev::wire::Pairing {
        id: "vm".into(),
        name: "this PC".into(),
        hash: mio_dev::token_hash(&k.token),
        added: 0,
    }])
    .map_err(|e| e.to_string())?;
    let seed = serde_json::json!({
        "dev_cert": k.cert,
        "dev_key": k.key,
        "dev_paired": paired,
        "dev_control": "on",
    });
    fs::write(
        dir().join("vm-seed.json"),
        serde_json::to_vec(&seed).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    super::remember(&k.fingerprint, Some(k.token), VM_HOST)?;
    Ok(".local/dev/vm-seed.json")
}
