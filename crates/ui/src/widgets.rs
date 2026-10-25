use egui::{Align2, FontId, Response, Sense, Ui, vec2};

use crate::theme;

pub struct Row<'a> {
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub trailing: Option<&'a str>,
    pub progress: Option<f32>,
    pub marker: Option<egui::Color32>,
}

impl<'a> Row<'a> {
    pub fn new(title: &'a str) -> Self {
        Self { title, subtitle: None, trailing: None, progress: None, marker: None }
    }

    pub fn subtitle(mut self, text: &'a str) -> Self {
        self.subtitle = Some(text);
        self
    }

    pub fn trailing(mut self, text: &'a str) -> Self {
        self.trailing = Some(text);
        self
    }

    pub fn progress(mut self, fraction: f32) -> Self {
        self.progress = Some(fraction.clamp(0.0, 1.0));
        self
    }

    pub fn marker(mut self, color: egui::Color32) -> Self {
        self.marker = Some(color);
        self
    }
}

pub fn row(ui: &mut Ui, selected: bool, scroll_to: bool, row: Row) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), theme::ROW_HEIGHT), Sense::click());
    if !ui.is_rect_visible(rect) && !(selected && scroll_to) {
        return response;
    }
    let fill = if selected {
        theme::ROW_SELECTED
    } else if response.hovered() {
        theme::ROW_HOVER
    } else {
        theme::ROW
    };
    let painter = ui.painter();
    painter.rect_filled(rect.shrink2(vec2(0.0, 2.0)), 8.0, fill);
    let mut left = rect.left() + 16.0;
    if let Some(color) = row.marker {
        painter.circle_filled(egui::pos2(left + 5.0, rect.center().y), 5.0, color);
        left += 22.0;
    }
    let body = FontId::proportional(19.0);
    let small = FontId::proportional(14.5);
    let mut right = rect.right() - 16.0;
    if let Some(text) = row.trailing {
        let galley = painter.layout_no_wrap(text.to_owned(), small.clone(), theme::DIM);
        right -= galley.size().x;
        painter.galley(egui::pos2(right, rect.center().y - galley.size().y / 2.0), galley, theme::DIM);
        right -= 16.0;
    }
    let _ = right;
    match row.subtitle {
        Some(sub) => {
            painter.text(egui::pos2(left, rect.center().y - 10.0), Align2::LEFT_CENTER, row.title, body, theme::TEXT);
            painter.text(egui::pos2(left, rect.center().y + 12.0), Align2::LEFT_CENTER, sub, small, theme::DIM);
        }
        None => {
            painter.text(egui::pos2(left, rect.center().y), Align2::LEFT_CENTER, row.title, body, theme::TEXT);
        }
    }
    if let Some(fraction) = row.progress {
        let bar = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 8.0, rect.bottom() - 6.0),
            egui::pos2(rect.right() - 8.0, rect.bottom() - 3.0),
        );
        painter.rect_filled(bar, 2.0, egui::Color32::from_white_alpha(25));
        let mut done = bar;
        done.set_width(bar.width() * fraction);
        painter.rect_filled(done, 2.0, theme::ACCENT);
    }
    if selected && scroll_to {
        ui.scroll_to_rect(rect, None);
    }
    response
}

pub fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(egui::RichText::new(text).heading().color(theme::TEXT));
}

pub fn note(ui: &mut Ui, text: &str) {
    ui.label(egui::RichText::new(text).color(theme::DIM));
}
