use std::ops::ControlFlow;
use std::sync::atomic::Ordering;

use i_slint_backend_testing::{AccessibleRole, ElementRoot};
use serde_json::{Value, json};
use slint::ComponentHandle;

use super::App;

fn round(v: f32) -> f32 {
    v.round()
}

impl App {
    pub(super) fn dev_query(&self, what: &str) -> Value {
        match what {
            "tree" => self.ui_tree(),
            "state" => self.ui_state(),
            "perf" => json!({
                "ui_passes": self.counters.ui_passes.load(Ordering::Relaxed),
                "video_draws": self.counters.video_draws.load(Ordering::Relaxed),
                "display_hz": self.display_hz_now(),
            }),
            "ping" => json!({ "ok": true }),
            _ => json!({ "error": format!("unknown query {what}") }),
        }
    }

    fn display_hz_now(&self) -> Option<f64> {
        Some(f64::from_bits(self.display_hz.load(Ordering::Acquire))).filter(|v| !v.is_nan())
    }

    fn ui_tree(&self) -> Value {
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
            if label.is_none() && role.is_none() || e.computed_opacity() <= 0.01 {
                return ControlFlow::<()>::Continue(());
            }
            let (p, s) = (e.absolute_position(), e.size());
            let (x, y, w, h) = (p.x * scale, p.y * scale, s.width * scale, s.height * scale);
            if w < 1.0 || h < 1.0 || x + w <= 0.0 || y + h <= 0.0 || x >= sw || y >= sh {
                return ControlFlow::Continue(());
            }
            elements.push(json!({
                "label": label,
                "role": role.map(|r| format!("{r:?}").to_lowercase()),
                "type": e.type_name().map(|t| t.to_string()),
                "id": e.id().map(|t| t.to_string()),
                "x": round(x),
                "y": round(y),
                "w": round(w),
                "h": round(h),
            }));
            ControlFlow::Continue(())
        });
        json!({
            "width": size.width,
            "height": size.height,
            "scale": scale,
            "elements": elements,
        })
    }

    fn ui_state(&self) -> Value {
        let modal = self.overlays.modal().map(|m| {
            json!({
                "title": m.title,
                "body": m.body,
                "primary": m.primary.0,
                "secondary": m.secondary.as_ref().map(|s| s.0.clone()),
                "focus": self.overlays.modal_focus,
            })
        });
        let playing = self.playing.as_ref().map(|p| {
            let st = self.shared.lock().unwrap();
            json!({
                "title": p.title,
                "stream": p.stream,
                "position": self.player.position(),
                "duration": st.duration,
                "paused": st.paused,
                "buffering": st.buffering,
                "error": st.error,
                "audio_id": st.audio_id,
                "sub_id": st.sub_id,
                "hwdec": self.player.hwdec_current(),
            })
        });
        json!({
            "pid": std::process::id(),
            "screen": format!("{:?}", self.screen),
            "modal": modal,
            "playing": playing,
            "data": format!("{:?}", self.data),
            "developer": self.developer,
            "scale": self.scale.effective(),
            "display_hz": self.display_hz_now(),
            "save_failed": self.save_failed,
        })
    }
}
