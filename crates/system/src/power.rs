use std::process::Command;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Power {
    Off,
    Reboot,
    Suspend,
}

impl Power {
    fn verb(self) -> &'static str {
        match self {
            Power::Off => "poweroff",
            Power::Reboot => "reboot",
            Power::Suspend => "suspend",
        }
    }
}

pub fn power(action: Power) -> Result<()> {
    if !cfg!(target_os = "linux") {
        bail!("{} is only available on the Mio image", action.verb());
    }
    if mio_helper::remote() {
        return mio_helper::call(crate::privileged::POWER, &action);
    }
    power_here(action)
}

pub fn power_here(action: Power) -> Result<()> {
    let status = Command::new("systemctl").arg(action.verb()).status()?;
    if !status.success() {
        bail!("systemctl {} failed: {status}", action.verb());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Inhibit {
    KeepAwake,
    SleepDelay,
    Update,
}

impl Inhibit {
    fn spec(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Inhibit::KeepAwake => ("idle:handle-lid-switch", "Mio", "Keep awake", "block"),
            Inhibit::SleepDelay => ("sleep", "Mio", "Saving the playback position", "delay"),
            Inhibit::Update => (
                "shutdown:sleep:idle:handle-power-key:handle-suspend-key:handle-hibernate-key:handle-lid-switch",
                "Mio",
                "Writing the update",
                "block",
            ),
        }
    }
}

pub struct Inhibitor {
    #[cfg(target_os = "linux")]
    _fd: Option<zbus::zvariant::OwnedFd>,
    #[cfg(target_os = "linux")]
    _remote: Option<mio_helper::Held>,
}

pub fn inhibit(kind: Inhibit) -> Result<Inhibitor> {
    #[cfg(target_os = "linux")]
    if mio_helper::remote() {
        let held = mio_helper::Held::take(crate::privileged::INHIBIT, &kind)?;
        return Ok(Inhibitor {
            _fd: None,
            _remote: Some(held),
        });
    }
    inhibit_here(kind)
}

#[cfg(target_os = "linux")]
pub fn inhibit_here(kind: Inhibit) -> Result<Inhibitor> {
    let conn = zbus::blocking::Connection::system()?;
    let logind = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )?;
    let fd: zbus::zvariant::OwnedFd = logind.call("Inhibit", &kind.spec())?;
    Ok(Inhibitor {
        _fd: Some(fd),
        _remote: None,
    })
}

#[cfg(not(target_os = "linux"))]
pub fn inhibit_here(kind: Inhibit) -> Result<Inhibitor> {
    bail!("{} is only available on the Mio image", kind.spec().2)
}

pub struct SleepLock {
    _held: Option<Inhibitor>,
}

#[cfg(target_os = "linux")]
pub fn watch_sleep(
    on_sleep: impl Fn(SleepLock) + Send + 'static,
    on_resume: impl Fn() + Send + 'static,
) {
    let spawned = std::thread::Builder::new()
        .name("mio-sleep".into())
        .spawn(move || {
            let mut backoff = std::time::Duration::from_secs(1);
            loop {
                let started = std::time::Instant::now();
                if let Err(e) = sleeps(&on_sleep, &on_resume) {
                    eprintln!("mio: cannot watch for sleep: {e}");
                }
                if started.elapsed() > std::time::Duration::from_secs(30) {
                    backoff = std::time::Duration::from_secs(1);
                }
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(std::time::Duration::from_secs(30));
            }
        });
    if let Err(e) = spawned {
        eprintln!("mio: cannot start the sleep watcher: {e}");
    }
}

#[cfg(target_os = "linux")]
fn sleeps(on_sleep: &dyn Fn(SleepLock), on_resume: &dyn Fn()) -> zbus::Result<()> {
    let conn = zbus::blocking::Connection::system()?;
    let logind = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )?;
    let signals = logind.receive_signal("PrepareForSleep")?;
    let mut held = delay_lock();
    for message in signals {
        if message.body().deserialize::<bool>()? {
            on_sleep(SleepLock { _held: held.take() });
        } else {
            on_resume();
            if held.is_none() {
                held = delay_lock();
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn delay_lock() -> Option<Inhibitor> {
    inhibit(Inhibit::SleepDelay)
        .inspect_err(|e| eprintln!("mio: cannot delay sleep: {e:#}"))
        .ok()
}

#[cfg(not(target_os = "linux"))]
pub fn watch_sleep(
    _on_sleep: impl Fn(SleepLock) + Send + 'static,
    _on_resume: impl Fn() + Send + 'static,
) {
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbs_match_systemctl() {
        assert_eq!(Power::Off.verb(), "poweroff");
        assert_eq!(Power::Reboot.verb(), "reboot");
        assert_eq!(Power::Suspend.verb(), "suspend");
    }
}
