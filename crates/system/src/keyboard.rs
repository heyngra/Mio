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
        code: "al",
        name: "Albanian",
    },
    Layout {
        code: "et",
        name: "Amharic",
    },
    Layout {
        code: "ara",
        name: "Arabic",
    },
    Layout {
        code: "eg",
        name: "Arabic (Egypt)",
    },
    Layout {
        code: "iq",
        name: "Arabic (Iraq)",
    },
    Layout {
        code: "ma",
        name: "Arabic (Morocco)",
    },
    Layout {
        code: "sy",
        name: "Arabic (Syria)",
    },
    Layout {
        code: "am",
        name: "Armenian",
    },
    Layout {
        code: "az",
        name: "Azerbaijani",
    },
    Layout {
        code: "ml",
        name: "Bambara",
    },
    Layout {
        code: "bd",
        name: "Bangla",
    },
    Layout {
        code: "by",
        name: "Belarusian",
    },
    Layout {
        code: "be",
        name: "Belgian",
    },
    Layout {
        code: "dz",
        name: "Berber (Algeria, Latin)",
    },
    Layout {
        code: "ba",
        name: "Bosnian",
    },
    Layout {
        code: "brai",
        name: "Braille",
    },
    Layout {
        code: "bg",
        name: "Bulgarian",
    },
    Layout {
        code: "mm",
        name: "Burmese",
    },
    Layout {
        code: "cn",
        name: "Chinese",
    },
    Layout {
        code: "hr",
        name: "Croatian",
    },
    Layout {
        code: "cz",
        name: "Czech",
    },
    Layout {
        code: "dk",
        name: "Danish",
    },
    Layout {
        code: "af",
        name: "Dari",
    },
    Layout {
        code: "mv",
        name: "Dhivehi",
    },
    Layout {
        code: "nl",
        name: "Dutch",
    },
    Layout {
        code: "bt",
        name: "Dzongkha",
    },
    Layout {
        code: "au",
        name: "English (Australia)",
    },
    Layout {
        code: "cm",
        name: "English (Cameroon)",
    },
    Layout {
        code: "gh",
        name: "English (Ghana)",
    },
    Layout {
        code: "nz",
        name: "English (New Zealand)",
    },
    Layout {
        code: "ng",
        name: "English (Nigeria)",
    },
    Layout {
        code: "za",
        name: "English (South Africa)",
    },
    Layout {
        code: "gb",
        name: "English (UK)",
    },
    Layout {
        code: "us",
        name: "English (US)",
    },
    Layout {
        code: "epo",
        name: "Esperanto",
    },
    Layout {
        code: "ee",
        name: "Estonian",
    },
    Layout {
        code: "fo",
        name: "Faroese",
    },
    Layout {
        code: "ph",
        name: "Filipino",
    },
    Layout {
        code: "fi",
        name: "Finnish",
    },
    Layout {
        code: "fr",
        name: "French",
    },
    Layout {
        code: "ca",
        name: "French (Canada)",
    },
    Layout {
        code: "cd",
        name: "French (Democratic Republic of the Congo)",
    },
    Layout {
        code: "tg",
        name: "French (Togo)",
    },
    Layout {
        code: "ge",
        name: "Georgian",
    },
    Layout {
        code: "de",
        name: "German",
    },
    Layout {
        code: "at",
        name: "German (Austria)",
    },
    Layout {
        code: "ch",
        name: "German (Switzerland)",
    },
    Layout {
        code: "gr",
        name: "Greek",
    },
    Layout {
        code: "il",
        name: "Hebrew",
    },
    Layout {
        code: "hu",
        name: "Hungarian",
    },
    Layout {
        code: "is",
        name: "Icelandic",
    },
    Layout {
        code: "in",
        name: "Indian",
    },
    Layout {
        code: "id",
        name: "Indonesian (Latin)",
    },
    Layout {
        code: "ie",
        name: "Irish",
    },
    Layout {
        code: "it",
        name: "Italian",
    },
    Layout {
        code: "jp",
        name: "Japanese",
    },
    Layout {
        code: "kz",
        name: "Kazakh",
    },
    Layout {
        code: "kh",
        name: "Khmer (Cambodia)",
    },
    Layout {
        code: "kr",
        name: "Korean",
    },
    Layout {
        code: "kg",
        name: "Kyrgyz",
    },
    Layout {
        code: "la",
        name: "Lao",
    },
    Layout {
        code: "lv",
        name: "Latvian",
    },
    Layout {
        code: "lt",
        name: "Lithuanian",
    },
    Layout {
        code: "mk",
        name: "Macedonian",
    },
    Layout {
        code: "my",
        name: "Malay (Jawi, Arabic Keyboard)",
    },
    Layout {
        code: "mt",
        name: "Maltese",
    },
    Layout {
        code: "md",
        name: "Moldavian",
    },
    Layout {
        code: "mn",
        name: "Mongolian",
    },
    Layout {
        code: "me",
        name: "Montenegrin",
    },
    Layout {
        code: "gn",
        name: "N'Ko (AZERTY)",
    },
    Layout {
        code: "np",
        name: "Nepali",
    },
    Layout {
        code: "no",
        name: "Norwegian",
    },
    Layout {
        code: "ir",
        name: "Persian",
    },
    Layout {
        code: "pl",
        name: "Polish",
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
        code: "ro",
        name: "Romanian",
    },
    Layout {
        code: "ru",
        name: "Russian",
    },
    Layout {
        code: "rs",
        name: "Serbian",
    },
    Layout {
        code: "lk",
        name: "Sinhala (phonetic)",
    },
    Layout {
        code: "sk",
        name: "Slovak",
    },
    Layout {
        code: "si",
        name: "Slovenian",
    },
    Layout {
        code: "es",
        name: "Spanish",
    },
    Layout {
        code: "latam",
        name: "Spanish (Latin American)",
    },
    Layout {
        code: "ke",
        name: "Swahili (Kenya)",
    },
    Layout {
        code: "tz",
        name: "Swahili (Tanzania)",
    },
    Layout {
        code: "se",
        name: "Swedish",
    },
    Layout {
        code: "tw",
        name: "Taiwanese",
    },
    Layout {
        code: "tj",
        name: "Tajik",
    },
    Layout {
        code: "th",
        name: "Thai",
    },
    Layout {
        code: "bw",
        name: "Tswana",
    },
    Layout {
        code: "tm",
        name: "Turkmen",
    },
    Layout {
        code: "tr",
        name: "Turkish",
    },
    Layout {
        code: "ua",
        name: "Ukrainian",
    },
    Layout {
        code: "pk",
        name: "Urdu (Pakistan)",
    },
    Layout {
        code: "uz",
        name: "Uzbek",
    },
    Layout {
        code: "vn",
        name: "Vietnamese",
    },
    Layout {
        code: "sn",
        name: "Wolof",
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
        let parent = unsafe { libc::getppid() };
        let is_cage = std::fs::read_to_string(format!("/proc/{parent}/comm"))
            .is_ok_and(|c| c.trim() == "cage");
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
