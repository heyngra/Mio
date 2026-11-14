use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const NET_ROOT: &str = "/run/mio/net";
pub const PRIVATE_ROOT: &str = "/run/mio/sftp";
pub const DEFAULT_PORT: u16 = 22;
const KEY_ALIAS: &str = "mio-share";
const SCAN_TIMEOUT_SECS: u32 = 8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Share {
    pub id: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    #[serde(default)]
    pub folder: String,
    pub auth: Auth,
    #[serde(default)]
    pub host_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    Password(String),
    Key { name: String, pem: String },
}

impl Share {
    pub fn summary(&self) -> String {
        let folder = self.folder.trim_matches('/');
        if folder.is_empty() {
            format!("SFTP · {}", self.host)
        } else {
            format!("SFTP · {}/{folder}", self.host)
        }
    }

    fn remote(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!("{}@{host}:{}", self.user, self.folder)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    WrongLogin,
    NotFound,
    NoAnswer,
    FolderNotFound,
    KeyChanged,
    NeedsPassphrase,
    WrongPassphrase,
    Unknown,
}

impl Failure {
    pub fn message(self) -> &'static str {
        match self {
            Failure::WrongLogin => "Wrong user or password",
            Failure::NotFound => "Server not found",
            Failure::NoAnswer => "No answer from the server",
            Failure::FolderNotFound => "Folder not found",
            Failure::KeyChanged => "Server key changed",
            Failure::NeedsPassphrase => "Type the key passphrase",
            Failure::WrongPassphrase => "Wrong passphrase",
            Failure::Unknown => "Cannot connect",
        }
    }
}

pub fn classify(text: &str) -> Failure {
    let text = text.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
    if has(&[
        "host key verification failed",
        "remote host identification has changed",
    ]) {
        Failure::KeyChanged
    } else if has(&["permission denied", "too many authentication failures"]) {
        Failure::WrongLogin
    } else if has(&[
        "could not resolve hostname",
        "name or service not known",
        "temporary failure in name resolution",
        "no address associated",
        "getaddrinfo",
    ]) {
        Failure::NotFound
    } else if has(&["no such file or directory", "not a directory"]) {
        Failure::FolderNotFound
    } else if has(&[
        "timed out",
        "connection refused",
        "no route to host",
        "network is unreachable",
        "connection closed",
        "connection reset",
        "not responding",
    ]) {
        Failure::NoAnswer
    } else {
        Failure::Unknown
    }
}

pub fn parse_keyscan(output: &str) -> Vec<String> {
    let mut keys: Vec<String> = output
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut parts = line.split_whitespace().skip(1);
            Some(format!("{} {}", parts.next()?, parts.next()?))
        })
        .collect();
    keys.sort_by_key(|key| key_rank(key));
    keys.dedup();
    keys
}

fn key_rank(key: &str) -> usize {
    ["ssh-ed25519", "ecdsa-", "rsa-sha2", "ssh-rsa"]
        .iter()
        .position(|prefix| key.starts_with(prefix))
        .unwrap_or(usize::MAX)
}

pub fn fingerprint(key: &str) -> Option<String> {
    let blob = STANDARD.decode(key.split_whitespace().nth(1)?).ok()?;
    Some(format!(
        "SHA256:{}",
        STANDARD_NO_PAD.encode(Sha256::digest(&blob))
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust {
    Known,
    New(String),
    Changed(String),
}

pub fn trust(stored: &[String], scanned: &[String]) -> Trust {
    if scanned.iter().any(|key| stored.contains(key)) {
        return Trust::Known;
    }
    let shown = scanned
        .first()
        .and_then(|key| fingerprint(key))
        .unwrap_or_default();
    if stored.is_empty() {
        Trust::New(shown)
    } else {
        Trust::Changed(shown)
    }
}

pub fn known_hosts(keys: &[String]) -> String {
    keys.iter()
        .map(|key| format!("{KEY_ALIAS} {key}\n"))
        .collect()
}

pub struct Files {
    pub mount: PathBuf,
    pub known: PathBuf,
    pub log: PathBuf,
    pub key: PathBuf,
}

impl Files {
    pub fn new(id: &str, net_root: &Path, private: &Path) -> Self {
        Self {
            mount: net_root.join(id),
            known: private.join(format!("{id}.known")),
            log: private.join(format!("{id}.log")),
            key: private.join(format!("{id}.key")),
        }
    }
}

pub fn sshfs_args(share: &Share, files: &Files) -> Vec<String> {
    let mut options = vec![
        "ro".to_string(),
        "noexec".into(),
        "nosuid".into(),
        "nodev".into(),
        "reconnect".into(),
        "kernel_cache".into(),
        "ServerAliveInterval=5".into(),
        "ServerAliveCountMax=3".into(),
        "ConnectTimeout=10".into(),
        "StrictHostKeyChecking=yes".into(),
        format!("UserKnownHostsFile={}", files.known.display()),
        "GlobalKnownHostsFile=/dev/null".into(),
        format!("HostKeyAlias={KEY_ALIAS}"),
    ];
    match &share.auth {
        Auth::Password(_) => options.extend([
            "password_stdin".to_string(),
            "NumberOfPasswordPrompts=1".into(),
            "PubkeyAuthentication=no".into(),
        ]),
        Auth::Key { .. } => options.extend([
            format!("IdentityFile={}", files.key.display()),
            "IdentitiesOnly=yes".into(),
            "PasswordAuthentication=no".into(),
            "KbdInteractiveAuthentication=no".into(),
            "BatchMode=yes".into(),
        ]),
    }
    vec![
        "-p".into(),
        share.port.to_string(),
        share.remote(),
        files.mount.display().to_string(),
        "-o".into(),
        options.join(","),
        "-o".into(),
        format!("ssh_command=ssh -E {}", files.log.display()),
    ]
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

pub trait Runner {
    fn run(&self, program: &str, args: &[String], stdin: Option<&str>) -> io::Result<Output>;
}

pub struct System;

impl Runner for System {
    fn run(&self, program: &str, args: &[String], stdin: Option<&str>) -> io::Result<Output> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            pipe.write_all(text.as_bytes())?;
            pipe.write_all(b"\n")?;
        }
        let output = child.wait_with_output()?;
        Ok(Output {
            ok: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Mounted(PathBuf),
    Trust {
        keys: Vec<String>,
        fingerprint: String,
        changed: bool,
    },
    Failed(Failure),
}

pub struct Sftp<R> {
    runner: R,
    net_root: PathBuf,
    private: PathBuf,
}

impl Sftp<System> {
    pub fn system() -> Self {
        Self::new(System, NET_ROOT, PRIVATE_ROOT)
    }
}

impl<R: Runner> Sftp<R> {
    pub fn new(runner: R, net_root: impl Into<PathBuf>, private: impl Into<PathBuf>) -> Self {
        Self {
            runner,
            net_root: net_root.into(),
            private: private.into(),
        }
    }

    pub fn mount_dir(&self, id: &str) -> PathBuf {
        self.net_root.join(id)
    }

    pub fn connect(&self, share: &Share, interactive: bool) -> Outcome {
        if share.host_keys.is_empty() {
            return self.ask_trust(share);
        }
        match self.mount(share) {
            Ok(dir) => Outcome::Mounted(dir),
            Err(Failure::KeyChanged) if interactive => self.ask_trust(share),
            Err(failure) => Outcome::Failed(failure),
        }
    }

    fn ask_trust(&self, share: &Share) -> Outcome {
        let scanned = match self.scan(&share.host, share.port) {
            Ok(keys) => keys,
            Err(failure) => return Outcome::Failed(failure),
        };
        let (fingerprint, changed) = match trust(&share.host_keys, &scanned) {
            Trust::Known => return Outcome::Failed(Failure::KeyChanged),
            Trust::New(fingerprint) => (fingerprint, false),
            Trust::Changed(fingerprint) => (fingerprint, true),
        };
        Outcome::Trust {
            keys: scanned,
            fingerprint,
            changed,
        }
    }

    pub fn scan(&self, host: &str, port: u16) -> Result<Vec<String>, Failure> {
        for kind in ["ed25519", "ecdsa", "rsa"] {
            let args = args([
                "-T",
                &SCAN_TIMEOUT_SECS.to_string(),
                "-t",
                kind,
                "-p",
                &port.to_string(),
                host,
            ]);
            let output = self
                .runner
                .run("ssh-keyscan", &args, None)
                .map_err(|_| Failure::Unknown)?;
            let keys = parse_keyscan(&output.stdout);
            if !keys.is_empty() {
                return Ok(keys);
            }
            if classify(&output.stderr) == Failure::NotFound {
                return Err(Failure::NotFound);
            }
            if !output.stdout.contains("SSH-") {
                return Err(Failure::NoAnswer);
            }
        }
        Err(Failure::Unknown)
    }

    pub fn mount(&self, share: &Share) -> Result<PathBuf, Failure> {
        let files = Files::new(&share.id, &self.net_root, &self.private);
        self.release(&files.mount);
        self.prepare(share, &files).map_err(|_| Failure::Unknown)?;
        let password = match &share.auth {
            Auth::Password(password) => Some(password.as_str()),
            Auth::Key { .. } => None,
        };
        let result = self
            .runner
            .run("sshfs", &sshfs_args(share, &files), password);
        let log = fs::read_to_string(&files.log).unwrap_or_default();
        match result {
            Ok(output) if output.ok => Ok(files.mount),
            Ok(output) => {
                self.cleanup(&files);
                Err(classify(&format!("{log}\n{}", output.stderr)))
            }
            Err(_) => {
                self.cleanup(&files);
                Err(Failure::Unknown)
            }
        }
    }

    pub fn unmount(&self, id: &str) {
        let files = Files::new(id, &self.net_root, &self.private);
        self.release(&files.mount);
        self.cleanup(&files);
    }

    pub fn unlock_key(&self, id: &str, pem: &str, passphrase: &str) -> Result<String, Failure> {
        fs::create_dir_all(&self.private).map_err(|_| Failure::Unknown)?;
        let path = self.private.join(format!("{id}.unlock"));
        let result = self.try_unlock(&path, pem, passphrase);
        let _ = fs::remove_file(&path);
        result
    }

    fn try_unlock(&self, path: &Path, pem: &str, passphrase: &str) -> Result<String, Failure> {
        write_private(path, pem).map_err(|_| Failure::Unknown)?;
        let file = path.display().to_string();
        let plain = self
            .runner
            .run("ssh-keygen", &args(["-y", "-P", "", "-f", &file]), None)
            .map_err(|_| Failure::Unknown)?;
        if plain.ok {
            return Ok(pem.to_string());
        }
        if passphrase.is_empty() {
            return Err(Failure::NeedsPassphrase);
        }
        let changed = self
            .runner
            .run(
                "ssh-keygen",
                &args(["-p", "-P", passphrase, "-N", "", "-f", &file]),
                None,
            )
            .map_err(|_| Failure::Unknown)?;
        if !changed.ok {
            return Err(Failure::WrongPassphrase);
        }
        fs::read_to_string(path).map_err(|_| Failure::Unknown)
    }

    fn prepare(&self, share: &Share, files: &Files) -> io::Result<()> {
        fs::create_dir_all(&self.private)?;
        restrict(&self.private)?;
        fs::create_dir_all(&files.mount)?;
        fs::write(&files.known, known_hosts(&share.host_keys))?;
        let _ = fs::remove_file(&files.log);
        match &share.auth {
            Auth::Key { pem, .. } => write_private(&files.key, pem),
            Auth::Password(_) => Ok(()),
        }
    }

    fn release(&self, dir: &Path) {
        let _ = self.runner.run(
            "fusermount3",
            &args(["-u", "-z", &dir.display().to_string()]),
            None,
        );
    }

    fn cleanup(&self, files: &Files) {
        let _ = fs::remove_dir(&files.mount);
        let _ = fs::remove_file(&files.key);
        let _ = fs::remove_file(&files.known);
    }
}

fn args<const N: usize>(items: [&str; N]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let _ = fs::remove_file(path);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(text.as_bytes())?;
    if !text.ends_with('\n') {
        file.write_all(b"\n")?;
    }
    Ok(())
}

fn restrict(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::*;

    const ED25519: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKTAnLZH3NpcrqZIuETi9CCve3MSOeolHmlEd7IkDhas";
    const OTHER: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";

    fn share(auth: Auth) -> Share {
        Share {
            id: "a1".into(),
            host: "nas.local".into(),
            port: 2222,
            user: "heyn".into(),
            folder: "/home/heyn/anime".into(),
            auth,
            host_keys: vec![ED25519.into()],
        }
    }

    fn password() -> Auth {
        Auth::Password("secret".into())
    }

    struct Call {
        program: String,
        stdin: Option<String>,
    }

    struct Fake {
        replies: RefCell<VecDeque<(&'static str, Output, Option<&'static str>)>>,
        calls: RefCell<Vec<Call>>,
        log: PathBuf,
    }

    impl Fake {
        fn new(log: PathBuf) -> Self {
            Self {
                replies: RefCell::default(),
                calls: RefCell::default(),
                log,
            }
        }

        fn reply(self, program: &'static str, ok: bool, stdout: &str, stderr: &str) -> Self {
            self.reply_logging(program, ok, stdout, stderr, None)
        }

        fn reply_logging(
            self,
            program: &'static str,
            ok: bool,
            stdout: &str,
            stderr: &str,
            log: Option<&'static str>,
        ) -> Self {
            self.replies.borrow_mut().push_back((
                program,
                Output {
                    ok,
                    stdout: stdout.into(),
                    stderr: stderr.into(),
                },
                log,
            ));
            self
        }

        fn programs(&self) -> Vec<String> {
            self.calls
                .borrow()
                .iter()
                .map(|c| c.program.clone())
                .collect()
        }
    }

    impl Runner for &Fake {
        fn run(&self, program: &str, _: &[String], stdin: Option<&str>) -> io::Result<Output> {
            self.calls.borrow_mut().push(Call {
                program: program.into(),
                stdin: stdin.map(str::to_string),
            });
            if program == "fusermount3" {
                return Ok(Output::default());
            }
            let (expected, output, log) = self
                .replies
                .borrow_mut()
                .pop_front()
                .expect("an unexpected command ran");
            assert_eq!(expected, program);
            if let Some(log) = log {
                fs::write(&self.log, log).unwrap();
            }
            Ok(output)
        }
    }

    fn sftp<'a>(fake: &'a Fake, dir: &Path) -> Sftp<&'a Fake> {
        Sftp::new(fake, dir.join("net"), dir.join("private"))
    }

    fn fake(dir: &Path) -> Fake {
        Fake::new(dir.join("private").join("a1.log"))
    }

    #[test]
    fn errors_map_to_one_short_line() {
        let cases = [
            (
                "Host key for mio-share has changed and you have requested strict checking.\nHost key verification failed.\nread: Connection reset by peer",
                Failure::KeyChanged,
            ),
            (
                "heyn@nas.local: Permission denied (publickey,password).\nread: Connection reset by peer",
                Failure::WrongLogin,
            ),
            (
                "ssh: Could not resolve hostname nas.local: Name or service not known\nread: Connection reset by peer",
                Failure::NotFound,
            ),
            (
                "heyn@nas.local:/home/heyn/nope: No such file or directory",
                Failure::FolderNotFound,
            ),
            (
                "ssh: connect to host 10.0.0.9 port 22: Connection timed out\nread: Connection reset by peer",
                Failure::NoAnswer,
            ),
            (
                "ssh: connect to host 10.0.0.9 port 22: Connection refused",
                Failure::NoAnswer,
            ),
            ("something else", Failure::Unknown),
        ];
        for (text, failure) in cases {
            assert_eq!(classify(text), failure, "{text}");
        }
        assert_eq!(Failure::WrongLogin.message(), "Wrong user or password");
    }

    #[test]
    fn keyscan_keeps_keys_strongest_first() {
        let output = format!(
            "# nas.local:22 SSH-2.0-OpenSSH_10.0\n[nas.local]:2222 ssh-rsa AAAAB3Nz\n[nas.local]:2222 {ED25519}\n[nas.local]:2222 {ED25519}\nbroken\n"
        );
        assert_eq!(
            parse_keyscan(&output),
            vec![ED25519.to_string(), "ssh-rsa AAAAB3Nz".to_string()]
        );
    }

    #[test]
    fn fingerprint_matches_ssh_keygen() {
        assert_eq!(
            fingerprint(ED25519).as_deref(),
            Some("SHA256:NbKh1hUC8ey+o11h8NqJtAbnoG35bnkIq1oaDy/ZGDo")
        );
        assert_eq!(fingerprint("ssh-ed25519 !!!"), None);
    }

    #[test]
    fn trust_asks_for_new_and_changed_keys() {
        let scanned = vec![ED25519.to_string()];
        let shown = fingerprint(ED25519).unwrap();
        assert_eq!(trust(&[], &scanned), Trust::New(shown.clone()));
        assert_eq!(trust(&scanned, &scanned), Trust::Known);
        assert_eq!(trust(&[OTHER.to_string()], &scanned), Trust::Changed(shown));
        assert_eq!(known_hosts(&scanned), format!("mio-share {ED25519}\n"));
    }

    #[test]
    fn sshfs_arguments_are_read_only_and_strict() {
        let s = share(password());
        let files = Files::new(&s.id, Path::new("/run/mio/net"), Path::new("/run/mio/sftp"));
        let args = sshfs_args(&s, &files);
        let mount = files.mount.display().to_string();
        assert_eq!(
            &args[..4],
            [
                "-p",
                "2222",
                "heyn@nas.local:/home/heyn/anime",
                mount.as_str()
            ]
        );
        let options = &args[5];
        for want in [
            "ro",
            "reconnect",
            "ServerAliveInterval=5",
            "ServerAliveCountMax=3",
            "StrictHostKeyChecking=yes",
            "HostKeyAlias=mio-share",
            "password_stdin",
            &format!("UserKnownHostsFile={}", files.known.display()),
        ] {
            assert!(options.split(',').any(|o| o == want), "{want} in {options}");
        }
        assert_eq!(
            args[7],
            format!("ssh_command=ssh -E {}", files.log.display())
        );

        let keyed = share(Auth::Key {
            name: "id_ed25519".into(),
            pem: "KEY".into(),
        });
        let options = sshfs_args(&keyed, &files)[5].clone();
        assert!(options.contains(&format!("IdentityFile={}", files.key.display())));
        assert!(options.contains("BatchMode=yes"));
        assert!(!options.contains("password_stdin"));
    }

    #[test]
    fn ipv6_hosts_are_bracketed_and_summary_reads_like_a_path() {
        let mut s = share(password());
        assert_eq!(s.summary(), "SFTP · nas.local/home/heyn/anime");
        s.folder.clear();
        assert_eq!(s.summary(), "SFTP · nas.local");
        s.host = "fe80::1".into();
        assert_eq!(s.remote(), "heyn@[fe80::1]:");
    }

    #[test]
    fn a_new_server_asks_for_trust_before_mounting() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake(dir.path()).reply(
            "ssh-keyscan",
            true,
            &format!("[nas.local]:2222 {OTHER}\n"),
            "",
        );
        let sftp = sftp(&fake, dir.path());
        let mut s = share(password());
        s.host_keys.clear();
        match sftp.connect(&s, true) {
            Outcome::Trust {
                keys,
                fingerprint: shown,
                changed,
            } => {
                assert_eq!(keys, vec![OTHER.to_string()]);
                assert_eq!(Some(shown), fingerprint(OTHER));
                assert!(!changed);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(fake.programs(), ["ssh-keyscan"]);
    }

    #[test]
    fn a_changed_key_asks_again_only_when_someone_is_looking() {
        let refused = "Host key for mio-share has changed and you have requested strict checking.
Host key verification failed.";
        let dir = tempfile::tempdir().unwrap();
        let fake = fake(dir.path())
            .reply_logging("sshfs", false, "", "", Some(refused))
            .reply(
                "ssh-keyscan",
                true,
                &format!(
                    "h {OTHER}
"
                ),
                "",
            )
            .reply_logging("sshfs", false, "", "", Some(refused));
        let sftp = sftp(&fake, dir.path());
        let outcome = sftp.connect(&share(password()), true);
        assert!(matches!(outcome, Outcome::Trust { changed: true, .. }));
        assert_eq!(
            sftp.connect(&share(password()), false),
            Outcome::Failed(Failure::KeyChanged)
        );
        assert_eq!(
            fake.programs()
                .iter()
                .filter(|p| *p == "ssh-keyscan")
                .count(),
            1
        );
    }

    #[test]
    fn a_known_server_mounts_with_the_password_on_stdin_without_scanning() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake(dir.path()).reply("sshfs", true, "", "");
        let sftp = sftp(&fake, dir.path());
        let outcome = sftp.connect(&share(password()), true);
        let mount = dir.path().join("net").join("a1");
        assert_eq!(outcome, Outcome::Mounted(mount.clone()));
        assert!(mount.is_dir());
        assert_eq!(fake.programs(), ["fusermount3", "sshfs"]);
        let calls = fake.calls.borrow();
        assert_eq!(calls[1].stdin.as_deref(), Some("secret"));
        let known = fs::read_to_string(dir.path().join("private").join("a1.known")).unwrap();
        assert_eq!(
            known,
            format!(
                "mio-share {ED25519}
"
            )
        );
    }

    #[test]
    fn a_failed_mount_reads_the_ssh_log_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake(dir.path()).reply_logging(
            "sshfs",
            false,
            "",
            "read: Connection reset by peer",
            Some("heyn@nas.local: Permission denied (password)."),
        );
        let sftp = sftp(&fake, dir.path());
        assert_eq!(
            sftp.connect(&share(password()), false),
            Outcome::Failed(Failure::WrongLogin)
        );
        assert!(!dir.path().join("net").join("a1").exists());
        assert!(!dir.path().join("private").join("a1.known").exists());
    }

    #[test]
    fn scan_asks_one_key_type_at_a_time_and_splits_failures() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake(dir.path())
            .reply(
                "ssh-keyscan",
                false,
                "",
                "getaddrinfo nas.local: Name or service not known",
            )
            .reply("ssh-keyscan", false, "", "")
            .reply(
                "ssh-keyscan",
                true,
                "# nas.local:22 SSH-2.0-OpenSSH_9.2
",
                "",
            )
            .reply(
                "ssh-keyscan",
                true,
                &format!(
                    "h {OTHER}
"
                ),
                "",
            );
        let sftp = sftp(&fake, dir.path());
        assert_eq!(sftp.scan("nas.local", 22), Err(Failure::NotFound));
        assert_eq!(sftp.scan("nas.local", 22), Err(Failure::NoAnswer));
        assert_eq!(sftp.scan("nas.local", 22), Ok(vec![OTHER.to_string()]));
    }

    #[test]
    fn key_files_are_written_privately_and_removed_on_unmount() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake(dir.path()).reply("sshfs", true, "", "");
        let sftp = sftp(&fake, dir.path());
        let s = share(Auth::Key {
            name: "id_ed25519".into(),
            pem: "PRIVATE".into(),
        });
        assert!(matches!(sftp.connect(&s, false), Outcome::Mounted(_)));
        let key = dir.path().join("private").join("a1.key");
        assert_eq!(fs::read_to_string(&key).unwrap(), "PRIVATE\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&key).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        sftp.unmount(&s.id);
        assert!(!key.exists());
        assert_eq!(fake.programs().last().unwrap(), "fusermount3");
    }

    #[test]
    fn locked_keys_need_the_right_passphrase() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake(dir.path())
            .reply("ssh-keygen", true, "", "")
            .reply("ssh-keygen", false, "", "incorrect passphrase")
            .reply("ssh-keygen", false, "", "incorrect passphrase")
            .reply("ssh-keygen", false, "", "incorrect passphrase")
            .reply("ssh-keygen", false, "", "bad passphrase");
        let sftp = sftp(&fake, dir.path());
        assert_eq!(sftp.unlock_key("a1", "OPEN", ""), Ok("OPEN".to_string()));
        assert_eq!(
            sftp.unlock_key("a1", "LOCKED", ""),
            Err(Failure::NeedsPassphrase)
        );
        assert_eq!(
            sftp.unlock_key("a1", "LOCKED", "nope"),
            Err(Failure::WrongPassphrase)
        );
        assert!(!dir.path().join("private").join("a1.unlock").exists());
    }
}
