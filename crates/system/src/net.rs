use std::fs;
use std::path::Path;

pub fn wired_up() -> bool {
    wired_up_in(Path::new("/sys/class/net"))
}

pub fn wired_present() -> bool {
    any_wired(Path::new("/sys/class/net"), false)
}

pub fn wired_iface() -> Option<String> {
    wired_iface_in(Path::new("/sys/class/net"))
}

pub fn ppp_up() -> bool {
    ppp_up_in(Path::new("/sys/class/net"))
}

fn ppp_up_in(root: &Path) -> bool {
    let dir = root.join(crate::pppoe::IFACE);
    if !dir.exists() {
        return false;
    }
    #[cfg(target_os = "linux")]
    if ipv4_of(crate::pppoe::IFACE).is_some() {
        return true;
    }
    fs::read_to_string(dir.join("operstate")).is_ok_and(|s| s.trim() == "up")
}

fn wired_up_in(root: &Path) -> bool {
    any_wired(root, true)
}

fn is_wired_entry(dir: &Path, name: &str) -> bool {
    fs::read_to_string(dir.join("type")).is_ok_and(|t| t.trim() == "1")
        && dir.join("device").exists()
        && !dir.join("wireless").exists()
        && !dir.join("phy80211").exists()
        && !name.starts_with("lo")
        && !name.starts_with("veth")
        && !name.starts_with("docker")
}

fn wired_iface_in(root: &Path) -> Option<String> {
    let entries = fs::read_dir(root).ok()?;
    let mut up = Vec::new();
    let mut down = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let dir = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_wired_entry(&dir, &name) {
            continue;
        }
        if fs::read_to_string(dir.join("operstate")).is_ok_and(|s| s.trim() == "up") {
            up.push(name);
        } else {
            down.push(name);
        }
    }
    up.sort();
    down.sort();
    up.into_iter().chain(down).next()
}

fn any_wired(root: &Path, need_link: bool) -> bool {
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    entries.filter_map(|e| e.ok()).any(|entry| {
        let dir = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        is_wired_entry(&dir, &name)
            && (!need_link
                || fs::read_to_string(dir.join("operstate")).is_ok_and(|s| s.trim() == "up"))
    })
}

#[cfg(target_os = "linux")]
pub struct RouteWatcher(crate::netlink::Socket);

#[cfg(target_os = "linux")]
impl RouteWatcher {
    const GROUPS: u32 = 0x1 | 0x40 | 0x400;

    pub fn open() -> std::io::Result<Self> {
        crate::netlink::Socket::open(libc::NETLINK_ROUTE, Self::GROUPS).map(Self)
    }

    pub fn wait(&self) -> std::io::Result<()> {
        let mut buf = [0u8; 4096];
        match self.0.recv(&mut buf) {
            Err(e) if e.raw_os_error() == Some(libc::ENOBUFS) => Ok(()),
            other => other.map(|_| ()),
        }
    }
}

#[cfg(target_os = "linux")]
pub fn ipv4_of(iface: &str) -> Option<std::net::Ipv4Addr> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return None;
    }
    let mut found = None;
    let mut at = list;
    while let Some(entry) = unsafe { at.as_ref() } {
        at = entry.ifa_next;
        let addr = entry.ifa_addr;
        if addr.is_null() || i32::from(unsafe { (*addr).sa_family }) != libc::AF_INET {
            continue;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(entry.ifa_name) };
        if name.to_bytes() != iface.as_bytes() {
            continue;
        }
        let v4 = unsafe { &*(addr as *const libc::sockaddr_in) };
        found = Some(std::net::Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr)));
        break;
    }
    unsafe { libc::freeifaddrs(list) };
    found
}

pub fn routed() -> bool {
    fs::read_to_string("/proc/net/route").is_ok_and(|t| default_v4(&t))
        || fs::read_to_string("/proc/net/ipv6_route").is_ok_and(|t| default_v6(&t))
}

fn default_v4(table: &str) -> bool {
    table.lines().skip(1).any(|line| {
        let f: Vec<&str> = line.split_whitespace().collect();
        f.len() > 3
            && f[1] == "00000000"
            && u32::from_str_radix(f[3], 16).is_ok_and(|flags| flags & 1 != 0)
    })
}

fn default_v6(table: &str) -> bool {
    table.lines().any(|line| {
        let f: Vec<&str> = line.split_whitespace().collect();
        f.len() > 9
            && f[0].bytes().all(|b| b == b'0')
            && f[1] == "00"
            && f[9] != "lo"
            && u32::from_str_radix(f[8], 16).is_ok_and(|flags| flags & 1 != 0 && flags & 0x200 == 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nic(root: &Path, name: &str, kind: &str, state: &str, wireless: bool) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("type"), kind).unwrap();
        fs::write(dir.join("operstate"), state).unwrap();
        fs::create_dir_all(dir.join("device")).unwrap();
        if wireless {
            fs::create_dir_all(dir.join("phy80211")).unwrap();
        }
    }

    #[test]
    fn only_an_up_ethernet_link_counts() {
        let root = std::env::temp_dir().join(format!("mio-net-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        nic(&root, "lo", "772\n", "unknown\n", false);
        nic(&root, "wlan0", "1\n", "up\n", true);
        assert!(!wired_up_in(&root));
        assert!(
            !any_wired(&root, false),
            "wifi and the loopback are no port"
        );
        nic(&root, "enp0s31f6", "1\n", "down\n", false);
        assert!(!wired_up_in(&root));
        assert!(
            any_wired(&root, false),
            "a port with no cable is still a port"
        );
        nic(&root, "enp0s31f6", "1\n", "up\n", false);
        assert!(wired_up_in(&root));
        assert!(!wired_up_in(&root.join("missing")));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_default_route_means_routed() {
        let lan = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
                   wlan0\t0001A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\n";
        assert!(!default_v4(lan));
        let both = format!("{lan}wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\n");
        assert!(default_v4(&both));
        let zero = "00000000000000000000000000000000 00";
        let unreachable = format!(
            "{zero} {zero} 00000000000000000000000000000000 ffffffff 00000001 00000000 00200200 lo\n"
        );
        assert!(!default_v6(&unreachable));
        let v6 = format!(
            "{zero} {zero} fe800000000000000000000000000001 00000400 00000001 00000000 00000003 wlan0\n"
        );
        assert!(default_v6(&v6));
    }
}
