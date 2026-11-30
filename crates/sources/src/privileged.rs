use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::drives;
use crate::net::NET_ROOT;
use crate::net::kernel::Linux;

pub const PLACES: &str = "drives.places";
pub const MOUNT_DRIVES: &str = "drives.mount";
pub const UNLOCK: &str = "drives.unlock";
pub const LOCK: &str = "drives.lock";
pub const CLOSE_ALL: &str = "drives.close_all";
pub const RENAMED: &str = "drives.renamed";
pub const NET_MOUNT: &str = "net.mount";
pub const NET_DETACH: &str = "net.detach";
pub const NET_ABORT: &str = "net.abort";

const SHARE_TYPES: [&str; 3] = ["cifs", "nfs", "nfs4"];

#[derive(Serialize, Deserialize)]
pub(crate) struct Unlock {
    pub device: PathBuf,
    pub key: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct NetMount {
    pub source: String,
    pub target: PathBuf,
    pub fstype: String,
    pub data: String,
}

fn share_name(target: &Path) -> Result<&str> {
    let name = target
        .strip_prefix(NET_ROOT)
        .ok()
        .and_then(|rest| rest.to_str())
        .filter(|n| {
            !n.is_empty()
                && n.len() <= 128
                && !n.starts_with('.')
                && n.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        });
    match name {
        Some(n) => Ok(n),
        None => bail!("{} is not a share folder", target.display()),
    }
}

fn a_share_mount(target: &Path) -> bool {
    mio_util::mountinfo::read().iter().any(|m| {
        Path::new(&m.point) == target
            && (SHARE_TYPES.contains(&m.fstype.as_str()) || m.fstype.starts_with("fuse"))
    })
}

fn cifs_has_option(data: &str, prefix: &str) -> bool {
    let bytes = data.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b',' {
            if i + 1 < bytes.len() && bytes[i + 1] == b',' {
                i += 2;
                continue;
            }
            if data[start..i].starts_with(prefix) {
                return true;
            }
            start = i + 1;
        }
        i += 1;
    }
    data[start..].starts_with(prefix)
}

fn share_data(fstype: &str, data: &str) -> String {
    match (fstype, mio_util::session::owner()) {
        ("cifs", Some((uid, gid))) if !cifs_has_option(data, "uid=") => {
            let sep = if data.is_empty() { "" } else { "," };
            format!("{data}{sep}uid={uid},gid={gid},forceuid,forcegid")
        }
        _ => data.to_owned(),
    }
}

pub fn serve(op: &str, args: Value) -> Option<Result<Value>> {
    let args = || Ok::<Value, anyhow::Error>(args.clone());
    Some(match op {
        PLACES => mio_helper::reply(drives::places_here()),
        MOUNT_DRIVES => drives::mount_here().and_then(mio_helper::reply),
        UNLOCK => args()
            .and_then(mio_helper::args::<Unlock>)
            .and_then(|u| mio_helper::reply(drives::unlock_here(&u.device, &u.key))),
        LOCK => args()
            .and_then(mio_helper::args::<PathBuf>)
            .and_then(|mount| drives::lock_here(&mount))
            .and_then(mio_helper::reply),
        CLOSE_ALL => {
            drives::close_here();
            mio_helper::reply(())
        }
        RENAMED => mio_helper::reply(drives::renamed_here()),
        NET_MOUNT => args().and_then(mio_helper::args::<NetMount>).and_then(|m| {
            let name = share_name(&m.target)?;
            if !SHARE_TYPES.contains(&m.fstype.as_str()) {
                bail!("{} is not a share type", m.fstype);
            }
            let data = share_data(&m.fstype, &m.data);
            let result = Linux
                .mount_in_here(&m.source, Path::new(NET_ROOT), name, &m.fstype, &data)
                .map_err(|e| e.raw_os_error().unwrap_or(libc_eio()));
            mio_helper::reply(result)
        }),
        NET_DETACH | NET_ABORT => args()
            .and_then(mio_helper::args::<PathBuf>)
            .and_then(|target| {
                share_name(&target)?;
                if !a_share_mount(&target) {
                    return mio_helper::reply(());
                }
                if op == NET_DETACH {
                    Linux.detach_here(&target);
                } else {
                    Linux.abort_here(&target);
                }
                mio_helper::reply(())
            }),
        _ => return None,
    })
}

fn libc_eio() -> i32 {
    5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_mount_only_on_a_named_folder_in_the_share_root() {
        assert_eq!(share_name(Path::new("/run/mio/net/a1b2")).unwrap(), "a1b2");
        assert!(share_name(Path::new("/run/mio/net")).is_err());
        assert!(share_name(Path::new("/run/mio/net/")).is_err());
        assert!(share_name(Path::new("/run/mio/net/../stick")).is_err());
        assert!(share_name(Path::new("/run/mio/net/a/b")).is_err());
        assert!(share_name(Path::new("/run/mio/net/..")).is_err());
        assert!(share_name(Path::new("/etc")).is_err());
    }

    #[test]
    fn an_unknown_op_is_left_to_others() {
        assert!(serve("update.stage", Value::Null).is_none());
    }
}
