use std::process::Command;

use anyhow::{Result, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    let status = Command::new("systemctl").arg(action.verb()).status()?;
    if !status.success() {
        bail!("systemctl {} failed: {status}", action.verb());
    }
    Ok(())
}

pub struct SleepLock {
    #[cfg(target_os = "linux")]
    _fd: Option<zbus::zvariant::OwnedFd>,
}

#[cfg(target_os = "linux")]
pub fn watch_sleep(
    on_sleep: impl Fn(SleepLock) + Send + 'static,
    on_resume: impl Fn() + Send + 'static,
) {
    let spawned = std::thread::Builder::new()
        .name("mio-sleep".into())
        .spawn(move || {
            if let Err(e) = sleeps(&on_sleep, &on_resume) {
                eprintln!("mio: cannot watch for sleep: {e}");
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
    let mut held = delay_lock(&logind);
    for message in signals {
        if message.body().deserialize::<bool>()? {
            on_sleep(SleepLock { _fd: held.take() });
        } else {
            on_resume();
            if held.is_none() {
                held = delay_lock(&logind);
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn delay_lock(logind: &zbus::blocking::Proxy) -> Option<zbus::zvariant::OwnedFd> {
    logind
        .call("Inhibit", &("sleep", "Mio", "Saving the playback position", "delay"))
        .inspect_err(|e| eprintln!("mio: cannot delay sleep: {e}"))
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
