use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
    pub flow: Option<Flow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flow {
    pub now: u64,
    pub full: u64,
    pub rate: u64,
}

pub fn battery() -> Option<Battery> {
    battery_in(Path::new("/sys/class/power_supply"))
}

fn read_u64(dir: &Path, name: &str) -> Option<u64> {
    fs::read_to_string(dir.join(name)).ok()?.trim().parse().ok()
}

fn flow_in(dir: &Path) -> Option<Flow> {
    let (now, full, rate) = match read_u64(dir, "energy_now") {
        Some(now) => (now, "energy_full", "power_now"),
        None => (read_u64(dir, "charge_now")?, "charge_full", "current_now"),
    };
    Some(Flow {
        now,
        full: read_u64(dir, full)?,
        rate: read_u64(dir, rate)?,
    })
}

fn battery_in(root: &Path) -> Option<Battery> {
    let mut dirs: Vec<_> = fs::read_dir(root)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    dirs.sort();
    dirs.into_iter().find_map(|dir| {
        let kind = fs::read_to_string(dir.join("type")).ok()?;
        if kind.trim() != "Battery" {
            return None;
        }
        let percent = read_u64(&dir, "capacity")?.min(100) as u8;
        let status = fs::read_to_string(dir.join("status")).unwrap_or_default();
        Some(Battery {
            percent,
            charging: matches!(status.trim(), "Charging" | "Full"),
            flow: flow_in(&dir),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn supply(root: &Path, name: &str, files: &[(&str, &str)]) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        for (file, value) in files {
            fs::write(dir.join(file), value).unwrap();
        }
    }

    #[test]
    fn reads_the_battery_and_skips_the_charger() {
        let root = std::env::temp_dir().join(format!("mio-bat-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        supply(&root, "AC", &[("type", "Mains"), ("capacity", "1\n")]);
        assert_eq!(battery_in(&root), None);
        supply(
            &root,
            "BAT0",
            &[
                ("type", "Battery\n"),
                ("capacity", "78\n"),
                ("status", "Discharging\n"),
            ],
        );
        assert_eq!(
            battery_in(&root),
            Some(Battery {
                percent: 78,
                charging: false,
                flow: None,
            })
        );
        supply(
            &root,
            "BAT0",
            &[
                ("capacity", "100\n"),
                ("status", "Full\n"),
                ("charge_now", "3000000\n"),
                ("charge_full", "4000000\n"),
                ("current_now", "1000000\n"),
            ],
        );
        let full = battery_in(&root).unwrap();
        assert!(full.charging);
        assert_eq!(
            full.flow,
            Some(Flow {
                now: 3_000_000,
                full: 4_000_000,
                rate: 1_000_000
            })
        );
        supply(
            &root,
            "BAT0",
            &[
                ("energy_now", "20000000\n"),
                ("energy_full", "50000000\n"),
                ("power_now", "8000000\n"),
            ],
        );
        assert_eq!(battery_in(&root).unwrap().flow.unwrap().now, 20_000_000);
        assert_eq!(battery_in(&root.join("missing")), None);
        fs::remove_dir_all(&root).ok();
    }
}
