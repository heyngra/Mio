use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub code: &'static str,
    pub name: &'static str,
}

pub const LAYOUTS: &[Layout] = &[
    Layout {
        code: "us",
        name: "English (US)",
    },
    Layout {
        code: "gb",
        name: "English (UK)",
    },
    Layout {
        code: "de",
        name: "German",
    },
    Layout {
        code: "fr",
        name: "French",
    },
    Layout {
        code: "es",
        name: "Spanish",
    },
    Layout {
        code: "it",
        name: "Italian",
    },
    Layout {
        code: "pt",
        name: "Portuguese",
    },
    Layout {
        code: "br",
        name: "Portuguese (Brazil)",
    },
    Layout {
        code: "pl",
        name: "Polish",
    },
    Layout {
        code: "cz",
        name: "Czech",
    },
    Layout {
        code: "se",
        name: "Swedish",
    },
    Layout {
        code: "no",
        name: "Norwegian",
    },
    Layout {
        code: "dk",
        name: "Danish",
    },
    Layout {
        code: "fi",
        name: "Finnish",
    },
    Layout {
        code: "ru",
        name: "Russian",
    },
    Layout {
        code: "ua",
        name: "Ukrainian",
    },
    Layout {
        code: "tr",
        name: "Turkish",
    },
    Layout {
        code: "jp",
        name: "Japanese",
    },
    Layout {
        code: "kr",
        name: "Korean",
    },
];

pub const LAYOUT_FILE: &str = "/run/mio/xkb-layout";

pub fn current_layout() -> String {
    fs::read_to_string(LAYOUT_FILE)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|v| !v.is_empty())
        .or_else(|| {
            std::env::var("XKB_DEFAULT_LAYOUT")
                .ok()
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_else(|| "us".into())
}

pub fn request_layout(code: &str) -> Result<()> {
    request_layout_at(Path::new(LAYOUT_FILE), code)?;
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        // SAFETY: getppid has no preconditions.
        let parent = unsafe { libc::getppid() };
        // Only our cage fork reloads the layout on SIGUSR1; it would kill a shell or cargo.
        let is_cage = std::fs::read_to_string(format!("/proc/{parent}/comm"))
            .is_ok_and(|c| c.trim() == "cage");
        // SAFETY: kill only sends a signal to the process that started us.
        if is_cage && unsafe { libc::kill(parent, libc::SIGUSR1) } != 0 {
            anyhow::bail!(
                "could not reach the compositor: {}",
                std::io::Error::last_os_error()
            );
        }
    }
    Ok(())
}

fn request_layout_at(file: &Path, code: &str) -> Result<()> {
    anyhow::ensure!(
        LAYOUTS.iter().any(|l| l.code == code),
        "unknown keyboard layout {code:?}"
    );
    if let Some(dir) = file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    fs::write(file, code).with_context(|| format!("writing {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_layouts_are_accepted() {
        let file = std::env::temp_dir().join(format!("mio-xkb-{}", std::process::id()));
        request_layout_at(&file, "de").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "de");
        assert!(request_layout_at(&file, "../../etc").is_err());
        assert!(request_layout_at(&file, "").is_err());
        fs::remove_file(&file).ok();
    }

    #[test]
    fn layout_codes_are_unique() {
        for (i, a) in LAYOUTS.iter().enumerate() {
            assert!(
                LAYOUTS[i + 1..].iter().all(|b| b.code != a.code),
                "{} twice",
                a.code
            );
        }
    }
}
