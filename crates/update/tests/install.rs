use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;

use mio_update::{Env, Progress, Target, install};
use sha2::{Digest, Sha256};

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
    let root = pattern(root_len, 7);
    let vmlinuz = pattern(300_000, 1);
    let initrd = pattern(500_000, 2);
    let root_sha = if bad_sha { "0".repeat(64) } else { sha(&root) };
    let manifest = format!(
        r#"{{"version":"9.9.9","kernel":"{NEW_K}","root":{{"size":{},"sha256":"{root_sha}"}},"vmlinuz":{{"size":{},"sha256":"{}"}},"initrd":{{"size":{},"sha256":"{}"}}}}"#,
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
    let files = Arc::new(files);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let files = files.clone();
            let full_len = full_len.clone();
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
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap() <= 2 {
                        break;
                    }
                }
                let mut stream = stream;
                match files.get(&name) {
                    Some(body) => {
                        let len = full_len.get(&name).copied().unwrap_or(body.len());
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(body);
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
    format!("http://{addr}/")
}

fn stick(dir: &Path, root_b_len: usize) -> Target {
    let esp = dir.join("esp");
    fs::create_dir_all(esp.join("EFI/debian")).unwrap();
    for k in [A_K, "ffffffffffffffff"] {
        fs::create_dir_all(esp.join("k").join(k)).unwrap();
        fs::write(esp.join("k").join(k).join("vmlinuz"), b"old").unwrap();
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
    fs::write(data.join("install-salt"), b"salt").unwrap();
    let backup = dir.path().join(mio_update::BACKUP);
    fs::create_dir_all(backup.join("dev-snapshots")).unwrap();
    mio_update::backup_data(dir.path()).unwrap();
    assert!(backup.join("install-salt").exists());
    assert!(!backup.join("dev-snapshots").exists());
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
    promote(&mut env, "bbbb").unwrap();
    assert_eq!(env.get("a_k"), Some(NEW_K));
    assert_eq!(env.get("a_root"), Some("bbbb"));
    for key in ["b_k", "b_root", "trial"] {
        assert_eq!(env.get(key), Some(""), "{key}");
    }
    assert_eq!(env.get("tries"), Some("0"));
    assert_eq!(trial_of(&env, "a"), Trial::None);
    assert!(
        promote(&mut env, "bbbb").is_err(),
        "nothing left to promote"
    );
}
