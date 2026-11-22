pub mod audio;
mod backlight;
mod battery;
pub mod bluetooth;
mod cancel;
mod clock;
#[cfg(target_os = "linux")]
mod dbus;
pub mod eap;
mod keyboard;
pub mod keys;
pub mod machine;
mod net;
#[cfg(target_os = "linux")]
mod netlink;
pub mod pad;
mod power;
pub mod privileged;
pub mod stick;
pub mod timezone;
pub mod wifi;

pub use backlight::Backlight;
pub use battery::{Battery, Flow, battery};
pub use cancel::{Cancel, Waiter};
pub use clock::{local_hm, millis_to_next_minute};
pub use keyboard::{LAYOUTS, Layout, current_layout, request_layout};
#[cfg(target_os = "linux")]
pub use net::RouteWatcher;
pub use net::{routed, wired_present, wired_up};
pub use power::{Inhibit, Inhibitor, Power, SleepLock, inhibit, power, watch_sleep};

pub use mio_store::devmode::Mode as DeveloperMode;

const DEVELOPER_UNITS: [&str; 2] = ["mio-logs.service", "mio-devd.service"];

pub fn developer_services(on: bool) -> DeveloperMode {
    if !cfg!(target_os = "linux") {
        return if on {
            DeveloperMode::On
        } else {
            DeveloperMode::Off
        };
    }
    if mio_helper::remote() {
        return mio_helper::call(privileged::DEVELOPER, &on).unwrap_or_else(|e| {
            eprintln!("mio: cannot switch developer mode: {e:#}");
            DeveloperMode::Off
        });
    }
    developer_services_here(on)
}

pub fn developer_at_start(wanted: bool) -> DeveloperMode {
    if !cfg!(target_os = "linux") {
        return if wanted {
            DeveloperMode::On
        } else {
            DeveloperMode::Off
        };
    }
    if mio_helper::remote() {
        return mio_helper::call(privileged::DEVELOPER_MODE, &()).unwrap_or_else(|e| {
            eprintln!("mio: cannot read developer mode: {e:#}");
            DeveloperMode::Off
        });
    }
    if wanted {
        developer_services_here(true)
    } else {
        DeveloperMode::Off
    }
}

fn developer_units(on: bool) {
    let _ = std::process::Command::new("systemctl")
        .arg(if on { "start" } else { "stop" })
        .args(DEVELOPER_UNITS)
        .status();
}

pub fn developer_services_here(on: bool) -> DeveloperMode {
    let mode = if on {
        DeveloperMode::On
    } else {
        DeveloperMode::Off
    };
    if let Err(e) = mio_store::devmode::set_mode_here(mode) {
        eprintln!("mio: cannot save developer mode: {e:#}");
    }
    developer_units(on);
    mode
}

pub(crate) fn developer_request_here(on: bool) -> anyhow::Result<DeveloperMode> {
    if on {
        return mio_store::devmode::arm_here();
    }
    let mode = mio_store::devmode::set_mode_here(DeveloperMode::Off);
    developer_units(false);
    for file in [mio_store::devmode::CODE, mio_store::devmode::PIN] {
        let _ = std::fs::remove_file(file);
    }
    mode
}
