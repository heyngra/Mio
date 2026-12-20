pub mod chunks;
pub mod feed;
pub mod gpt;
pub mod grubenv;
pub mod markdown;
#[cfg(target_os = "linux")]
pub mod privileged;
pub mod remote;
#[cfg(target_os = "linux")]
mod stick;

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use grubenv::Env;
#[cfg(target_os = "linux")]
pub use stick::{Stick, booted_root, booted_slot};

const MIB: usize = 1 << 20;
const RELEASE_KEYS: [&str; 2] = [
    include_str!("../keys/ci-release.hex"),
    include_str!("../keys/backup-release.hex"),
];
const DEV_KEY: &str = include_str!("../keys/dev.hex");
pub const SIGNATURE: &str = "manifest.sig";
pub const CHUNKS: &str = "root.chunks";
const RUN_MAX: u64 = 16 * MIB as u64;
const BRIDGE_MAX: u64 = 256 * 1024;

fn bridge_end(
    wanted: &[chunks::Chunk],
    from: usize,
    have: &std::collections::HashMap<[u8; 32], (u64, u32)>,
) -> usize {
    let mut end = from;
    let mut bridged = 0u64;
    while end < wanted.len() && have.contains_key(&wanted[end].sha256) {
        bridged += u64::from(wanted[end].len);
        if bridged > BRIDGE_MAX {
            return from;
        }
        end += 1;
    }
    if end < wanted.len() { end } else { from }
}
pub const TRIES: &str = "3";

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct FileInfo {
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Manifest {
    pub version: String,
    pub kernel: String,
    pub root: FileInfo,
    pub vmlinuz: FileInfo,
    pub initrd: FileInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunks: Option<FileInfo>,
}

impl Manifest {
    fn check(&mut self) -> Result<()> {
        let hex = |s: &str, len| s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit());
        if !hex(&self.kernel, 16) {
            bail!(
                "the manifest's kernel id {:?} is not 16 hex digits",
                self.kernel
            );
        }
        for f in [&mut self.root, &mut self.vmlinuz, &mut self.initrd]
            .into_iter()
            .chain(self.chunks.as_mut())
        {
            if !hex(&f.sha256, 64) {
                bail!("the manifest has a malformed sha256 {:?}", f.sha256);
            }
            f.sha256.make_ascii_lowercase();
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Kernel,
    Root,
    Verify,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub step: Step,
    pub done: u64,
    pub total: u64,
}

pub struct Target {
    pub root_b: PathBuf,
    pub root_b_uuid: Option<String>,
    pub esp: PathBuf,
    pub source: Option<PathBuf>,
}

impl Target {
    fn env_path(&self) -> PathBuf {
        self.esp.join("EFI/debian/grubenv")
    }
}

fn agent() -> ureq::Agent {
    mio_http::agent(mio_http::Timeouts::new(10, 10, 30 * 60).per_read(30))
}

fn quick_agent() -> ureq::Agent {
    mio_http::agent(mio_http::Timeouts::new(10, 10, 30).per_read(15))
}

fn answered(response: ureq::http::Response<ureq::Body>) -> Result<ureq::Body> {
    let status = response.status();
    if !status.is_success() {
        bail!("the server answered {status}");
    }
    Ok(response.into_body())
}

fn url(base: &str, name: &str) -> String {
    format!("{}/{name}", base.trim_end_matches('/'))
}

fn fetch_small(base: &str, name: &str) -> Result<Vec<u8>> {
    Ok(answered(
        quick_agent()
            .get(url(base, name))
            .call()
            .with_context(|| format!("cannot reach {base}"))?,
    )
    .with_context(|| format!("cannot fetch {name} from {base}"))?
    .with_config()
    .limit(64 * 1024)
    .read_to_vec()?)
}

pub fn parse_manifest(body: &[u8]) -> Result<Manifest> {
    let mut manifest: Manifest =
        serde_json::from_slice(body).context("the manifest is not valid")?;
    manifest.check()?;
    Ok(manifest)
}

pub fn fetch_manifest(base: &str, sha256: Option<&str>) -> Result<Manifest> {
    let body = fetch_small(base, "manifest.json")?;
    if let Some(want) = sha256
        && !mio_util::hex::to_hex(&Sha256::digest(&body)).eq_ignore_ascii_case(want)
    {
        bail!("the manifest is not the one the update was sent with");
    }
    parse_manifest(&body)
}

pub fn trusted_keys(dev: bool) -> Vec<Vec<u8>> {
    RELEASE_KEYS
        .iter()
        .chain(dev.then_some(&DEV_KEY))
        .filter_map(|hex| mio_util::hex::from_hex(hex.trim()))
        .collect()
}

pub fn verify_manifest(body: &[u8], signature: &[u8], public_key: &[u8]) -> Result<()> {
    if public_key.len() != 32 {
        bail!("this build has no release key");
    }
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public_key)
        .verify(body, signature)
        .map_err(|_| anyhow::anyhow!("the update is not signed by the Mio release key"))
}

pub fn verify_by_any(body: &[u8], signature: &[u8], keys: &[Vec<u8>]) -> Result<()> {
    if keys
        .iter()
        .any(|key| verify_manifest(body, signature, key).is_ok())
    {
        Ok(())
    } else {
        bail!("the update is not signed by a Mio release key")
    }
}

pub fn fetch_signed_manifest(base: &str, dev: bool) -> Result<Manifest> {
    fetch_manifest_signed_by(base, &trusted_keys(dev))
}

pub fn fetch_manifest_signed_by(base: &str, keys: &[Vec<u8>]) -> Result<Manifest> {
    let body = fetch_small(base, "manifest.json")?;
    let signature =
        fetch_small(base, SIGNATURE).context("the update has no signature, so it is refused")?;
    verify_by_any(&body, &signature, keys)?;
    parse_manifest(&body)
}

struct Get<'a> {
    agent: &'a ureq::Agent,
    url: String,
    want: &'a FileInfo,
    step: Step,
}

impl Get<'_> {
    fn open(&self, from: u64, stop: Option<&AtomicBool>) -> Result<Option<impl Read + use<>>> {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            return Ok(None);
        }
        let url = &self.url;
        let mut request = self.agent.get(url);
        if from > 0 {
            request = request.header("Range", format!("bytes={from}-"));
        }
        let response = request
            .call()
            .with_context(|| format!("cannot download {url}"))?;
        let partial = response.status().as_u16() == 206;
        let left = if partial {
            self.want.size - from
        } else {
            self.want.size
        };
        let mut reader = answered(response)
            .with_context(|| format!("cannot download {url}"))?
            .into_with_config()
            .limit(left + 1)
            .reader();
        if !partial && from > 0 {
            let mut buf = [0u8; 64 * 1024];
            let mut skipped = 0u64;
            while skipped < from {
                if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
                    return Ok(None);
                }
                let want = ((from - skipped) as usize).min(buf.len());
                let n = reader
                    .read(&mut buf[..want])
                    .with_context(|| format!("the download of {url} broke off"))?;
                if n == 0 {
                    bail!("{url} ended after {skipped} bytes");
                }
                skipped += n as u64;
            }
        }
        Ok(Some(reader))
    }

    fn run(
        &self,
        from: u64,
        mut hasher: Sha256,
        stop: Option<&AtomicBool>,
        progress: &mut dyn FnMut(Progress),
        sink: &mut dyn FnMut(&[u8]) -> Result<()>,
    ) -> Result<bool> {
        let (url, want) = (&self.url, self.want);
        let Some(mut reader) = self.open(from, stop)? else {
            return Ok(false);
        };
        let mut buf = vec![0u8; MIB];
        let mut done = from;
        let mut reported = from;
        loop {
            if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
                return Ok(false);
            }
            let n = reader
                .read(&mut buf)
                .with_context(|| format!("the download of {url} broke off"))?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if done > want.size {
                bail!(
                    "{url} is bigger than the manifest says ({} bytes)",
                    want.size
                );
            }
            hasher.update(&buf[..n]);
            sink(&buf[..n])?;
            if done - reported >= 8 * MIB as u64 || done == want.size {
                reported = done;
                progress(Progress {
                    step: self.step,
                    done,
                    total: want.size,
                });
            }
        }
        if done != want.size {
            bail!("{url} ended after {done} of {} bytes", want.size);
        }
        if mio_util::hex::to_hex(&hasher.finalize()) != want.sha256 {
            bail!("{url} does not match its checksum");
        }
        Ok(true)
    }
}

fn download(
    agent: &ureq::Agent,
    url: &str,
    want: &FileInfo,
    step: Step,
    progress: &mut dyn FnMut(Progress),
    sink: &mut dyn FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    Get {
        agent,
        url: url.to_owned(),
        want,
        step,
    }
    .run(0, Sha256::new(), None, progress, sink)?;
    Ok(())
}

fn file_matches(path: &Path, want: &FileInfo) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    if f.metadata().map(|m| m.len()).ok() != Some(want.size) {
        return false;
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; MIB];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return false,
        }
    }
    mio_util::hex::to_hex(&hasher.finalize()) == want.sha256
}

fn sync_dir(path: &Path) {
    if let Ok(dir) = File::open(path) {
        let _ = dir.sync_all();
    }
}

fn install_kernel(
    agent: &ureq::Agent,
    base: &str,
    m: &Manifest,
    esp: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    let kdir = esp.join("k");
    let dir = kdir.join(&m.kernel);
    let files = [("vmlinuz", &m.vmlinuz), ("initrd.img", &m.initrd)];
    if files
        .iter()
        .all(|(name, want)| file_matches(&dir.join(name), want))
    {
        return Ok(());
    }
    let tmp = kdir.join(format!("{}.tmp", m.kernel));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).with_context(|| format!("cannot create {}", tmp.display()))?;
    for (name, want) in files {
        let path = tmp.join(name);
        let mut out =
            File::create(&path).with_context(|| format!("cannot create {}", path.display()))?;
        download(
            agent,
            &url(base, name),
            want,
            Step::Kernel,
            progress,
            &mut |chunk| out.write_all(chunk).context("cannot write to the ESP"),
        )?;
        out.sync_all()?;
    }
    sync_dir(&tmp);
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&tmp, &dir).context("cannot move the new kernel into place")?;
    sync_dir(&kdir);
    if !files
        .iter()
        .all(|(name, want)| file_matches(&dir.join(name), want))
    {
        bail!("the kernel on the ESP does not match its checksum after writing");
    }
    Ok(())
}

fn remove_unused_kernels(esp: &Path, keep: &[&str]) {
    let Ok(entries) = fs::read_dir(esp.join("k")) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !keep.iter().any(|k| name.to_str() == Some(k)) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn device_size(f: &mut File) -> Result<u64> {
    let size = f.seek(SeekFrom::End(0))?;
    f.seek(SeekFrom::Start(0))?;
    Ok(size)
}

fn delta_source_size(source: &mut File) -> Result<u64> {
    let size = device_size(source)?;
    let mut header = [0u8; 96];
    if size < header.len() as u64 {
        return Ok(size);
    }
    source.read_exact(&mut header)?;
    if &header[..4] != b"hsqs" {
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::FileTypeExt;
            if source.metadata()?.file_type().is_block_device() {
                bail!("the running slot does not contain a squashfs image");
            }
        }
        return Ok(size);
    }
    let used = u64::from_le_bytes(header[40..48].try_into().unwrap());
    let aligned = used
        .div_ceil(MIB as u64)
        .checked_mul(MIB as u64)
        .filter(|&aligned| used >= header.len() as u64 && aligned <= size)
        .context("invalid squashfs extent in the running slot")?;
    source.seek(SeekFrom::Start(aligned))?;
    let mut marker = [0u8; 128];
    let trailer = source.read(&mut marker)?;
    let marker = &marker[..trailer];
    if marker.starts_with(b"mio-root-sha256 ")
        && let Some(end) = marker.iter().position(|&byte| byte == b'\n')
    {
        return Ok(aligned + end as u64 + 1);
    }
    Ok(aligned)
}

#[cfg(target_os = "linux")]
fn drop_cache(f: &File) {
    use std::os::fd::AsRawFd;
    unsafe {
        libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
    }
}

#[cfg(not(target_os = "linux"))]
fn drop_cache(_f: &File) {}

pub struct Control<'a> {
    pub progress: &'a mut dyn FnMut(Progress),
    pub saved: &'a mut dyn FnMut(u64),
    pub stop: &'a AtomicBool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Staged {
    Done,
    Paused,
}

const SAVE_EVERY: u64 = 32 * MIB as u64;

fn open_slot_file(path: &Path, write: bool) -> std::io::Result<File> {
    #[cfg(target_os = "linux")]
    if path == Path::new(stick::STAGED) {
        return stick::open_private_file(path, write, false);
    }
    OpenOptions::new().read(true).write(write).open(path)
}

fn open_slot(root_b: &Path, want: &FileInfo) -> Result<(File, u64)> {
    let mut dev = open_slot_file(root_b, true)
        .with_context(|| format!("cannot open {}", root_b.display()))?;
    let room = device_size(&mut dev)?;
    if want.size > room {
        bail!(
            "the new system ({} MiB) does not fit in root-b ({} MiB)",
            want.size / MIB as u64,
            room / MIB as u64
        );
    }
    Ok((dev, room))
}

fn hash_prefix(dev: &mut File, hasher: &mut Sha256, from: u64, to: u64) -> Result<()> {
    dev.seek(SeekFrom::Start(from))?;
    let mut buf = vec![0u8; MIB];
    let mut left = to - from;
    while left > 0 {
        let n = (left as usize).min(MIB);
        dev.read_exact(&mut buf[..n])
            .context("cannot read root-b back")?;
        hasher.update(&buf[..n]);
        left -= n as u64;
    }
    Ok(())
}

const STAGED: &str = "the staged update";

fn slot_name(path: &Path) -> &'static str {
    if path.is_file() { STAGED } else { "root-b" }
}

fn read_back(
    dev: &mut File,
    slot: &str,
    want: &FileInfo,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    drop_cache(dev);
    dev.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; MIB];
    let mut left = want.size;
    while left > 0 {
        let n = (left as usize).min(MIB);
        dev.read_exact(&mut buf[..n])
            .with_context(|| format!("cannot read {slot} back"))?;
        hasher.update(&buf[..n]);
        left -= n as u64;
        if left.is_multiple_of(64 * MIB as u64) {
            progress(Progress {
                step: Step::Verify,
                done: want.size - left,
                total: want.size,
            });
        }
    }
    if mio_util::hex::to_hex(&hasher.finalize()) != want.sha256 {
        if slot == STAGED {
            bail!("{slot} does not match the download");
        }
        bail!("{slot} does not read back what was written: the stick may be failing");
    }
    Ok(())
}

fn install_root(
    agent: &ureq::Agent,
    base: &str,
    want: &FileInfo,
    root_b: &Path,
    from: u64,
    ctl: &mut Control,
) -> Result<Staged> {
    let (mut dev, room) = open_slot(root_b, want)?;
    let get = Get {
        agent,
        url: url(base, "root.img"),
        want,
        step: Step::Root,
    };
    let from = if from > MIB as u64 && from < want.size {
        from
    } else {
        0
    };
    let mut hasher = Sha256::new();
    let mut head = Vec::with_capacity(MIB);
    if from == 0 {
        dev.write_all(&vec![0u8; MIB.min(room as usize)])?;
        dev.sync_all()?;
    } else {
        head.resize(MIB, 0);
        let Some(mut header_reader) = get.open(0, Some(ctl.stop))? else {
            return Ok(Staged::Paused);
        };
        header_reader
            .read_exact(&mut head)
            .context("cannot download the start of the new system")?;
        hasher.update(&head);
        hash_prefix(&mut dev, &mut hasher, MIB as u64, from)?;
    }
    let mut at = from;
    let mut last_saved = from;
    let saved = &mut *ctl.saved;
    let result = get.run(
        from,
        hasher,
        Some(ctl.stop),
        ctl.progress,
        &mut |mut chunk| {
            if head.len() < MIB {
                let n = (MIB - head.len()).min(chunk.len());
                head.extend_from_slice(&chunk[..n]);
                at += n as u64;
                chunk = &chunk[n..];
                if chunk.is_empty() {
                    return Ok(());
                }
                dev.seek(SeekFrom::Start(at))?;
            }
            dev.write_all(chunk).context("cannot write to root-b")?;
            at += chunk.len() as u64;
            if at - last_saved >= SAVE_EVERY {
                dev.sync_data()?;
                saved(at);
                last_saved = at;
            }
            Ok(())
        },
    );
    let finished = match result {
        Ok(finished) => finished,
        Err(e) => {
            if dev.sync_data().is_ok() && at < want.size && head.len() == MIB {
                saved(at);
            } else {
                saved(0);
            }
            return Err(e);
        }
    };
    dev.sync_all()?;
    if !finished {
        saved(if head.len() == MIB { at } else { 0 });
        return Ok(Staged::Paused);
    }
    dev.seek(SeekFrom::Start(0))?;
    dev.write_all(&head).context("cannot write to root-b")?;
    dev.sync_all()?;
    read_back(&mut dev, slot_name(root_b), want, ctl.progress)?;
    saved(want.size);
    Ok(Staged::Done)
}

fn fetch_chunks(agent: &ureq::Agent, base: &str, list: &FileInfo) -> Result<Vec<chunks::Chunk>> {
    let mut body = Vec::new();
    download(
        agent,
        &url(base, CHUNKS),
        list,
        Step::Root,
        &mut |_| {},
        &mut |part| {
            body.extend_from_slice(part);
            Ok(())
        },
    )?;
    chunks::decode(&body)
}

fn fetch_range(agent: &ureq::Agent, url: &str, from: u64, len: u64) -> Result<impl Read + use<>> {
    let response = agent
        .get(url)
        .header("Range", format!("bytes={from}-{}", from + len - 1))
        .call()
        .with_context(|| format!("cannot download {url}"))?;
    if response.status().as_u16() != 206 {
        bail!("{url} cannot be downloaded in parts");
    }
    Ok(answered(response)?.into_with_config().limit(len).reader())
}

struct Slot {
    dev: File,
    head: Vec<u8>,
}

impl Slot {
    fn put(&mut self, mut at: u64, mut data: &[u8]) -> Result<()> {
        let head = self.head.len() as u64;
        if at < head {
            let n = ((head - at) as usize).min(data.len());
            self.head[at as usize..at as usize + n].copy_from_slice(&data[..n]);
            data = &data[n..];
            at += n as u64;
        }
        if !data.is_empty() {
            self.dev.seek(SeekFrom::Start(at))?;
            self.dev.write_all(data).context("cannot write to root-b")?;
        }
        Ok(())
    }
}

fn install_root_delta(
    agent: &ureq::Agent,
    base: &str,
    want: &FileInfo,
    list: &FileInfo,
    root_b: &Path,
    source: &Path,
    ctl: &mut Control,
) -> Result<Staged> {
    let wanted = fetch_chunks(agent, base, list)?;
    if wanted.iter().map(|c| u64::from(c.len)).sum::<u64>() != want.size {
        bail!("the chunk list does not add up to the new system");
    }
    let mut old =
        File::open(source).with_context(|| format!("cannot open {}", source.display()))?;
    let old_size = delta_source_size(&mut old)?;
    old.seek(SeekFrom::Start(0))?;
    let have = chunks::index(&mut old, old_size)?;
    let (mut dev, room) = open_slot(root_b, want)?;
    dev.write_all(&vec![0u8; MIB.min(room as usize)])?;
    dev.sync_all()?;
    let mut slot = Slot {
        dev,
        head: vec![0u8; MIB.min(want.size as usize)],
    };
    let root_url = url(base, "root.img");
    let mut buf = vec![0u8; chunks::MAX];
    let (mut at, mut copied, mut reported) = (0u64, 0u64, 0u64);
    let mut i = 0;
    while i < wanted.len() {
        if ctl.stop.load(Ordering::Relaxed) {
            (ctl.saved)(0);
            return Ok(Staged::Paused);
        }
        let chunk = wanted[i];
        if let Some(&(from, len)) = have.get(&chunk.sha256) {
            let data = &mut buf[..len as usize];
            old.seek(SeekFrom::Start(from))?;
            old.read_exact(data)
                .context("cannot read the running system")?;
            if Sha256::digest(&*data).as_slice() != chunk.sha256 {
                bail!("the running system changed while it was read");
            }
            slot.put(at, data)?;
            at += u64::from(len);
            copied += u64::from(len);
            i += 1;
        } else {
            let start = i;
            let mut len = 0u64;
            while i < wanted.len() && len < RUN_MAX {
                if !have.contains_key(&wanted[i].sha256) {
                    len += u64::from(wanted[i].len);
                    i += 1;
                    continue;
                }
                let bridge = bridge_end(&wanted, i, &have);
                if bridge == i {
                    break;
                }
                len += wanted[i..bridge]
                    .iter()
                    .map(|c| u64::from(c.len))
                    .sum::<u64>();
                i = bridge;
            }
            let mut reader = fetch_range(agent, &root_url, at, len)?;
            for chunk in &wanted[start..i] {
                let data = &mut buf[..chunk.len as usize];
                reader
                    .read_exact(data)
                    .with_context(|| format!("the download of {root_url} broke off"))?;
                if Sha256::digest(&*data).as_slice() != chunk.sha256 {
                    bail!("{root_url} does not match its chunk list");
                }
                slot.put(at, data)?;
                at += u64::from(chunk.len);
            }
        }
        if at - reported >= 8 * MIB as u64 || at == want.size {
            reported = at;
            (ctl.progress)(Progress {
                step: Step::Root,
                done: at,
                total: want.size,
            });
        }
    }
    let Slot { mut dev, head } = slot;
    dev.sync_all()?;
    dev.seek(SeekFrom::Start(0))?;
    dev.write_all(&head).context("cannot write to root-b")?;
    dev.sync_all()?;
    read_back(&mut dev, slot_name(root_b), want, ctl.progress)?;
    (ctl.saved)(want.size);
    eprintln!(
        "mio: the update took {} MiB from the running system and downloaded {} MiB",
        copied >> 20,
        (want.size - copied) >> 20
    );
    Ok(Staged::Done)
}

fn stage_root(
    agent: &ureq::Agent,
    base: &str,
    manifest: &Manifest,
    target: &Target,
    from: u64,
    ctl: &mut Control,
) -> Result<Staged> {
    if from == 0
        && let (Some(list), Some(source)) = (&manifest.chunks, &target.source)
    {
        match install_root_delta(
            agent,
            base,
            &manifest.root,
            list,
            &target.root_b,
            source,
            ctl,
        ) {
            Ok(staged) => return Ok(staged),
            Err(e) => eprintln!("mio: the update downloads the whole system: {e:#}"),
        }
    }
    install_root(agent, base, &manifest.root, &target.root_b, from, ctl)
}

pub fn stage_with(
    base: &str,
    manifest: &Manifest,
    target: &Target,
    from: u64,
    make_room: &mut dyn FnMut(u64) -> Result<()>,
    ctl: &mut Control,
) -> Result<Staged> {
    if in_place_pending(&target.esp).is_some() {
        bail!("the last update did not finish; restart to finish it");
    }
    let env_path = target.env_path();
    let mut env = Env::read(&env_path)?;
    let a_k = env.get("a_k").unwrap_or_default().to_owned();
    if a_k.is_empty() {
        bail!("grubenv names no kernel for slot a");
    }
    if let Some(uuid) = &target.root_b_uuid
        && env.get("a_root") == Some(uuid.as_str())
    {
        bail!("root-b is the running system; restart once and try again");
    }
    drop_trial(&mut env);
    env.write(&env_path)?;
    remove_unused_kernels(&target.esp, &[&a_k, &manifest.kernel]);
    make_room(manifest.root.size)?;
    let agent = agent();
    install_kernel(&agent, base, manifest, &target.esp, ctl.progress)?;
    stage_root(&agent, base, manifest, target, from, ctl)
}

fn kernel_ready(manifest: &Manifest, esp: &Path) -> bool {
    let dir = esp.join("k").join(&manifest.kernel);
    file_matches(&dir.join("vmlinuz"), &manifest.vmlinuz)
        && file_matches(&dir.join("initrd.img"), &manifest.initrd)
}

pub fn verify_staged(
    manifest: &Manifest,
    target: &Target,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    if !kernel_ready(manifest, &target.esp) {
        bail!("the new kernel on the ESP is missing or changed");
    }
    let (mut dev, _) = open_slot(&target.root_b, &manifest.root)?;
    read_back(
        &mut dev,
        slot_name(&target.root_b),
        &manifest.root,
        progress,
    )
}

pub const IN_PLACE: &str = "inplace";

static WRITING: AtomicBool = AtomicBool::new(false);

pub fn writing_in_place() -> bool {
    WRITING.load(std::sync::atomic::Ordering::SeqCst)
}

struct Writing;

impl Writing {
    fn start() -> Self {
        WRITING.store(true, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        WRITING.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

pub fn in_place_marker(want: &FileInfo) -> String {
    format!("{}:{}", want.sha256.to_ascii_lowercase(), want.size)
}

pub fn arm_in_place(
    manifest: &Manifest,
    staged: &Path,
    root_a: &Path,
    esp: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    if !kernel_ready(manifest, esp) {
        bail!("the new kernel on the ESP is missing or changed");
    }
    let want = &manifest.root;
    let mut from = open_slot_file(staged, cfg!(windows))
        .with_context(|| format!("cannot open {}", staged.display()))?;
    from.sync_all().context("cannot save the staged update")?;
    #[cfg(unix)]
    if let Some(dir) = staged.parent() {
        File::open(dir)?.sync_all()?;
    }
    let total = 3 * want.size;
    let mut overall = |offset: u64, p: Progress| {
        progress(Progress {
            step: p.step,
            done: offset + p.done,
            total,
        })
    };
    read_back(&mut from, STAGED, want, &mut |p| overall(0, p))?;
    let (mut dev, room) = open_slot(root_a, want)?;
    let _writing = Writing::start();
    let env_path = esp.join("EFI/debian/grubenv");
    let mut env = Env::read(&env_path)?;
    drop_trial(&mut env);
    env.set(IN_PLACE, &in_place_marker(want));
    env.set("a_k", &manifest.kernel);
    env.set("a_v", &manifest.version);
    env.write(&env_path)?;
    let head_len = (MIB as u64).min(want.size).min(room) as usize;
    let mut head = vec![0u8; head_len];
    from.seek(SeekFrom::Start(0))?;
    from.read_exact(&mut head)?;
    dev.write_all(&vec![0u8; head_len])?;
    dev.sync_all()?;
    let mut buf = vec![0u8; MIB];
    let mut at = head_len as u64;
    while at < want.size {
        let n = ((want.size - at) as usize).min(MIB);
        from.read_exact(&mut buf[..n])?;
        dev.write_all(&buf[..n]).context("cannot write to root-a")?;
        at += n as u64;
        if at.is_multiple_of(64 * MIB as u64) {
            overall(
                want.size,
                Progress {
                    step: Step::Root,
                    done: at,
                    total: want.size,
                },
            );
        }
    }
    dev.sync_all()?;
    dev.seek(SeekFrom::Start(0))?;
    dev.write_all(&head).context("cannot write to root-a")?;
    dev.sync_all()?;
    read_back(&mut dev, "root-a", want, &mut |p| overall(2 * want.size, p))?;
    finish_in_place(esp, staged)
}

fn finish_in_place(esp: &Path, staged: &Path) -> Result<()> {
    let env_path = esp.join("EFI/debian/grubenv");
    let mut env = Env::read(&env_path)?;
    env.set(IN_PLACE, "");
    env.write(&env_path)?;
    let keep = env.get("a_k").unwrap_or_default().to_owned();
    remove_unused_kernels(esp, &[&keep]);
    #[cfg(target_os = "linux")]
    if staged == Path::new(stick::STAGED) && stick::staged_image().ok().flatten().is_none() {
        return Ok(());
    }
    let _ = fs::remove_file(staged);
    Ok(())
}

pub(crate) fn in_place_pending(esp: &Path) -> Option<String> {
    Env::read(&esp.join("EFI/debian/grubenv"))
        .ok()?
        .get(IN_PLACE)
        .filter(|m| !m.is_empty())
        .map(str::to_owned)
}

#[cfg(target_os = "linux")]
pub(crate) fn settle_in_place(esp: &Path, root_a: &Path, staged: &Path) -> Result<()> {
    let Some(marker) = in_place_pending(esp) else {
        return Ok(());
    };
    let Some((sha256, size)) = marker.split_once(':') else {
        return finish_in_place(esp, staged);
    };
    let want = FileInfo {
        size: size.parse().context("a bad in-place marker")?,
        sha256: sha256.to_owned(),
    };
    let mut dev = File::open(root_a)?;
    if read_back(&mut dev, "root-a", &want, &mut |_| {}).is_ok() {
        return finish_in_place(esp, staged);
    }
    Ok(())
}

pub fn arm(manifest: &Manifest, target: &Target) -> Result<()> {
    if !kernel_ready(manifest, &target.esp) {
        bail!("the new kernel on the ESP is missing or changed");
    }
    let env_path = target.env_path();
    let mut env = Env::read(&env_path)?;
    if let Some(uuid) = &target.root_b_uuid
        && env.get("a_root") == Some(uuid.as_str())
    {
        bail!("root-b is the running system; restart once and try again");
    }
    if env.get("a_v").is_none_or(str::is_empty) {
        env.set("a_v", &feed::running_version());
    }
    env.set("b_k", &manifest.kernel);
    env.set("b_root", target.root_b_uuid.as_deref().unwrap_or_default());
    env.set("b_v", &manifest.version);
    env.set("trial", "b");
    env.set("tries", TRIES);
    env.write(&env_path)
}

pub fn install_with(
    base: &str,
    manifest: &Manifest,
    target: &Target,
    make_room: &mut dyn FnMut(u64) -> Result<()>,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    let mut ctl = Control {
        progress,
        saved: &mut |_| {},
        stop: &AtomicBool::new(false),
    };
    stage_with(base, manifest, target, 0, make_room, &mut ctl)?;
    arm(manifest, target)
}

#[cfg(target_os = "linux")]
pub fn install_on_stick(
    base: &str,
    pin: Option<&str>,
    manifest: &Manifest,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    if mio_helper::remote() {
        let source = privileged::source(base, pin, manifest);
        return privileged::follow(privileged::INSTALL, &source, None, progress, &mut |_| {});
    }
    install_on_stick_here(base, manifest, progress)
}

#[cfg(target_os = "linux")]
fn install_on_stick_here(
    base: &str,
    manifest: &Manifest,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    let stick = Stick::open()?;
    if stick.single() {
        let mut ctl = Control {
            progress: &mut *progress,
            saved: &mut |_| {},
            stop: &AtomicBool::new(false),
        };
        stage_with(
            base,
            manifest,
            &stick.target,
            0,
            &mut |need| stick.make_room(need),
            &mut ctl,
        )?;
        return stick.arm_in_place(manifest, progress);
    }
    install_with(
        base,
        manifest,
        &stick.target,
        &mut |need| stick.make_room(need),
        progress,
    )
}

#[cfg(target_os = "linux")]
pub fn stage_on_stick(
    base: &str,
    manifest: &Manifest,
    from: u64,
    ctl: &mut Control,
) -> Result<Staged> {
    if mio_helper::remote() {
        let stage = privileged::Stage {
            source: privileged::source(base, None, manifest),
            from,
        };
        return privileged::follow(
            privileged::STAGE,
            &stage,
            Some(ctl.stop),
            ctl.progress,
            ctl.saved,
        );
    }
    stage_on_stick_here(&Stick::open()?, base, manifest, from, ctl)
}

#[cfg(target_os = "linux")]
fn stage_on_stick_here(
    stick: &Stick,
    base: &str,
    manifest: &Manifest,
    from: u64,
    ctl: &mut Control,
) -> Result<Staged> {
    let from = if from != 0 && stick.single() && stick::staged_image()?.is_none() {
        0
    } else {
        from
    };
    stage_with(
        base,
        manifest,
        &stick.target,
        from,
        &mut |need| stick.make_room(need),
        ctl,
    )
}

#[cfg(target_os = "linux")]
pub fn arm_on_stick(
    base: &str,
    manifest: &Manifest,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    if mio_helper::remote() {
        let source = privileged::source(base, None, manifest);
        return privileged::follow(privileged::ARM, &source, None, progress, &mut |_| {});
    }
    arm_on_stick_here(&Stick::open()?, manifest, progress)
}

#[cfg(target_os = "linux")]
fn arm_on_stick_here(
    stick: &Stick,
    manifest: &Manifest,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    if stick.single() {
        return stick.arm_in_place(manifest, progress);
    }
    verify_staged(manifest, &stick.target, progress)?;
    arm(manifest, &stick.target)
}

#[cfg(not(target_os = "linux"))]
const OFF_STICK: &str = "updates run only on the Mio stick";

#[cfg(not(target_os = "linux"))]
pub fn install_on_stick(
    _base: &str,
    _pin: Option<&str>,
    _manifest: &Manifest,
    _progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    bail!(OFF_STICK)
}

#[cfg(not(target_os = "linux"))]
pub fn stage_on_stick(
    _base: &str,
    _manifest: &Manifest,
    _from: u64,
    _ctl: &mut Control,
) -> Result<Staged> {
    bail!(OFF_STICK)
}

#[cfg(not(target_os = "linux"))]
pub fn arm_on_stick(
    _base: &str,
    _manifest: &Manifest,
    _progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    bail!(OFF_STICK)
}

#[cfg(target_os = "linux")]
pub fn has_slot_b() -> bool {
    stick::has_slot_b()
}

#[cfg(not(target_os = "linux"))]
pub fn has_slot_b() -> bool {
    false
}

#[cfg(target_os = "linux")]
pub fn updatable() -> bool {
    stick::updatable()
}

#[cfg(not(target_os = "linux"))]
pub fn updatable() -> bool {
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trial {
    None,
    Running,
    Rejected,
    FellBack,
}

pub const REJECTED: &str = "failed";

pub fn trial_of(env: &Env, booted: &str) -> Trial {
    match (booted, env.get("trial"), env.get("tries")) {
        ("b", Some("b"), _) => Trial::Running,
        ("b", Some(REJECTED), _) => Trial::Rejected,
        ("a", Some("b"), Some("0")) | ("a", Some(REJECTED), _) => Trial::FellBack,
        _ => Trial::None,
    }
}

pub fn drop_trial(env: &mut Env) {
    env.set("trial", "");
    env.set("b_k", "");
    env.set("b_root", "");
    env.set("b_v", "");
    env.set("tries", "0");
}

pub fn promote(env: &mut Env, new_root: &str, old_root: &str) -> Result<()> {
    let field = |k| env.get(k).unwrap_or_default().to_owned();
    let (new_k, new_v, old_k, old_v) = (field("b_k"), field("b_v"), field("a_k"), field("a_v"));
    if env.get("trial") != Some("b") || new_k.is_empty() || new_root.is_empty() {
        bail!("grubenv has no trial slot to keep");
    }
    env.set("a_k", &new_k);
    env.set("a_root", new_root);
    env.set("a_v", &new_v);
    env.set("b_k", &old_k);
    env.set("b_root", old_root);
    env.set("b_v", &old_v);
    env.set("trial", "");
    env.set("tries", "0");
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Previous {
    pub version: String,
    pub on_trial: bool,
}

pub fn previous_of(env: &Env, booted: &str) -> Option<Previous> {
    let field = |k| env.get(k).unwrap_or_default();
    if trial_of(env, booted) == Trial::Running {
        return Some(Previous {
            version: field("a_v").to_owned(),
            on_trial: true,
        });
    }
    (field("trial").is_empty() && !field("b_k").is_empty() && !field("b_root").is_empty()).then(
        || Previous {
            version: field("b_v").to_owned(),
            on_trial: false,
        },
    )
}

fn is_squashfs(dev: &Path) -> bool {
    let mut magic = [0u8; 4];
    open_slot_file(dev, false)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok()
        && &magic == b"hsqs"
}

fn has_kernel(esp: &Path, id: &str) -> bool {
    let dir = esp.join("k").join(id);
    !id.is_empty() && dir.join("vmlinuz").is_file() && dir.join("initrd.img").is_file()
}

pub fn previous_in(target: &Target, booted: &str) -> Result<Option<Previous>> {
    let env = Env::read(&target.env_path())?;
    let Some(previous) = previous_of(&env, booted) else {
        return Ok(None);
    };
    let field = |k| env.get(k).unwrap_or_default();
    let bootable = if previous.on_trial {
        has_kernel(&target.esp, field("a_k"))
    } else {
        env.get("b_root") == target.root_b_uuid.as_deref()
            && has_kernel(&target.esp, field("b_k"))
            && is_squashfs(&target.root_b)
    };
    Ok(bootable.then_some(previous))
}

pub fn running_version_of(env: &Env, root: &str) -> Option<String> {
    if root.is_empty() {
        return None;
    }
    ["a", "b"].into_iter().find_map(|slot| {
        let field = |k: &str| env.get(&format!("{slot}_{k}")).unwrap_or_default();
        (field("root") == root && !field("v").is_empty()).then(|| field("v").to_owned())
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slots {
    pub running: Option<String>,
    pub previous: Option<Previous>,
}

pub fn slots_in(target: &Target, booted: &str, booted_root: Option<&str>) -> Result<Slots> {
    let env = Env::read(&target.env_path())?;
    Ok(Slots {
        running: booted_root.and_then(|root| running_version_of(&env, root)),
        previous: previous_in(target, booted)?,
    })
}

pub fn keep_in(
    target: &Target,
    booted: &str,
    (root_a, root_b): (&str, &str),
) -> Result<Option<(String, String)>> {
    let path = target.env_path();
    let mut env = Env::read(&path)?;
    if trial_of(&env, booted) != Trial::Running {
        return Ok(None);
    }
    let new = env
        .get("b_root")
        .filter(|r| !r.is_empty())
        .unwrap_or(root_b)
        .to_owned();
    let old = match new.as_str() {
        r if r == root_a => root_b,
        r if r == root_b => root_a,
        r => bail!("the update on trial is on {r}, which is not a root partition of this stick"),
    }
    .to_owned();
    promote(&mut env, &new, &old)?;
    env.write(&path)?;
    let field = |k| env.get(k).unwrap_or_default();
    remove_unused_kernels(&target.esp, &[field("a_k"), field("b_k")]);
    Ok(Some((new, old)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub esp: String,
    pub root_a: String,
    pub root_b: Option<String>,
}

pub fn layout(parts: &[(String, String)], booted_root: Option<&str>) -> Result<Layout> {
    let named = |label: &str| {
        let mut found = parts.iter().filter(|(_, name)| name == label);
        match (found.next(), found.next()) {
            (Some((uuid, _)), None) => Ok(Some(uuid.to_ascii_lowercase())),
            (None, _) => Ok(None),
            _ => Err(anyhow::anyhow!(
                "the stick has more than one {label} partition"
            )),
        }
    };
    let layout = Layout {
        root_a: named("root-a")?.context("not booted from a Mio stick (no root-a partition)")?,
        esp: named("ESP")?.context("the stick has no ESP partition")?,
        root_b: named("root-b")?,
    };
    if let Some(root) = booted_root
        && root != layout.root_a
        && Some(root) != layout.root_b.as_deref()
    {
        bail!("the running system {root} is not a root partition of this stick");
    }
    Ok(layout)
}

pub fn roll_back_in(target: &Target, booted: &str) -> Result<()> {
    let path = target.env_path();
    let mut env = Env::read(&path)?;
    match previous_in(target, booted)? {
        None => bail!("there is no previous version to go back to"),
        Some(p) if p.on_trial => env.set("trial", REJECTED),
        Some(_) => {
            env.set("trial", "b");
            env.set("tries", TRIES);
        }
    }
    env.write(&path)
}

#[cfg(target_os = "linux")]
pub fn check_boot() -> Result<Trial> {
    if mio_helper::remote() {
        return mio_helper::call(privileged::CHECK_BOOT, &());
    }
    check_boot_here()
}

#[cfg(target_os = "linux")]
fn check_boot_here() -> Result<Trial> {
    Stick::find()?.check_boot()
}

#[cfg(not(target_os = "linux"))]
pub fn check_boot() -> Result<Trial> {
    Ok(Trial::None)
}

#[cfg(target_os = "linux")]
pub fn mark_good() -> Result<()> {
    if mio_helper::remote() {
        return mio_helper::call(privileged::MARK_GOOD, &());
    }
    mark_good_here()
}

#[cfg(target_os = "linux")]
fn mark_good_here() -> Result<()> {
    Stick::find()?.mark_good()
}

#[cfg(not(target_os = "linux"))]
pub fn mark_good() -> Result<()> {
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn trial_now() -> Result<Trial> {
    if mio_helper::remote() {
        return mio_helper::call(privileged::TRIAL_NOW, &());
    }
    trial_now_here()
}

#[cfg(target_os = "linux")]
fn trial_now_here() -> Result<Trial> {
    Stick::find()?.trial()
}

#[cfg(not(target_os = "linux"))]
pub fn trial_now() -> Result<Trial> {
    Ok(Trial::None)
}

#[cfg(target_os = "linux")]
pub fn reject_trial() -> Result<()> {
    if mio_helper::remote() {
        return mio_helper::call(privileged::REJECT_TRIAL, &());
    }
    reject_trial_here()
}

#[cfg(target_os = "linux")]
fn reject_trial_here() -> Result<()> {
    Stick::find()?.reject_trial()
}

#[cfg(not(target_os = "linux"))]
pub fn reject_trial() -> Result<()> {
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn slots() -> Result<Slots> {
    if mio_helper::remote() {
        return mio_helper::call(privileged::SLOTS, &());
    }
    slots_here()
}

#[cfg(target_os = "linux")]
fn slots_here() -> Result<Slots> {
    let stick = Stick::find()?;
    slots_in(&stick.target, &booted_slot(), booted_root().as_deref())
}

#[cfg(not(target_os = "linux"))]
pub fn slots() -> Result<Slots> {
    Ok(Slots::default())
}

#[cfg(target_os = "linux")]
pub fn roll_back() -> Result<()> {
    if mio_helper::remote() {
        return mio_helper::call(privileged::ROLL_BACK, &());
    }
    roll_back_here()
}

#[cfg(target_os = "linux")]
fn roll_back_here() -> Result<()> {
    let stick = Stick::find()?;
    roll_back_in(&stick.target, &booted_slot())
}

#[cfg(not(target_os = "linux"))]
pub fn roll_back() -> Result<()> {
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn forget_failed_trial() -> Result<()> {
    if mio_helper::remote() {
        return mio_helper::call(privileged::FORGET_FAILED, &());
    }
    forget_failed_trial_here()
}

#[cfg(target_os = "linux")]
fn forget_failed_trial_here() -> Result<()> {
    Stick::find()?.forget_failed_trial()
}

#[cfg(not(target_os = "linux"))]
pub fn forget_failed_trial() -> Result<()> {
    Ok(())
}

pub const BACKUP: &str = "mio-before-update";

fn unchanged(src: &fs::Metadata, dst: &Path) -> bool {
    fs::symlink_metadata(dst).is_ok_and(|d| {
        d.is_file()
            && d.len() == src.len()
            && d.modified().ok().is_some()
            && d.modified().ok() == src.modified().ok()
    })
}

fn remove_any(path: &Path) -> std::io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

const NOT_BACKED_UP: &[&str] = &["dev-snapshots", "credentials", ".complete"];
static BACKUPS: std::sync::Mutex<()> = std::sync::Mutex::new(());
const BACKUP_DONE: &str = "mio-before-update.done";
const BACKUP_STAGE: &str = "mio-before-update.tmp";
#[cfg(not(target_os = "linux"))]
const BACKUP_PREVIOUS: &str = "mio-before-update.previous";

#[cfg(all(test, target_os = "linux"))]
fn copy_no_follow(from: &Path, to: &Path) -> Result<()> {
    let mut source = mio_helper::tree::open_file(from)?;
    let mut out = OpenOptions::new().write(true).create_new(true).open(to)?;
    std::io::copy(&mut source, &mut out)?;
    Ok(())
}

fn sync_tree(
    from: &mio_helper::tree::Dir,
    to: &Path,
    previous: Option<&mio_helper::tree::Dir>,
    skip: &[&str],
) -> Result<()> {
    for entry in fs::read_dir(from.path())? {
        let entry = entry?;
        let name = entry.file_name();
        if skip.iter().any(|s| name == *s) {
            continue;
        }
        let dst = to.join(&name);
        let old = previous.map(|dir| dir.path().join(&name));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            let source = mio_helper::tree::Dir::open(&entry.path())?;
            let old = old.and_then(|path| mio_helper::tree::Dir::open(&path).ok());
            fs::create_dir(&dst)?;
            sync_tree(&source, &dst, old.as_ref(), &[])?;
        } else if kind.is_file() {
            let mut source = mio_helper::tree::open_file(&entry.path())?;
            let meta = source.metadata()?;
            if old.is_some_and(|p| unchanged(&meta, &p) && fs::hard_link(p, &dst).is_ok()) {
                continue;
            }
            let mut f = OpenOptions::new().write(true).create_new(true).open(&dst)?;
            std::io::copy(&mut source, &mut f)
                .with_context(|| format!("cannot back up {}", name.to_string_lossy()))?;
            if let Ok(t) = meta.modified() {
                f.set_modified(t)?;
            }
            f.sync_all()?;
        }
    }
    mio_helper::tree::sync_dir(to)?;
    Ok(())
}

pub fn drop_backup(mount: &Path) {
    #[cfg(target_os = "linux")]
    if mio_helper::remote() {
        if let Err(e) = mio_helper::call::<_, ()>(privileged::DROP_BACKUP, &mount) {
            eprintln!("mio: cannot drop the saved-data backup: {e:#}");
        }
        return;
    }
    drop_backup_here(mount);
}

fn drop_backup_here(mount: &Path) {
    let _lock = BACKUPS.lock().unwrap();
    let Ok(mount) = mio_helper::tree::Dir::open(mount) else {
        return;
    };
    for name in [BACKUP, BACKUP_STAGE, BACKUP_DONE] {
        let _ = remove_any(&mount.path().join(name));
    }
    #[cfg(not(target_os = "linux"))]
    let _ = remove_any(&mount.path().join(BACKUP_PREVIOUS));
    let _ = mount.sync();
}

pub fn is_out_of_space(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| {
            io.kind() == std::io::ErrorKind::StorageFull || io.raw_os_error() == Some(28)
        })
    })
}

pub fn backup_data(mount: &Path) -> Result<()> {
    #[cfg(target_os = "linux")]
    if mio_helper::remote() {
        return privileged::backup_remote(mount);
    }
    backup_data_here(mount)
}

fn backup_data_here(mount: &Path) -> Result<()> {
    backup_data_with(mount, |from, stage, previous| {
        sync_tree(from, stage, previous, NOT_BACKED_UP)
    })
}

fn backup_data_with(
    mount: &Path,
    write_backup: impl FnOnce(
        &mio_helper::tree::Dir,
        &Path,
        Option<&mio_helper::tree::Dir>,
    ) -> Result<()>,
) -> Result<()> {
    let _lock = BACKUPS.lock().unwrap();
    let mount = mio_helper::tree::Dir::open(mount)?;
    let from = match mio_helper::tree::Dir::open(&mount.path().join("mio")) {
        Ok(dir) => dir,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let to = mount.path().join(BACKUP);
    let stage = mount.path().join(BACKUP_STAGE);
    let done = mount.path().join(BACKUP_DONE);
    #[cfg(not(target_os = "linux"))]
    let old = mount.path().join(BACKUP_PREVIOUS);
    #[cfg(not(target_os = "linux"))]
    if old.exists() && !to.exists() {
        fs::rename(&old, &to)?;
    }
    match remove_any(&stage) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let previous = match mio_helper::tree::Dir::open(&to) {
        Ok(dir) => Some(dir),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let reusable = previous
        .as_ref()
        .filter(|p| p.path().join(".complete").is_file() || done.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&stage)?;
    }
    #[cfg(not(unix))]
    fs::create_dir(&stage)?;
    let mut switched = false;
    let result = (|| -> Result<()> {
        write_backup(&from, &stage, reusable).context("cannot back up the saved data")?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(stage.join(".complete"))?
            .sync_all()?;
        mio_helper::tree::sync_dir(&stage)?;
        if previous.is_none() {
            fs::rename(&stage, &to)?;
        } else {
            #[cfg(target_os = "linux")]
            mio_helper::tree::exchange(&stage, &to)?;
            #[cfg(not(target_os = "linux"))]
            {
                if old.exists() {
                    remove_any(&old)?;
                }
                fs::rename(&to, &old)?;
                if let Err(e) = fs::rename(&stage, &to) {
                    fs::rename(&old, &to)
                        .context("cannot put back the previous saved-data backup")?;
                    return Err(e.into());
                }
                let _ = remove_any(&old);
            }
        }
        switched = true;
        mount.sync()?;
        if !done.exists() {
            let _ = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&done)
                .and_then(|f| f.sync_all());
        }
        Ok(())
    })();
    if result.is_ok() || !switched {
        let _ = remove_any(&stage);
        let _ = mount.sync();
    }
    result
}

#[cfg(target_os = "linux")]
fn backup_shortfall(mount: &Path) -> Result<u64> {
    fn bytes(
        from: &mio_helper::tree::Dir,
        old: Option<&mio_helper::tree::Dir>,
        skip: &[&str],
    ) -> Result<u64> {
        let mut total = 4096u64;
        for entry in fs::read_dir(from.path())? {
            let entry = entry?;
            let name = entry.file_name();
            if skip.iter().any(|s| name == *s) {
                continue;
            }
            let previous = old.map(|dir| dir.path().join(&name));
            let kind = entry.file_type()?;
            if kind.is_dir() {
                let child = mio_helper::tree::Dir::open(&entry.path())?;
                let previous = previous.and_then(|p| mio_helper::tree::Dir::open(&p).ok());
                total = total.saturating_add(bytes(&child, previous.as_ref(), &[])?);
            } else if kind.is_file() {
                let meta = mio_helper::tree::open_file(&entry.path())?.metadata()?;
                let file_bytes = if previous.is_some_and(|p| unchanged(&meta, &p)) {
                    4096
                } else {
                    meta.len().saturating_add(4096)
                };
                total = total.saturating_add(file_bytes);
            }
        }
        Ok(total)
    }
    let mount = mio_helper::tree::Dir::open(mount)?;
    let data = mio_helper::tree::Dir::open(&mount.path().join("mio"))?;
    let previous = mio_helper::tree::Dir::open(&mount.path().join(BACKUP))
        .ok()
        .filter(|dir| {
            dir.path().join(".complete").is_file() || mount.path().join(BACKUP_DONE).is_file()
        });
    let need = bytes(&data, previous.as_ref(), NOT_BACKED_UP)?.saturating_add(8 << 20);
    let available = stick::data_free().context("cannot read the free space on the stick")?;
    Ok(need.saturating_sub(available).max(8 << 20))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_scan_ignores_slack_after_squashfs_trailer() {
        let mut slot = tempfile::tempfile().unwrap();
        let mut header = [0u8; 96];
        header[..4].copy_from_slice(b"hsqs");
        header[40..48].copy_from_slice(&1234u64.to_le_bytes());
        slot.write_all(&header).unwrap();
        slot.set_len(40 * MIB as u64).unwrap();
        slot.seek(SeekFrom::Start(MIB as u64)).unwrap();
        let trailer = b"mio-root-sha256 digest 1234\n";
        slot.write_all(trailer).unwrap();
        assert_eq!(
            delta_source_size(&mut slot).unwrap(),
            (MIB + trailer.len()) as u64
        );
    }

    #[test]
    fn disk_full_mid_copy_keeps_the_completed_backup() {
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join("mio");
        fs::create_dir(&live).unwrap();
        fs::write(live.join("history"), b"first generation").unwrap();
        backup_data_here(dir.path()).unwrap();
        let previous = dir.path().join(BACKUP);
        fs::write(live.join("history"), b"new generation").unwrap();
        let err = backup_data_with(dir.path(), |_, stage, _| {
            fs::write(stage.join("history"), b"partial")?;
            Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into())
        })
        .unwrap_err();
        assert!(is_out_of_space(&err));
        assert_eq!(
            fs::read(previous.join("history")).unwrap(),
            b"first generation"
        );
        assert!(previous.join(".complete").is_file());
        assert!(dir.path().join(BACKUP_DONE).is_file());
        assert!(!dir.path().join(BACKUP_STAGE).exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_backup_copy_does_not_follow_a_swapped_in_link() {
        let dir = std::env::temp_dir().join(format!("mio-nofollow-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("secret"), b"root only").unwrap();
        std::os::unix::fs::symlink(dir.join("secret"), dir.join("link")).unwrap();
        fs::write(dir.join("plain"), b"saved").unwrap();
        assert!(copy_no_follow(&dir.join("link"), &dir.join("out")).is_err());
        copy_no_follow(&dir.join("plain"), &dir.join("out")).unwrap();
        assert_eq!(fs::read(dir.join("out")).unwrap(), b"saved");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_pinned_backup_directory_stays_on_the_original_tree() {
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join("mio");
        let renamed = dir.path().join("old");
        let outside = dir.path().join("outside");
        let stage = dir.path().join("stage");
        for path in [&live, &outside, &stage] {
            fs::create_dir(path).unwrap();
        }
        fs::write(live.join("saved"), b"profile").unwrap();
        fs::write(outside.join("saved"), b"elsewhere").unwrap();
        let pinned = mio_helper::tree::Dir::open(&live).unwrap();
        fs::rename(&live, &renamed).unwrap();
        std::os::unix::fs::symlink(&outside, &live).unwrap();
        sync_tree(&pinned, &stage, None, NOT_BACKED_UP).unwrap();
        assert_eq!(fs::read(stage.join("saved")).unwrap(), b"profile");
    }

    #[test]
    fn small_reused_gaps_ride_along_in_one_download() {
        let chunk = |n: u8, len: u32| chunks::Chunk {
            len,
            sha256: [n; 32],
        };
        let wanted = [
            chunk(1, 64 * 1024),
            chunk(2, 64 * 1024),
            chunk(3, 64 * 1024),
            chunk(4, 512 * 1024),
            chunk(5, 64 * 1024),
        ];
        let have: std::collections::HashMap<[u8; 32], (u64, u32)> = [
            ([2; 32], (0, 64 * 1024)),
            ([4; 32], (0, 512 * 1024)),
            ([5; 32], (0, 64 * 1024)),
        ]
        .into();
        assert_eq!(bridge_end(&wanted, 1, &have), 2);
        assert_eq!(bridge_end(&wanted, 3, &have), 3);
        assert_eq!(bridge_end(&wanted[..2], 1, &have), 1);
    }

    #[test]
    fn uppercase_checksums_are_kept_lowercase() {
        let file = |c: char| FileInfo {
            size: 1,
            sha256: c.to_string().repeat(64),
        };
        let mut manifest = Manifest {
            version: "1".into(),
            kernel: "0123456789abcdef".into(),
            root: file('A'),
            vmlinuz: file('b'),
            initrd: file('F'),
            chunks: Some(file('C')),
        };
        manifest.check().unwrap();
        assert_eq!(manifest.root.sha256, "a".repeat(64));
        assert_eq!(manifest.initrd.sha256, "f".repeat(64));
        assert_eq!(manifest.chunks.as_ref().unwrap().sha256, "c".repeat(64));
        manifest.root.sha256 = "g".repeat(64);
        assert!(manifest.check().is_err());
    }
}
