use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

pub fn battery() -> Option<Battery> {
    battery_in(Path::new("/sys/class/power_supply"))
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
        let percent = fs::read_to_string(dir.join("capacity"))
            .ok()?
            .trim()
            .parse::<u8>()
            .ok()?
            .min(100);
        let status = fs::read_to_string(dir.join("status")).unwrap_or_default();
        Some(Battery {
            percent,
            charging: matches!(status.trim(), "Charging" | "Full"),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn supply(root: &Path, name: &str, kind: &str, capacity: &str, status: &str) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("type"), kind).unwrap();
        fs::write(dir.join("capacity"), capacity).unwrap();
        fs::write(dir.join("status"), status).unwrap();
    }

    #[test]
    fn reads_the_battery_and_skips_the_charger() {
        let root = std::env::temp_dir().join(format!("animeos-bat-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        supply(&root, "AC", "Mains", "1\n", "\n");
        assert_eq!(battery_in(&root), None);
        supply(&root, "BAT0", "Battery\n", "78\n", "Discharging\n");
        assert_eq!(
            battery_in(&root),
            Some(Battery {
                percent: 78,
                charging: false
            })
        );
        supply(&root, "BAT0", "Battery\n", "100\n", "Full\n");
        assert!(battery_in(&root).unwrap().charging);
        assert_eq!(battery_in(&root.join("missing")), None);
        fs::remove_dir_all(&root).ok();
    }
}
