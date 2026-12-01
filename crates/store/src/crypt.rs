use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::machine_id::MachineId;

const MAGIC: &[u8; 4] = b"ANOS";
const VERSION: u8 = 1;
const AAD: &[u8] = b"mio store v1";
const NONCE_LEN: usize = 12;
pub const SALT_LEN: usize = 32;
const HEADER_LEN: usize = MAGIC.len() + 1 + NONCE_LEN;

pub type Salt = [u8; SALT_LEN];

#[derive(Clone)]
pub struct DeviceKeys {
    pub dir_name: String,
    pub key: [u8; 32],
}

impl std::fmt::Debug for DeviceKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceKeys")
            .field("dir_name", &self.dir_name)
            .field("key", &"<hidden>")
            .finish()
    }
}

pub fn derive(machine: Option<&MachineId>, salt: &Salt) -> DeviceKeys {
    let Some(machine) = machine else {
        let mut key = [0u8; 32];
        Hkdf::<Sha256>::new(Some(salt), b"unbound")
            .expand(b"mio store key", &mut key)
            .expect("32 bytes fit");
        return DeviceKeys {
            dir_name: "unbound".into(),
            key,
        };
    };
    let mut key = [0u8; 32];
    Hkdf::<Sha256>::new(Some(salt), &machine.digest)
        .expand(b"mio store key", &mut key)
        .expect("32 bytes fit");
    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(salt).expect("HMAC takes any key length");
    mac.update(b"mio machine folder");
    mac.update(&machine.digest);
    let tag = mac.finalize().into_bytes();
    let dir_name: String = tag.iter().take(16).map(|b| format!("{b:02x}")).collect();
    DeviceKeys { dir_name, key }
}

pub fn load_or_create_salt(path: &Path) -> Result<Salt> {
    match fs::read(path) {
        Ok(bytes) => bytes
            .try_into()
            .map_err(|_| anyhow::anyhow!("{} is not a valid install salt", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut salt = [0u8; SALT_LEN];
            getrandom::fill(&mut salt).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
            write_atomic(path, &salt)?;
            Ok(salt)
        }
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

pub fn seal(key: &[u8; 32], plain: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
    let cipher = ChaCha20Poly1305::new(&Key::from(*key));
    let sealed = cipher
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: plain,
                aad: AAD,
            },
        )
        .map_err(|_| anyhow::anyhow!("encryption failed"))?;
    let mut out = Vec::with_capacity(HEADER_LEN + sealed.len());
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

pub fn open(key: &[u8; 32], file: &[u8]) -> Result<Vec<u8>> {
    if file.len() < HEADER_LEN || &file[..MAGIC.len()] != MAGIC {
        bail!("not a Mio store file");
    }
    if file[MAGIC.len()] != VERSION {
        bail!("store file version {} is not supported", file[MAGIC.len()]);
    }
    let nonce = Nonce::try_from(&file[MAGIC.len() + 1..HEADER_LEN]).expect("length checked above");
    let cipher = ChaCha20Poly1305::new(&Key::from(*key));
    cipher
        .decrypt(
            &nonce,
            Payload {
                msg: &file[HEADER_LEN..],
                aad: AAD,
            },
        )
        .map_err(|_| anyhow::anyhow!("the store file is damaged or belongs to another machine"))
}

fn temp_path(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    path.with_file_name(name)
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = temp_path(path);
    let staged = (|| -> Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&tmp)
            .with_context(|| format!("creating {}", tmp.display()))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
    })();
    if let Err(e) = staged {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    #[cfg(unix)]
    fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .with_context(|| format!("syncing {}", dir.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_atomic_write_leaves_no_temp_file() {
        let dir = std::env::temp_dir().join(format!("mio-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("target")).unwrap();
        assert!(write_atomic(&dir.join("target"), b"x").is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().flatten().count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    fn machine(byte: u8) -> MachineId {
        MachineId {
            digest: [byte; 32],
            sources: vec!["product_uuid"],
        }
    }

    #[test]
    fn seal_and_open_round_trip_and_two_seals_differ() {
        let key = [7u8; 32];
        let sealed = seal(&key, "hello 日本語".as_bytes()).unwrap();
        assert_ne!(&sealed[HEADER_LEN..], "hello 日本語".as_bytes());
        assert_eq!(open(&key, &sealed).unwrap(), "hello 日本語".as_bytes());
        assert_ne!(seal(&key, b"same").unwrap(), seal(&key, b"same").unwrap());
    }

    #[test]
    fn wrong_key_and_tampering_are_rejected() {
        let sealed = seal(&[1u8; 32], b"secret").unwrap();
        assert!(open(&[2u8; 32], &sealed).is_err());
        let mut flipped = sealed.clone();
        *flipped.last_mut().unwrap() ^= 1;
        assert!(open(&[1u8; 32], &flipped).is_err());
        assert!(open(&[1u8; 32], &sealed[..10]).is_err());
        assert!(
            open(
                &[1u8; 32],
                b"plain text that is long enough to have a header"
            )
            .is_err()
        );
    }

    #[test]
    fn keys_depend_on_machine_and_salt() {
        let salt = [9u8; SALT_LEN];
        let a = derive(Some(&machine(1)), &salt);
        let b = derive(Some(&machine(2)), &salt);
        let other_stick = derive(Some(&machine(1)), &[8u8; SALT_LEN]);
        assert_eq!(a.dir_name, derive(Some(&machine(1)), &salt).dir_name);
        assert_eq!(a.key, derive(Some(&machine(1)), &salt).key);
        assert_ne!(a.dir_name, b.dir_name);
        assert_ne!(a.key, b.key);
        assert_ne!(a.dir_name, other_stick.dir_name);
        assert_ne!(a.key, other_stick.key);
        assert_eq!(a.dir_name.len(), 32);
        assert!(!format!("{a:?}").contains("key: ["));
    }

    #[test]
    fn a_machine_without_ids_uses_the_unbound_folder() {
        let keys = derive(None, &[3u8; SALT_LEN]);
        assert_eq!(keys.dir_name, "unbound");
        assert_ne!(keys.key, derive(None, &[4u8; SALT_LEN]).key);
    }

    #[test]
    fn the_salt_is_created_once_and_kept() {
        let dir = std::env::temp_dir().join(format!("mio-salt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("install-salt");
        let first = load_or_create_salt(&path).unwrap();
        assert_eq!(load_or_create_salt(&path).unwrap(), first);
        assert_ne!(first, [0u8; SALT_LEN]);
        fs::write(&path, b"short").unwrap();
        assert!(load_or_create_salt(&path).is_err());
        fs::remove_dir_all(&dir).ok();
    }
}
