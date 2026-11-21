use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Machine {
    pub model: Option<String>,
    pub processor: Option<String>,
    pub memory: Option<u64>,
    pub graphics: Option<String>,
}

pub fn machine() -> Machine {
    let read = |path: &str| fs::read_to_string(path).unwrap_or_default();
    let pci_ids = ["/usr/share/misc/pci.ids", "/usr/share/hwdata/pci.ids"]
        .iter()
        .find_map(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();
    Machine {
        model: model_in(Path::new("/sys/class/dmi/id")),
        processor: processor(&read("/proc/cpuinfo")),
        memory: memory(&read("/proc/meminfo")),
        graphics: graphics_in(Path::new("/sys/class/drm"), &pci_ids),
    }
}

fn useful(text: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = text.to_ascii_lowercase();
    let filler = [
        "o.e.m.",
        "default string",
        "not specified",
        "system product name",
        "system manufacturer",
        "to be filled",
    ];
    (!text.is_empty() && !filler.iter().any(|f| lower.contains(f))).then_some(text)
}

fn model_in(dmi: &Path) -> Option<String> {
    let field = |name: &str| useful(&fs::read_to_string(dmi.join(name)).unwrap_or_default());
    let product = field("product_name").or_else(|| field("product_version"));
    match (field("sys_vendor"), product) {
        (Some(vendor), Some(product)) if product.starts_with(&vendor) => Some(product),
        (Some(vendor), Some(product)) => Some(format!("{vendor} {product}")),
        (vendor, product) => product.or(vendor),
    }
}

fn processor(cpuinfo: &str) -> Option<String> {
    cpuinfo
        .lines()
        .find_map(|l| l.strip_prefix("model name")?.split_once(':'))
        .and_then(|(_, name)| useful(name))
}

fn memory(meminfo: &str) -> Option<u64> {
    meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))
        .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
        .map(|kb| kb * 1024)
}

fn graphics_in(drm: &Path, pci_ids: &str) -> Option<String> {
    let mut cards: Vec<_> = fs::read_dir(drm)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("card") && !n.contains('-'))
        })
        .collect();
    cards.sort();
    cards.iter().find_map(|card| {
        let uevent = fs::read_to_string(card.join("device/uevent")).ok()?;
        let id = uevent.lines().find_map(|l| l.strip_prefix("PCI_ID="))?;
        let (vendor, device) = id.split_once(':')?;
        Some(pci_name(
            pci_ids,
            &vendor.to_ascii_lowercase(),
            &device.to_ascii_lowercase(),
        ))
    })
}

fn pci_name(pci_ids: &str, vendor: &str, device: &str) -> String {
    let mut vendor_name = None;
    for line in pci_ids.lines() {
        if let Some(name) = line.strip_prefix(vendor).and_then(|r| r.strip_prefix("  ")) {
            vendor_name = Some(name.trim());
            continue;
        }
        if vendor_name.is_none() {
            continue;
        }
        if !line.starts_with('\t') {
            break;
        }
        if let Some(name) = line
            .strip_prefix('\t')
            .and_then(|r| r.strip_prefix(device))
            .and_then(|r| r.strip_prefix("  "))
        {
            let short = name
                .rsplit_once('[')
                .map_or(name, |(_, b)| b.trim_end_matches(']'));
            return format!("{} {}", short_vendor(vendor, vendor_name), short.trim());
        }
    }
    format!("{} graphics", short_vendor(vendor, vendor_name))
}

fn short_vendor(id: &str, name: Option<&str>) -> String {
    match id {
        "8086" => "Intel".into(),
        "1002" => "AMD".into(),
        "10de" => "NVIDIA".into(),
        _ => name.unwrap_or(id).to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub free: u64,
    pub total: u64,
    pub used: u64,
}

#[cfg(target_os = "linux")]
pub fn space(path: &Path) -> Option<Space> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let block = s.f_frsize as u64;
    Some(Space {
        free: s.f_bavail as u64 * block,
        total: s.f_blocks as u64 * block,
        used: (s.f_blocks as u64).saturating_sub(s.f_bfree as u64) * block,
    })
}

#[cfg(not(target_os = "linux"))]
pub fn space(_path: &Path) -> Option<Space> {
    None
}

pub fn dir_size(dir: &Path, prefix: &str) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(prefix))
        })
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path(), ""),
            Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("mio-machine-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_model_joins_vendor_and_product_and_skips_filler() {
        let dmi = temp("dmi");
        fs::write(dmi.join("sys_vendor"), "LENOVO\n").unwrap();
        fs::write(dmi.join("product_name"), "To Be Filled By O.E.M.\n").unwrap();
        fs::write(dmi.join("product_version"), "ThinkPad  T14 Gen 2\n").unwrap();
        assert_eq!(model_in(&dmi).as_deref(), Some("LENOVO ThinkPad T14 Gen 2"));
        fs::write(dmi.join("sys_vendor"), "Dell Inc.\n").unwrap();
        fs::write(dmi.join("product_name"), "Dell Inc. XPS 13\n").unwrap();
        assert_eq!(model_in(&dmi).as_deref(), Some("Dell Inc. XPS 13"));
        fs::remove_dir_all(&dmi).ok();
        assert_eq!(model_in(&dmi), None);
    }

    #[test]
    fn processor_and_memory_come_from_proc() {
        let cpu = "processor\t: 0\nmodel name\t: Intel(R) Core(TM) i5-1135G7 @ 2.40GHz\n";
        assert_eq!(
            processor(cpu).as_deref(),
            Some("Intel(R) Core(TM) i5-1135G7 @ 2.40GHz")
        );
        assert_eq!(processor("flags : fpu"), None);
        assert_eq!(
            memory("MemTotal:       16131072 kB\nMemFree: 1 kB\n"),
            Some(16_131_072 * 1024)
        );
        assert_eq!(memory(""), None);
    }

    #[test]
    fn graphics_are_named_from_the_pci_id() {
        let ids = "8086  Intel Corporation\n\t46a6  Alder Lake-P GT2 [Iris Xe Graphics]\n\t9a49  TigerLake-LP GT2 [Iris Xe Graphics]\n10de  NVIDIA Corporation\n";
        assert_eq!(pci_name(ids, "8086", "46a6"), "Intel Iris Xe Graphics");
        assert_eq!(pci_name(ids, "8086", "ffff"), "Intel graphics");
        assert_eq!(pci_name("", "1af4", "1050"), "1af4 graphics");
        let drm = temp("drm");
        fs::create_dir_all(drm.join("card0/device")).unwrap();
        fs::create_dir_all(drm.join("card0-eDP-1")).unwrap();
        fs::write(
            drm.join("card0/device/uevent"),
            "DRIVER=i915\nPCI_ID=8086:46A6\n",
        )
        .unwrap();
        assert_eq!(
            graphics_in(&drm, ids).as_deref(),
            Some("Intel Iris Xe Graphics")
        );
        fs::remove_dir_all(&drm).ok();
    }

    #[test]
    fn sizes_add_up_files_with_the_prefix() {
        let dir = temp("size");
        fs::create_dir_all(dir.join("cache")).unwrap();
        fs::write(dir.join("cache/al-a1"), [0u8; 100]).unwrap();
        fs::write(dir.join("cache/torrent-x"), [0u8; 30]).unwrap();
        fs::write(dir.join("store.bin"), [0u8; 7]).unwrap();
        assert_eq!(dir_size(&dir, ""), 137);
        assert_eq!(dir_size(&dir.join("cache"), "al-"), 100);
        fs::remove_dir_all(&dir).ok();
    }
}
