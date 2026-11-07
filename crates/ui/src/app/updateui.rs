use std::time::Duration;

use mio_system::Power;
use mio_update::remote::{PORT, Remote, Request, State as RemoteState, Status};
use mio_update::{Progress, Step, Trial};
use slint::{Timer, TimerMode};

use super::{App, post, with_app};
use crate::overlays::{Kind, Modal, Toast};
use crate::screen::Action;
use crate::settings::DataState;

const ASK: &str = "update";
const PROGRESS: &str = "update-progress";
const REJECTED: &str = "update-rejected";
const ASK_FOR: Duration = Duration::from_secs(60);
const GOOD_AFTER: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct Updates {
    remote: Option<Remote>,
    status: Status,
    request: Option<Request>,
    timer: Timer,
    trial_timer: Timer,
    percent: Option<u8>,
    hidden: bool,
}

fn overall(p: Progress) -> u8 {
    let part = p.done as f64 / p.total.max(1) as f64;
    let (from, span) = match p.step {
        Step::Kernel => (0.0, 5.0),
        Step::Root => (5.0, 80.0),
        Step::Verify => (85.0, 15.0),
    };
    (from + span * part).round().clamp(0.0, 100.0) as u8
}

fn mib(bytes: u64) -> u64 {
    bytes.div_ceil(1 << 20)
}

impl App {
    pub(super) fn check_boot(&mut self) {
        if !cfg!(target_os = "linux") {
            return;
        }
        std::thread::spawn(|| match mio_update::check_boot() {
            Ok(Trial::Running) => post(App::trial_started),
            Ok(Trial::FellBack) => match mio_update::forget_failed_trial() {
                Ok(()) => post(|app| {
                    app.push_toast(
                        Toast::new(Kind::Warn, "rotate-ccw", "The update did not start")
                            .body("Back on the previous version"),
                    )
                }),
                Err(e) => eprintln!("mio: cannot clear the failed update: {e:#}"),
            },
            Ok(Trial::None | Trial::Rejected) => {}
            Err(e) => eprintln!("mio: cannot check the boot slot: {e:#}"),
        });
    }

    fn trial_started(&mut self) {
        self.updates
            .trial_timer
            .start(TimerMode::SingleShot, GOOD_AFTER, || {
                with_app(App::trial_passed);
            });
    }

    fn trial_passed(&mut self) {
        if self.data == DataState::Failed {
            eprintln!("mio: the saved data did not open, so this update is not kept");
            std::thread::spawn(|| match mio_update::reject_trial() {
                Ok(()) => post(App::trial_rejected),
                Err(e) => eprintln!("mio: cannot give up this update: {e:#}"),
            });
            return;
        }
        std::thread::spawn(|| match mio_update::mark_good() {
            Ok(()) => eprintln!("mio: this update is kept"),
            Err(e) => eprintln!("mio: cannot keep this update: {e:#}"),
        });
    }

    fn trial_rejected(&mut self) {
        self.overlays.push_modal(
            Modal::new(
                Kind::Warn,
                "rotate-ccw",
                "This update cannot open the saved data",
                "Later",
                None,
            )
            .secondary("Restart", Some(Action::Power(Power::Reboot)))
            .secondary_icon("rotate-ccw")
            .body("Restart to go back to the previous version")
            .key(REJECTED),
        );
        self.sync_overlays();
    }

    pub(super) fn update_listener(&mut self, on: bool) {
        if !on {
            if self.updates.request.take().is_some() {
                self.overlays.close_modal(ASK);
                self.sync_overlays();
            }
            self.updates.remote = None;
            return;
        }
        if self.updates.remote.is_some() {
            return;
        }
        let ip = if cfg!(target_os = "linux") {
            [0, 0, 0, 0]
        } else {
            [127, 0, 0, 1]
        };
        match Remote::start_on(ip.into(), PORT, |request| {
            post(move |app| app.update_requested(request))
        }) {
            Ok(remote) => {
                self.updates.status = remote.status();
                self.updates.remote = Some(remote);
            }
            Err(e) => eprintln!("mio: cannot listen for updates on port {PORT}: {e:#}"),
        }
    }

    fn update_status(&self, state: RemoteState) {
        self.updates.status.set(state);
    }

    fn update_requested(&mut self, request: Request) {
        let m = &request.manifest;
        let body = format!(
            "From {}\nMio {} · {} MiB\nCode {}",
            request.from,
            m.version,
            mib(m.root.size + m.vmlinuz.size + m.initrd.size),
            request.code
        );
        self.overlays.push_modal(
            Modal::new(
                Kind::Info,
                "download",
                "Install update?",
                "Cancel",
                Some(Action::DeclineUpdate),
            )
            .secondary("Install and restart", Some(Action::InstallUpdate))
            .secondary_icon("download")
            .body(body)
            .key(ASK),
        );
        self.updates.request = Some(request);
        self.updates
            .timer
            .start(TimerMode::SingleShot, ASK_FOR, || {
                with_app(App::update_expired);
            });
        self.sync_overlays();
    }

    fn update_expired(&mut self) {
        if self.updates.request.take().is_some() {
            self.overlays.close_modal(ASK);
            self.update_status(RemoteState::Expired);
            self.sync_overlays();
        }
    }

    pub(super) fn decline_update(&mut self) {
        self.updates.timer.stop();
        if self.updates.request.take().is_some() {
            self.update_status(RemoteState::Declined);
        }
    }

    pub(super) fn install_update(&mut self) {
        self.updates.timer.stop();
        let Some(request) = self.updates.request.take() else {
            return;
        };
        let status = self.updates.status.clone();
        status.set(RemoteState::Installing(0));
        self.save_before_power();
        let mount = (self.data == DataState::Stick)
            .then(|| self.stick.as_ref().map(|s| s.mount.clone()))
            .flatten();
        self.updates.hidden = false;
        self.update_progress(0);
        std::thread::spawn(move || {
            let result = mount
                .map_or(Ok(()), |m| mio_update::backup_data(&m))
                .and_then(|()| {
                    let mut last = 0;
                    mio_update::install_on_stick(&request.url, &mut |p| {
                        let pct = overall(p);
                        if pct != last {
                            last = pct;
                            status.set(RemoteState::Installing(pct));
                            post(move |app| app.update_progress(pct));
                        }
                    })
                });
            post(move |app| app.update_finished(result.map(|_| ()).map_err(|e| format!("{e:#}"))));
        });
    }

    fn update_progress(&mut self, pct: u8) {
        let step = pct / 5;
        if self.updates.hidden
            || self
                .updates
                .percent
                .is_some_and(|p| p / 5 == step && pct != 0)
        {
            self.updates.percent = Some(pct);
            return;
        }
        self.updates.percent = Some(pct);
        let focus = self.overlays.modal_focus;
        self.overlays.close_modal(PROGRESS);
        self.overlays.push_modal(
            Modal::new(
                Kind::Info,
                "loader-circle",
                "Installing update",
                "Hide",
                Some(Action::HideUpdateProgress),
            )
            .body(format!("{pct}%"))
            .key(PROGRESS),
        );
        self.overlays.modal_focus = focus;
        self.sync_overlays();
    }

    pub(super) fn hide_update_progress(&mut self) {
        self.updates.hidden = true;
    }

    fn update_finished(&mut self, result: Result<(), String>) {
        self.updates.percent = None;
        self.overlays.close_modal(PROGRESS);
        match result {
            Ok(()) => {
                self.update_status(RemoteState::Restarting);
                self.overlays.push_modal(
                    Modal::new(
                        Kind::Ok,
                        "rotate-cw",
                        "Restarting",
                        "Restart now",
                        Some(Action::Power(Power::Reboot)),
                    )
                    .key(PROGRESS),
                );
                self.sync_overlays();
                self.updates
                    .timer
                    .start(TimerMode::SingleShot, Duration::from_secs(2), || {
                        with_app(|app| app.handle(Action::Power(Power::Reboot)));
                    });
            }
            Err(e) => {
                eprintln!("mio: the update failed: {e}");
                self.update_status(RemoteState::Failed(e.clone()));
                self.push_toast(
                    Toast::new(Kind::Danger, "triangle-alert", "Update failed").body(e),
                );
            }
        }
    }
}

impl App {
    pub(super) fn dev_update(&mut self, url: &str) -> serde_json::Value {
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return serde_json::json!({ "error": "the url must be http or https" });
        }
        if self.updates.status.get().busy() || self.updates.request.is_some() {
            return serde_json::json!({ "error": "another update is waiting or running" });
        }
        self.updates.status.set(RemoteState::Waiting);
        let url = url.to_owned();
        std::thread::spawn(move || match mio_update::fetch_manifest(&url) {
            Ok(manifest) => post(move |app| {
                app.updates.request = Some(Request {
                    url,
                    code: String::new(),
                    from: "developer mode".into(),
                    manifest,
                });
                app.install_update();
            }),
            Err(e) => {
                let e = format!("{e:#}");
                post(move |app| app.update_status(RemoteState::Failed(e)));
            }
        });
        serde_json::json!({ "ok": true })
    }

    pub(super) fn dev_update_status(&self) -> serde_json::Value {
        serde_json::from_str(&self.updates.status.get().json()).unwrap_or_default()
    }
}
