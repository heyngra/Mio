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

pub fn watch_battery(on_change: impl Fn() + Send + 'static) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let socket = crate::netlink::Socket::open(libc::NETLINK_KOBJECT_UEVENT, 1)?;
        std::thread::Builder::new()
            .name("mio-battery".into())
            .spawn(move || {
                let mut buf = vec![0u8; 8192];
                while let Ok(event) = socket.recv_event(&mut buf) {
                    if event.is_none_or(|n| is_power_supply(&buf[..n])) {
                        on_change();
                    }
                }
            })?;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = on_change;
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn is_power_supply(buf: &[u8]) -> bool {
    buf.split(|&b| b == 0)
        .any(|line| line == b"SUBSYSTEM=power_supply")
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
    let batteries: Vec<_> = fs::read_dir(root)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter_map(|dir| {
            let kind = fs::read_to_string(dir.join("type")).ok()?;
            let scope = fs::read_to_string(dir.join("scope")).unwrap_or_default();
            if kind.trim() != "Battery"
                || scope.trim() == "Device"
                || read_u64(&dir, "present") == Some(0)
            {
                return None;
            }
            let percent = read_u64(&dir, "capacity")?.min(100) as u8;
            let status = fs::read_to_string(dir.join("status")).unwrap_or_default();
            Some((dir, percent, status))
        })
        .collect();
    let (dir, percent, status) = batteries.first()?;
    if batteries.len() == 1 {
        return Some(Battery {
            percent: *percent,
            charging: matches!(status.trim(), "Charging" | "Full"),
            flow: flow_in(dir),
        });
    }
    let flow = batteries.iter().try_fold(
        Flow {
            now: 0,
            full: 0,
            rate: 0,
        },
        |total, (dir, _, _)| {
            let flow = flow_in(dir)?;
            let energy = |value| -> Option<u64> {
                if read_u64(dir, "energy_now").is_some() {
                    return Some(value);
                }
                let voltage =
                    read_u64(dir, "voltage_min_design").or_else(|| read_u64(dir, "voltage_now"))?;
                u64::try_from(u128::from(value) * u128::from(voltage) / 1_000_000).ok()
            };
            Some(Flow {
                now: total.now.checked_add(energy(flow.now)?)?,
                full: total.full.checked_add(energy(flow.full)?)?,
                rate: total.rate.checked_add(energy(flow.rate)?)?,
            })
        },
    );
    let percent = flow.filter(|flow| flow.full != 0).map_or_else(
        || {
            batteries
                .iter()
                .map(|(_, percent, _)| usize::from(*percent))
                .sum::<usize>()
                / batteries.len()
        },
        |flow| ((u128::from(flow.now) * 100 / u128::from(flow.full)).min(100)) as usize,
    );
    let charging = batteries
        .iter()
        .any(|(_, _, status)| status.trim() == "Charging")
        || batteries
            .iter()
            .all(|(_, _, status)| status.trim() == "Full");
    Some(Battery {
        percent: percent as u8,
        charging,
        flow,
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

    #[test]
    fn aggregates_system_energy_and_excludes_peripherals() {
        let root = tempfile::tempdir().unwrap();
        supply(
            root.path(),
            "gamepad",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("capacity", "1"),
                ("status", "Discharging"),
            ],
        );
        supply(
            root.path(),
            "BAT0",
            &[
                ("type", "Battery"),
                ("capacity", "100"),
                ("status", "Full"),
                ("energy_now", "20"),
                ("energy_full", "20"),
                ("power_now", "0"),
            ],
        );
        supply(
            root.path(),
            "BAT1",
            &[
                ("type", "Battery"),
                ("capacity", "25"),
                ("status", "Discharging"),
                ("energy_now", "20"),
                ("energy_full", "80"),
                ("power_now", "8"),
            ],
        );
        let battery = battery_in(root.path()).unwrap();
        assert_eq!(battery.percent, 40);
        assert!(!battery.charging);
        assert_eq!(battery.flow.unwrap().rate, 8);
    }

    #[test]
    fn power_supply_uevents_are_matched() {
        assert!(is_power_supply(
            b"change@/devices/LNXSYSTM:00/power_supply/BAT0\0ACTION=change\0SUBSYSTEM=power_supply\0"
        ));
        assert!(is_power_supply(
            b"ACTION=change\0SUBSYSTEM=power_supply\0POWER_SUPPLY_NAME=AC\0"
        ));
        assert!(!is_power_supply(
            b"ACTION=change\0SUBSYSTEM=block\0DEVNAME=sda\0"
        ));
    }
}
