use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use crate::push::{FILES, OPTIONAL};

pub(crate) struct Release {
    version: String,
    sizes: Vec<(&'static str, u64)>,
    pub(crate) manifest: Vec<u8>,
    pub(crate) signature: Option<Vec<u8>>,
}

pub(crate) fn signing_key() -> PathBuf {
    std::env::var_os("MIO_SIGNING_KEY")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            crate::root()
                .join(".local")
                .join("keys")
                .join("release.der")
        })
}

fn sign(manifest: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let path = signing_key();
    let Ok(der) = std::fs::read(&path) else {
        println!(
            "no signing key at {}, so the feed serves an unsigned manifest",
            path.display()
        );
        return Ok(None);
    };
    let pair = ring::signature::Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der)
        .map_err(|e| format!("{} is not an ed25519 key: {e}", path.display()))?;
    Ok(Some(pair.sign(manifest).as_ref().to_vec()))
}

impl Release {
    pub(crate) fn json(&self, base: &str) -> String {
        let assets: Vec<Value> = self
            .sizes
            .iter()
            .map(|(name, size)| {
                json!({
                    "name": name,
                    "size": size,
                    "browser_download_url": format!("{base}/{name}"),
                })
            })
            .collect();
        json!({
            "tag_name": format!("v{}", self.version),
            "prerelease": self.version.contains('-'),
            "name": format!("Mio {}", self.version),
            "body": format!("- Local test release {}\n- Served by cargo x feed", self.version),
            "published_at": "2026-11-14T00:00:00Z",
            "assets": assets,
        })
        .to_string()
    }
}

fn load(bundle: &std::path::Path, version: Option<String>) -> Result<Release, String> {
    let path = bundle.join("manifest.json");
    let text = std::fs::read(&path).map_err(|e| {
        format!(
            "cannot read {}: {e}; build it with `cargo x image`",
            path.display()
        )
    })?;
    let mut manifest: Value = serde_json::from_slice(&text)
        .map_err(|e| format!("{} is not valid: {e}", path.display()))?;
    let original = version.is_none() && bundle.join("manifest.sig").is_file();
    let version = version.unwrap_or_else(|| manifest["version"].as_str().unwrap_or("").to_owned());
    if version.is_empty() {
        return Err("the bundle has no version; pass --version".into());
    }
    manifest["version"] = Value::String(version.clone());
    let mut sizes = Vec::new();
    for name in FILES {
        let size = std::fs::metadata(bundle.join(name))
            .map_err(|e| format!("the bundle has no {name}: {e}"))?
            .len();
        sizes.push((name, size));
    }
    for name in OPTIONAL {
        if let Ok(meta) = std::fs::metadata(bundle.join(name)) {
            sizes.push((name, meta.len()));
        }
    }
    let (manifest, signature) = if original {
        (
            text,
            Some(std::fs::read(bundle.join("manifest.sig")).map_err(|e| e.to_string())?),
        )
    } else {
        let body = manifest.to_string().into_bytes();
        let sig = sign(&body)?;
        (body, sig)
    };
    if let Some(signature) = &signature {
        sizes.push(("manifest.sig", signature.len() as u64));
    }
    Ok(Release {
        version,
        sizes,
        manifest,
        signature,
    })
}

pub fn run(args: &[String]) -> Result<(), String> {
    let mut bundle = crate::root().join("dist").join("update");
    let mut version = None;
    let mut port = 8090u16;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--bundle" => bundle = PathBuf::from(value()?),
            "--version" => version = Some(value()?),
            "--port" => {
                port = value()?
                    .parse()
                    .map_err(|_| "--port needs a number".to_owned())?;
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let release = Arc::new(load(&bundle, version)?);
    let served = Arc::new(AtomicU64::new(0));
    let port = crate::push::serve_on(
        &format!("0.0.0.0:{port}"),
        &bundle,
        served.clone(),
        Some(release.clone()),
    )?;
    println!(
        "serving Mio {} from {} on port {port}",
        release.version,
        bundle.display()
    );
    let address = std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|u| u.connect("192.0.2.1:9").and_then(|()| u.local_addr()))
        .map_or_else(|_| "<this PC's address>".to_owned(), |a| a.ip().to_string());
    println!("Settings > Updates > Update feed (developer mode): http://{address}:{port}");
    println!("press Ctrl+C to stop");
    let mut last = 0;
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let now = served.load(Ordering::Relaxed);
        if now != last {
            last = now;
            println!("root.img: {} MiB sent", now >> 20);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unchanged_version_keeps_signed_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let body = b"{ \"version\": \"0.1.1-beta.1\" }\n";
        for name in FILES {
            std::fs::write(dir.path().join(name), body).unwrap();
        }
        std::fs::write(dir.path().join("manifest.sig"), b"original").unwrap();
        let release = load(dir.path(), None).unwrap();
        assert_eq!(release.manifest, body);
        assert_eq!(release.signature.unwrap(), b"original");
    }
}
