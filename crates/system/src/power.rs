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

#[cfg(target_os = "linux")]
pub fn watch_resume(on_resume: impl Fn() + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("mio-resume".into())
        .spawn(move || {
            if let Err(e) = resumes(&on_resume) {
                eprintln!("mio: cannot watch for resume: {e}");
            }
        });
    if let Err(e) = spawned {
        eprintln!("mio: cannot start the resume watcher: {e}");
    }
}

#[cfg(target_os = "linux")]
fn resumes(on_resume: &dyn Fn()) -> zbus::Result<()> {
    let conn = zbus::blocking::Connection::system()?;
    let logind = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )?;
    for message in logind.receive_signal("PrepareForSleep")? {
        if !message.body().deserialize::<bool>()? {
            on_resume();
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn watch_resume(_on_resume: impl Fn() + Send + 'static) {}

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
