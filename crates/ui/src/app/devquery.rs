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
            let kind = e.type_name().map(|t| t.to_string());
            let is = |base: &str| {
                kind.as_deref() == Some(base)
                    || e.bases().is_some_and(|mut b| b.any(|t| t.as_str() == base))
            };
            let tap = is("TouchArea");
            let input = is("TextInput");
            if label.is_none() && role.is_none() && !tap && !input
                || e.computed_opacity() <= 0.01
            {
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
            "ui_passes": self.counters.ui_passes.load(Ordering::Relaxed),
        })
    }
}

impl App {
    pub(super) fn dev_player(&mut self, arg: &Value) -> Value {
        let cmd = arg["cmd"].as_str().unwrap_or("");
        match cmd {
            "play" => {
                let Some(path) = arg["path"].as_str().filter(|p| !p.is_empty()) else {
                    return json!({ "error": "play needs a path or URL" });
                };
                self.start(std::path::PathBuf::from(path), None);
            }
            "pause" | "resume" | "toggle" if self.playing.is_none() => {
                return json!({ "error": "nothing is playing" });
            }
            "pause" => self.player.set_pause(true),
            "resume" => self.player.set_pause(false),
            "toggle" => {
                let paused = self.shared.lock().unwrap().paused;
                self.player.set_pause(!paused);
            }
            "seek" => {
                if let Some(to) = arg["to"].as_f64() {
                    self.player.seek_absolute(to);
                } else if let Some(by) = arg["by"].as_f64() {
                    self.player.seek_relative(by);
                } else {
                    return json!({ "error": "seek needs to or by (seconds)" });
                }
            }
            "audio" => self.player.set_audio_track(arg["id"].as_i64()),
            "sub" => self.player.set_sub_track(arg["id"].as_i64()),
            _ => {
                return json!({
                    "error": "cmd must be play, pause, resume, toggle, seek, audio or sub"
                });
            }
        }
        json!({ "ok": true })
    }

    pub(super) fn dev_profile(&self) -> Value {
        let snapshots = match (&self.stick, &self.profile) {
            (Some(stick), _) if self.data == crate::settings::DataState::Stick => {
                Some(stick.mount.join("mio").join("dev-snapshots"))
            }
            (_, Some(dir)) => dir.parent().map(|p| p.join("dev-snapshots")),
            _ => None,
        };
        json!({
            "dir": self.profile,
            "snapshots": snapshots,
            "data": format!("{:?}", self.data),
        })
    }
}
