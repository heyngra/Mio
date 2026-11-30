use std::net::IpAddr;
use std::path::Path;

use super::kernel::{Kernel, classify, escape};
use super::{Failure, Share};

pub const DEFAULT_PORT: u16 = 445;

pub fn split(folder: &str) -> (String, String) {
    let parts: Vec<&str> = folder
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect();
    match parts.split_first() {
        Some((share, rest)) => (share.to_string(), rest.join("/")),
        None => (String::new(), String::new()),
    }
}

pub fn login(user: &str) -> (Option<&str>, &str) {
    match user.split_once(['\\', '/']) {
        Some((domain, name)) if !domain.is_empty() => (Some(domain), name),
        _ => (None, user),
    }
}

pub fn source(host: &str, folder: &str) -> String {
    let (share, _) = split(folder);
    format!("//{host}/{share}")
}

pub fn options(share: &Share, ip: IpAddr) -> String {
    let (name, prefix) = split(&share.folder);
    let mut options = vec![
        format!("ip={ip}"),
        format!("unc=\\\\{}\\{}", escape(&share.host), escape(&name)),
        format!("port={}", share.port),
    ];
    if !prefix.is_empty() {
        options.push(format!("prefixpath={}", escape(&prefix)));
    }
    let user = share.user.trim();
    if user.is_empty() {
        options.push("sec=none".into());
    } else {
        let (domain, name) = login(user);
        options.push(format!("username={}", escape(name)));
        if let Some(domain) = domain {
            options.push(format!("domain={}", escape(domain)));
        }
        options.push(format!("password={}", escape(share.password())));
    }
    options.extend(
        ["soft", "echo_interval=10", "actimeo=30", "noperm"]
            .iter()
            .map(|s| s.to_string()),
    );
    options.join(",")
}

pub fn mount<K: Kernel>(kernel: &K, share: &Share, dir: &Path) -> Result<(), Failure> {
    if split(&share.folder).0.is_empty() {
        return Err(Failure::FolderNotFound);
    }
    let ip = kernel.reach(&share.host, share.port)?;
    kernel
        .mount(
            &source(&share.host, &share.folder),
            dir,
            "cifs",
            &options(share, ip),
        )
        .map_err(|error| classify(&error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::Protocol;
    use crate::net::tests::{FakeKernel, share};

    #[test]
    fn the_folder_is_a_share_name_and_a_path_inside_it() {
        assert_eq!(split("Anime"), ("Anime".into(), String::new()));
        assert_eq!(
            split("\\Anime\\TV/Frieren/"),
            ("Anime".into(), "TV/Frieren".into())
        );
        assert_eq!(split(" "), (" ".into(), String::new()));
        assert_eq!(split("//"), (String::new(), String::new()));
    }

    #[test]
    fn options_carry_the_login_or_ask_for_a_guest_session() {
        let ip: IpAddr = "192.168.1.20".parse().unwrap();
        let s = share(Protocol::Smb, "WORK\\heyn", "a,b", "Anime/TV");
        assert_eq!(source(&s.host, &s.folder), "//nas.local/Anime");
        assert_eq!(
            options(&s, ip),
            "ip=192.168.1.20,unc=\\\\nas.local\\Anime,port=445,prefixpath=TV,username=heyn,domain=WORK,password=a,,b,soft,echo_interval=10,actimeo=30,noperm"
        );
        let guest = options(&share(Protocol::Smb, " ", "ignored", "Anime"), ip);
        assert!(guest.contains(",sec=none,"), "{guest}");
        assert!(!guest.contains("password"), "{guest}");
    }

    #[test]
    fn mounting_reaches_the_server_first_and_maps_errors() {
        let dir = Path::new("/run/mio/net/n1");
        let kernel = FakeKernel::reaching("10.0.0.2").errno(2);
        let s = share(Protocol::Smb, "u", "p", "Nope");
        assert_eq!(mount(&&kernel, &s, dir), Err(Failure::FolderNotFound));
        let mounted = &kernel.mounts.borrow()[0];
        assert_eq!(mounted.fstype, "cifs");
        assert_eq!(mounted.source, "//nas.local/Nope");
        assert!(mounted.data.starts_with("ip=10.0.0.2,"));

        let unreachable = FakeKernel::default();
        unreachable
            .reach
            .borrow_mut()
            .push_back(Err(Failure::NoAnswer));
        assert_eq!(mount(&&unreachable, &s, dir), Err(Failure::NoAnswer));
        assert!(unreachable.mounts.borrow().is_empty());

        let no_share = share(Protocol::Smb, "u", "p", "/");
        assert_eq!(
            mount(&&kernel, &no_share, dir),
            Err(Failure::FolderNotFound)
        );
    }
}
