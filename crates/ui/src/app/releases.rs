use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mio_system::Power;
use mio_update::feed::{self, FEED_SETTING, Feed, GitHub, Release, reason};
use mio_update::{Manifest, Progress, Staged, Step};
use slint::{ComponentHandle, Image, ModelRc, SharedString, Timer, TimerMode, VecModel};

use super::{App, post, with_app};
use crate::icons;
use crate::overlays::{Kind, Modal, Toast};
use crate::screen::{Action, Screen};
use crate::updates::{
    Bar, Button, CardInput, CardLook, Header, PREVIOUS_SETTING, Phase, Rate, STAGE_SETTING, Stage,
    UpdateAction, UpdatesView,
};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const TONIGHT_IDLE: Duration = Duration::from_secs(10 * 60);
const ROLL_BACK: &str = "update-roll-back";
const READY: &str = "update-ready";

#[derive(Default)]
pub(super) struct Releases {
    phase: Phase,
    release: Option<Release>,
    stage: Option<Stage>,
    checked: Option<Instant>,
    checked_online: bool,
    rate: Rate,
    shown: u64,
    stop: Arc<AtomicBool>,
    daily: Timer,
    idle: Timer,
    tonight: bool,
    trial: bool,
    running: String,
    updatable: bool,
    previous: Option<String>,
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn bundle_done(manifest: &Manifest, p: Progress) -> u64 {
    match p.step {
        Step::Kernel => 0,
        Step::Root => manifest.vmlinuz.size + manifest.initrd.size + p.done,
        Step::Verify => manifest.vmlinuz.size + manifest.initrd.size + manifest.root.size,
    }
}

impl App {
    pub(super) fn init_releases(&mut self) {
        let r = &mut self.releases;
        r.running = feed::running_version();
        r.updatable = mio_update::has_slot_b();
        r.stage = self
            .store
            .setting(STAGE_SETTING)
            .ok()
            .flatten()
            .and_then(|s| Stage::from_setting(&s))
            .filter(|s| feed::is_newer(&s.release.version, &r.running));
        if let Some(stage) = &r.stage {
            r.release = Some(stage.release.clone());
            r.shown = if stage.ready {
                stage.total
            } else {
                stage.done
                    + stage
                        .manifest
                        .as_ref()
                        .map_or(0, |m| m.vmlinuz.size + m.initrd.size)
            };
            r.phase = if stage.ready {
                Phase::Ready
            } else {
                Phase::Paused
            };
        } else {
            let _ = self.store.remove_setting(STAGE_SETTING);
        }
        self.releases.daily.start(TimerMode::Repeated, DAY, || {
            with_app(App::daily_release_check);
        });
        self.sync_update_badge();
    }

    pub(super) fn releases_online(&mut self) {
        if self.releases.checked_online {
            return;
        }
        self.releases.checked_online = true;
        if self.prefs.update_check {
            self.check_release();
        }
    }

    fn daily_release_check(&mut self) {
        if self.prefs.update_check {
            self.check_release();
        }
    }

    pub(super) fn set_previous(&mut self, previous: Option<mio_update::Previous>) {
        let setting = self.store.setting(PREVIOUS_SETTING).ok().flatten();
        self.releases.previous =
            previous.map(|p| crate::updates::previous_label(&p.version, setting.as_deref()));
        self.refresh_releases();
    }

    pub(super) fn releases_trial(&mut self, running: bool) {
        self.releases.trial = running;
        if !running && self.prefs.update_download && self.releases.phase == Phase::Found {
            self.start_download();
        }
        self.refresh_releases();
    }

    fn feed_setting(&self) -> Option<String> {
        self.store.setting(FEED_SETTING).ok().flatten()
    }

    pub(super) fn check_release(&mut self) {
        let r = &mut self.releases;
        if !r.updatable || r.phase.busy() {
            return;
        }
        if r.release.is_none() || matches!(r.phase, Phase::UpToDate | Phase::Failed(_)) {
            r.phase = Phase::Checking;
        }
        let feed = GitHub::new(self.feed_setting().as_deref());
        std::thread::spawn(move || {
            let result = feed.latest().map_err(|e| reason(&e));
            post(move |app| app.release_checked(result));
        });
        self.refresh_releases();
    }

    fn release_checked(&mut self, result: Result<Release, String>) {
        let r = &mut self.releases;
        r.checked = Some(Instant::now());
        match result {
            Err(e) => {
                eprintln!("mio: cannot check for updates: {e}");
                if r.phase == Phase::Checking {
                    r.phase = Phase::Failed(e);
                }
            }
            Ok(release) if !feed::is_newer(&release.version, &r.running) => {
                r.release = Some(release);
                r.phase = Phase::UpToDate;
                self.drop_stage();
            }
            Ok(release) => {
                let same = r
                    .stage
                    .as_ref()
                    .is_some_and(|s| s.release.version == release.version);
                if !same {
                    self.drop_stage();
                    self.releases.phase = Phase::Found;
                }
                self.releases.release = Some(release);
                if self.prefs.update_download
                    && !self.releases.trial
                    && matches!(self.releases.phase, Phase::Found | Phase::Paused)
                {
                    self.start_download();
                }
            }
        }
        self.refresh_releases();
    }

    pub(super) fn releases_downloading(&self) -> bool {
        self.releases.phase == Phase::Downloading
    }

    fn record_previous(&self) {
        let previous = crate::updates::previous_setting(&self.releases.running, unix_now());
        let _ = self.store.set_setting(PREVIOUS_SETTING, &previous);
    }

    pub(super) fn before_install(&mut self) {
        self.record_previous();
        self.drop_stage();
        if matches!(self.releases.phase, Phase::Ready | Phase::Paused) {
            self.releases.phase = Phase::Found;
        }
    }

    fn drop_stage(&mut self) {
        self.releases.stage = None;
        self.releases.tonight = false;
        self.releases.idle.stop();
        let _ = self.store.remove_setting(STAGE_SETTING);
    }

    fn save_stage(&self) {
        if let Some(stage) = &self.releases.stage {
            let _ = self.store.set_setting(STAGE_SETTING, &stage.to_setting());
        }
    }

    fn start_download(&mut self) {
        let Some(release) = self.releases.release.clone() else {
            return;
        };
        if self.releases.phase.busy() || self.updates_busy() {
            return;
        }
        let stage = self
            .releases
            .stage
            .take()
            .filter(|s| s.release.version == release.version)
            .unwrap_or(Stage {
                release: release.clone(),
                manifest: None,
                done: 0,
                total: 0,
                ready: false,
            });
        let from = stage.done;
        if from == 0 {
            self.releases.shown = 0;
        }
        self.releases.stage = Some(stage);
        self.save_stage();
        self.releases.previous = None;
        self.releases.phase = Phase::Downloading;
        self.releases.rate.reset();
        let stop = Arc::new(AtomicBool::new(false));
        self.releases.stop = stop.clone();
        std::thread::spawn(move || {
            let result = mio_update::fetch_manifest(&release.base, None).and_then(|manifest| {
                if manifest.version != release.version {
                    anyhow::bail!("the release files are for Mio {}", manifest.version);
                }
                let m = manifest.clone();
                post(move |app| app.download_manifest(m));
                let mut shown = 0;
                mio_update::stage_on_stick(
                    &release.base,
                    &manifest,
                    from,
                    &mut mio_update::Control {
                        progress: &mut |p| {
                            let done = bundle_done(&manifest, p);
                            if done != shown {
                                shown = done;
                                post(move |app| app.download_progress(done));
                            }
                        },
                        saved: &mut |at| post(move |app| app.download_saved(at)),
                        stop: &stop,
                    },
                )
            });
            let result = result.map_err(|e| reason(&e));
            post(move |app| app.download_finished(result));
        });
        self.refresh_releases();
    }

    fn download_manifest(&mut self, manifest: Manifest) {
        if let Some(stage) = self.releases.stage.as_mut() {
            stage.total = manifest.root.size + manifest.vmlinuz.size + manifest.initrd.size;
            stage.manifest = Some(manifest);
        }
        self.save_stage();
    }

    fn download_progress(&mut self, done: u64) {
        self.releases.rate.sample(Instant::now(), done);
        self.releases.shown = done;
        if self.screen == Screen::Settings {
            self.sync_settings();
        }
    }

    fn download_saved(&mut self, at: u64) {
        let Some(stage) = self.releases.stage.as_mut() else {
            return;
        };
        stage.done = at;
        self.save_stage();
    }

    fn download_finished(&mut self, result: Result<Staged, String>) {
        match result {
            Ok(Staged::Done) => {
                self.releases.phase = Phase::Ready;
                if let Some(stage) = self.releases.stage.as_mut() {
                    stage.ready = true;
                    self.releases.shown = stage.total;
                }
                self.save_stage();
                let version = self
                    .releases
                    .release
                    .as_ref()
                    .map_or_else(String::new, |r| format!("Mio {}", r.version));
                self.push_toast(
                    Toast::new(Kind::Ok, "download", "Update ready")
                        .body(version)
                        .action("Restart to update", Action::Update(UpdateAction::Restart))
                        .key(READY)
                        .logged(),
                );
            }
            Ok(Staged::Paused) => self.releases.phase = Phase::Paused,
            Err(e) => {
                eprintln!("mio: the update download failed: {e}");
                self.releases.phase = Phase::Failed(e);
            }
        }
        self.refresh_releases();
    }

    fn refresh_releases(&mut self) {
        if self.screen == Screen::Settings {
            self.sync_settings();
        } else {
            self.sync_update_badge();
        }
    }

    pub(super) fn sync_update_badge(&self) {
        let Some(ui) = self.ui() else { return };
        let r = &self.releases;
        let newer = r.updatable
            && r.release
                .as_ref()
                .is_some_and(|x| feed::is_newer(&x.version, &r.running));
        ui.global::<crate::Settings>()
            .set_updates_badge(if newer { "1" } else { "" }.into());
    }

    pub(super) fn updates_view(&self) -> UpdatesView {
        let r = &self.releases;
        let total = r
            .stage
            .as_ref()
            .map_or(0, |s| if s.total > 0 { s.total } else { s.release.size });
        let card = crate::updates::card(&CardInput {
            phase: &r.phase,
            release: r.release.as_ref(),
            running: &r.running,
            done: r.shown,
            total,
            bytes_per_second: r.rate.bytes_per_second(),
            auto_download: self.prefs.update_download,
            tonight: r.tonight,
            updatable: r.updatable,
        });
        UpdatesView {
            card,
            running: r.running.clone(),
            checked: crate::updates::checked_text(r.checked.map(|at| at.elapsed().as_secs())),
            checking: r.phase == Phase::Checking,
            previous: r.previous.clone(),
            feed: self.feed_setting().unwrap_or_else(|| "GitHub".into()),
            updatable: r.updatable,
        }
    }

    pub(super) fn update_action(&mut self, action: UpdateAction) {
        match action {
            UpdateAction::Check => self.check_release(),
            UpdateAction::Button(Button::Main) => self.update_main(),
            UpdateAction::Button(Button::Later) => {
                self.releases.tonight = true;
                self.arm_tonight();
                self.refresh_releases();
            }
            UpdateAction::Button(Button::Notes) => self.open_release_notes(),
            UpdateAction::Restart => self.install_staged(Power::Reboot),
            UpdateAction::RollBack => self.ask_roll_back(),
            UpdateAction::ConfirmRollBack => self.roll_back(),
            UpdateAction::Feed => {
                let text = self.feed_setting().unwrap_or_default();
                self.open_update_feed(text);
            }
        }
    }

    fn update_main(&mut self) {
        match self.releases.phase {
            Phase::Found | Phase::Paused => self.start_download(),
            Phase::Downloading => self.releases.stop.store(true, Ordering::Relaxed),
            Phase::Ready => self.install_staged(Power::Reboot),
            Phase::Failed(_) if self.releases.release.is_some() => self.start_download(),
            Phase::Failed(_) => self.check_release(),
            Phase::UpToDate => self.open_release_notes(),
            Phase::Unchecked | Phase::Checking => {}
        }
    }

    fn open_release_notes(&mut self) {
        let Some(release) = &self.releases.release else {
            return;
        };
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<crate::Notes>();
        g.set_title(format!("Mio {}", release.version).into());
        g.set_text(release.notes.trim().into());
        g.set_scroll(0);
        g.set_open(true);
    }

    pub(super) fn input_release_notes(&mut self, input: crate::input::Input) -> bool {
        use crate::input::Key;
        let Some(ui) = self.ui() else { return false };
        let g = ui.global::<crate::Notes>();
        if !g.get_open() {
            return false;
        }
        match input.key {
            Key::Up | Key::PageUp => g.set_scroll((g.get_scroll() - 1).max(0)),
            Key::Down | Key::PageDown => g.set_scroll(g.get_scroll() + 1),
            Key::Home => g.set_scroll(0),
            Key::Escape | Key::Backspace | Key::Enter | Key::Space => g.set_open(false),
            _ => {}
        }
        true
    }

    pub(super) fn close_release_notes(&self) {
        if let Some(ui) = self.ui() {
            ui.global::<crate::Notes>().set_open(false);
        }
    }

    fn arm_tonight(&self) {
        self.releases
            .idle
            .start(TimerMode::SingleShot, TONIGHT_IDLE, || {
                with_app(App::tonight_idle);
            });
    }

    pub(super) fn tonight_active(&self) {
        if self.releases.tonight {
            self.arm_tonight();
        }
    }

    fn tonight_idle(&mut self) {
        if !self.releases.tonight || self.releases.phase != Phase::Ready {
            return;
        }
        if self.screen == Screen::Player {
            self.arm_tonight();
            return;
        }
        self.install_staged(Power::Reboot);
    }

    pub(super) fn power_with_update(&mut self, power: Power) -> bool {
        if !self.releases.tonight
            || self.releases.phase != Phase::Ready
            || !matches!(power, Power::Reboot | Power::Off)
        {
            return false;
        }
        self.install_staged(power);
        true
    }

    fn install_staged(&mut self, power: Power) {
        let Some(manifest) = self
            .releases
            .stage
            .as_ref()
            .filter(|s| s.ready)
            .and_then(|s| s.manifest.clone())
        else {
            return;
        };
        if self.updates_busy() {
            return;
        }
        self.releases.tonight = false;
        self.releases.idle.stop();
        self.record_previous();
        let mount = self.update_backup_mount();
        self.begin_install();
        std::thread::spawn(move || {
            let result = super::updateui::backup_before_update(mount).and_then(|()| {
                let mut last = 0;
                mio_update::arm_on_stick(&manifest, &mut |p| {
                    let pct = (p.done * 100 / p.total.max(1)) as u8;
                    if pct != last {
                        last = pct;
                        post(move |app| app.install_progress(pct));
                    }
                })
            });
            let result = result.map_err(|e| format!("{e:#}"));
            post(move |app| {
                app.drop_stage();
                if let Err(e) = &result {
                    app.releases.phase = Phase::Failed(e.clone());
                }
                if power == Power::Reboot || result.is_err() {
                    app.update_finished(result);
                }
                if power != Power::Reboot {
                    app.handle(Action::Power(power));
                }
            });
        });
    }

    fn ask_roll_back(&mut self) {
        let Some(previous) = self.releases.previous.clone() else {
            return;
        };
        self.overlays.push_modal(
            Modal::new(Kind::Warn, "history", "Roll back?", "Cancel", None)
                .secondary(
                    "Roll back and restart",
                    Some(Action::Update(UpdateAction::ConfirmRollBack)),
                )
                .secondary_icon("rotate-ccw")
                .body(previous)
                .key(ROLL_BACK),
        );
        self.sync_overlays();
    }

    fn roll_back(&mut self) {
        self.save_before_power();
        std::thread::spawn(|| {
            let result = mio_update::roll_back();
            post(move |app| match result {
                Ok(()) => app.handle(Action::Power(Power::Reboot)),
                Err(e) => app.push_toast(
                    Toast::new(Kind::Danger, "triangle-alert", "Cannot roll back")
                        .body(format!("{e:#}")),
                ),
            });
        });
    }

    pub(super) fn update_feed_saved(&mut self, text: &str) {
        let text = text.trim();
        let _ = if text.is_empty() {
            self.store.remove_setting(FEED_SETTING)
        } else {
            self.store.set_setting(FEED_SETTING, text)
        };
        if !self.releases.phase.busy() {
            self.releases.release = None;
            self.releases.phase = Phase::Unchecked;
            self.check_release();
        }
    }

    pub(super) fn set_update_card(&self, header: Option<&Header>) {
        let Some(ui) = self.ui() else { return };
        let settings = ui.global::<crate::Settings>();
        let Some(h) = header else {
            return;
        };
        let c = &h.card;
        let id = |v: Option<usize>| v.map_or(-1, |i| i as i32);
        settings.set_update_card(crate::UpdateCard {
            look: match c.look {
                CardLook::Info => "info",
                CardLook::Ok => "ok",
                CardLook::New => "new",
                CardLook::Danger => "danger",
            }
            .into(),
            icon: icons::icon(c.icon),
            icon_spin: icons::spins(c.icon),
            eyebrow: c.eyebrow.as_str().into(),
            title: c.title.as_str().into(),
            sub: c.sub.as_str().into(),
            bar: match c.bar {
                Bar::None => 0,
                Bar::Progress => 1,
                Bar::Done => 2,
            },
            fraction: c.fraction,
            status: c.status.as_str().into(),
            bullets: ModelRc::new(VecModel::from(
                c.bullets
                    .iter()
                    .map(|b| SharedString::from(b.as_str()))
                    .collect::<Vec<_>>(),
            )),
            main: c.main.into(),
            main_icon: if c.main_icon.is_empty() {
                Image::default()
            } else {
                icons::icon(c.main_icon)
            },
            main_primary: c.main_primary,
            main_id: id(h.main),
            later_id: id(h.later),
            notes_id: id(h.notes),
        });
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    ui.global::<crate::Notes>().on_close(|| {
        with_app(|app| app.close_release_notes());
    });
}
