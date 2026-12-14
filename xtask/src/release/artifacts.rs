use super::github;
use mio_update::{Manifest, chunks, trusted_keys, verify_by_any};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, io, path::Path, process::Command};

pub(super) fn sha(path: &Path) -> Result<String, String> {
    let mut hash = Sha256::new();
    let mut file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    use io::Read;
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn read(dir: &Path, name: &str) -> Result<Vec<u8>, String> {
    fs::read(dir.join(name)).map_err(|e| format!("{name}: {e}"))
}

fn signed(dir: &Path, file: &str, signature: &str, dev: bool) -> Result<Vec<u8>, String> {
    let body = read(dir, file)?;
    verify_by_any(&body, &read(dir, signature)?, &trusted_keys(dev))
        .map_err(|e| format!("{file}: {e}"))?;
    Ok(body)
}

pub(super) fn bundle(dir: &Path, version: &str, dev: bool) -> Result<Manifest, String> {
    let bytes = signed(dir, "manifest.json", "manifest.sig", dev)?;
    let m = mio_update::parse_manifest(&bytes).map_err(|e| e.to_string())?;
    if m.version != version {
        return Err(format!(
            "expected {version}, signed manifest is for {}",
            m.version
        ));
    }
    let chunks = m.chunks.as_ref().ok_or("missing chunk index")?;
    for (name, file) in [
        ("root.img", &m.root),
        ("vmlinuz", &m.vmlinuz),
        ("initrd.img", &m.initrd),
        ("root.chunks", chunks),
    ] {
        let path = dir.join(name);
        if path.metadata().map_err(|e| format!("{name}: {e}"))?.len() != file.size
            || sha(&path)? != file.sha256
        {
            return Err(format!("{name} does not match signed manifest"));
        }
    }
    println!("Verified Mio {version} manifest signature, sizes and bundle hashes");
    Ok(m)
}

fn download(repo: &str, tag: &str, dir: &Path, names: &[&str]) -> Result<(), String> {
    let mut cmd = Command::new("gh");
    cmd.args(["release", "download", tag, "--repo", repo, "--dir"])
        .arg(dir);
    for name in names {
        cmd.args(["--pattern", name]);
    }
    crate::run(&mut cmd)
}

pub(super) fn assets(release: &Value) -> Result<&[Value], String> {
    release["assets"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or("missing release assets".into())
}
fn asset<'a>(release: &'a Value, name: &str) -> Result<&'a Value, String> {
    assets(release)?
        .iter()
        .find(|a| a["name"] == name && a["size"].as_u64().unwrap_or_default() > 0)
        .ok_or_else(|| format!("missing or empty {name}"))
}

pub(super) fn verify(repo: &str, tag: &str) -> Result<(), String> {
    let release = github::api(repo, &format!("releases/tags/{tag}"))?;
    if release["draft"] != false || release["prerelease"] != tag.contains('-') {
        return Err("unexpected release channel or unpublished draft".into());
    }
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let dir = dir.path();
    let version = &tag[1..];
    let image = format!("mio-{version}.img.xz");
    let signed_files = [
        "manifest.json",
        "root.img",
        "root.chunks",
        "initrd.img",
        "vmlinuz",
        image.as_str(),
    ];
    let mut files = signed_files.to_vec();
    files.extend([
        "manifest.sig",
        "SHA256SUMS",
        "SHA256SUMS.sig",
        "mio-flasher-windows-x86_64.exe",
        "mio-flasher-macos-universal.zip",
        "mio-flasher-linux-x86_64",
    ]);
    for name in &files {
        asset(&release, name)?;
    }
    download(repo, tag, dir, &files)?;
    bundle(dir, version, false)?;
    let sums = signed(dir, "SHA256SUMS", "SHA256SUMS.sig", false)?;
    let text = std::str::from_utf8(&sums).map_err(|e| e.to_string())?;
    for name in files {
        let digest = sha(&dir.join(name))?;
        let expected = asset(&release, name)?;
        if signed_files.contains(&name) && !text.lines().any(|l| l == format!("{digest}  {name}")) {
            return Err(format!("{name} does not match signed SHA256SUMS"));
        }
        if expected["digest"] != format!("sha256:{digest}") {
            return Err(format!("GitHub digest mismatch for {name}"));
        }
    }
    println!("Verified {tag} signed checksums, disk image and all GitHub asset digests");
    Ok(())
}

pub(super) fn size(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / 1048576.)
}

fn difference(label: &str, old: u64, new: u64) {
    println!(
        "{label}: {} → {} ({:+.1} MiB){}",
        size(old),
        size(new),
        (new as f64 - old as f64) / 1048576.,
        if new > old { "  increased" } else { "" }
    );
}

fn delta(old: &[u8], new: &[u8]) -> Result<u64, String> {
    let have: HashSet<_> = chunks::decode(old)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|c| c.sha256)
        .collect();
    Ok(chunks::decode(new)
        .map_err(|e| e.to_string())?
        .iter()
        .filter(|c| !have.contains(&c.sha256))
        .map(|c| c.len as u64)
        .sum())
}

pub(super) fn report(repo: &str, dir: &Path, m: &Manifest, compressed: u64) -> Result<(), String> {
    let last = github::api(repo, "releases/latest")?;
    let tag = last["tag_name"].as_str().ok_or("no stable tag")?;
    let version = super::version(tag)?;
    println!("Compared to {tag}");
    let old = |name: &str| {
        asset(&last, name)?["size"]
            .as_u64()
            .ok_or_else(|| format!("missing size for {name}"))
    };
    difference("System image", old("root.img")?, m.root.size);
    difference(
        "Compressed USB image",
        old(&format!("mio-{version}.img.xz"))?,
        compressed,
    );
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    download(repo, tag, temp.path(), &["root.chunks"])?;
    let old_chunks = read(temp.path(), "root.chunks")?;
    let changed = delta(&old_chunks, &read(dir, "root.chunks")?)?;
    println!(
        "Estimated update from {tag}: {} ({} changed root data plus kernel and initrd)",
        size(changed + m.vmlinuz.size + m.initrd.size),
        size(changed)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delta_excludes_reusable_chunks() {
        let a = chunks::Chunk {
            len: 200,
            sha256: [1; 32],
        };
        let b = chunks::Chunk {
            len: 100,
            sha256: [2; 32],
        };
        assert_eq!(
            delta(&chunks::encode(&[a]), &chunks::encode(&[b, a])).unwrap(),
            100
        );
        assert!(delta(&[1], &[]).is_err());
    }
}
