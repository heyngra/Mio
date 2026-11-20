use std::path::Path;
use std::time::Duration;

use mio_sources::net::{Auth, Failure, Protocol, Share};
use mio_store::{Store, load_json, save_json};

use crate::input::{Input, Key};

const BLOB: &str = "sftp_shares";
const FIRST_RETRY: Duration = Duration::from_secs(15);
const LONGEST_RETRY: Duration = Duration::from_secs(8 * 60);
const MAX_RETRIES: u32 = 6;
const KEY_LIMIT: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Connected,
    Offline(Failure),
    Disconnected,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub share: Share,
    pub remember: bool,
    pub link: Link,
    pub failures: u32,
}

impl Entry {
    pub fn tag(&self) -> (&'static str, &'static str) {
        match self.link {
            Link::Connected => ("", ""),
            Link::Connecting => ("Connecting", ""),
            Link::Offline(Failure::KeyChanged) => ("Key changed", "warn"),
            Link::Offline(_) | Link::Disconnected => ("Not connected", "warn"),
        }
    }

    pub fn subtitle(&self) -> String {
        match self.link {
            Link::Offline(failure) if !failure.retryable() => failure.message().to_string(),
            _ => self.share.summary(),
        }
    }
}

#[derive(Default)]
pub struct Shares {
    pub entries: Vec<Entry>,
}

impl Shares {
    pub fn load(store: &dyn Store) -> Self {
        let saved: Vec<Share> = load_json(store, BLOB).unwrap_or_default();
        Self {
            entries: saved
                .into_iter()
                .map(|share| Entry {
                    share,
                    remember: true,
                    link: Link::Connecting,
                    failures: 0,
                })
                .collect(),
        }
    }

    pub fn save(&self, store: &dyn Store) {
        let remembered: Vec<&Share> = self
            .entries
            .iter()
            .filter(|e| e.remember)
            .map(|e| &e.share)
            .collect();
        save_json(store, BLOB, &remembered);
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.share.id == id)
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.share.id == id)
    }

    pub fn put(&mut self, share: Share, remember: bool) {
        let entry = Entry {
            share,
            remember,
            link: Link::Connected,
            failures: 0,
        };
        match self.get_mut(&entry.share.id) {
            Some(old) => *old = entry,
            None => self.entries.push(entry),
        }
    }

    pub fn remove(&mut self, id: &str) -> Option<Entry> {
        let at = self.entries.iter().position(|e| e.share.id == id)?;
        Some(self.entries.remove(at))
    }

    pub fn set_link(&mut self, id: &str, link: Link) {
        if let Some(entry) = self.get_mut(id) {
            entry.link = link;
        }
    }

    pub fn connecting(&mut self, id: &str) -> Option<Share> {
        let entry = self.get_mut(id).filter(|e| e.link != Link::Connecting)?;
        entry.link = Link::Connecting;
        Some(entry.share.clone())
    }

    pub fn finished(&mut self, id: &str, result: Result<(), Failure>) -> Option<Duration> {
        let entry = self.get_mut(id)?;
        if entry.link != Link::Connecting {
            return None;
        }
        match result {
            Ok(()) => {
                entry.link = Link::Connected;
                entry.failures = 0;
                None
            }
            Err(failure) => {
                entry.link = Link::Offline(failure);
                if !failure.retryable() || entry.failures >= MAX_RETRIES {
                    return None;
                }
                let wait = mio_util::backoff::delay(FIRST_RETRY, LONGEST_RETRY, entry.failures);
                entry.failures += 1;
                Some(wait)
            }
        }
    }

    pub fn waiting(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|e| matches!(e.link, Link::Offline(f) if f.retryable()))
            .map(|e| e.share.id.clone())
            .collect()
    }

    pub fn network_back(&mut self) -> Vec<String> {
        for entry in &mut self.entries {
            entry.failures = 0;
        }
        self.waiting()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Protocol,
    Address,
    Port,
    User,
    Password,
    Folder,
    KeyFile,
    Remember,
    Cancel,
    Connect,
}

impl Field {
    pub const ORDER: [Field; 10] = [
        Field::Protocol,
        Field::Address,
        Field::Port,
        Field::User,
        Field::Password,
        Field::Folder,
        Field::KeyFile,
        Field::Remember,
        Field::Cancel,
        Field::Connect,
    ];

    pub fn index(self) -> usize {
        Self::ORDER.iter().position(|f| *f == self).unwrap_or(0)
    }

    pub fn is_text(self) -> bool {
        matches!(
            self,
            Field::Address | Field::Port | Field::User | Field::Password | Field::Folder
        )
    }
}

fn grid(protocol: Protocol) -> Vec<Vec<Field>> {
    let mut rows = vec![vec![Field::Protocol], vec![Field::Address, Field::Port]];
    if protocol.has_login() {
        rows.push(vec![Field::User, Field::Password]);
    }
    rows.push(vec![Field::Folder]);
    rows.push(if protocol.takes_key() {
        vec![Field::KeyFile, Field::Remember]
    } else {
        vec![Field::Remember]
    });
    rows.push(vec![Field::Cancel, Field::Connect]);
    rows
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Form,
    Busy,
    Trust {
        keys: Vec<String>,
        fingerprint: String,
        changed: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct KeyFile {
    pub name: String,
    pub pem: String,
}

pub fn read_key(path: &Path) -> Option<KeyFile> {
    let size = std::fs::metadata(path).ok()?.len();
    if size == 0 || size > KEY_LIMIT {
        return None;
    }
    let pem = std::fs::read_to_string(path).ok()?;
    pem.contains("PRIVATE KEY").then(|| KeyFile {
        name: path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
        pem,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShareForm {
    pub id: Option<String>,
    pub protocol: Protocol,
    pub address: String,
    pub port: String,
    pub user: String,
    pub password: String,
    pub folder: String,
    pub key: Option<KeyFile>,
    pub remember: bool,
    pub host_keys: Vec<String>,
    pub focus: Field,
    pub trust_focus: usize,
    pub step: Step,
    pub error: Option<Failure>,
    pub osk: bool,
}

impl Default for ShareForm {
    fn default() -> Self {
        Self {
            id: None,
            protocol: Protocol::Sftp,
            address: String::new(),
            port: Protocol::Sftp.default_port().to_string(),
            user: String::new(),
            password: String::new(),
            folder: String::new(),
            key: None,
            remember: true,
            host_keys: Vec::new(),
            focus: Field::Address,
            trust_focus: 1,
            step: Step::Form,
            error: None,
            osk: false,
        }
    }
}

impl ShareForm {
    pub fn edit(entry: &Entry) -> Self {
        let share = &entry.share;
        let (password, key) = match &share.auth {
            Auth::Password(password) => (password.clone(), None),
            Auth::Key { name, pem } => (
                String::new(),
                Some(KeyFile {
                    name: name.clone(),
                    pem: pem.clone(),
                }),
            ),
        };
        Self {
            id: Some(share.id.clone()),
            protocol: share.protocol,
            address: share.host.clone(),
            port: share.port.to_string(),
            user: share.user.clone(),
            password,
            folder: share.folder.clone(),
            key,
            remember: entry.remember,
            host_keys: share.host_keys.clone(),
            ..Self::default()
        }
    }

    pub fn text(&self, field: Field) -> &str {
        match field {
            Field::Address => &self.address,
            Field::Port => &self.port,
            Field::User => &self.user,
            Field::Password => &self.password,
            Field::Folder => &self.folder,
            _ => "",
        }
    }

    fn text_mut(&mut self, field: Field) -> Option<&mut String> {
        Some(match field {
            Field::Address => &mut self.address,
            Field::Port => &mut self.port,
            Field::User => &mut self.user,
            Field::Password => &mut self.password,
            Field::Folder => &mut self.folder,
            _ => return None,
        })
    }

    pub fn type_key(&mut self, key: Key) -> bool {
        if self.step != Step::Form {
            return false;
        }
        let field = self.focus;
        let Some(text) = self.text_mut(field) else {
            return false;
        };
        match key {
            Key::Backspace => {
                text.pop();
            }
            Key::Char(c) if field == Field::Port && (!c.is_ascii_digit() || text.len() >= 5) => {
                return false;
            }
            Key::Char(c) => text.push(c),
            Key::Space if matches!(field, Field::Password | Field::Folder) => text.push(' '),
            _ => return false,
        }
        if matches!(field, Field::Address | Field::Port) {
            self.host_keys.clear();
        }
        self.error = None;
        true
    }

    pub fn set_protocol(&mut self, protocol: Protocol) -> bool {
        if self.step != Step::Form || protocol == self.protocol {
            return false;
        }
        if self.port.is_empty() || self.port() == Some(self.protocol.default_port()) {
            self.port = protocol.default_port().to_string();
        }
        if !protocol.takes_key() && self.key.take().is_some() {
            self.password.clear();
        }
        self.protocol = protocol;
        if !grid(protocol).iter().flatten().any(|f| *f == self.focus) {
            self.focus = Field::Folder;
        }
        self.host_keys.clear();
        self.error = None;
        true
    }

    fn shift_protocol(&mut self, forward: bool) -> bool {
        let at = Protocol::ALL
            .iter()
            .position(|p| *p == self.protocol)
            .unwrap_or(0);
        let next = if forward { at + 1 } else { at.wrapping_sub(1) };
        Protocol::ALL
            .get(next)
            .is_some_and(|protocol| self.set_protocol(*protocol))
    }

    pub fn move_focus(&mut self, input: Input) -> bool {
        if self.focus == Field::Protocol && matches!(input.key, Key::Left | Key::Right) {
            return self.shift_protocol(input.key == Key::Right);
        }
        let grid = grid(self.protocol);
        let order: Vec<Field> = grid.iter().flatten().copied().collect();
        let (row, col) = grid
            .iter()
            .enumerate()
            .find_map(|(row, fields)| {
                fields
                    .iter()
                    .position(|f| *f == self.focus)
                    .map(|c| (row, c))
            })
            .unwrap_or((1, 0));
        let pick = |row: usize| {
            let fields = &grid[row];
            fields[col.min(fields.len() - 1)]
        };
        let next = match input.key {
            Key::Tab => {
                let at = order.iter().position(|f| *f == self.focus).unwrap_or(0);
                let len = order.len();
                order[if input.shift {
                    (at + len - 1) % len
                } else {
                    (at + 1) % len
                }]
            }
            Key::Up if row > 0 => pick(row - 1),
            Key::Down if row + 1 < grid.len() => pick(row + 1),
            Key::Left if col > 0 => grid[row][col - 1],
            Key::Right if col + 1 < grid[row].len() => grid[row][col + 1],
            _ => return false,
        };
        self.focus = next;
        true
    }

    pub fn port(&self) -> Option<u16> {
        self.port.parse().ok().filter(|p| *p > 0)
    }

    pub fn ready(&self) -> bool {
        let login = match self.protocol {
            Protocol::Sftp => {
                !self.user.trim().is_empty() && (self.key.is_some() || !self.password.is_empty())
            }
            Protocol::Smb => !mio_sources::net::smb::split(&self.folder).0.is_empty(),
            Protocol::Nfs | Protocol::Ftp | Protocol::Webdav => true,
        };
        self.step == Step::Form && !self.address.trim().is_empty() && self.port().is_some() && login
    }

    pub fn share(&self, id: String, auth: Auth) -> Share {
        let login = self.protocol.has_login();
        Share {
            id,
            protocol: self.protocol,
            host: self.address.trim().to_string(),
            port: self.port().unwrap_or(self.protocol.default_port()),
            user: if login {
                self.user.trim().to_string()
            } else {
                String::new()
            },
            folder: self.folder.trim().to_string(),
            auth: if login {
                auth
            } else {
                Auth::Password(String::new())
            },
            host_keys: if self.protocol == Protocol::Sftp {
                self.host_keys.clone()
            } else {
                Vec::new()
            },
        }
    }

    pub fn failed(&mut self, failure: Failure) {
        self.step = Step::Form;
        self.error = Some(failure);
        self.focus = match failure {
            Failure::WrongLogin | Failure::NeedsPassphrase | Failure::WrongPassphrase => {
                Field::Password
            }
            Failure::NotFound | Failure::NoAnswer | Failure::PlainLogin => Field::Address,
            Failure::FolderNotFound | Failure::Denied => Field::Folder,
            Failure::KeyChanged
            | Failure::Unsupported
            | Failure::Untrusted
            | Failure::Unknown => Field::Connect,
        };
    }

    pub fn ask_trust(&mut self, keys: Vec<String>, fingerprint: String, changed: bool) {
        self.trust_focus = 1;
        self.osk = false;
        self.step = Step::Trust {
            keys,
            fingerprint,
            changed,
        };
    }

    pub fn trusted(&mut self) -> bool {
        let Step::Trust { keys, .. } = &self.step else {
            return false;
        };
        self.host_keys = keys.clone();
        self.step = Step::Busy;
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mio_store::MemoryStore;

    use super::*;

    fn share(id: &str) -> Share {
        Share {
            id: id.into(),
            protocol: Protocol::Sftp,
            host: "nas.local".into(),
            port: 22,
            user: "heyn".into(),
            folder: "/anime".into(),
            auth: Auth::Password("pw".into()),
            host_keys: vec!["ssh-ed25519 AAAA".into()],
        }
    }

    fn press(key: Key) -> Input {
        Input::plain(key)
    }

    #[test]
    fn only_remembered_shares_are_saved_and_load_back_connecting() {
        let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
        let mut shares = Shares::default();
        shares.put(share("kept"), true);
        shares.put(share("gone"), false);
        shares.save(&*store);
        let loaded = Shares::load(&*store);
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].share, share("kept"));
        assert_eq!(loaded.entries[0].link, Link::Connecting);
        let mut forgotten = loaded;
        forgotten.remove("kept");
        forgotten.save(&*store);
        assert!(Shares::load(&*store).entries.is_empty());
    }

    #[test]
    fn a_share_that_is_connecting_is_not_connected_twice() {
        let mut shares = Shares::default();
        shares.put(share("a"), true);
        assert!(shares.connecting("a").is_some());
        assert!(shares.connecting("a").is_none());
        shares.finished("a", Ok(()));
        assert!(shares.connecting("a").is_some());
    }

    #[test]
    fn unreachable_shares_back_off_and_stop() {
        let mut shares = Shares::default();
        shares.put(share("a"), true);
        let mut waits = Vec::new();
        while shares.connecting("a").is_some() {
            match shares.finished("a", Err(Failure::NoAnswer)) {
                Some(wait) => waits.push(wait.as_secs()),
                None => break,
            }
        }
        assert_eq!(waits, [15, 30, 60, 120, 240, 480]);
        assert_eq!(
            shares.get("a").unwrap().link,
            Link::Offline(Failure::NoAnswer)
        );
        assert_eq!(shares.network_back(), ["a"]);
        shares.connecting("a");
        assert_eq!(
            shares.finished("a", Err(Failure::NoAnswer)),
            Some(Duration::from_secs(15))
        );
        shares.connecting("a");
        assert_eq!(shares.finished("a", Ok(())), None);
        assert_eq!(shares.get("a").unwrap().link, Link::Connected);
        assert!(shares.waiting().is_empty());
    }

    #[test]
    fn login_and_key_problems_wait_for_the_user() {
        let mut shares = Shares::default();
        shares.put(share("a"), true);
        shares.connecting("a");
        assert_eq!(shares.finished("a", Err(Failure::KeyChanged)), None);
        assert!(shares.network_back().is_empty());
        let entry = shares.get("a").unwrap();
        assert_eq!(entry.tag(), ("Key changed", "warn"));
        assert_eq!(entry.subtitle(), "Server key changed");
        shares.set_link("a", Link::Disconnected);
        assert_eq!(shares.finished("a", Ok(())), None);
        assert_eq!(shares.get("a").unwrap().link, Link::Disconnected);
        assert_eq!(shares.get("a").unwrap().tag(), ("Not connected", "warn"));
    }

    #[test]
    fn arrows_walk_the_form_grid_and_tab_cycles() {
        let mut form = ShareForm::default();
        form.move_focus(press(Key::Right));
        assert_eq!(form.focus, Field::Port);
        form.move_focus(press(Key::Down));
        assert_eq!(form.focus, Field::Password);
        form.move_focus(press(Key::Down));
        assert_eq!(form.focus, Field::Folder);
        form.move_focus(press(Key::Down));
        form.move_focus(press(Key::Right));
        assert_eq!(form.focus, Field::Remember);
        form.move_focus(press(Key::Down));
        assert_eq!(form.focus, Field::Connect);
        assert!(!form.move_focus(press(Key::Down)));
        form.move_focus(press(Key::Tab));
        assert_eq!(form.focus, Field::Protocol);
        form.move_focus(Input {
            key: Key::Tab,
            shift: true,
        });
        assert_eq!(form.focus, Field::Connect);
    }

    #[test]
    fn the_protocol_row_switches_with_arrows_and_hides_what_does_not_apply() {
        let mut form = ShareForm {
            key: Some(KeyFile {
                name: "id".into(),
                pem: "PEM".into(),
            }),
            password: "phrase".into(),
            host_keys: vec!["ssh-ed25519 AAAA".into()],
            focus: Field::Protocol,
            ..ShareForm::default()
        };
        assert!(!form.move_focus(press(Key::Left)));
        assert!(form.move_focus(press(Key::Right)));
        assert_eq!(form.protocol, Protocol::Smb);
        assert_eq!(form.port, "445");
        assert_eq!(form.key, None);
        assert!(form.password.is_empty());
        assert!(form.host_keys.is_empty());
        form.move_focus(press(Key::Down));
        form.move_focus(press(Key::Down));
        form.move_focus(press(Key::Down));
        form.move_focus(press(Key::Down));
        assert_eq!(form.focus, Field::Remember);

        form.port = "4450".into();
        form.focus = Field::Protocol;
        form.move_focus(press(Key::Right));
        assert_eq!(form.protocol, Protocol::Nfs);
        assert_eq!(form.port, "4450");
        assert!(form.move_focus(press(Key::Right)));
        assert_eq!(form.protocol, Protocol::Ftp);
        assert!(form.move_focus(press(Key::Right)));
        assert_eq!(form.protocol, Protocol::Webdav);
        assert!(form.ready() || form.address.trim().is_empty());
        assert!(!form.move_focus(press(Key::Right)));
        form.set_protocol(Protocol::Nfs);
        form.move_focus(press(Key::Down));
        form.move_focus(press(Key::Down));
        assert_eq!(form.focus, Field::Folder);

        form.set_protocol(Protocol::Sftp);
        form.focus = Field::Password;
        form.set_protocol(Protocol::Smb);
        assert_eq!(form.focus, Field::Password);
        form.set_protocol(Protocol::Nfs);
        assert_eq!(form.focus, Field::Folder);
    }

    #[test]
    fn each_protocol_asks_for_what_it_needs() {
        let mut form = ShareForm {
            address: "nas".into(),
            ..ShareForm::default()
        };
        assert!(!form.ready());
        form.set_protocol(Protocol::Smb);
        assert!(!form.ready());
        form.folder = "Anime/TV".into();
        assert!(form.ready());
        let guest = form.share("id".into(), Auth::Password(String::new()));
        assert_eq!((guest.protocol, guest.port), (Protocol::Smb, 445));
        form.set_protocol(Protocol::Nfs);
        form.folder.clear();
        form.user = "ignored".into();
        assert!(form.ready());
        let nfs = form.share("id".into(), Auth::Password("x".into()));
        assert_eq!(nfs.user, "");
        assert_eq!(nfs.auth, Auth::Password(String::new()));
        assert_eq!(nfs.port, 2049);
    }

    #[test]
    fn typing_fills_the_focused_field_and_port_takes_digits() {
        let mut form = ShareForm::default();
        for c in "nas.local".chars() {
            form.type_key(Key::Char(c));
        }
        form.focus = Field::Port;
        form.type_key(Key::Backspace);
        form.type_key(Key::Backspace);
        assert!(!form.type_key(Key::Char('x')));
        for c in "222222".chars() {
            form.type_key(Key::Char(c));
        }
        assert_eq!(form.port, "22222");
        form.focus = Field::User;
        form.type_key(Key::Char('h'));
        assert!(!form.ready());
        form.focus = Field::Password;
        form.type_key(Key::Char('p'));
        form.type_key(Key::Space);
        assert!(form.ready());
        let built = form.share("id".into(), Auth::Password(form.password.clone()));
        assert_eq!(
            (built.host.as_str(), built.port, built.user.as_str()),
            ("nas.local", 22222, "h")
        );
        assert_eq!(built.auth, Auth::Password("p ".into()));
    }

    #[test]
    fn errors_clear_on_typing_and_move_focus_to_the_culprit() {
        let mut form = ShareForm::default();
        form.failed(Failure::FolderNotFound);
        assert_eq!(form.focus, Field::Folder);
        assert_eq!(form.error, Some(Failure::FolderNotFound));
        form.type_key(Key::Char('/'));
        assert_eq!(form.error, None);
    }

    #[test]
    fn trusting_stores_the_scanned_keys() {
        let mut form = ShareForm::edit(&Entry {
            share: share("a"),
            remember: false,
            link: Link::Connected,
            failures: 0,
        });
        assert_eq!(form.password, "pw");
        assert!(!form.remember);
        assert!(!form.trusted());
        assert_eq!(form.host_keys, ["ssh-ed25519 AAAA"]);
        form.focus = Field::Address;
        form.type_key(Key::Char('x'));
        assert!(form.host_keys.is_empty());
        form.ask_trust(vec!["ssh-ed25519 BBBB".into()], "SHA256:x".into(), true);
        assert!(!form.ready());
        assert!(form.trusted());
        assert_eq!(form.host_keys, ["ssh-ed25519 BBBB"]);
        assert_eq!(form.step, Step::Busy);
    }

    #[test]
    fn only_private_key_files_are_taken() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("id_ed25519");
        std::fs::write(
            &key,
            "-----BEGIN OPENSSH PRIVATE KEY-----
abc
-----END OPENSSH PRIVATE KEY-----
",
        )
        .unwrap();
        let other = dir.path().join("notes.txt");
        std::fs::write(&other, "hello").unwrap();
        assert_eq!(read_key(&key).map(|k| k.name), Some("id_ed25519".into()));
        assert_eq!(read_key(&other), None);
        assert_eq!(read_key(&dir.path().join("missing")), None);
    }
}
