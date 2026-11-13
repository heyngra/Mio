use std::ops::ControlFlow;

use i_slint_backend_testing::{AccessibleRole, ElementRoot};
use serde_json::{Value, json};
use slint::ComponentHandle;

use super::App;

fn round(v: f32) -> f32 {
    v.round()
}

impl App {
    pub(super) fn ui_tree(&self) -> Value {
        let Some(ui) = self.ui() else {
            return json!({ "elements": [] });
        };
        let window = ui.window();
        let scale = window.scale_factor();
        let size = window.size();
        let (sw, sh) = (size.width as f32, size.height as f32);
        let mut elements = Vec::new();
        ui.root_element().visit_descendants(|e| {
            let label = e
                .accessible_label()
                .map(|s| s.to_string())
                .filter(|s| !s.trim().is_empty());
            let role = e.accessible_role().filter(|r| *r != AccessibleRole::None);
            let kind = e.type_name().map(|t| t.to_string());
            let is = |base: &str| {
                kind.as_deref() == Some(base)
                    || e.bases().is_some_and(|mut b| b.any(|t| t.as_str() == base))
            };
            let tap = is("TouchArea");
            let input = is("TextInput");
            if label.is_none() && role.is_none() && !tap && !input || e.computed_opacity() <= 0.01 {
                return ControlFlow::<()>::Continue(());
            }
            let (p, s) = (e.absolute_position(), e.size());
            let (x, y, w, h) = (p.x * scale, p.y * scale, s.width * scale, s.height * scale);
            if w < 1.0 || h < 1.0 || x + w <= 0.0 || y + h <= 0.0 || x >= sw || y >= sh {
                return ControlFlow::Continue(());
            }
            let mut element = json!({
                "label": label,
                "role": role.map(|r| format!("{r:?}").to_lowercase()),
                "type": kind,
                "id": e.id().map(|t| t.to_string()),
                "x": round(x),
                "y": round(y),
                "w": round(w),
                "h": round(h),
            });
            if tap {
                element["tap"] = true.into();
            }
            if input {
                element["input"] = true.into();
            }
            elements.push(element);
            ControlFlow::Continue(())
        });
        json!({
            "width": size.width,
            "height": size.height,
            "scale": scale,
            "elements": elements,
        })
    }
}
