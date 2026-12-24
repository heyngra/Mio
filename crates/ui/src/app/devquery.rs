use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use super::App;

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

    #[cfg(not(feature = "dev-tree"))]
    fn ui_tree(&self) -> Value {
        json!({ "error": "tree is not built in" })
    }

    fn display_hz_now(&self) -> Option<f64> {
        Some(f64::from_bits(self.live.display_hz.load(Ordering::Acquire))).filter(|v| !v.is_nan())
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
        let playing = self.live.playing.as_ref().map(|p| {
            let st = &self.live.state;
            json!({
                "title": p.title,
                "stream": p.stream,
                "position": self.player.position(),
                "duration": st.duration,
                "paused": st.paused,
                "in_background": self.parked(),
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
            "save_failed": self.store.last_error().is_some(),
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
            "pause" | "resume" | "toggle" if self.live.playing.is_none() => {
                return json!({ "error": "nothing is playing" });
            }
            "pause" => self.player.set_pause(true),
            "resume" | "toggle" if self.parked() => self.resume_paused(),
            "resume" => self.player.set_pause(false),
            "toggle" => {
                let paused = self.live.state.paused;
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
        let dir = self.store.data_dir();
        let snapshots = match (&self.stick, &dir) {
            (Some(stick), _) if self.data == crate::settings::DataState::Stick => {
                Some(stick.mount.join("mio").join("dev-snapshots"))
            }
            (_, Some(dir)) => dir.parent().map(|p| p.join("dev-snapshots")),
            _ => None,
        };
        json!({
            "dir": dir,
            "snapshots": snapshots,
            "data": format!("{:?}", self.data),
        })
    }
}
