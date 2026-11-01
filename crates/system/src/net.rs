use std::fs;
use std::path::Path;

pub fn wired_up() -> bool {
    wired_up_in(Path::new("/sys/class/net"))
}

pub fn wired_present() -> bool {
    any_wired(Path::new("/sys/class/net"), false)
}

fn wired_up_in(root: &Path) -> bool {
    any_wired(root, true)
}

fn any_wired(root: &Path, need_link: bool) -> bool {
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    entries.filter_map(|e| e.ok()).any(|entry| {
        let dir = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let wired = fs::read_to_string(dir.join("type")).is_ok_and(|t| t.trim() == "1")
            && dir.join("device").exists()
            && !dir.join("wireless").exists()
            && !dir.join("phy80211").exists()
            && !name.starts_with("lo")
            && !name.starts_with("veth")
            && !name.starts_with("docker");
        wired
            && (!need_link
                || fs::read_to_string(dir.join("operstate")).is_ok_and(|s| s.trim() == "up"))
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
}
