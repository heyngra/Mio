use mio_store::Store;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    #[default]
    Dusk,
    Midnight,
    Amethyst,
    Sakura,
    Amoled,
    Daylight,
    Pastel,
}

impl Theme {
    pub const ALL: [Theme; 7] = [
        Theme::Dusk,
        Theme::Midnight,
        Theme::Amethyst,
        Theme::Sakura,
        Theme::Amoled,
        Theme::Daylight,
        Theme::Pastel,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Theme::Dusk => "Dusk",
            Theme::Midnight => "Midnight",
            Theme::Amethyst => "Amethyst",
            Theme::Sakura => "Sakura",
            Theme::Amoled => "AMOLED",
            Theme::Daylight => "Daylight",
            Theme::Pastel => "Pastel",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Theme::Dusk => "dusk",
            Theme::Midnight => "midnight",
            Theme::Amethyst => "amethyst",
            Theme::Sakura => "sakura",
            Theme::Amoled => "amoled",
            Theme::Daylight => "daylight",
            Theme::Pastel => "pastel",
        }
    }

    pub fn from_id(id: &str) -> Option<Theme> {
        Self::ALL.into_iter().find(|t| t.id() == id)
    }

    pub fn load(store: &dyn Store) -> Theme {
        store
            .setting("theme")
            .ok()
            .flatten()
            .and_then(|v| Theme::from_id(&v))
            .unwrap_or_default()
    }

    pub fn tokens(self) -> Tokens {
        match self {
            Theme::Dusk => Tokens {
                bg: 0x0e0f14ff,
                surface: 0x171920ff,
                surface_2: 0x1f222bff,
                surface_3: 0x2a2e39ff,
                line: 0xffffff14,
                text: 0xeceef4ff,
                dim: 0xa3a8b8ff,
                faint: 0x868b9dff,
                accent: 0x5ec4cfff,
                on_accent: 0x06282cff,
                accent_soft: 0x5ec4cf24,
                paper: 0xf1eee8ff,
                on_paper: 0x121318ff,
                ok: 0x5fd39aff,
                warn: 0xf3b950ff,
                danger: 0xff6b6bff,
                scrim: 0x05060ab8,
                shadow: 0x00000080,
            },
            Theme::Midnight => Tokens {
                bg: 0x04060bff,
                surface: 0x0b101cff,
                surface_2: 0x111828ff,
                surface_3: 0x1a2336ff,
                line: 0x9fc3ff14,
                text: 0xe6eefcff,
                dim: 0x93a3c0ff,
                faint: 0x5d6b86ff,
                accent: 0x4cc2ffff,
                on_accent: 0x001523ff,
                accent_soft: 0x4cc2ff24,
                paper: 0x4cc2ffff,
                on_paper: 0x001523ff,
                ok: 0x46d6a0ff,
                warn: 0xffbf5cff,
                danger: 0xff6d7aff,
                scrim: 0x000000c0,
                shadow: 0x000000a0,
            },
            Theme::Amethyst => Tokens {
                bg: 0x120d1bff,
                surface: 0x1b1427ff,
                surface_2: 0x241b34ff,
                surface_3: 0x312544ff,
                line: 0xe5d4ff14,
                text: 0xf0eafaff,
                dim: 0xb4a6ccff,
                faint: 0x786a90ff,
                accent: 0xb994ffff,
                on_accent: 0x1a0d33ff,
                accent_soft: 0xb994ff26,
                paper: 0xb994ffff,
                on_paper: 0x1a0d33ff,
                ok: 0x67d8a4ff,
                warn: 0xf5c060ff,
                danger: 0xff7488ff,
                scrim: 0x08050dbf,
                shadow: 0x00000090,
            },
            Theme::Sakura => Tokens {
                bg: 0x170e13ff,
                surface: 0x22151cff,
                surface_2: 0x2c1b25ff,
                surface_3: 0x3a2431ff,
                line: 0xffd6e714,
                text: 0xfbedf3ff,
                dim: 0xc9a7b8ff,
                faint: 0x8a6a7aff,
                accent: 0xff8fb8ff,
                on_accent: 0x33081aff,
                accent_soft: 0xff8fb826,
                paper: 0xff8fb8ff,
                on_paper: 0x33081aff,
                ok: 0x72d8a6ff,
                warn: 0xf7c067ff,
                danger: 0xff6f7fff,
                scrim: 0x0b0509bf,
                shadow: 0x00000090,
            },
            Theme::Amoled => Tokens {
                bg: 0x000000ff,
                surface: 0x0b0c0fff,
                surface_2: 0x131419ff,
                surface_3: 0x1f2129ff,
                line: 0xffffff14,
                text: 0xeceef4ff,
                dim: 0xa3a8b8ff,
                faint: 0x767b8cff,
                accent: 0x5ec4cfff,
                on_accent: 0x06282cff,
                accent_soft: 0x5ec4cf24,
                paper: 0xf1eee8ff,
                on_paper: 0x121318ff,
                ok: 0x5fd39aff,
                warn: 0xf3b950ff,
                danger: 0xff6b6bff,
                scrim: 0x000000c0,
                shadow: 0x000000a0,
            },
            Theme::Daylight => Tokens {
                bg: 0xf3f4f8ff,
                surface: 0xffffffff,
                surface_2: 0xeceef4ff,
                surface_3: 0xe1e4ecff,
                line: 0x0f172a14,
                text: 0x151821ff,
                dim: 0x565d70ff,
                faint: 0x8b91a3ff,
                accent: 0x3f5ff0ff,
                on_accent: 0xffffffff,
                accent_soft: 0x3f5ff01c,
                paper: 0x3f5ff0ff,
                on_paper: 0xffffffff,
                ok: 0x138a55ff,
                warn: 0xb7791fff,
                danger: 0xd63c4aff,
                scrim: 0x1018289e,
                shadow: 0x1018282e,
            },
            Theme::Pastel => Tokens {
                bg: 0xf7f3faff,
                surface: 0xfffdfdff,
                surface_2: 0xf0e9f5ff,
                surface_3: 0xe6dcefff,
                line: 0x4a2f6514,
                text: 0x2a2233ff,
                dim: 0x6d6079ff,
                faint: 0xa093adff,
                accent: 0x8f7cf0ff,
                on_accent: 0xffffffff,
                accent_soft: 0x8f7cf022,
                paper: 0x8f7cf0ff,
                on_paper: 0xffffffff,
                ok: 0x3aa77aff,
                warn: 0xc48a2aff,
                danger: 0xd9566aff,
                scrim: 0x2a22339e,
                shadow: 0x4a2f6526,
            },
        }
    }
}

pub struct Tokens {
    pub bg: u32,
    pub surface: u32,
    pub surface_2: u32,
    pub surface_3: u32,
    pub line: u32,
    pub text: u32,
    pub dim: u32,
    pub faint: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub accent_soft: u32,
    pub paper: u32,
    pub on_paper: u32,
    pub ok: u32,
    pub warn: u32,
    pub danger: u32,
    pub scrim: u32,
    pub shadow: u32,
}

pub fn auto_scale(width_px: i32, height_px: i32, width_mm: i32, height_mm: i32) -> f32 {
    if width_px <= 0 || height_px <= 0 {
        return 1.0;
    }
    let diagonal_px = f64::from(width_px).hypot(f64::from(height_px));
    let diagonal_mm = f64::from(width_mm.max(0)).hypot(f64::from(height_mm.max(0)));
    let mut scale = if diagonal_mm >= 50.0 {
        let ppi = diagonal_px / (diagonal_mm / 25.4);
        let inches = diagonal_mm / 25.4;
        if inches > 32.0 {
            (ppi / 132.0).max(1.5)
        } else {
            ppi / 132.0
        }
    } else {
        1.0
    };
    scale = (((scale + 0.01) * 4.0).floor() / 4.0).clamp(1.0, 3.0);
    (scale as f32).min(max_scale(height_px))
}

pub fn max_scale(height_px: i32) -> f32 {
    let max_for_height = (f64::from(height_px.max(0)) / 720.0 * 4.0).floor() / 4.0;
    max_for_height.max(1.0) as f32
}

pub fn load_scale_override(store: &dyn Store) -> Option<f32> {
    store
        .setting("interface_scale")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| (1.0..=3.0).contains(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_match_the_design_examples_and_edge_cases() {
        assert_eq!(auto_scale(1920, 1080, 294, 165), 1.25);
        assert_eq!(auto_scale(1366, 768, 344, 194), 1.0);
        assert_eq!(auto_scale(1920, 1080, 531, 299), 1.0);
        assert_eq!(auto_scale(3840, 2160, 344, 194), 2.0);
        assert_eq!(auto_scale(1920, 1080, 0, 0), 1.0);
        assert_eq!(auto_scale(3840, 2160, 1209, 680), 1.5);
        assert_eq!(auto_scale(1366, 768, 100, 56), 1.0);
    }

    #[test]
    fn every_theme_round_trips_its_id() {
        for t in Theme::ALL {
            assert_eq!(Theme::from_id(t.id()), Some(t));
        }
    }
}
