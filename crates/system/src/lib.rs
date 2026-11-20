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

const DEVELOPER_UNITS: [&str; 2] = ["mio-logs.service", "mio-devd.service"];

pub fn developer_services(on: bool) {
    if !cfg!(target_os = "linux") {
        return;
    }
    if mio_helper::remote() {
        if let Err(e) = mio_helper::call::<_, ()>(privileged::DEVELOPER, &on) {
            eprintln!("mio: cannot switch the developer services: {e:#}");
        }
        return;
    }
    developer_services_here(on);
}

pub fn developer_services_here(on: bool) {
    let _ = std::process::Command::new("systemctl")
        .arg(if on { "start" } else { "stop" })
        .args(DEVELOPER_UNITS)
        .status();
}
