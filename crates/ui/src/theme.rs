use egui::{Color32, FontFamily, FontId, TextStyle};

pub const BG: Color32 = Color32::from_rgb(18, 18, 24);
pub const ROW: Color32 = Color32::from_rgb(28, 28, 38);
pub const ROW_HOVER: Color32 = Color32::from_rgb(40, 40, 54);
pub const ROW_SELECTED: Color32 = Color32::from_rgb(52, 84, 160);
pub const TEXT: Color32 = Color32::from_rgb(235, 235, 245);
pub const DIM: Color32 = Color32::from_rgb(150, 150, 170);
pub const ACCENT: Color32 = Color32::from_rgb(110, 160, 255);
pub const WARN: Color32 = Color32::from_rgb(240, 180, 70);
pub const DONE: Color32 = Color32::from_rgb(90, 180, 120);

pub const ROW_HEIGHT: f32 = 54.0;

pub fn apply(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = Color32::from_rgb(30, 30, 40);
    visuals.selection.bg_fill = ROW_SELECTED;
    ctx.set_visuals(visuals);
    ctx.global_style_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::new(30.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(19.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(19.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(16.0, FontFamily::Monospace)),
            (TextStyle::Small, FontId::new(15.0, FontFamily::Proportional)),
        ]
        .into();
        style.spacing.interact_size.y = 44.0;
        style.spacing.button_padding = egui::vec2(16.0, 8.0);
        style.spacing.item_spacing = egui::vec2(12.0, 10.0);
        style.spacing.scroll.bar_width = 10.0;
    });
}
