use slint::Color;

use crate::Palette;

pub use mio_ui_state::theme::*;

pub fn palette(theme: Theme) -> Palette {
    let p = theme.tokens();
    let rgba = |v: u32| Color::from_argb_encoded(v.rotate_right(8));
    Palette {
        bg: rgba(p.bg),
        surface: rgba(p.surface),
        surface_2: rgba(p.surface_2),
        surface_3: rgba(p.surface_3),
        line: rgba(p.line),
        text: rgba(p.text),
        dim: rgba(p.dim),
        faint: rgba(p.faint),
        accent: rgba(p.accent),
        on_accent: rgba(p.on_accent),
        accent_soft: rgba(p.accent_soft),
        paper: rgba(p.paper),
        on_paper: rgba(p.on_paper),
        ok: rgba(p.ok),
        warn: rgba(p.warn),
        danger: rgba(p.danger),
        scrim: rgba(p.scrim),
        shadow: rgba(p.shadow),
        hero_fade: rgba(p.bg),
    }
}
