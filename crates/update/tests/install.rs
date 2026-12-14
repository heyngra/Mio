use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use mio_update::{Env, Manifest, Progress, Target, fetch_manifest, install_with};
use sha2::{Digest, Sha256};

fn install(
    base: &str,
    target: &Target,
    progress: &mut dyn FnMut(Progress),
) -> anyhow::Result<Manifest> {
    let manifest = fetch_manifest(base, None)?;
    install_with(base, &manifest, target, &mut |_| Ok(()), progress)?;
    Ok(manifest)
}

const A_K: &str = "aaaaaaaaaaaaaaaa";
const NEW_K: &str = "0123456789abcdef";

fn sha(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u32).wrapping_mul(31).wrapping_add(seed as u32) as u8)
        .collect()
}

struct Bundle {
    files: HashMap<String, Vec<u8>>,
    root: Vec<u8>,
}

fn bundle(root_len: usize, break_root: bool, bad_sha: bool) -> Bundle {
    build(pattern(root_len, 7), "9.9.9", NEW_K, break_root, bad_sha)
}

fn release(version: &str, kernel: &str, seed: u8) -> Bundle {
    let mut root = b"hsqs".to_vec();
    root.extend(pattern(1 << 20, seed));
    build(root, version, kernel, false, false)
}

fn build(root: Vec<u8>, version: &str, kernel: &str, break_root: bool, bad_sha: bool) -> Bundle {
    let vmlinuz = pattern(300_000, 1);
    let initrd = pattern(500_000, 2);
    let root_sha = if bad_sha { "0".repeat(64) } else { sha(&root) };
    let manifest = format!(
        r#"{{"version":"{version}","kernel":"{kernel}","root":{{"size":{},"sha256":"{root_sha}"}},"vmlinuz":{{"size":{},"sha256":"{}"}},"initrd":{{"size":{},"sha256":"{}"}}}}"#,
        root.len(),
        vmlinuz.len(),
        sha(&vmlinuz),
        initrd.len(),
        sha(&initrd)
    );
    let mut files = HashMap::new();
    files.insert("manifest.json".into(), manifest.into_bytes());
    files.insert("vmlinuz".into(), vmlinuz);
    files.insert("initrd.img".into(), initrd);
    files.insert(
        "root.img".into(),
        if break_root {
            root[..root.len() / 2].to_vec()
        } else {
            root.clone()
        },
    );
    Bundle { files, root }
}

fn serve(files: HashMap<String, Vec<u8>>, full_len: HashMap<String, usize>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    serve_on(listener, files, full_len);
    format!("http://{addr}/")
}

fn serve_on(
    listener: TcpListener,
    files: HashMap<String, Vec<u8>>,
    full_len: HashMap<String, usize>,
) {
    serve_counted(listener, files, full_len, Arc::default());
}

fn serve_counted(
    listener: TcpListener,
    files: HashMap<String, Vec<u8>>,
    full_len: HashMap<String, usize>,
    served: Arc<AtomicUsize>,
) {
    let files = Arc::new(files);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let files = files.clone();
            let full_len = full_len.clone();
            let served = served.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let name = line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .trim_start_matches('/')
                    .to_owned();
                let mut from = None;
                let mut to = None;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap() <= 2 {
                        break;
                    }
                    let h = h.trim().to_ascii_lowercase();
                    if let Some(range) = h.strip_prefix("range: bytes=") {
                        let (a, b) = range.split_once('-').unwrap_or((range, ""));
                        from = a.parse::<usize>().ok();
                        to = b.parse::<usize>().ok();
                    }
                }
                let mut stream = stream;
                match files.get(&name) {
                    Some(body) => {
                        let len = full_len.get(&name).copied().unwrap_or(body.len());
                        let (status, at) = match from {
                            Some(at) => ("206 Partial Content", at.min(body.len())),
                            None => ("200 OK", 0),
                        };
                        let end = to.map_or(len, |to| (to + 1).min(len));
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            end - at
                        );
                        let part = &body[at..end.min(body.len())];
                        served.fetch_add(part.len(), Ordering::Relaxed);
                        let _ = stream.write_all(part);
                    }
                    None => {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                    }
                }
            });
        }
    });
}

fn stick(dir: &Path, root_b_len: usize) -> Target {
    let esp = dir.join("esp");
    fs::create_dir_all(esp.join("EFI/debian")).unwrap();
    for k in [A_K, "ffffffffffffffff"] {
        fs::create_dir_all(esp.join("k").join(k)).unwrap();
        fs::write(esp.join("k").join(k).join("vmlinuz"), b"old").unwrap();
        fs::write(esp.join("k").join(k).join("initrd.img"), b"old").unwrap();
    }
    let mut env = Env::default();
    env.set("a_k", A_K);
    env.set("b_k", "");
    env.set("trial", "");
    env.set("tries", "0");
    fs::write(esp.join("EFI/debian/grubenv"), env.format().unwrap()).unwrap();
    let root_b = dir.join("root-b");
    fs::write(&root_b, vec![0xAAu8; root_b_len]).unwrap();
    Target {
        root_b,
        root_b_uuid: None,
        esp,
        source: None,
    }
}

fn env_of(t: &Target) -> Env {
    Env::read(&t.esp.join("EFI/debian/grubenv")).unwrap()
}

fn run(b: &Bundle, t: &Target, full_len: HashMap<String, usize>) -> anyhow::Result<Vec<Progress>> {
    let base = serve(b.files.clone(), full_len);
    let mut seen = Vec::new();
    install(&base, t, &mut |p| seen.push(p)).map(|_| seen)
}

#[test]
fn installs_kernel_and_root_and_arms_the_trial() {
    let dir = tempfile::tempdir().unwrap();
    let t = stick(dir.path(), 8 << 20);
    let b = bundle(3 * (1 << 20) + 12345, false, false);
    let seen = run(&b, &t, HashMap::new()).unwrap();
    let written = fs::read(&t.root_b).unwrap();
    assert_eq!(&written[..b.root.len()], &b.root[..]);
    assert_eq!(written.len(), 8 << 20);
    let k = t.esp.join("k").join(NEW_K);
    assert_eq!(fs::read(k.join("vmlinuz")).unwrap(), b.files["vmlinuz"]);
    assert_eq!(
        fs::read(k.join("initrd.img")).unwrap(),
        b.files["initrd.img"]
    );
    assert!(t.esp.join("k").join(A_K).exists(), "slot a's kernel stays");
    assert!(
        !t.esp.join("k/ffffffffffffffff").exists(),
        "unused kernels are removed"
    );
    let env = env_of(&t);
    assert_eq!(env.get("a_k"), Some(A_K));
    assert_eq!(env.get("b_k"), Some(NEW_K));
    assert_eq!(env.get("trial"), Some("b"));
    assert_eq!(env.get("tries"), Some("3"));
    assert!(
        seen.iter()
            .any(|p| p.done == p.total && p.total == b.root.len() as u64)
    );
}

fn stage_in_ram(t: &Target, b: &Bundle) -> mio_update::Manifest {
    let base = serve(b.files.clone(), HashMap::new());
    let manifest = mio_update::fetch_manifest(&base, None).unwrap();
    let stop = AtomicBool::new(false);
    let mut ctl = mio_update::Control {
        progress: &mut |_| {},
        saved: &mut |_| {},
        stop: &stop,
    };
    mio_update::stage_with(&base, &manifest, t, 0, &mut |_| Ok(()), &mut ctl).unwrap();
    manifest
}

#[test]
fn a_stick_without_root_b_replaces_root_a_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let t = stick(dir.path(), 8 << 20);
    let root_a = dir.path().join("root-a");
    fs::write(&root_a, vec![0x55u8; 8 << 20]).unwrap();
    let b = bundle(3 * (1 << 20) + 12345, false, false);
    let manifest = stage_in_ram(&t, &b);
    mio_update::arm_in_place(&manifest, &t.root_b, &root_a, &t.esp, &mut |_| {}).unwrap();
    let written = fs::read(&root_a).unwrap();
    assert_eq!(&written[..b.root.len()], &b.root[..]);
    assert_eq!(written.len(), 8 << 20);
    let env = env_of(&t);
    assert_eq!(env.get("a_k"), Some(NEW_K));
    assert_eq!(env.get("trial"), Some(""));
    assert_eq!(env.get("b_k"), Some(""));
    assert!(!t.esp.join("k").join(A_K).exists(), "the old kernel goes");
    assert!(t.esp.join("k").join(NEW_K).exists());
    assert!(!t.root_b.exists(), "the staged copy is removed");
}

#[test]
fn a_damaged_staged_copy_never_touches_root_a() {
    let dir = tempfile::tempdir().unwrap();
    let t = stick(dir.path(), 8 << 20);
    let root_a = dir.path().join("root-a");
    fs::write(&root_a, vec![0x55u8; 8 << 20]).unwrap();
    let b = bundle(3 * (1 << 20) + 12345, false, false);
    let manifest = stage_in_ram(&t, &b);
    let mut staged = fs::read(&t.root_b).unwrap();
    staged[2 << 20] ^= 1;
    fs::write(&t.root_b, staged).unwrap();
    assert!(mio_update::arm_in_place(&manifest, &t.root_b, &root_a, &t.esp, &mut |_| {}).is_err());
    assert_eq!(fs::read(&root_a).unwrap(), vec![0x55u8; 8 << 20]);
    assert_eq!(env_of(&t).get("a_k"), Some(A_K));
}

fn assert_not_armed(t: &Target) {
    let env = env_of(t);
    assert_eq!(env.get("a_k"), Some(A_K));
    assert_eq!(env.get("trial"), Some(""));
    assert_eq!(env.get("b_k"), Some(""));
    assert!(t.esp.join("k").join(A_K).join("vmlinuz").exists());
}

#[test]
fn a_download_that_breaks_off_changes_nothing_that_boots() {
    let dir = tempfile::tempdir().unwrap();
    let t = stick(dir.path(), 8 << 20);
    let b = bundle(3 << 20, true, false);
    let err = run(&b, &t, HashMap::from([("root.img".to_owned(), 3 << 20)])).unwrap_err();
    assert!(format!("{err:#}").contains("root.img"), "{err:#}");
    assert_not_armed(&t);
    assert!(
        fs::read(&t.root_b).unwrap()[..1 << 20]
            .iter()
            .all(|&b| b == 0),
        "root-b has no valid start"
    );
}

#[test]
fn a_wrong_checksum_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let t = stick(dir.path(), 8 << 20);
    let b = bundle(2 << 20, false, true);
    let err = run(&b, &t, HashMap::new()).unwrap_err();
    assert!(format!("{err:#}").contains("checksum"), "{err:#}");
    assert_not_armed(&t);
}

#[test]
fn a_system_bigger_than_root_b_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let t = stick(dir.path(), 1 << 20);
    let b = bundle(2 << 20, false, false);
    let err = run(&b, &t, HashMap::new()).unwrap_err();
    assert!(format!("{err:#}").contains("does not fit"), "{err:#}");
    assert_not_armed(&t);
}

#[test]
fn a_pending_trial_is_disarmed_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let t = stick(dir.path(), 8 << 20);
    let mut env = env_of(&t);
    env.set("b_k", "ffffffffffffffff");
    env.set("trial", "b");
    env.set("tries", "1");
    env.write(&t.esp.join("EFI/debian/grubenv")).unwrap();
    let b = bundle(2 << 20, true, false);
    run(&b, &t, HashMap::from([("root.img".to_owned(), 2 << 20)])).unwrap_err();
    assert_not_armed(&t);
}

#[test]
fn fetches_the_manifest_of_a_served_bundle() {
    let b = bundle(1 << 20, false, false);
    let base = serve(b.files.clone(), HashMap::new());
    let manifest = mio_update::fetch_manifest(&base, None).unwrap();
    assert_eq!(manifest.version, "9.9.9");
    assert_eq!(manifest.root.size, 1 << 20);
    let sha = sha256_hex(&b.files["manifest.json"]);
    assert!(mio_update::fetch_manifest(&base, Some(&sha)).is_ok());
    let err = mio_update::fetch_manifest(&base, Some(&"0".repeat(64))).unwrap_err();
    assert!(format!("{err:#}").contains("not the one"));
}

fn release_json(base: &str, b: &Bundle, tag: &str) -> Vec<u8> {
    let assets: Vec<_> = [
        "manifest.json",
        "manifest.sig",
        "vmlinuz",
        "initrd.img",
        "root.img",
    ]
    .iter()
    .map(|name| {
        serde_json::json!({
            "name": name,
            "size": b.files.get(*name).map_or(0, Vec::len),
            "browser_download_url": format!("{base}dl/{name}"),
        })
    })
    .collect();
    serde_json::json!({
        "tag_name": tag,
        "body": "- Speed menu\n- SFTP shares",
        "published_at": "2026-11-12T10:00:00Z",
        "assets": assets,
    })
    .to_string()
    .into_bytes()
}

fn serve_feed(b: &Bundle, tag: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let mut files: HashMap<String, Vec<u8>> = b
        .files
        .iter()
        .map(|(k, v)| (format!("dl/{k}"), v.clone()))
        .collect();
    files.insert("releases/latest".into(), release_json(&base, b, tag));
    let listed: serde_json::Value = serde_json::from_slice(&release_json(&base, b, tag)).unwrap();
    files.insert(
        "releases?per_page=30".into(),
        serde_json::json!([listed]).to_string().into_bytes(),
    );
    serve_on(listener, files, HashMap::new());
    base
}

#[test]
fn the_feed_finds_the_latest_release_and_its_bundle() {
    use mio_update::feed::{Channel, Feed, GitHub};
    let b = bundle(1 << 20, false, false);
    let base = serve_feed(&b, "v9.9.9");
    let release = GitHub::new(Some(&base)).latest(Channel::Stable).unwrap();
    assert_eq!(release.version, "9.9.9");
    assert_eq!(release.published, "2026-11-12");
    assert_eq!(release.notes, "- Speed menu\n- SFTP shares");
    assert_eq!(release.base, format!("{base}dl"));
    assert_eq!(
        release.size,
        (b.files["root.img"].len() + b.files["vmlinuz"].len() + b.files["initrd.img"].len()) as u64
    );
    let manifest = mio_update::fetch_manifest(&release.base, None).unwrap();
    assert_eq!(manifest.version, "9.9.9");
    let listed = GitHub::new(Some(&base)).latest(Channel::Beta).unwrap();
    assert_eq!(
        listed, release,
        "the beta channel takes stable releases too"
    );
}

#[test]
fn a_pre_release_reaches_only_the_channels_that_take_it() {
    use mio_update::feed::{Channel, Feed, GitHub};
    let b = bundle(1 << 20, false, false);
    let base = serve_feed(&b, "v9.9.9-beta.1");
    let feed = GitHub::new(Some(&base));
    assert_eq!(feed.latest(Channel::Beta).unwrap().version, "9.9.9-beta.1");
    assert!(feed.latest(Channel::Stable).is_err());
    let err = feed.latest(Channel::Candidate).unwrap_err();
    assert_eq!(
        mio_update::feed::reason(&err),
        "The feed has no release candidate"
    );
}

#[test]
fn a_release_without_the_whole_bundle_is_refused() {
    let b = bundle(1 << 20, false, false);
    let mut json: serde_json::Value =
        serde_json::from_slice(&release_json("http://x/", &b, "1.0.0")).unwrap();
    json["assets"].as_array_mut().unwrap().pop();
    let err = mio_update::feed::parse_release(json.to_string().as_bytes()).unwrap_err();
    assert!(format!("{err:#}").contains("root.img"), "{err:#}");
}

fn stage(
    base: &str,
    t: &Target,
    from: u64,
    pause_at: Option<u64>,
) -> (anyhow::Result<mio_update::Staged>, Vec<u64>) {
    let manifest = mio_update::fetch_manifest(base, None).unwrap();
    let stop = AtomicBool::new(false);
    let mut saved = Vec::new();
    let result = mio_update::stage_with(
        base,
        &manifest,
        t,
        from,
        &mut |_| Ok(()),
        &mut mio_update::Control {
            progress: &mut |p| {
                if pause_at.is_some_and(|at| p.step == mio_update::Step::Root && p.done >= at) {
                    stop.store(true, Ordering::Relaxed);
                }
            },
            saved: &mut |at| saved.push(at),
            stop: &stop,
        },
    );
    (result, saved)
}

#[test]
fn a_paused_download_resumes_where_it_stopped_and_is_armed_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let t = stick(dir.path(), 48 << 20);
    let b = bundle(40 << 20, false, false);
    let base = serve(b.files.clone(), HashMap::new());

    let (result, saved) = stage(&base, &t, 0, Some(16 << 20));
    assert_eq!(result.unwrap(), mio_update::Staged::Paused);
    let at = *saved.last().unwrap();
    assert!((16 << 20..40 << 20).contains(&at), "{at}");
    assert_not_armed(&t);
    assert!(
        fs::read(&t.root_b).unwrap()[..1 << 20]
            .iter()
            .all(|&b| b == 0)
    );

    let (result, saved) = stage(&base, &t, at, None);
    assert_eq!(result.unwrap(), mio_update::Staged::Done);
    assert_eq!(saved.last(), Some(&(40 << 20)));
    assert_not_armed(&t);
    assert_eq!(&fs::read(&t.root_b).unwrap()[..b.root.len()], &b.root[..]);

    let manifest = mio_update::fetch_manifest(&base, None).unwrap();
    mio_update::verify_staged(&manifest, &t, &mut |_| {}).unwrap();
    mio_update::arm(&manifest, &t).unwrap();
    let env = env_of(&t);
    assert_eq!(env.get("b_k"), Some(NEW_K));
    assert_eq!(env.get("trial"), Some("b"));
}

#[test]
fn a_resume_over_a_changed_slot_is_refused_and_starts_over() {
    let dir = tempfile::tempdir().unwrap();
    let t = stick(dir.path(), 32 << 20);
    let b = bundle(24 << 20, false, false);
    let base = serve(b.files.clone(), HashMap::new());
    let (_, saved) = stage(&base, &t, 0, Some(8 << 20));
    let at = *saved.last().unwrap();
    let mut disk = fs::read(&t.root_b).unwrap();
    disk[2 << 20] ^= 0xff;
    fs::write(&t.root_b, disk).unwrap();

    let (result, saved) = stage(&base, &t, at, None);
    assert!(format!("{:#}", result.unwrap_err()).contains("checksum"));
    assert_eq!(saved.last(), Some(&0));
    assert_not_armed(&t);
    assert!(
        fs::read(&t.root_b).unwrap()[..1 << 20]
            .iter()
            .all(|&b| b == 0)
    );

    let (result, _) = stage(&base, &t, 0, None);
    assert_eq!(result.unwrap(), mio_update::Staged::Done);
}

#[test]
fn a_staged_slot_that_changed_fails_its_check() {
    let dir = tempfile::tempdir().unwrap();
    let t = stick(dir.path(), 8 << 20);
    let b = bundle(3 << 20, false, false);
    let base = serve(b.files.clone(), HashMap::new());
    assert_eq!(
        stage(&base, &t, 0, None).0.unwrap(),
        mio_update::Staged::Done
    );
    let manifest = mio_update::fetch_manifest(&base, None).unwrap();
    let mut disk = fs::read(&t.root_b).unwrap();
    disk[100] ^= 0xff;
    fs::write(&t.root_b, disk).unwrap();
    assert!(mio_update::verify_staged(&manifest, &t, &mut |_| {}).is_err());
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn backup_copies_only_what_changed_and_drops_what_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("mio");
    let backup = dir.path().join(mio_update::BACKUP);
    let done = dir.path().join(format!("{}.done", mio_update::BACKUP));
    fs::create_dir_all(data.join("machines/x")).unwrap();
    fs::create_dir_all(dir.path().join(format!("{}.tmp", mio_update::BACKUP))).unwrap();
    fs::write(data.join("install-salt"), b"salt").unwrap();
    fs::write(data.join("machines/x/store"), b"one").unwrap();
    fs::write(data.join("old"), b"gone soon").unwrap();
    mio_update::backup_data(dir.path()).unwrap();
    assert!(done.exists());
    assert!(
        !dir.path()
            .join(format!("{}.tmp", mio_update::BACKUP))
            .exists()
    );
    assert_eq!(fs::read(backup.join("install-salt")).unwrap(), b"salt");

    let salt_time = fs::metadata(backup.join("install-salt"))
        .unwrap()
        .modified()
        .unwrap();
    fs::write(backup.join("install-salt"), b"SALT").unwrap();
    fs::File::options()
        .write(true)
        .open(backup.join("install-salt"))
        .unwrap()
        .set_modified(salt_time)
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(data.join("machines/x/store"), b"two!").unwrap();
    fs::remove_file(data.join("old")).unwrap();
    mio_update::backup_data(dir.path()).unwrap();
    assert_eq!(fs::read(backup.join("machines/x/store")).unwrap(), b"two!");
    assert_eq!(
        fs::read(backup.join("install-salt")).unwrap(),
        b"SALT",
        "an unchanged file is not copied again"
    );
    assert!(!backup.join("old").exists());
    let names: Vec<_> = fs::read_dir(backup.join("machines/x"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(names, ["store"], "no temporary files are left behind");
    assert!(done.exists());
}

#[test]
fn the_backup_leaves_the_developer_snapshots_out() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("mio");
    fs::create_dir_all(data.join("dev-snapshots/one")).unwrap();
    fs::write(data.join("dev-snapshots/one/store"), b"big").unwrap();
    fs::create_dir_all(data.join("credentials")).unwrap();
    fs::write(data.join("credentials/x"), b"private").unwrap();
    fs::write(data.join("install-salt"), b"salt").unwrap();
    let backup = dir.path().join(mio_update::BACKUP);
    fs::create_dir_all(backup.join("dev-snapshots")).unwrap();
    mio_update::backup_data(dir.path()).unwrap();
    assert!(backup.join("install-salt").exists());
    assert!(!backup.join("dev-snapshots").exists());
    assert!(!backup.join("credentials").exists());
    assert_eq!(fs::read(data.join("credentials/x")).unwrap(), b"private");
}

#[test]
fn a_full_stick_is_recognised_and_its_backup_can_be_dropped() {
    let full = anyhow::Error::from(std::io::Error::from_raw_os_error(28)).context("cannot back up");
    assert!(mio_update::is_out_of_space(&full));
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(mio_update::BACKUP)).unwrap();
    fs::write(dir.path().join(format!("{}.done", mio_update::BACKUP)), b"").unwrap();
    mio_update::drop_backup(dir.path());
    assert!(!dir.path().join(mio_update::BACKUP).exists());
    assert!(
        !dir.path()
            .join(format!("{}.done", mio_update::BACKUP))
            .exists()
    );
}

#[test]
fn makes_room_for_the_new_system_before_writing_it() {
    let dir = tempfile::tempdir().unwrap();
    let t = stick(dir.path(), 8 << 20);
    let b = bundle(1 << 20, false, false);
    let base = serve(b.files.clone(), HashMap::new());
    let before = fs::read(&t.root_b).unwrap();
    let mut asked = None;
    let manifest = mio_update::fetch_manifest(&base, None).unwrap();
    let err = mio_update::install_with(
        &base,
        &manifest,
        &t,
        &mut |need| {
            asked = Some(need);
            anyhow::bail!("no room")
        },
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(asked, Some(1 << 20));
    assert!(format!("{err:#}").contains("no room"));
    assert_eq!(env_of(&t).get("trial"), Some(""));
    assert!(
        fs::read(&t.root_b).unwrap() == before,
        "root-b is untouched"
    );
}

#[test]
fn the_trial_slot_records_its_partuuid_and_never_overwrites_the_running_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = stick(dir.path(), 8 << 20);
    t.root_b_uuid = Some("4c1b0d2e-0000-4000-8000-000000000002".into());
    let b = bundle(1 << 20, false, false);
    run(&b, &t, HashMap::new()).unwrap();
    assert_eq!(
        env_of(&t).get("b_root"),
        Some("4c1b0d2e-0000-4000-8000-000000000002")
    );

    let mut env = env_of(&t);
    env.set("a_root", "4c1b0d2e-0000-4000-8000-000000000002");
    mio_update::drop_trial(&mut env);
    env.write(&t.esp.join("EFI/debian/grubenv")).unwrap();
    let before = fs::read(&t.root_b).unwrap();
    let err = run(&b, &t, HashMap::new()).unwrap_err();
    assert!(format!("{err:#}").contains("running system"), "{err:#}");
    assert_eq!(fs::read(&t.root_b).unwrap(), before);
}

#[test]
fn trial_states_and_promotion() {
    use mio_update::{Trial, promote, trial_of};
    let mut env = Env::default();
    env.set("a_k", A_K);
    env.set("a_root", "");
    env.set("b_k", NEW_K);
    env.set("b_root", "bbbb");
    env.set("trial", "b");
    env.set("tries", "2");
    assert_eq!(trial_of(&env, "b"), Trial::Running);
    assert_eq!(trial_of(&env, "a"), Trial::None);
    env.set("tries", "0");
    assert_eq!(trial_of(&env, "a"), Trial::FellBack);
    env.set("trial", mio_update::REJECTED);
    env.set("tries", "2");
    assert_eq!(trial_of(&env, "b"), Trial::Rejected);
    assert_eq!(trial_of(&env, "a"), Trial::FellBack);
    env.set("trial", "b");
    env.set("a_v", "0.4.0");
    env.set("b_v", "0.5.0");
    promote(&mut env, "bbbb", "aaaa").unwrap();
    assert_eq!(env.get("a_k"), Some(NEW_K));
    assert_eq!(env.get("a_root"), Some("bbbb"));
    assert_eq!(env.get("a_v"), Some("0.5.0"));
    assert_eq!(env.get("b_k"), Some(A_K));
    assert_eq!(env.get("b_root"), Some("aaaa"));
    assert_eq!(env.get("b_v"), Some("0.4.0"));
    assert_eq!(env.get("trial"), Some(""));
    assert_eq!(env.get("tries"), Some("0"));
    assert_eq!(trial_of(&env, "a"), Trial::None);
    assert!(
        promote(&mut env, "aaaa", "bbbb").is_err(),
        "a kept slot is not on trial"
    );
}

const OLD_ROOT: &str = "4c1b0d2e-0000-4000-8000-00000000000a";

fn kept_stick(dir: &Path) -> Target {
    let mut t = stick(dir, 1 << 20);
    t.root_b_uuid = Some(OLD_ROOT.into());
    let k = t.esp.join("k").join(NEW_K);
    fs::create_dir_all(&k).unwrap();
    fs::write(k.join("vmlinuz"), b"new").unwrap();
    fs::write(k.join("initrd.img"), b"new").unwrap();
    let mut root = b"hsqs".to_vec();
    root.resize(1 << 20, 0x55);
    fs::write(&t.root_b, root).unwrap();
    let mut env = env_of(&t);
    env.set("a_k", NEW_K);
    env.set("a_root", "4c1b0d2e-0000-4000-8000-00000000000b");
    env.set("a_v", "0.5.0");
    env.set("b_k", A_K);
    env.set("b_root", OLD_ROOT);
    env.set("b_v", "0.4.0");
    env.write(&t.esp.join("EFI/debian/grubenv")).unwrap();
    t
}

#[test]
fn the_previous_slot_stays_bootable_after_a_keep() {
    use mio_update::{Previous, previous_in};
    let dir = tempfile::tempdir().unwrap();
    let t = kept_stick(dir.path());
    let old = Some(Previous {
        version: "0.4.0".into(),
        on_trial: false,
    });
    assert_eq!(previous_in(&t, "a").unwrap(), old);
    assert_eq!(previous_in(&t, "b").unwrap(), old, "before the restart");
}

#[test]
fn no_previous_version_when_the_old_slot_is_gone() {
    use mio_update::previous_in;
    let dir = tempfile::tempdir().unwrap();
    let wiped = kept_stick(dir.path());
    fs::write(&wiped.root_b, vec![0u8; 1 << 20]).unwrap();
    assert_eq!(previous_in(&wiped, "a").unwrap(), None);

    let dir = tempfile::tempdir().unwrap();
    let no_kernel = kept_stick(dir.path());
    fs::remove_file(no_kernel.esp.join("k").join(A_K).join("initrd.img")).unwrap();
    assert_eq!(previous_in(&no_kernel, "a").unwrap(), None);

    let dir = tempfile::tempdir().unwrap();
    let mut moved = kept_stick(dir.path());
    moved.root_b_uuid = Some("4c1b0d2e-0000-4000-8000-0000000000ff".into());
    assert_eq!(previous_in(&moved, "a").unwrap(), None);

    let dir = tempfile::tempdir().unwrap();
    let fresh = stick(dir.path(), 1 << 20);
    assert_eq!(previous_in(&fresh, "a").unwrap(), None);
}

#[test]
fn rolling_back_arms_the_previous_slot_as_a_trial() {
    use mio_update::{Trial, previous_in, roll_back_in, trial_of};
    let dir = tempfile::tempdir().unwrap();
    let t = kept_stick(dir.path());
    roll_back_in(&t, "a").unwrap();
    let env = env_of(&t);
    assert_eq!(env.get("trial"), Some("b"));
    assert_eq!(env.get("tries"), Some(mio_update::TRIES));
    assert_eq!(env.get("b_k"), Some(A_K));
    assert_eq!(trial_of(&env, "b"), Trial::Running);
    assert_eq!(
        previous_in(&t, "b")
            .unwrap()
            .map(|p| (p.version, p.on_trial)),
        Some(("0.5.0".into(), true)),
        "the rolled-back boot can go forward again"
    );
    assert!(roll_back_in(&t, "a").is_err(), "already armed");
}

#[test]
fn rolling_back_during_a_trial_rejects_it() {
    use mio_update::{Trial, roll_back_in, trial_of};
    let dir = tempfile::tempdir().unwrap();
    let t = stick(dir.path(), 1 << 20);
    let mut env = env_of(&t);
    env.set("a_v", "0.4.0");
    env.set("b_k", NEW_K);
    env.set("trial", "b");
    env.set("tries", "2");
    env.write(&t.esp.join("EFI/debian/grubenv")).unwrap();
    assert_eq!(
        mio_update::previous_in(&t, "b").unwrap().map(|p| p.version),
        Some("0.4.0".into())
    );
    roll_back_in(&t, "b").unwrap();
    assert_eq!(trial_of(&env_of(&t), "b"), Trial::Rejected);
    assert_eq!(trial_of(&env_of(&t), "a"), Trial::FellBack);
}

#[test]
fn both_slots_can_share_one_kernel_directory() {
    use mio_update::{Previous, Trial, previous_in, roll_back_in, trial_of};
    let dir = tempfile::tempdir().unwrap();
    let t = kept_stick(dir.path());
    fs::remove_dir_all(t.esp.join("k/ffffffffffffffff")).unwrap();
    let mut env = env_of(&t);
    env.set("a_k", A_K);
    env.write(&t.esp.join("EFI/debian/grubenv")).unwrap();
    assert_eq!(
        previous_in(&t, "a").unwrap(),
        Some(Previous {
            version: "0.4.0".into(),
            on_trial: false,
        })
    );
    roll_back_in(&t, "a").unwrap();
    let env = env_of(&t);
    assert_eq!(trial_of(&env, "b"), Trial::Running);
    assert_eq!((env.get("a_k"), env.get("b_k")), (Some(A_K), Some(A_K)));
    assert!(t.esp.join("k").join(A_K).join("vmlinuz").is_file());
    roll_back_in(&t, "b").unwrap();
    assert_eq!(trial_of(&env_of(&t), "a"), Trial::FellBack);
}

#[test]
fn a_trial_cannot_be_given_up_when_the_old_kernel_is_gone() {
    use mio_update::{previous_in, roll_back_in};
    let dir = tempfile::tempdir().unwrap();
    let t = stick(dir.path(), 1 << 20);
    let mut env = env_of(&t);
    env.set("a_v", "0.4.0");
    env.set("b_k", NEW_K);
    env.set("trial", "b");
    env.set("tries", "2");
    env.write(&t.esp.join("EFI/debian/grubenv")).unwrap();
    fs::remove_dir_all(t.esp.join("k").join(A_K)).unwrap();
    assert_eq!(previous_in(&t, "b").unwrap(), None);
    assert!(roll_back_in(&t, "b").is_err());
    assert_eq!(env_of(&t).get("trial"), Some("b"));
}

#[test]
fn a_new_download_drops_the_previous_slot() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = kept_stick(dir.path());
    t.root_b = dir.path().join("root-b-big");
    fs::write(&t.root_b, vec![0u8; 8 << 20]).unwrap();
    let mut env = env_of(&t);
    env.set("a_k", A_K);
    env.set("b_k", "ffffffffffffffff");
    env.write(&t.esp.join("EFI/debian/grubenv")).unwrap();
    let b = bundle(1 << 20, false, false);
    run(&b, &t, HashMap::new()).unwrap();
    let env = env_of(&t);
    assert_eq!(env.get("b_k"), Some(NEW_K));
    assert_eq!(env.get("b_v"), Some("9.9.9"));
    assert_eq!(env.get("a_v"), Some("0.5.0"));
    assert!(!t.esp.join("k/ffffffffffffffff").exists());
}

const SHARED_K: &str = "e7b93086ebd6b48c";
const P1: &str = "6182ac4e-5554-4134-a621-d463d2b99bbc";
const P2: &str = "2daf30f6-411d-9581-8443-5a3e9f2abc01";

struct FakeStick {
    dir: tempfile::TempDir,
    labels: (String, String),
    slot: String,
    root: String,
}

impl FakeStick {
    fn flashed(first: &Bundle) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let k = dir.path().join("esp/k").join(SHARED_K);
        fs::create_dir_all(&k).unwrap();
        fs::create_dir_all(dir.path().join("esp/EFI/debian")).unwrap();
        fs::write(k.join("vmlinuz"), &first.files["vmlinuz"]).unwrap();
        fs::write(k.join("initrd.img"), &first.files["initrd.img"]).unwrap();
        fs::write(dir.path().join(P1), &first.root).unwrap();
        fs::write(dir.path().join(P2), vec![0u8; 4 << 20]).unwrap();
        let mut env = Env::default();
        for (k, v) in [
            ("a_k", SHARED_K),
            ("a_root", ""),
            ("b_k", ""),
            ("b_root", ""),
            ("trial", ""),
            ("tries", "0"),
        ] {
            env.set(k, v);
        }
        fs::write(
            dir.path().join("esp/EFI/debian/grubenv"),
            env.format().unwrap(),
        )
        .unwrap();
        Self {
            dir,
            labels: (P1.into(), P2.into()),
            slot: "a".into(),
            root: P1.into(),
        }
    }

    fn target(&self) -> Target {
        Target {
            root_b: self.dir.path().join(&self.labels.1),
            root_b_uuid: Some(self.labels.1.clone()),
            esp: self.dir.path().join("esp"),
            source: None,
        }
    }

    fn env(&self) -> Env {
        env_of(&self.target())
    }

    fn install(&self, b: &Bundle) {
        run(b, &self.target(), HashMap::new()).unwrap();
    }

    fn restart(&mut self) {
        let path = self.dir.path().join("esp/EFI/debian/grubenv");
        let mut env = Env::read(&path).unwrap();
        let field = |k: &str| env.get(k).unwrap_or_default().to_owned();
        let (trial, tries, b_k, b_root, a_root) = (
            field("trial"),
            field("tries"),
            field("b_k"),
            field("b_root"),
            field("a_root"),
        );
        if trial == "b" && !b_k.is_empty() && ["3", "2", "1"].contains(&tries.as_str()) {
            let left = tries.parse::<u8>().unwrap() - 1;
            env.set("tries", &left.to_string());
            env.write(&path).unwrap();
            self.slot = "b".into();
            self.root = b_root;
        } else {
            self.slot = "a".into();
            self.root = if a_root.is_empty() {
                self.labels.0.clone()
            } else {
                a_root
            };
        }
        assert!(
            self.running().starts_with(b"hsqs"),
            "slot {} boots a system",
            self.slot
        );
    }

    fn running(&self) -> Vec<u8> {
        fs::read(self.dir.path().join(&self.root)).unwrap()
    }

    fn keep(&mut self) {
        let labels = (self.labels.0.as_str(), self.labels.1.as_str());
        let (new, old) = mio_update::keep_in(&self.target(), &self.slot, labels)
            .unwrap()
            .expect("the update was on trial");
        assert_eq!(new, self.root, "the kept system is the running one");
        self.labels = (new, old);
    }

    fn slots(&self) -> mio_update::Slots {
        mio_update::slots_in(&self.target(), &self.slot, Some(&self.root)).unwrap()
    }

    fn previous(&self) -> Option<String> {
        self.slots().previous.map(|p| p.version)
    }

    fn at(&self) -> (&str, &str) {
        (&self.slot, &self.root)
    }
}

#[test]
fn every_kept_update_leaves_the_old_system_as_the_previous_one_with_a_shared_kernel() {
    let n1 = release("0.0.1", SHARED_K, 11);
    let n2 = release("0.0.2", SHARED_K, 22);
    let mut stick = FakeStick::flashed(&n1);
    stick.restart();

    stick.install(&n1);
    stick.restart();
    assert_eq!(stick.at(), ("b", P2));
    stick.keep();
    assert_eq!(stick.slots().running.as_deref(), Some("0.0.1"));
    assert!(
        stick.previous().is_some(),
        "the flashed system is the previous one"
    );

    mio_update::roll_back_in(&stick.target(), &stick.slot).unwrap();
    stick.restart();
    assert_eq!(stick.at(), ("b", P1));
    stick.keep();
    assert_eq!(stick.previous().as_deref(), Some("0.0.1"));

    stick.install(&n2);
    let env = stick.env();
    assert_eq!(
        (env.get("b_root"), env.get("b_k"), env.get("trial")),
        (Some(P2), Some(SHARED_K), Some("b"))
    );
    stick.restart();
    assert_eq!(stick.at(), ("b", P2));
    assert!(stick.running().starts_with(&n2.root));
    assert!(stick.slots().previous.is_some_and(|p| p.on_trial));
    assert_eq!(
        stick.slots().running.as_deref(),
        Some("0.0.2"),
        "a trial runs the version it installed"
    );
    stick.keep();

    let env = stick.env();
    assert_eq!(
        (env.get("a_root"), env.get("a_k"), env.get("a_v")),
        (Some(P2), Some(SHARED_K), Some("0.0.2"))
    );
    assert_eq!(
        (env.get("b_root"), env.get("b_k"), env.get("trial")),
        (Some(P1), Some(SHARED_K), Some(""))
    );
    assert!(
        stick
            .target()
            .esp
            .join("k")
            .join(SHARED_K)
            .join("vmlinuz")
            .is_file()
    );
    let slots = stick.slots();
    assert_eq!(slots.running.as_deref(), Some("0.0.2"));
    assert!(slots.previous.is_some(), "roll back is offered");
    assert!(
        !mio_update::feed::is_newer("0.0.2", slots.running.as_deref().unwrap()),
        "the release just kept is not downloaded again over the previous system"
    );

    mio_update::roll_back_in(&stick.target(), &stick.slot).unwrap();
    stick.restart();
    assert_eq!(stick.at(), ("b", P1));
    stick.keep();
    assert_eq!(stick.previous().as_deref(), Some("0.0.2"));
}

#[test]
fn a_keep_from_a_view_of_another_stick_writes_nothing() {
    let n1 = release("0.0.1", SHARED_K, 11);
    let mut stick = FakeStick::flashed(&n1);
    stick.restart();
    stick.install(&n1);
    stick.restart();
    let before = stick.env();
    let other = (
        "11111111-0000-4000-8000-000000000001",
        "11111111-0000-4000-8000-000000000002",
    );
    assert!(mio_update::keep_in(&stick.target(), "b", other).is_err());
    assert_eq!(stick.env(), before);
}

#[test]
fn a_stick_that_vanishes_mid_check_is_left_alone() {
    let n1 = release("0.0.1", SHARED_K, 11);
    let mut stick = FakeStick::flashed(&n1);
    stick.restart();
    stick.install(&n1);
    stick.restart();
    stick.keep();
    let gone = Target {
        root_b: stick.dir.path().join("gone/root-b"),
        root_b_uuid: Some(stick.labels.1.clone()),
        esp: stick.dir.path().join("gone/esp"),
        source: None,
    };
    assert!(mio_update::keep_in(&gone, "b", (P1, P2)).is_err());
    assert!(mio_update::slots_in(&gone, "a", Some(P2)).is_err());
    assert!(mio_update::roll_back_in(&gone, "a").is_err());

    let before = stick.env();
    let half = Target {
        root_b: stick.dir.path().join("gone/root-b"),
        ..stick.target()
    };
    assert_eq!(mio_update::previous_in(&half, "a").unwrap(), None);
    assert!(mio_update::roll_back_in(&half, "a").is_err());
    assert_eq!(stick.env(), before, "the environment is not rewritten");
}

#[test]
fn the_stick_is_found_by_its_partition_names_and_must_hold_the_running_system() {
    use mio_update::{Layout, layout};
    let parts = |names: &[(&str, &str)]| -> Vec<(String, String)> {
        names
            .iter()
            .map(|(u, n)| (u.to_string(), n.to_string()))
            .collect()
    };
    let stick = parts(&[
        ("E5000000-0000-4000-8000-000000000001", "ESP"),
        (P2, "root-a"),
        ("da7a0000-0000-4000-8000-000000000003", "data"),
        (P1, "root-b"),
    ]);
    let want = Layout {
        esp: "e5000000-0000-4000-8000-000000000001".into(),
        root_a: P2.into(),
        root_b: Some(P1.into()),
    };
    assert_eq!(layout(&stick, Some(P2)).unwrap(), want);
    assert_eq!(layout(&stick, Some(P1)).unwrap(), want);
    assert_eq!(layout(&stick, None).unwrap(), want);
    let err = layout(&stick, Some("99999999-0000-4000-8000-000000000009")).unwrap_err();
    assert!(err.to_string().contains("not a root partition"), "{err}");

    let no_b = parts(&[("e5", "ESP"), (P2, "root-a")]);
    assert_eq!(layout(&no_b, Some(P2)).unwrap().root_b, None);
    let twice = parts(&[
        ("e5", "ESP"),
        (P2, "root-a"),
        (P1, "root-a"),
        ("x", "root-b"),
    ]);
    assert!(layout(&twice, Some(P2)).is_err());
}

#[test]
fn the_running_version_is_the_one_recorded_for_the_booted_root() {
    use mio_update::running_version_of;
    let mut env = Env::default();
    env.set("a_root", P2);
    env.set("a_v", "0.0.2");
    env.set("b_root", P1);
    env.set("b_v", "0.0.1");
    assert_eq!(running_version_of(&env, P2).as_deref(), Some("0.0.2"));
    assert_eq!(running_version_of(&env, P1).as_deref(), Some("0.0.1"));
    assert_eq!(running_version_of(&env, ""), None);
    env.set("b_v", "");
    assert_eq!(running_version_of(&env, P1), None);
}

fn signing_pair() -> ring::signature::Ed25519KeyPair {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
}

fn public(pair: &ring::signature::Ed25519KeyPair) -> Vec<u8> {
    use ring::signature::KeyPair;
    pair.public_key().as_ref().to_vec()
}

#[test]
fn a_feed_manifest_with_a_good_signature_is_taken() {
    let pair = signing_pair();
    let mut b = bundle(1 << 20, false, false);
    let signature = pair.sign(&b.files["manifest.json"]).as_ref().to_vec();
    b.files.insert(mio_update::SIGNATURE.into(), signature);
    let base = serve(b.files.clone(), HashMap::new());
    let manifest = mio_update::fetch_manifest_signed_by(&base, &[public(&pair)]).unwrap();
    assert_eq!(manifest.version, "9.9.9");
}

#[test]
fn a_feed_manifest_signed_by_another_key_or_changed_after_signing_is_refused() {
    let (pair, other) = (signing_pair(), signing_pair());
    let mut b = bundle(1 << 20, false, false);
    let signature = other.sign(&b.files["manifest.json"]).as_ref().to_vec();
    b.files.insert(mio_update::SIGNATURE.into(), signature);
    let base = serve(b.files.clone(), HashMap::new());
    let err = mio_update::fetch_manifest_signed_by(&base, &[public(&pair)]).unwrap_err();
    assert!(format!("{err:#}").contains("not signed by"), "{err:#}");

    let body = b.files["manifest.json"].clone();
    let signature = pair.sign(&body).as_ref().to_vec();
    let mut changed = body.clone();
    let at = changed.iter().position(|c| *c == b'9').unwrap();
    changed[at] = b'8';
    assert!(mio_update::verify_manifest(&body, &signature, &public(&pair)).is_ok());
    assert!(mio_update::verify_manifest(&changed, &signature, &public(&pair)).is_err());
    assert!(mio_update::verify_manifest(&body, &signature[..63], &public(&pair)).is_err());
    assert!(mio_update::verify_manifest(&body, &signature, &[]).is_err());
}

#[test]
fn a_feed_manifest_without_a_signature_is_refused_but_a_pinned_push_is_not() {
    let pair = signing_pair();
    let b = bundle(1 << 20, false, false);
    let base = serve(b.files.clone(), HashMap::new());
    let err = mio_update::fetch_manifest_signed_by(&base, &[public(&pair)]).unwrap_err();
    assert!(format!("{err:#}").contains("no signature"), "{err:#}");
    assert!(mio_update::fetch_signed_manifest(&base, true).is_err());
    let sha = sha256_hex(&b.files["manifest.json"]);
    assert!(mio_update::fetch_manifest(&base, Some(&sha)).is_ok());
}

#[test]
fn release_builds_trust_the_ci_and_backup_keys_and_dev_feeds_also_the_dev_key() {
    let release = mio_update::trusted_keys(false);
    let dev = mio_update::trusted_keys(true);
    assert_eq!(release.len(), 2);
    assert_eq!(dev.len(), 3);
    assert!(dev.iter().all(|k| k.len() == 32));
    assert!(!release.contains(&dev[2]));
}

#[test]
fn any_trusted_key_opens_a_manifest_and_others_do_not() {
    let (one, two, other) = (signing_pair(), signing_pair(), signing_pair());
    let keys = [public(&one), public(&two)];
    let body = b"{}";
    assert!(mio_update::verify_by_any(body, two.sign(body).as_ref(), &keys).is_ok());
    assert!(mio_update::verify_by_any(body, other.sign(body).as_ref(), &keys).is_err());
    assert!(mio_update::verify_by_any(body, one.sign(body).as_ref(), &[]).is_err());
}

fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

fn delta_bundle(new_root: Vec<u8>) -> Bundle {
    let mut b = build(new_root, "9.9.9", NEW_K, false, false);
    let list = mio_update::chunks::encode(&mio_update::chunks::list(&b.root[..]).unwrap());
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&b.files["manifest.json"]).unwrap();
    manifest["chunks"] = serde_json::json!({"size": list.len(), "sha256": sha(&list)});
    b.files.insert(
        "manifest.json".into(),
        serde_json::to_vec(&manifest).unwrap(),
    );
    b.files.insert(mio_update::CHUNKS.into(), list);
    b
}

fn run_counted(b: &Bundle, t: &Target) -> (anyhow::Result<Vec<Progress>>, usize) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let served = Arc::new(AtomicUsize::new(0));
    serve_counted(listener, b.files.clone(), HashMap::new(), served.clone());
    let mut seen = Vec::new();
    let result = install(&base, t, &mut |p| seen.push(p)).map(|_| seen);
    (result, served.load(Ordering::Relaxed))
}

#[test]
fn an_update_copies_what_the_running_system_has_and_downloads_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = stick(dir.path(), 8 << 20);
    let old = noise(5 << 20, 7);
    let source = dir.path().join("running.sfs");
    fs::write(&source, &old).unwrap();
    t.source = Some(source);
    let mut new = old.clone();
    new.splice(3_000_000..3_000_000, noise(200_000, 9));
    new[100] ^= 0xff;
    let b = delta_bundle(new.clone());
    let (result, served) = run_counted(&b, &t);
    result.unwrap();
    let written = fs::read(&t.root_b).unwrap();
    assert_eq!(&written[..new.len()], &new[..]);
    let kernel = b.files["vmlinuz"].len() + b.files["initrd.img"].len();
    let fetched = served - kernel;
    assert!(
        fetched < new.len() / 4,
        "fetched {fetched} of {}",
        new.len()
    );
    assert_eq!(env_of(&t).get("trial"), Some("b"));
}

#[test]
fn a_delta_that_cannot_be_used_falls_back_to_the_whole_download() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = stick(dir.path(), 8 << 20);
    let old = noise(4 << 20, 11);
    let new = {
        let mut n = old.clone();
        n[2_000_000] ^= 1;
        n
    };
    let mut b = delta_bundle(new.clone());
    t.source = Some(dir.path().join("missing.sfs"));
    let (result, served) = run_counted(&b, &t);
    result.unwrap();
    assert_eq!(&fs::read(&t.root_b).unwrap()[..new.len()], &new[..]);
    assert!(served > new.len());

    let source = dir.path().join("running.sfs");
    fs::write(&source, &old).unwrap();
    t.source = Some(source);
    let mut list = b.files[mio_update::CHUNKS].clone();
    list[10] ^= 1;
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&b.files["manifest.json"]).unwrap();
    manifest["chunks"] = serde_json::json!({"size": list.len(), "sha256": sha(&list)});
    b.files.insert(
        "manifest.json".into(),
        serde_json::to_vec(&manifest).unwrap(),
    );
    b.files.insert(mio_update::CHUNKS.into(), list);
    fs::write(&t.root_b, vec![0xAAu8; 8 << 20]).unwrap();
    let (result, _) = run_counted(&b, &t);
    result.unwrap();
    assert_eq!(&fs::read(&t.root_b).unwrap()[..new.len()], &new[..]);
}

#[test]
fn a_delta_keeps_its_ranges_through_a_redirect_to_another_host() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = stick(dir.path(), 8 << 20);
    let old = noise(5 << 20, 13);
    let source = dir.path().join("running.sfs");
    fs::write(&source, &old).unwrap();
    t.source = Some(source);
    let mut new = old.clone();
    new.splice(1_000_000..1_000_000, noise(150_000, 17));
    let b = delta_bundle(new.clone());
    let files = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = files.local_addr().unwrap().port();
    let served = Arc::new(AtomicUsize::new(0));
    serve_counted(files, b.files.clone(), HashMap::new(), served.clone());
    let front = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/", front.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in front.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap() <= 2 {
                    break;
                }
            }
            let mut stream = stream;
            let _ = write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}{path}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
    });
    install(&base, &t, &mut |_| {}).unwrap();
    assert_eq!(&fs::read(&t.root_b).unwrap()[..new.len()], &new[..]);
    let kernel = b.files["vmlinuz"].len() + b.files["initrd.img"].len();
    let fetched = served.load(Ordering::Relaxed) - kernel;
    assert!(
        fetched < new.len() / 4,
        "fetched {fetched} of {}",
        new.len()
    );
}
