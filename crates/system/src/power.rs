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
        bail!("{} is only available on the Anime OS image", action.verb());
    }
    let status = Command::new("systemctl").arg(action.verb()).status()?;
    if !status.success() {
        bail!("systemctl {} failed: {status}", action.verb());
    }
    Ok(())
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
