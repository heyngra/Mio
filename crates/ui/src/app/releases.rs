use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mio_system::Power;
use mio_update::feed::{self, FEED_SETTING, Feed, GitHub, Release, reason};
use mio_update::{Manifest, Progress, Staged, Step};
use slint::{ComponentHandle, Image, ModelRc, Timer, TimerMode, VecModel};

use super::{App, post, with_app};
use crate::icons;
use crate::overlays::{Kind, Modal, Toast};
use crate::screen::{Action, Screen};
use crate::updates::{
    Bar, Boot, Button, CHECK_LIMIT, CardInput, CardLook, Header, NO_ANSWER, PREVIOUS_SETTING,
    Phase, Rate, STAGE_SETTING, Stage, UpdateAction, Updater, UpdatesView,
};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const SLOTS_FRESH: Duration = Duration::from_secs(5);
const ROLL_BACK: &str = "update-roll-back";
const READY: &str = "update-ready";
const RETRY_AFTER: [Duration; 3] = [
    Duration::from_secs(2 * 60),
    Duration::from_secs(10 * 60),
    Duration::from_secs(30 * 60),
];

#[derive(Default)]
pub(super) struct Releases {
    up: Updater,
    checked: Option<Instant>,
    checked_online: bool,
    rate: Rate,
    shown: u64,
    stop: Arc<AtomicBool>,
    daily: Timer,
    check_timer: Timer,
    retry: Timer,
    retries: usize,
    updatable: bool,
    previous: Option<String>,
    slots_read: Option<Instant>,
    switch_after_stop: bool,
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
        let running = feed::running_version();
        let stage = self
            .store
            .setting(STAGE_SETTING)
            .ok()
            .flatten()
            .and_then(|s| Stage::from_setting(&s))
            .filter(|_| !feed::is_dev(&running))
            .filter(|s| self.prefs.update_channel.takes(&s.release.version))
            .filter(|_| mio_update::has_slot_b());
        let r = &mut self.releases;
        r.updatable = mio_update::updatable();
        r.up = Updater::restore(running, stage);
        if let Some(stage) = &r.up.stage {
            r.shown = if stage.ready {
                stage.total
            } else {
                stage.done
                    + stage
                        .manifest
                        .as_ref()
                        .map_or(0, |m| m.vmlinuz.size + m.initrd.size)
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
        if self.releases.up.checks_on_its_own(self.prefs.update_check) {
            self.check_release();
        }
    }

    fn daily_release_check(&mut self) {
        if self.releases.up.checks_on_its_own(self.prefs.update_check) {
            self.check_release();
        }
    }

    fn retry_release_check(&mut self) {
        if self.releases.up.checks_on_its_own(self.prefs.update_check)
            && !self.releases_downloading()
        {
            self.run_release_check();
        }
    }

    fn schedule_release_retry(&mut self, failed: bool) {
        let r = &mut self.releases;
        if !failed {
            r.retries = 0;
            r.retry.stop();
            return;
        }
        let Some(&wait) = RETRY_AFTER.get(r.retries) else {
            return;
        };
        r.retries += 1;
        r.retry.start(TimerMode::SingleShot, wait, || {
            with_app(App::retry_release_check);
        });
    }

    pub(super) fn set_slots(&mut self, slots: mio_update::Slots) {
        let setting = self.store.setting(PREVIOUS_SETTING).ok().flatten();
        self.releases.previous = slots
            .previous
            .map(|p| crate::updates::previous_label(&p.version, setting.as_deref()));
        self.step(|up| {
            up.set_running(slots.running);
            false
        });
    }

    pub(super) fn releases_viewed(&mut self) {
        let r = &mut self.releases;
        if !r.updatable
            || r.up.phase.busy()
            || r.slots_read.is_some_and(|at| at.elapsed() < SLOTS_FRESH)
        {
            return;
        }
        r.slots_read = Some(Instant::now());
        std::thread::spawn(super::updateui::post_slots);
    }

    pub(super) fn releases_boot(&mut self, boot: Boot) {
        let auto = self.prefs.update_download;
        self.step(|up| up.set_boot(boot, auto));
    }

    fn step(&mut self, change: impl FnOnce(&mut Updater) -> bool) {
        let had = self.releases.up.stage.is_some();
        let download = change(&mut self.releases.up);
        if had && self.releases.up.stage.is_none() {
            self.forget_stage();
            if self.overlays.remove_toast(READY, Instant::now()) {
                self.sync_overlays();
            }
        }
        if download {
            self.start_download();
        }
        self.refresh_releases();
    }

    fn feed_setting(&self) -> Option<String> {
        self.store.setting(FEED_SETTING).ok().flatten()
    }

    pub(super) fn check_release(&mut self) {
        self.releases.retries = 0;
        self.releases.retry.stop();
        self.run_release_check();
    }

    fn run_release_check(&mut self) {
        let feed = GitHub::new(self.feed_setting().as_deref());
        let channel = self.prefs.update_channel;
        let r = &mut self.releases;
        if !r.updatable {
            return;
        }
        let Some(id) = r.up.begin_check(Instant::now()) else {
            return;
        };
        r.check_timer
            .start(TimerMode::SingleShot, CHECK_LIMIT, move || {
                with_app(move |app| app.check_overdue(id));
            });
        std::thread::spawn(move || {
            let result = feed.latest(channel).map_err(|e| reason(&e));
            post(move |app| app.release_checked(id, result));
        });
        self.refresh_releases();
    }

    fn check_overdue(&mut self, id: u64) {
        if self.releases.up.check_overdue(id) {
            eprintln!("mio: cannot check for updates: {NO_ANSWER}");
            self.releases.checked = Some(Instant::now());
            self.schedule_release_retry(true);
            self.refresh_releases();
        }
    }

    fn release_checked(&mut self, id: u64, result: Result<Release, String>) {
        if !self.releases.up.awaits(id) {
            return;
        }
        self.releases.check_timer.stop();
        self.releases.checked = Some(Instant::now());
        if let Err(e) = &result {
            eprintln!("mio: cannot check for updates: {e}");
        }
        self.schedule_release_retry(result.is_err());
        let auto = self.prefs.update_download;
        self.step(|up| up.checked(result, auto));
        if !self.releases_downloading() {
            self.releases.slots_read = Some(Instant::now());
            std::thread::spawn(super::updateui::post_slots);
        }
    }

    pub(super) fn releases_downloading(&self) -> bool {
        self.releases.up.phase == Phase::Downloading
    }

    fn record_previous(&self) {
        let previous = crate::updates::previous_setting(&self.releases.up.running, unix_now());
        let _ = self.store.set_setting(PREVIOUS_SETTING, &previous);
    }

    pub(super) fn before_install(&mut self) {
        self.record_previous();
        self.drop_stage();
        if matches!(self.releases.up.phase, Phase::Ready | Phase::Paused) {
            self.releases.up.phase = Phase::Found;
        }
    }

    fn drop_stage(&mut self) {
        self.releases.up.stage = None;
        self.forget_stage();
    }

    fn forget_stage(&mut self) {
        let _ = self.store.remove_setting(STAGE_SETTING);
    }

    fn save_stage(&self) {
        if let Some(stage) = &self.releases.up.stage {
            let _ = self.store.set_setting(STAGE_SETTING, &stage.to_setting());
        }
    }

    fn start_download(&mut self) {
        let Some(release) = self.releases.up.release.clone() else {
            return;
        };
        if !self.releases.up.may_download() || self.updates_busy() {
            return;
        }
        let stage = self
            .releases
            .up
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
        self.releases.up.stage = Some(stage);
        self.save_stage();
        self.releases.up.phase = Phase::Downloading;
        self.releases.rate.reset();
        let stop = Arc::new(AtomicBool::new(false));
        self.releases.stop = stop.clone();
        let dev = self.developer;
        std::thread::spawn(move || {
            let result =
                mio_update::fetch_signed_manifest(&release.base, dev).and_then(|manifest| {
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
        if let Some(stage) = self.releases.up.stage.as_mut() {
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
        let Some(stage) = self.releases.up.stage.as_mut() else {
            return;
        };
        stage.done = at;
        self.save_stage();
    }

    fn download_finished(&mut self, result: Result<Staged, String>) {
        match result {
            Ok(Staged::Done) => {
                self.releases.up.phase = Phase::Ready;
                if let Some(stage) = self.releases.up.stage.as_mut() {
                    stage.ready = true;
                    self.releases.shown = stage.total;
                }
                self.save_stage();
                let version = self
                    .releases
                    .up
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
            Ok(Staged::Paused) => self.releases.up.phase = Phase::Paused,
            Err(e) => {
                eprintln!("mio: the update download failed: {e}");
                self.releases.up.phase = Phase::Failed(e);
            }
        }
        self.step(|up| {
            up.reconcile();
            false
        });
        if std::mem::take(&mut self.releases.switch_after_stop) {
            self.switch_channel();
        }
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
        let newer = r.updatable && r.up.offered();
        ui.global::<crate::Settings>()
            .set_updates_badge(if newer { "1" } else { "" }.into());
    }

    pub(super) fn updates_view(&self) -> UpdatesView {
        let r = &self.releases;
        let total =
            r.up.stage
                .as_ref()
                .map_or(0, |s| if s.total > 0 { s.total } else { s.release.size });
        let card = crate::updates::card(&CardInput {
            phase: &r.up.phase,
            release: r.up.release.as_ref(),
            running: &r.up.running,
            done: r.shown,
            total,
            bytes_per_second: r.rate.bytes_per_second(),
            auto_download: self.prefs.update_download,
            updatable: r.updatable,
        });
        UpdatesView {
            card,
            running: r.up.running.clone(),
            checked: crate::updates::checked_text(r.checked.map(|at| at.elapsed().as_secs())),
            checking: r.up.phase == Phase::Checking,
            previous: r.previous.clone().filter(|_| !r.up.writing_over_previous()),
            feed: self.feed_setting().unwrap_or_else(|| "GitHub".into()),
            updatable: r.updatable,
        }
    }

    pub(super) fn update_action(&mut self, action: UpdateAction) {
        match action {
            UpdateAction::Check => self.check_release(),
            UpdateAction::Button(Button::Main) => self.update_main(),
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
        match self.releases.up.phase {
            Phase::Found | Phase::Paused => self.start_download(),
            Phase::Downloading => self.releases.stop.store(true, Ordering::Relaxed),
            Phase::Ready => self.install_staged(Power::Reboot),
            Phase::Failed(_) if self.releases.up.release.is_some() => self.start_download(),
            Phase::Failed(_) => self.check_release(),
            Phase::UpToDate => self.open_release_notes(),
            Phase::Unchecked | Phase::Checking => {}
        }
    }

    fn open_release_notes(&mut self) {
        let Some(release) = &self.releases.up.release else {
            return;
        };
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<crate::Notes>();
        g.set_title(format!("Mio {}", release.version).into());
        let sub = crate::updates::released_text(&release.published);
        let sub = sub
            .strip_prefix("released ")
            .map(|date| format!("Released {date}"))
            .unwrap_or(sub);
        g.set_sub(sub.into());
        g.set_blocks(ModelRc::new(VecModel::from(note_blocks(&release.notes))));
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

    fn install_staged(&mut self, power: Power) {
        self.install_staged_with_backup(power, true);
    }

    pub(super) fn install_staged_with_backup(&mut self, power: Power, backup_required: bool) {
        let Some((base, manifest)) = self
            .releases
            .up
            .stage
            .as_ref()
            .filter(|s| s.ready)
            .and_then(|s| Some((s.release.base.clone(), s.manifest.clone()?)))
        else {
            return;
        };
        if self.updates_busy() {
            return;
        }
        self.record_previous();
        let mount = self.update_backup_mount().filter(|_| backup_required);
        let store = self.store.clone();
        self.begin_install();
        std::thread::spawn(move || {
            let backup = super::updateui::backup_before_update(&*store, mount);
            if backup.as_ref().is_err_and(mio_update::is_out_of_space) {
                post(move |app| app.update_backup_space(Some(power)));
                return;
            }
            let result = backup.and_then(|()| {
                let mut last = 0;
                mio_update::arm_on_stick(&base, &manifest, &mut |p| {
                    let pct = (p.done * 100 / p.total.max(1)) as u8;
                    if pct != last {
                        last = pct;
                        post(move |app| app.install_progress(pct));
                    }
                })
            });
            let result = result.map_err(|e| format!("{e:#}"));
            post(move |app| {
                app.updates.writing = false;
                match &result {
                    Ok(()) => app.drop_stage(),
                    Err(e) => app.releases.up.phase = Phase::Failed(e.clone()),
                }
                let power_after = power != Power::Reboot && result.is_ok();
                if power == Power::Reboot || result.is_err() {
                    app.update_finished(result);
                }
                if power_after {
                    app.handle(Action::Power(power));
                }
            });
        });
    }

    fn ask_roll_back(&mut self) {
        std::thread::spawn(|| {
            let slots = mio_update::slots();
            post(move |app| match slots {
                Ok(slots) => {
                    app.set_slots(slots);
                    if app.releases.previous.is_some() && !app.releases.up.writing_over_previous() {
                        app.show_roll_back();
                    } else {
                        app.roll_back_failed("there is no previous version to go back to");
                    }
                }
                Err(e) => app.roll_back_failed(&format!("{e:#}")),
            });
        });
    }

    fn show_roll_back(&mut self) {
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
                Ok(()) => {
                    eprintln!("mio: rolling back, restarting");
                    app.handle(Action::Power(Power::Reboot));
                }
                Err(e) => app.roll_back_failed(&format!("{e:#}")),
            });
        });
    }

    fn roll_back_failed(&mut self, why: &str) {
        eprintln!("mio: cannot roll back: {why}");
        self.push_toast(Toast::new(Kind::Danger, "triangle-alert", "Cannot roll back").body(why));
        std::thread::spawn(super::updateui::post_slots);
    }

    pub(super) fn update_channel_changed(&mut self) {
        if self.releases_downloading() {
            self.releases.switch_after_stop = true;
            self.releases.stop.store(true, Ordering::Relaxed);
            return;
        }
        self.switch_channel();
    }

    fn switch_channel(&mut self) {
        let channel = self.prefs.update_channel;
        self.step(|up| {
            up.switch_channel(channel);
            false
        });
        self.check_release();
    }

    pub(super) fn update_feed_saved(&mut self, text: &str) {
        let text = text.trim();
        let _ = if text.is_empty() {
            self.store.remove_setting(FEED_SETTING)
        } else {
            self.store.set_setting(FEED_SETTING, text)
        };
        if !self.releases_downloading() {
            self.step(|up| {
                up.forget_release();
                false
            });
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
            title: c.title.as_str().into(),
            sub: c.sub.as_str().into(),
            bar: match c.bar {
                Bar::None => 0,
                Bar::Progress => 1,
                Bar::Done => 2,
            },
            fraction: c.fraction,
            status: c.status.as_str().into(),
            headline: c.headline.as_str().into(),
            intro: c.intro.as_str().into(),
            bullets: ModelRc::new(VecModel::from(
                c.bullets
                    .iter()
                    .enumerate()
                    .map(|(i, plain)| {
                        let md = c.bullet_markdown.get(i).map(String::as_str).unwrap_or("");
                        if md.is_empty() {
                            slint::StyledText::from_plain_text(plain)
                        } else {
                            slint::StyledText::from_markdown(md)
                                .unwrap_or_else(|_| slint::StyledText::from_plain_text(plain))
                        }
                    })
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
            notes_id: id(h.notes),
        });
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    ui.global::<crate::Notes>().on_close(|| {
        with_app(|app| app.close_release_notes());
    });
}

fn note_blocks(markdown: &str) -> Vec<crate::NoteBlock> {
    use mio_update::markdown::{BlockKind, parse};

    parse(markdown)
        .into_iter()
        .map(|block| {
            let kind = match block.kind {
                BlockKind::Heading1 => crate::NoteBlockKind::Heading1,
                BlockKind::Heading2 => crate::NoteBlockKind::Heading2,
                BlockKind::Heading3 => crate::NoteBlockKind::Heading3,
                BlockKind::Paragraph => crate::NoteBlockKind::Paragraph,
                BlockKind::Bullet => crate::NoteBlockKind::Bullet,
                BlockKind::Ordered => crate::NoteBlockKind::Ordered,
                BlockKind::TaskUnchecked => crate::NoteBlockKind::TaskUnchecked,
                BlockKind::TaskChecked => crate::NoteBlockKind::TaskChecked,
                BlockKind::Quote => crate::NoteBlockKind::Quote,
                BlockKind::Code => crate::NoteBlockKind::Code,
                BlockKind::Rule => crate::NoteBlockKind::Rule,
            };
            let text = if block.inline_markdown.is_empty() {
                slint::StyledText::default()
            } else {
                slint::StyledText::from_markdown(&block.inline_markdown)
                    .unwrap_or_else(|_| slint::StyledText::from_plain_text(&block.plain))
            };
            crate::NoteBlock {
                kind,
                text,
                plain: block.plain.into(),
                marker: block.marker.into(),
                indent: block.indent as i32,
                spaced: block.spaced,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_parsed_release_note_block_builds_valid_styled_text() {
        let md = "\
# Mio 0.5.0

Intro with **bold**, *italic*, ~~deprecated~~, `inline_code`, and [PR #49](https://github.com/heyngra/Mio/pull/49).

## What's new in `mio-ui`

- **Speed menu** and sleep timer in the player
- SFTP shares in *Files*
  - Nested bullet with `#hash` and `> angle`
- [x] Markdown patch notes
- [ ] More themes

1. Flash the stick
2. Boot and enjoy

> **Note:** Settings stay encrypted on the USB stick.

```sh
cargo x dev state
```

---

Plain line starting with \\#1 and \\> 60 fps.
";
        let parsed = mio_update::markdown::parse(md);
        assert!(!parsed.is_empty());
        for block in &parsed {
            if !block.inline_markdown.is_empty() {
                slint::StyledText::from_markdown(&block.inline_markdown).unwrap_or_else(|e| {
                    panic!(
                        "StyledText::from_markdown rejected {:?} (plain {:?}): {e}",
                        block.inline_markdown, block.plain
                    )
                });
            }
        }
        let ui_blocks = note_blocks(md);
        assert_eq!(ui_blocks.len(), parsed.len());
    }
}
