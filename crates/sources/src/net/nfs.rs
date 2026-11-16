use std::net::IpAddr;
use std::path::Path;

use super::kernel::{Kernel, classify, libc_errno};
use super::{Failure, Share};

pub const DEFAULT_PORT: u16 = 2049;

const VERSIONS: [&str; 4] = [
    "vers=4.2",
    "vers=4.1",
    "vers=4.0,clientaddr=0.0.0.0",
    "vers=3",
];

pub fn export(folder: &str) -> String {
    let path = folder.trim().trim_matches('/');
    format!("/{path}")
}

pub fn source(ip: IpAddr, folder: &str) -> String {
    match ip {
        IpAddr::V4(ip) => format!("{ip}:{}", export(folder)),
        IpAddr::V6(ip) => format!("[{ip}]:{}", export(folder)),
    }
}

pub fn options(share: &Share, ip: IpAddr, version: &str) -> String {
    let mut options = vec![
        version.to_string(),
        format!("addr={ip}"),
        format!("port={}", share.port),
        "proto=tcp".into(),
        "soft".into(),
        "timeo=100".into(),
        "retrans=2".into(),
    ];
    if version == "vers=3" {
        options.extend([
            "nolock".to_string(),
            format!("mountaddr={ip}"),
            "mountproto=tcp".into(),
        ]);
    }
    options.join(",")
}

fn other_version(error: &std::io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(
            libc_errno::EPROTONOSUPPORT
                | libc_errno::EOPNOTSUPP
                | libc_errno::ENOTSUPP
                | libc_errno::EINVAL
                | libc_errno::ENODEV
                | libc_errno::EPROTO
        )
    )
}

pub fn mount<K: Kernel>(kernel: &K, share: &Share, dir: &Path) -> Result<(), Failure> {
    let ip = kernel.reach(&share.host, share.port)?;
    let source = source(ip, &share.folder);
    for version in VERSIONS {
        let fstype = if version == "vers=3" { "nfs" } else { "nfs4" };
        match kernel.mount(&source, dir, fstype, &options(share, ip, version)) {
            Ok(()) => return Ok(()),
            Err(error) if other_version(&error) => {}
            Err(error) => {
                return Err(match classify(&error) {
                    Failure::WrongLogin => Failure::Denied,
                    failure => failure,
                });
            }
        }
    }
    Err(Failure::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::Protocol;
    use crate::net::tests::{FakeKernel, share};

    #[test]
    fn exports_are_absolute_paths_on_the_resolved_address() {
        assert_eq!(export(""), "/");
        assert_eq!(export(" srv/anime/ "), "/srv/anime");
        assert_eq!(source("10.0.0.2".parse().unwrap(), "/srv"), "10.0.0.2:/srv");
        assert_eq!(source("fe80::1".parse().unwrap(), "srv"), "[fe80::1]:/srv");
    }

    #[test]
    fn newer_versions_are_tried_first_and_v3_skips_locking() {
        let dir = Path::new("/run/mio/net/n1");
        let kernel = FakeKernel::reaching("10.0.0.2")
            .errno(93)
            .errno(93)
            .errno(22);
        let s = share(Protocol::Nfs, "", "", "/srv/anime");
        assert_eq!(mount(&&kernel, &s, dir), Ok(()));
        let mounts = kernel.mounts.borrow();
        let tried: Vec<(&str, &str)> = mounts
            .iter()
            .map(|m| (m.fstype.as_str(), m.data.split(',').next().unwrap()))
            .collect();
        assert_eq!(
            tried,
            [
                ("nfs4", "vers=4.2"),
                ("nfs4", "vers=4.1"),
                ("nfs4", "vers=4.0"),
                ("nfs", "vers=3")
            ]
        );
        assert_eq!(
            mounts[3].data,
            "vers=3,addr=10.0.0.2,port=2049,proto=tcp,soft,timeo=100,retrans=2,nolock,mountaddr=10.0.0.2,mountproto=tcp"
        );
        assert_eq!(mounts[0].source, "10.0.0.2:/srv/anime");
    }

    #[test]
    fn a_refused_export_stops_at_the_first_answer() {
        let dir = Path::new("/run/mio/net/n1");
        let s = share(Protocol::Nfs, "", "", "/srv");
        let denied = FakeKernel::reaching("10.0.0.2").errno(13);
        assert_eq!(mount(&&denied, &s, dir), Err(Failure::Denied));
        let missing = FakeKernel::reaching("10.0.0.2").errno(2);
        assert_eq!(mount(&&missing, &s, dir), Err(Failure::FolderNotFound));
        assert_eq!(missing.mounts.borrow().len(), 1);
        let old = FakeKernel::reaching("10.0.0.2")
            .errno(93)
            .errno(93)
            .errno(93)
            .errno(93);
        assert_eq!(mount(&&old, &s, dir), Err(Failure::Unsupported));
    }
}
