use anyhow::{Context, Result, ensure};

pub mod audio;
mod backlight;
mod battery;
pub mod bluetooth;
mod cancel;
mod clock;
#[cfg(target_os = "linux")]
mod dbus;
pub mod eap;
mod gpu;
mod keyboard;
pub mod keys;
pub mod machine;
mod net;
#[cfg(target_os = "linux")]
mod netlink;
pub mod pad;
mod panel;
pub mod partitions;
mod power;
pub mod pppoe;
pub mod privileged;
#[cfg(any(target_os = "linux", test))]
mod rfkill;
pub mod stick;
pub mod timezone;
mod touchpad;
pub mod wifi;

pub use backlight::Backlight;
pub use battery::{Battery, Flow, battery, watch_battery};
pub use cancel::{Cancel, Waiter};
pub use clock::{local_hm, millis_to_next_minute};
pub use gpu::{GpuBoost, boost_gpu};
pub use keyboard::{LAYOUTS, Layout, current_layout, request_layout};
#[cfg(target_os = "linux")]
pub use net::RouteWatcher;
pub use net::{ppp_up, routed, wired_iface, wired_present, wired_up};
pub use panel::oled_panel;
pub use power::{Inhibit, Inhibitor, Power, SleepLock, inhibit, power, watch_sleep};
pub use touchpad::set_natural_scroll;

pub use mio_store::devmode::Mode as DeveloperMode;

const DEVELOPER_UNITS: [&str; 2] = ["mio-logs.service", "mio-devd.service"];

pub fn developer_services(on: bool) -> DeveloperMode {
    developer_mode_or(try_developer_services(on), on)
}

pub fn try_developer_services(on: bool) -> Result<DeveloperMode> {
    if !cfg!(target_os = "linux") {
        return Ok(if on {
            DeveloperMode::On
        } else {
            DeveloperMode::Off
        });
    }
    if mio_helper::remote() {
        return mio_helper::call(privileged::DEVELOPER, &on);
    }
    try_developer_services_here(on)
}

pub fn developer_at_start(wanted: bool) -> DeveloperMode {
    developer_mode_or(try_developer_at_start(wanted), true)
}

pub fn try_developer_at_start(wanted: bool) -> Result<DeveloperMode> {
    if !cfg!(target_os = "linux") {
        return Ok(if wanted {
            DeveloperMode::On
        } else {
            DeveloperMode::Off
        });
    }
    if mio_helper::remote() {
        return mio_helper::call(privileged::DEVELOPER_MODE, &());
    }
    if wanted {
        try_developer_services_here(true)
    } else {
        Ok(DeveloperMode::Off)
    }
}

fn developer_units(on: bool) -> Result<()> {
    let action = if on { "start" } else { "stop" };
    let status = std::process::Command::new("systemctl")
        .arg(action)
        .args(DEVELOPER_UNITS)
        .status()
        .with_context(|| format!("could not run systemctl {action} for developer mode"))?;
    ensure!(
        status.success(),
        "systemctl {action} for developer mode failed: {status}"
    );
    Ok(())
}

pub fn developer_services_here(on: bool) -> DeveloperMode {
    developer_mode_or(try_developer_services_here(on), on)
}

fn developer_mode_or(result: Result<DeveloperMode>, on: bool) -> DeveloperMode {
    result.unwrap_or_else(|e| {
        eprintln!("mio: developer mode: {e:#}");
        if on {
            DeveloperMode::Off
        } else {
            DeveloperMode::On
        }
    })
}

fn try_developer_services_here(on: bool) -> Result<DeveloperMode> {
    change_developer_services(
        on,
        |mode| mio_store::devmode::set_mode_here(mode).context("could not save developer mode"),
        developer_units,
        clear_developer_pairing,
    )
}

fn change_developer_services(
    on: bool,
    mut save: impl FnMut(DeveloperMode) -> Result<DeveloperMode>,
    units: impl FnOnce(bool) -> Result<()>,
    clear: impl FnOnce() -> Result<()>,
) -> Result<DeveloperMode> {
    if on {
        let mode = save(DeveloperMode::On)?;
        if let Err(err) = units(true) {
            let _ = save(DeveloperMode::Off);
            return Err(err);
        }
        return Ok(mode);
    }
    let mode = save(DeveloperMode::Off);
    let stopped = units(false);
    let cleared = clear();
    stopped?;
    cleared?;
    mode
}

fn clear_developer_pairing() -> Result<()> {
    let files = [mio_store::devmode::CODE, mio_store::devmode::PIN];
    let [code, pin] = files.map(|file| match std::fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("could not remove {file}")),
    });
    code.and(pin)
}

pub(crate) fn developer_request_here(on: bool) -> Result<DeveloperMode> {
    if on {
        mio_store::devmode::arm_here()
    } else {
        try_developer_services_here(false)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn developer_service_errors_do_not_report_success() {
        let started = Cell::new(false);
        assert!(
            change_developer_services(
                true,
                |_| anyhow::bail!("cannot save"),
                |_| {
                    started.set(true);
                    Ok(())
                },
                || Ok(()),
            )
            .is_err()
        );
        assert!(!started.get());

        let mut saved = Vec::new();
        let error = change_developer_services(
            true,
            |mode| {
                saved.push(mode);
                Ok(mode)
            },
            |_| anyhow::bail!("cannot start"),
            || Ok(()),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "cannot start");
        assert_eq!(saved, [DeveloperMode::On, DeveloperMode::Off]);

        let stopped = Cell::new(false);
        let cleared = Cell::new(false);
        let error = change_developer_services(
            false,
            |_| anyhow::bail!("cannot save"),
            |on| {
                assert!(!on);
                stopped.set(true);
                anyhow::bail!("cannot stop")
            },
            || {
                cleared.set(true);
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "cannot stop");
        assert!(stopped.get() && cleared.get());
    }
}
