pub mod kernel;
pub mod nfs;
pub mod smb;

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::sftp::{self, Runner, Sftp, System};
use kernel::{Kernel, Linux};

pub const NET_ROOT: &str = "/run/mio/net";
pub const PRIVATE_ROOT: &str = "/run/mio/sftp";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Sftp,
    Smb,
    Nfs,
    Ftp,
    Webdav,
}

impl Protocol {
    pub const ALL: [Protocol; 5] = [
        Protocol::Sftp,
        Protocol::Smb,
        Protocol::Nfs,
        Protocol::Ftp,
        Protocol::Webdav,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Protocol::Sftp => "SFTP",
            Protocol::Smb => "SMB",
            Protocol::Nfs => "NFS",
            Protocol::Ftp => "FTP",
            Protocol::Webdav => "WebDAV",
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Sftp => sftp::DEFAULT_PORT,
            Protocol::Smb => smb::DEFAULT_PORT,
            Protocol::Nfs => nfs::DEFAULT_PORT,
            Protocol::Ftp => crate::remote::ftp::DEFAULT_PORT,
            Protocol::Webdav => crate::remote::dav::DEFAULT_PORT,
        }
    }

    pub fn has_login(self) -> bool {
        self != Protocol::Nfs
    }

    pub fn takes_key(self) -> bool {
        self == Protocol::Sftp
    }

    pub fn needs_user(self) -> bool {
        self == Protocol::Sftp
    }

    pub fn needs_folder(self) -> bool {
        self == Protocol::Smb
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Share {
    pub id: String,
    #[serde(default)]
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    #[serde(default)]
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
    pub fn place_id(&self) -> String {
        let place = format!(
            "{}://{}:{}/{}",
            self.protocol.label(),
            self.host.trim().to_lowercase(),
            self.port,
            self.folder.trim().trim_matches(['/', '\\'])
        );
        format!("{:016x}", mio_util::hash::fnv64(&place))
    }

    pub fn summary(&self) -> String {
        let folder = self.folder.trim_matches(['/', '\\']);
        let label = self.protocol.label();
        if folder.is_empty() {
            format!("{label}, {}", self.host)
        } else {
            format!("{label}, {}/{folder}", self.host)
        }
    }

    pub fn effective_port(&self) -> u16 {
        match self.protocol {
            Protocol::Webdav => crate::remote::dav::address_port(&self.host).unwrap_or(self.port),
            _ => self.port,
        }
    }

    pub fn server(&self) -> String {
        match self.protocol {
            Protocol::Webdav => crate::remote::dav::split_address(self.host.trim(), self.port)
                .1
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_string(),
            Protocol::Ftp => crate::remote::ftp::host_of(&self.host).to_string(),
            _ => self.host.trim().to_string(),
        }
    }

    pub fn password(&self) -> &str {
        match &self.auth {
            Auth::Password(password) => password,
            Auth::Key { .. } => "",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Failure {
    WrongLogin,
    Denied,
    NotFound,
    NoAnswer,
    FolderNotFound,
    KeyChanged,
    NeedsPassphrase,
    WrongPassphrase,
    Unsupported,
    Untrusted,
    PlainLogin,
    Unknown,
}

impl Failure {
    pub fn message(self) -> &'static str {
        match self {
            Failure::WrongLogin => "Wrong user or password",
            Failure::Denied => "Access denied",
            Failure::NotFound => "Server not found",
            Failure::NoAnswer => "No answer from the server",
            Failure::FolderNotFound => "Folder not found",
            Failure::KeyChanged => "Server key changed",
            Failure::NeedsPassphrase => "Type the key passphrase",
            Failure::WrongPassphrase => "Wrong passphrase",
            Failure::Unsupported => "Server version not supported",
            Failure::Untrusted => "Server certificate not trusted",
            Failure::PlainLogin => "Type http:// to sign in without encryption",
            Failure::Unknown => "Cannot connect",
        }
    }

    pub fn retryable(self) -> bool {
        matches!(
            self,
            Failure::NoAnswer | Failure::NotFound | Failure::Unknown
        )
    }

    pub fn needs_user(self) -> bool {
        matches!(
            self,
            Failure::KeyChanged
                | Failure::WrongLogin
                | Failure::Denied
                | Failure::FolderNotFound
                | Failure::Unsupported
                | Failure::Untrusted
        )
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

pub struct Net<R, K> {
    sftp: Sftp<R>,
    kernel: K,
    net_root: PathBuf,
}

impl Net<System, Linux> {
    pub fn system() -> Self {
        Self::new(System, Linux, NET_ROOT, PRIVATE_ROOT)
    }
}

impl<R: Runner, K: Kernel> Net<R, K> {
    pub fn new(
        runner: R,
        kernel: K,
        net_root: impl Into<PathBuf>,
        private: impl Into<PathBuf>,
    ) -> Self {
        let net_root = net_root.into();
        Self {
            sftp: Sftp::new(runner, net_root.clone(), private),
            kernel,
            net_root,
        }
    }

    pub fn mount_dir(&self, id: &str) -> PathBuf {
        self.net_root.join(id)
    }

    pub fn sftp(&self) -> &Sftp<R> {
        &self.sftp
    }

    pub fn connect(&self, share: &Share, interactive: bool) -> Outcome {
        let mount = match share.protocol {
            Protocol::Sftp => return self.sftp.connect(share, interactive),
            Protocol::Smb => smb::mount,
            Protocol::Nfs => nfs::mount,
            Protocol::Ftp | Protocol::Webdav => return self.connect_remote(share),
        };
        let dir = self.mount_dir(&share.id);
        self.kernel.detach(&dir);
        if fs::create_dir_all(&dir).is_err() {
            return Outcome::Failed(Failure::Unknown);
        }
        match mount(&self.kernel, share, &dir) {
            Ok(()) => Outcome::Mounted(dir),
            Err(failure) => {
                let _ = fs::remove_dir(&dir);
                Outcome::Failed(failure)
            }
        }
    }

    fn connect_remote(&self, share: &Share) -> Outcome {
        let dir = self.mount_dir(&share.id);
        self.unmount(&share.id);
        if fs::create_dir_all(&dir).is_err() {
            return Outcome::Failed(Failure::Unknown);
        }
        match crate::remote::mount::spawn(share, &dir) {
            Ok(()) => Outcome::Mounted(dir),
            Err(failure) => {
                self.unmount(&share.id);
                let _ = fs::remove_dir(&dir);
                Outcome::Failed(failure)
            }
        }
    }

    pub fn answers(&self, share: &Share) -> bool {
        kernel::reach_within(
            &share.server(),
            share.effective_port(),
            kernel::PROBE_TIMEOUT,
        )
        .is_ok()
    }

    pub fn mounted(&self, id: &str) -> bool {
        let dir = self.mount_dir(id);
        let listed = mio_util::mountinfo::read()
            .iter()
            .any(|m| std::path::Path::new(&m.point) == dir);
        listed && fs::metadata(&dir).is_ok()
    }

    pub fn abort(&self, id: &str) {
        self.kernel.abort(&self.mount_dir(id));
    }

    pub fn unmount(&self, id: &str) {
        self.kernel.detach(&self.mount_dir(id));
        self.sftp.unmount(id);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io;
    use std::net::IpAddr;
    use std::path::Path;

    use super::*;

    #[derive(Debug, Clone, PartialEq)]
    pub struct Mount {
        pub source: String,
        pub target: PathBuf,
        pub fstype: String,
        pub data: String,
    }

    #[derive(Default)]
    pub struct FakeKernel {
        pub reach: RefCell<VecDeque<Result<IpAddr, Failure>>>,
        pub replies: RefCell<VecDeque<io::Result<()>>>,
        pub mounts: RefCell<Vec<Mount>>,
        pub detached: RefCell<Vec<PathBuf>>,
    }

    impl FakeKernel {
        pub fn reaching(ip: &str) -> Self {
            let fake = Self::default();
            fake.reach.borrow_mut().push_back(Ok(ip.parse().unwrap()));
            fake
        }

        pub fn then(self, reply: io::Result<()>) -> Self {
            self.replies.borrow_mut().push_back(reply);
            self
        }

        pub fn errno(self, code: i32) -> Self {
            self.then(Err(io::Error::from_raw_os_error(code)))
        }
    }

    impl Kernel for &FakeKernel {
        fn reach(&self, _: &str, _: u16) -> Result<IpAddr, Failure> {
            self.reach
                .borrow_mut()
                .pop_front()
                .unwrap_or(Err(Failure::NotFound))
        }

        fn mount(&self, source: &str, target: &Path, fstype: &str, data: &str) -> io::Result<()> {
            self.mounts.borrow_mut().push(Mount {
                source: source.into(),
                target: target.into(),
                fstype: fstype.into(),
                data: data.into(),
            });
            self.replies.borrow_mut().pop_front().unwrap_or(Ok(()))
        }

        fn detach(&self, target: &Path) {
            self.detached.borrow_mut().push(target.into());
        }

        fn abort(&self, _: &Path) {}
    }

    pub fn share(protocol: Protocol, user: &str, password: &str, folder: &str) -> Share {
        Share {
            id: "n1".into(),
            protocol,
            host: "nas.local".into(),
            port: protocol.default_port(),
            user: user.into(),
            folder: folder.into(),
            auth: Auth::Password(password.into()),
            host_keys: Vec::new(),
        }
    }

    #[test]
    fn the_place_id_follows_the_server_and_folder_only() {
        let a = share(Protocol::Smb, "me", "pw", "/Anime/");
        let mut b = share(Protocol::Smb, "other", "x", "Anime");
        b.id = "zz".into();
        b.host = "NAS.local".into();
        assert_eq!(a.place_id(), b.place_id());
        assert_ne!(
            a.place_id(),
            share(Protocol::Smb, "me", "pw", "Films").place_id()
        );
        assert_ne!(
            a.place_id(),
            share(Protocol::Nfs, "me", "pw", "Anime").place_id()
        );
    }

    struct NoPrograms;

    impl Runner for NoPrograms {
        fn run(&self, program: &str, _: &[String], _: Option<&str>) -> io::Result<sftp::Output> {
            assert!(program == "fusermount3", "{program} ran");
            Ok(sftp::Output::default())
        }
    }

    #[test]
    fn old_saved_shares_load_as_sftp() {
        let saved = r#"{"id":"a","host":"h","port":22,"user":"u","auth":{"password":"p"}}"#;
        let share: Share = serde_json::from_str(saved).unwrap();
        assert_eq!(share.protocol, Protocol::Sftp);
        let smb = serde_json::to_string(&super::tests::share(Protocol::Smb, "", "", "x")).unwrap();
        assert!(smb.contains(r#""protocol":"smb""#));
    }

    #[test]
    fn summaries_name_the_protocol() {
        assert_eq!(
            share(Protocol::Smb, "", "", "Anime\\TV").summary(),
            "SMB, nas.local/Anime\\TV"
        );
        assert_eq!(
            share(Protocol::Nfs, "", "", "/srv/anime/").summary(),
            "NFS, nas.local/srv/anime"
        );
        assert_eq!(
            share(Protocol::Sftp, "", "", "").summary(),
            "SFTP, nas.local"
        );
    }

    #[test]
    fn kernel_shares_mount_into_the_net_dir_and_clean_up_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let kernel = FakeKernel::reaching("10.0.0.5").errno(13).then(Ok(()));
        kernel
            .reach
            .borrow_mut()
            .push_back(Ok("10.0.0.5".parse().unwrap()));
        let net = Net::new(
            NoPrograms,
            &kernel,
            dir.path().join("net"),
            dir.path().join("p"),
        );
        let s = share(Protocol::Smb, "heyn", "pw", "Anime");
        assert_eq!(net.connect(&s, true), Outcome::Failed(Failure::WrongLogin));
        let mount = dir.path().join("net").join("n1");
        assert!(!mount.exists());
        assert_eq!(net.connect(&s, true), Outcome::Mounted(mount.clone()));
        assert!(mount.is_dir());
        assert_eq!(kernel.detached.borrow().len(), 2);
        assert_eq!(kernel.mounts.borrow()[1].target, mount);
    }
}
