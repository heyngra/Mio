use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use mio_sources::drives::{self, Encryption, Place, UnlockError};
use mio_ui_state::bitlocker::{Field, Mode, SavedKeys, UnlockForm};
use slint::ComponentHandle;

use super::latest::Latest;
use super::{App, post, with_app};
use crate::input::{self, Input, Key, TextField};
use crate::overlays::{Kind, Toast};
use crate::{Overlay, OverlayKind};

#[derive(Default)]
pub(super) struct BitlockerUi {
    remembered: Arc<Mutex<RememberedDrives>>,
    form: Option<UnlockForm>,
    form_gen: Latest,
}

#[derive(Default)]
pub(super) struct RememberedDrives {
    keys: SavedKeys,
    manually_locked_luks: HashSet<String>,
}

impl BitlockerUi {
    fn remembered(&self) -> MutexGuard<'_, RememberedDrives> {
        self.remembered.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub(super) const LOCK: &str = "Lock";
pub(super) const FORGET_KEY: &str = "Forget key";

pub(super) fn unlock_remembered(remembered: &Mutex<RememberedDrives>, on_stick: bool) {
    if remembered
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys
        .is_empty()
    {
        return;
    }
    for place in drives::places()
        .into_iter()
        .filter(|p| p.locked && !p.unsupported)
    {
        let Some(format) = place
            .encryption
            .filter(|f| *f == Encryption::BitLocker || on_stick)
        else {
            continue;
        };
        let Some(volume) = drives::volume_id(&place.path, format) else {
            continue;
        };
        let key = {
            let remembered = remembered.lock().unwrap_or_else(|e| e.into_inner());
            if remembered.manually_locked_luks.contains(&volume) {
                continue;
            }
            remembered.keys.get(&volume).map(str::to_owned)
        };
        let Some(key) = key else { continue };
        if let Err(e) = drives::unlock(&place.path, &key) {
            eprintln!(
                "mio: {} stays locked with the saved key: {e:?}",
                place.path.display()
            );
        }
    }
}

impl App {
    pub(super) fn restore_bitlocker_keys(&mut self) {
        self.bitlocker.remembered().keys = SavedKeys::load(&*self.store);
    }

    pub(super) fn remembered_drive_unlocks(&self) -> Arc<Mutex<RememberedDrives>> {
        self.bitlocker.remembered.clone()
    }

    pub(super) fn open_unlock(&mut self, place: &Place) {
        if self.ignore_input {
            return;
        }
        self.bitlocker.form_gen.bump();
        let passphrase_only = place.encryption == Some(Encryption::Luks);
        let volume = place
            .encryption
            .filter(|_| !passphrase_only || self.data.on_stick())
            .and_then(|format| drives::volume_id(&place.path, format));
        let mut form = UnlockForm::new(
            place.path.clone(),
            place.name.clone(),
            String::new(),
            volume,
        );
        form.passphrase_only = passphrase_only;
        if passphrase_only
            && let Some(key) = form
                .volume
                .as_deref()
                .and_then(|v| self.bitlocker.remembered().keys.get(v).map(str::to_owned))
        {
            form.password = key;
            form.remember = true;
        }
        self.bitlocker.form = Some(form);
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::UnlockDrive);
        }
        self.sync_unlock_form();
    }

    fn sync_unlock_form(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(form) = &self.bitlocker.form else {
            return;
        };
        let g = ui.global::<Overlay>();
        g.set_unlock_title(format!("Unlock {}", form.name).into());
        g.set_unlock_detail(form.detail.as_str().into());
        g.set_unlock_passphrase_only(form.passphrase_only);
        g.set_unlock_recovery(form.mode == Mode::RecoveryKey);
        g.set_unlock_text(form.shown().into());
        g.set_unlock_counter(form.counter().into());
        g.set_unlock_can_remember(form.can_remember());
        g.set_unlock_remember(form.remember);
        g.set_unlock_error(form.error_text().into());
        g.set_unlock_busy(form.busy);
        g.set_unlock_ready(form.ready());
        g.set_unlock_osk(form.osk);
        g.set_focused(form.focus.index() as i32);
    }

    pub(super) fn unlock_form_closed(&mut self) {
        self.bitlocker.form = None;
        self.bitlocker.form_gen.bump();
    }

    fn close_unlock_form(&mut self) {
        self.unlock_form_closed();
        self.close_sheet();
    }

    pub(super) fn unlock_field(&self) -> Option<TextField<'_>> {
        let form = self.bitlocker.form.as_ref()?;
        let text = match form.mode {
            Mode::Password => &form.password,
            Mode::RecoveryKey => &form.digits,
        };
        (form.focus == Field::Text).then(|| TextField {
            secret: true,
            ..TextField::plain(text)
        })
    }

    pub(super) fn input_unlock_form(&mut self, input: Input) -> bool {
        let Some(form) = &mut self.bitlocker.form else {
            return false;
        };
        if form.busy {
            if input.key == Key::Escape {
                self.close_unlock_form();
            }
            return true;
        }
        match input.key {
            Key::Escape if form.osk => form.osk = false,
            Key::Escape => {
                self.close_unlock_form();
                return true;
            }
            Key::Enter => {
                self.unlock_enter();
                return true;
            }
            Key::Space if form.focus != Field::Text => {
                self.unlock_enter();
                return true;
            }
            key @ (Key::Char(_) | Key::Space | Key::Backspace) => form.type_key(key),
            _ => {
                form.move_focus(input);
            }
        }
        self.sync_unlock_form();
        true
    }

    fn unlock_enter(&mut self) {
        let Some(form) = &mut self.bitlocker.form else {
            return;
        };
        match form.focus {
            Field::Mode => {
                form.set_mode(match form.mode {
                    Mode::Password => Mode::RecoveryKey,
                    Mode::RecoveryKey => Mode::Password,
                });
                self.sync_unlock_form();
            }
            Field::Remember => self.unlock_remember_chip(),
            Field::Cancel => self.close_unlock_form(),
            Field::Text | Field::Unlock => self.unlock_submit(),
        }
    }

    fn unlock_mode(&mut self, index: usize) {
        if let Some(form) = self
            .bitlocker
            .form
            .as_mut()
            .filter(|f| !f.passphrase_only && !f.busy)
        {
            form.set_mode(if index == 1 {
                Mode::RecoveryKey
            } else {
                Mode::Password
            });
            form.focus = Field::Mode;
        }
        self.sync_unlock_form();
    }

    fn unlock_tapped(&mut self) {
        if let Some(form) = self.bitlocker.form.as_mut().filter(|f| !f.busy) {
            form.focus = Field::Text;
            form.osk = true;
        }
        self.sync_unlock_form();
    }

    fn unlock_remember_chip(&mut self) {
        if let Some(form) = self
            .bitlocker
            .form
            .as_mut()
            .filter(|f| f.can_remember() && !f.busy)
        {
            form.focus = Field::Remember;
            form.remember = !form.remember;
        }
        self.sync_unlock_form();
    }

    pub(super) fn unlock_osk_typed(&mut self, text: &str) {
        if self.ignore_input || self.bitlocker.form.is_none() {
            return;
        }
        let Some(input) = input::parse(text, false) else {
            return;
        };
        match input.key {
            Key::Enter => self.unlock_submit(),
            Key::Escape => {}
            key => {
                if let Some(form) = &mut self.bitlocker.form {
                    form.type_key(key);
                }
                self.sync_unlock_form();
            }
        }
    }

    pub(super) fn unlock_osk_close(&mut self) {
        if let Some(form) = &mut self.bitlocker.form {
            form.osk = false;
        }
        self.sync_unlock_form();
    }

    fn unlock_submit(&mut self) {
        let Some(form) = &mut self.bitlocker.form else {
            return;
        };
        if !form.ready() {
            return;
        }
        form.busy = true;
        form.osk = false;
        form.error = None;
        let (device, key) = (form.device.clone(), form.key());
        self.sync_unlock_form();
        let token = self.bitlocker.form_gen.bump();
        std::thread::spawn(move || {
            let result = drives::unlock(&device, &key);
            let places = drives::places();
            post(move |app| app.unlock_done(token, key, result, places));
        });
    }

    fn unlock_done(
        &mut self,
        token: u64,
        key: String,
        result: Result<(), UnlockError>,
        places: Vec<Place>,
    ) {
        let generation = self.files.places_gen.bump();
        self.finish_mount(generation, places);
        if !self.bitlocker.form_gen.is(token) {
            return;
        }
        let Some(form) = &mut self.bitlocker.form else {
            return;
        };
        match result {
            Ok(()) => {
                if let Some(volume) = form.volume.clone()
                    && (!form.passphrase_only || self.data.on_stick())
                {
                    let (remember, is_luks) = (form.remember, form.passphrase_only);
                    let mut remembered = self.bitlocker.remembered();
                    remembered.manually_locked_luks.remove(&volume);
                    if remember {
                        remembered.keys.put(volume, key);
                        remembered.keys.save(&*self.store);
                    } else if is_luks && remembered.keys.forget(&volume) {
                        remembered.keys.save(&*self.store);
                    }
                }
                self.close_unlock_form();
            }
            Err(error) => {
                form.failed(error);
                self.sync_unlock_form();
            }
        }
    }

    pub(super) fn drive_menu(&self, path: &Path) -> Option<Vec<&'static str>> {
        let opened = drives::opened_volume(path);
        let saved = self
            .drive_key_id(path, opened.as_ref())
            .is_some_and(|v| self.bitlocker.remembered().keys.get(&v).is_some());
        let items: Vec<&'static str> = opened
            .is_some()
            .then_some(LOCK)
            .into_iter()
            .chain(saved.then_some(FORGET_KEY))
            .collect();
        (!items.is_empty()).then_some(items)
    }

    fn drive_key_id(&self, path: &Path, opened: Option<&(PathBuf, Encryption)>) -> Option<String> {
        if let Some((device, format)) = opened {
            return drives::volume_id(device, *format);
        }
        let format = self
            .files
            .places_cache
            .as_deref()?
            .iter()
            .find(|place| place.path == path)?
            .encryption?;
        drives::volume_id(path, format)
    }

    pub(super) fn drive_menu_picked(&mut self, path: PathBuf, choice: &str) {
        match choice {
            LOCK => {
                if let Some((device, Encryption::Luks)) = drives::opened_volume(&path)
                    && let Some(volume) = drives::volume_id(&device, Encryption::Luks)
                {
                    self.bitlocker
                        .remembered()
                        .manually_locked_luks
                        .insert(volume);
                }
                std::thread::spawn(move || {
                    let locked = drives::lock(&path);
                    let places = drives::places();
                    post(move |app| {
                        if let Err(e) = locked {
                            eprintln!("mio: cannot lock {}: {e:#}", path.display());
                            app.push_toast(Toast::new(
                                Kind::Warn,
                                "lock",
                                "Cannot lock this drive",
                            ));
                        }
                        let generation = app.files.places_gen.bump();
                        app.finish_mount(generation, places);
                    });
                });
            }
            FORGET_KEY => {
                let opened = drives::opened_volume(&path);
                if let Some(volume) = self.drive_key_id(&path, opened.as_ref()) {
                    let mut remembered = self.bitlocker.remembered();
                    if remembered.keys.forget(&volume) {
                        remembered.keys.save(&*self.store);
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Overlay>();
    g.on_unlock_mode(|i| {
        with_app(move |a| a.unlock_mode(i.max(0) as usize));
    });
    g.on_unlock_tapped(|| {
        with_app(App::unlock_tapped);
    });
    g.on_unlock_remember_chip(|| {
        with_app(App::unlock_remember_chip);
    });
    g.on_unlock_cancel(|| {
        with_app(App::close_unlock_form);
    });
    g.on_unlock_submit(|| {
        with_app(App::unlock_submit);
    });
}
