use std::path::PathBuf;
use std::time::Duration;

use mio_system::Power;
use mio_update::remote::{Request, State as RemoteState, Status};
use mio_update::{Progress, Slots, Step, Trial};
use slint::{Timer, TimerMode};

use super::{App, post, with_app};
use crate::overlays::{Kind, Modal, Toast};
use crate::screen::Action;
use crate::settings::DataState;
use crate::updates::Boot;

const ASK: &str = "update";
const PROGRESS: &str = "update-progress";
const BACKUP_SPACE: &str = "update-backup-space";
const REJECTED: &str = "update-rejected";
const ASK_FOR: Duration = Duration::from_secs(60);
const GOOD_AFTER: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct Updates {
    pub(super) status: Status,
    request: Option<Request>,
    without_backup: bool,
    staged_without_backup: Option<Power>,
    timer: Timer,
    trial_timer: Timer,
    percent: Option<u8>,
    hidden: bool,
    pub(super) writing: bool,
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

pub(super) fn backup_before_update(
    store: &dyn mio_store::Store,
    mount: Option<PathBuf>,
) -> anyhow::Result<()> {
    store
        .flush()
        .map_err(|error| anyhow::anyhow!("cannot save the current profile: {error:#}"))?;
    let Some(m) = mount else {
        return Ok(());
    };
    mio_update::backup_data(&m)
}

pub(super) fn read_slots() -> Slots {
    mio_update::slots().unwrap_or_else(|e| {
        eprintln!("mio: cannot read the update slots: {e:#}");
        Slots::default()
    })
}

pub(super) fn post_slots() {
    let slots = read_slots();
    post(move |app| app.set_slots(slots));
}

impl App {
    pub(super) fn check_boot(&mut self) {
        if !cfg!(target_os = "linux") {
            self.releases_boot(Boot::Settled);
            return;
        }
        std::thread::spawn(|| {
            let trial = mio_update::check_boot();
            match &trial {
                Ok(Trial::FellBack) => match mio_update::forget_failed_trial() {
                    Ok(()) => post(|app| {
                        app.push_toast(
                            Toast::new(Kind::Warn, "rotate-ccw", "The update did not start")
                                .body("Back on the previous version")
                                .logged(),
                        )
                    }),
                    Err(e) => eprintln!("mio: cannot clear the failed update: {e:#}"),
                },
                Ok(_) => {}
                Err(e) => eprintln!("mio: cannot check the boot slot: {e:#}"),
            }
            let slots = read_slots();
            post(move |app| {
                app.set_slots(slots);
                match trial {
                    Ok(Trial::Running) => app.trial_started(),
                    Ok(Trial::Rejected) => app.releases_boot(Boot::Trial),
                    _ => app.releases_boot(Boot::Settled),
                }
            });
        });
    }

    fn trial_started(&mut self) {
        self.update_status(RemoteState::Trial);
        self.releases_boot(Boot::Trial);
        self.updates
            .trial_timer
            .start(TimerMode::SingleShot, GOOD_AFTER, || {
                with_app(App::trial_passed);
            });
    }

    fn trial_passed(&mut self) {
        if self.data == DataState::Failed {
            eprintln!("mio: the saved data did not open, so this update is not kept");
            self.update_status(RemoteState::Failed(
                "the saved data did not open, so this update is not kept".into(),
            ));
            std::thread::spawn(|| match mio_update::reject_trial() {
                Ok(()) => post(App::trial_rejected),
                Err(e) => eprintln!("mio: cannot give up this update: {e:#}"),
            });
            return;
        }
        let status = self.updates.status.clone();
        std::thread::spawn(move || match mio_update::mark_good() {
            Ok(()) => {
                status.set(RemoteState::Kept);
                eprintln!("mio: this update is kept");
                let slots = read_slots();
                post(move |app| {
                    app.set_slots(slots);
                    app.releases_boot(Boot::Settled);
                });
            }
            Err(e) => {
                status.set(RemoteState::Failed(format!(
                    "cannot keep this update: {e:#}"
                )));
                eprintln!("mio: cannot keep this update: {e:#}");
            }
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

    pub(super) fn drop_update_request(&mut self) {
        if self.updates.request.take().is_some() {
            self.updates.timer.stop();
            self.updates.without_backup = false;
            self.overlays.close_modal(ASK);
            self.overlays.close_modal(BACKUP_SPACE);
            self.update_status(RemoteState::Declined);
            self.sync_overlays();
        }
    }

    fn update_status(&self, state: RemoteState) {
        self.updates.status.set(state);
    }

    fn update_requested(&mut self, request: Request) {
        let m = &request.manifest;
        let body = format!(
            "From {}\nMio {}, {} MiB\nCode {}",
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
        let pending = self.updates.request.take();
        let staged = self.updates.staged_without_backup.take();
        self.updates.without_backup = false;
        self.overlays.close_modal(BACKUP_SPACE);
        if pending.is_some() || staged.is_some() {
            self.update_status(RemoteState::Declined);
        }
    }

    pub(super) fn install_update(&mut self) {
        self.updates.timer.stop();
        self.overlays.close_modal(BACKUP_SPACE);
        if let Some(power) = self.updates.staged_without_backup.take() {
            self.update_status(RemoteState::Idle);
            self.install_staged_with_backup(power, false);
            return;
        }
        let Some(request) = self.updates.request.take() else {
            return;
        };
        let skip_backup = std::mem::take(&mut self.updates.without_backup);
        let mount = self.update_backup_mount().filter(|_| !skip_backup);
        if !skip_backup {
            self.before_install();
        }
        self.begin_install();
        let status = self.updates.status.clone();
        let store = self.store.clone();
        std::thread::spawn(move || {
            let backup = backup_before_update(&*store, mount);
            if backup.as_ref().is_err_and(mio_update::is_out_of_space) {
                post(move |app| {
                    app.updates.request = Some(request);
                    app.updates.without_backup = true;
                    app.update_backup_space(None);
                });
                return;
            }
            let result = backup.and_then(|()| {
                let mut last = 0;
                mio_update::install_on_stick(
                    &request.url,
                    Some(&request.pin),
                    &request.manifest,
                    &mut |p| {
                        let pct = overall(p);
                        if pct != last {
                            last = pct;
                            status.set(RemoteState::Installing(pct));
                            post(move |app| app.update_progress(pct));
                        }
                    },
                )
            });
            post(move |app| app.update_finished(result.map_err(|e| format!("{e:#}"))));
        });
    }

    pub(super) fn update_backup_space(&mut self, staged: Option<Power>) {
        self.updates.writing = false;
        self.updates.percent = None;
        self.updates.staged_without_backup = staged;
        self.update_status(RemoteState::Waiting);
        self.overlays.close_modal(PROGRESS);
        self.overlays.push_modal(
            Modal::new(
                Kind::Warn,
                "download",
                "Not enough space for a new backup",
                "Cancel",
                Some(Action::DeclineUpdate),
            )
            .secondary("Continue without a new backup", Some(Action::InstallUpdate))
            .body("Any existing backup will be kept. Changes since it was made may be lost if recovery is needed.")
            .key(BACKUP_SPACE),
        );
        self.sync_overlays();
    }

    pub(super) fn updates_busy(&self) -> bool {
        self.updates.status.get().busy() || self.updates.request.is_some()
    }

    pub(super) fn update_backup_mount(&self) -> Option<PathBuf> {
        (self.data == DataState::Stick)
            .then(|| self.stick.as_ref().map(|s| s.mount.clone()))
            .flatten()
    }

    pub(super) fn begin_install(&mut self) {
        self.update_status(RemoteState::Installing(0));
        self.updates.writing = true;
        self.save_before_power();
        self.updates.hidden = false;
        self.update_progress(0);
    }

    pub(super) fn install_progress(&mut self, pct: u8) {
        self.update_status(RemoteState::Installing(pct));
        self.update_progress(pct);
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
            .body(format!(
                "{pct}%
Keep the stick plugged in"
            ))
            .key(PROGRESS),
        );
        self.overlays.modal_focus = focus;
        self.sync_overlays();
    }

    pub(super) fn hide_update_progress(&mut self) {
        self.updates.hidden = true;
    }

    pub(super) fn update_finished(&mut self, result: Result<(), String>) {
        self.updates.writing = false;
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
                        with_app(move |app| app.handle(Action::Power(Power::Reboot)));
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
    pub(super) fn dev_update(&mut self, arg: &serde_json::Value) -> serde_json::Value {
        let url = arg["url"].as_str().unwrap_or_default();
        let code = arg["code"].as_str().unwrap_or_default().to_owned();
        let from = arg["from"].as_str().unwrap_or("developer mode").to_owned();
        let Some(pin) = arg["manifest_sha256"].as_str().map(str::to_owned) else {
            return serde_json::json!({ "error": "no manifest_sha256: update cargo x on the PC" });
        };
        let ask = !self.devlink.control;
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return serde_json::json!({ "error": "the url must be http or https" });
        }
        if self.updates_busy() || self.releases_downloading() {
            return serde_json::json!({ "error": "another update is waiting or running" });
        }
        self.updates.status.set(RemoteState::Waiting);
        let url = url.to_owned();
        std::thread::spawn(move || match mio_update::fetch_manifest(&url, Some(&pin)) {
            Ok(manifest) => post(move |app| {
                let request = Request {
                    url,
                    code,
                    from,
                    pin,
                    manifest,
                };
                if ask {
                    app.update_requested(request);
                } else {
                    app.updates.request = Some(request);
                    app.install_update();
                }
            }),
            Err(e) => {
                let e = format!("{e:#}");
                post(move |app| app.update_status(RemoteState::Failed(e)));
            }
        });
        serde_json::json!({ "ok": true })
    }

    pub(super) fn dev_update_status(&self) -> serde_json::Value {
        let mut v: serde_json::Value =
            serde_json::from_str(&self.updates.status.get().json()).unwrap_or_default();
        v["slot"] = mio_util::cmdline::value("mio.slot").into();
        v
    }
}
