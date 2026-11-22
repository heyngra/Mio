use std::path::PathBuf;

use mio_system::eap::{Enterprise, Inner, Method, Slot, read_blob};
use mio_system::wifi::{self, Network};
use mio_ui_state::eap_form::{EapForm, Field};
use slint::ComponentHandle;

use super::{App, post, with_app};
use crate::input::{self, Input, Key, TextField};
use crate::screen::{Action, BrowseMode, Screen};
use crate::settings::Category;
use crate::{Overlay, OverlayKind};

#[derive(Default)]
pub(super) struct EapUi {
    form: Option<EapForm>,
    network: Option<Network>,
    picking: Option<Slot>,
    origin: Option<Screen>,
    attempt: u64,
}

pub(super) fn saved(store: &dyn mio_store::Store, ssid: &str) -> Option<Enterprise> {
    let text = store
        .setting(&wifi::enterprise_setting_name(ssid))
        .ok()
        .flatten()?;
    serde_json::from_str(&text).ok()
}

impl App {
    pub(super) fn open_eap_form(&mut self, network: Network, error: Option<String>) {
        let mut form = EapForm::new(&network.ssid, saved(&*self.store, &network.ssid));
        form.error = error;
        self.eap.form = Some(form);
        self.eap.network = Some(network);
        self.show_eap_form();
    }

    fn show_eap_form(&mut self) {
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::WifiEnterprise);
        }
        self.sync_eap_form();
    }

    pub(super) fn eap_form_closed(&mut self) {
        if self.eap.picking.is_none() {
            self.eap.form = None;
            self.eap.network = None;
        }
    }

    fn close_eap_form(&mut self) {
        self.eap.form = None;
        self.eap.network = None;
        self.close_sheet();
    }

    fn sync_eap_form(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(form) = &self.eap.form else { return };
        let e = &form.enterprise;
        let g = ui.global::<Overlay>();
        let name = |slot: Slot| form.blob(slot).map_or("", |b| b.name.as_str()).into();
        g.set_eap_title(form.ssid.as_str().into());
        g.set_eap_method(Method::ALL.iter().position(|m| *m == e.method).unwrap_or(0) as i32);
        g.set_eap_inner(Inner::ALL.iter().position(|m| *m == e.inner).unwrap_or(0) as i32);
        g.set_eap_identity(e.identity.as_str().into());
        g.set_eap_password("\u{2022}".repeat(e.password.chars().count()).into());
        g.set_eap_password_label(form.password_label().into());
        g.set_eap_anonymous(e.anonymous.as_str().into());
        g.set_eap_domain(e.domain.as_str().into());
        g.set_eap_ca(name(Slot::Ca));
        g.set_eap_cert(name(Slot::Cert));
        g.set_eap_key(name(Slot::Key));
        g.set_eap_remember(form.remember);
        g.set_eap_skip_check(e.skip_server_check);
        g.set_eap_error(form.error.as_deref().unwrap_or("").into());
        g.set_eap_busy(form.busy);
        g.set_eap_ready(form.ready());
        g.set_eap_osk(form.osk);
        g.set_focused(form.focus.index() as i32);
    }

    pub(super) fn eap_field(&self) -> Option<TextField<'_>> {
        let form = self.eap.form.as_ref()?;
        (!form.busy && form.focus.is_text()).then(|| TextField {
            secret: form.focus == Field::Password,
            ..TextField::plain(form.text(form.focus))
        })
    }

    pub(super) fn input_eap_form(&mut self, input: Input) -> bool {
        let Some(form) = &mut self.eap.form else {
            return false;
        };
        if form.busy {
            if input.key == Key::Escape {
                self.close_eap_form();
            }
            return true;
        }
        let focus = form.focus;
        match input.key {
            Key::Escape if form.osk => form.osk = false,
            Key::Escape => {
                self.close_eap_form();
                return true;
            }
            Key::Enter => {
                self.eap_enter();
                return true;
            }
            Key::Space if !focus.is_text() => {
                self.eap_enter();
                return true;
            }
            key @ (Key::Char(_) | Key::Space | Key::Backspace) => {
                form.type_key(key);
            }
            _ => {
                form.move_focus(input);
            }
        }
        self.sync_eap_form();
        true
    }

    fn eap_enter(&mut self) {
        let Some(form) = &mut self.eap.form else {
            return;
        };
        match form.focus {
            Field::Method => {
                if !form.shift_method(true) {
                    form.set_method(Method::Peap);
                }
                self.sync_eap_form();
            }
            Field::Inner => {
                let next = if form.enterprise.inner == Inner::Pap {
                    Inner::Mschapv2
                } else {
                    Inner::Pap
                };
                form.set_inner(next);
                self.sync_eap_form();
            }
            Field::Ca => self.eap_file(Slot::Ca),
            Field::Cert => self.eap_file(Slot::Cert),
            Field::Key => self.eap_file(Slot::Key),
            Field::Remember => self.eap_remember(),
            Field::SkipCheck => self.eap_skip_check(),
            Field::Cancel => self.close_eap_form(),
            Field::Connect => self.eap_connect(),
            _ if form.ready() => self.eap_connect(),
            _ => {
                form.move_focus(Input::plain(Key::Tab));
                self.sync_eap_form();
            }
        }
    }

    pub(super) fn eap_pad_osk(&mut self) -> bool {
        let Some(form) = &mut self.eap.form else {
            return false;
        };
        if form.busy || form.osk || !form.focus.is_text() {
            return false;
        }
        form.osk = true;
        self.sync_eap_form();
        true
    }

    fn eap_tapped(&mut self, index: usize) {
        let Some(form) = &mut self.eap.form else {
            return;
        };
        let Some(field) = Field::ORDER.get(index).copied().filter(|f| f.is_text()) else {
            return;
        };
        if !form.busy {
            form.focus = field;
            form.osk = true;
        }
        self.sync_eap_form();
    }

    pub(super) fn eap_osk_typed(&mut self, text: &str) {
        if self.ignore_input || self.eap.form.is_none() {
            return;
        }
        let Some(input) = input::parse(text, false) else {
            return;
        };
        match input.key {
            Key::Enter => self.eap_enter(),
            Key::Escape => {}
            key => {
                if let Some(form) = &mut self.eap.form {
                    form.type_key(key);
                }
                self.sync_eap_form();
            }
        }
    }

    pub(super) fn eap_osk_close(&mut self) {
        if let Some(form) = &mut self.eap.form {
            form.osk = false;
        }
        self.sync_eap_form();
    }

    fn eap_method(&mut self, method: Method) {
        if let Some(form) = &mut self.eap.form {
            form.focus = Field::Method;
            form.set_method(method);
        }
        self.sync_eap_form();
    }

    fn eap_inner(&mut self, inner: Inner) {
        if let Some(form) = &mut self.eap.form {
            form.focus = Field::Inner;
            form.set_inner(inner);
        }
        self.sync_eap_form();
    }

    fn eap_skip_check(&mut self) {
        if let Some(form) = &mut self.eap.form {
            form.focus = Field::SkipCheck;
            form.toggle_skip_check();
        }
        self.sync_eap_form();
    }

    fn eap_remember(&mut self) {
        if let Some(form) = &mut self.eap.form {
            form.focus = Field::Remember;
            form.remember = !form.remember;
        }
        self.sync_eap_form();
    }

    fn eap_file(&mut self, slot: Slot) {
        let Some(form) = &mut self.eap.form else {
            return;
        };
        if form.busy {
            return;
        }
        form.focus = match slot {
            Slot::Ca => Field::Ca,
            Slot::Cert => Field::Cert,
            Slot::Key => Field::Key,
        };
        if form.clear(slot) {
            self.sync_eap_form();
            return;
        }
        self.eap.picking = Some(slot);
        self.eap.origin = Some(self.screen);
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::None);
        }
        self.handle(Action::OpenBrowser(BrowseMode::PickCert));
    }

    pub(super) fn eap_file_picked(&mut self, path: PathBuf) {
        let Some(slot) = self.eap.picking else {
            return;
        };
        let attempt = self.eap.attempt;
        std::thread::spawn(move || {
            let read = read_blob(&path, slot);
            post(move |app| app.eap_blob_read(attempt, slot, read));
        });
        self.eap_pick_done();
    }

    fn eap_blob_read(
        &mut self,
        attempt: u64,
        slot: Slot,
        read: Option<(mio_system::eap::Blob, Option<mio_system::eap::Blob>)>,
    ) {
        if attempt != self.eap.attempt {
            return;
        }
        if let Some(form) = &mut self.eap.form
            && !form.busy
        {
            form.picked(slot, read);
            self.sync_eap_form();
        }
    }

    pub(super) fn picking_eap_file(&self) -> bool {
        self.screen == Screen::Browser && self.eap.picking.is_some()
    }

    pub(super) fn eap_pick_done(&mut self) {
        self.eap.picking = None;
        if let Some(browser) = &mut self.browser {
            browser.mode = BrowseMode::Play;
        }
        match self.eap.origin.take() {
            Some(Screen::Settings) | None => self.open_settings_at(Category::Network, None),
            Some(screen) => {
                self.screen = screen;
                self.show_screen();
            }
        }
        if self.eap.form.is_some() {
            self.show_eap_form();
        }
    }

    fn eap_connect(&mut self) {
        let Some(form) = &mut self.eap.form else {
            return;
        };
        if !form.ready() {
            return;
        }
        let Some(network) = self.eap.network.clone() else {
            return;
        };
        let Some(client) = self.net.client.clone() else {
            return;
        };
        form.busy = true;
        form.osk = false;
        form.error = None;
        let enterprise = form.enterprise.clone();
        let remember = form.remember;
        self.eap.attempt += 1;
        let attempt = self.eap.attempt;
        let previous = saved(&*self.store, &network.ssid);
        self.sync_eap_form();
        std::thread::spawn(move || {
            let result = wifi::save_enterprise(&network.ssid, &enterprise, false)
                .map_err(|e| format!("{e:#}"))
                .and_then(|()| super::system::connect_enterprise(&client, &network));
            if result.is_err() {
                let restored = previous
                    .is_some_and(|old| wifi::save_enterprise(&network.ssid, &old, false).is_ok());
                if !restored {
                    wifi::forget_profile(&network.ssid);
                }
            }
            post(move |app| app.eap_finished(attempt, network, enterprise, remember, result));
        });
    }

    fn eap_finished(
        &mut self,
        attempt: u64,
        network: Network,
        enterprise: Enterprise,
        remember: bool,
        result: Result<(), String>,
    ) {
        let current =
            attempt == self.eap.attempt && self.eap.form.as_ref().is_some_and(|form| form.busy);
        match result {
            Ok(()) => {
                let key = wifi::enterprise_setting_name(&network.ssid);
                let stored = if remember {
                    serde_json::to_string(&enterprise)
                        .map_err(anyhow::Error::from)
                        .and_then(|text| self.store.set_setting(&key, &text))
                } else {
                    self.store.remove_setting(&key)
                };
                if let Err(e) = stored {
                    eprintln!("mio: cannot keep the sign-in for {}: {e:#}", network.ssid);
                }
                if current {
                    self.close_eap_form();
                }
                self.net.list.error = None;
                self.net.refreshing = false;
                self.wifi_refresh();
            }
            Err(why) => {
                if current && let Some(form) = &mut self.eap.form {
                    form.failed(why);
                    self.sync_eap_form();
                }
            }
        }
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Overlay>();
    g.on_eap_tapped(|i| {
        with_app(move |a| a.eap_tapped(i.max(0) as usize));
    });
    g.on_eap_method_picked(|i| {
        let method = Method::ALL
            .get(i.max(0) as usize)
            .copied()
            .unwrap_or_default();
        with_app(move |a| a.eap_method(method));
    });
    g.on_eap_inner_picked(|i| {
        let inner = Inner::ALL
            .get(i.max(0) as usize)
            .copied()
            .unwrap_or_default();
        with_app(move |a| a.eap_inner(inner));
    });
    g.on_eap_ca_chip(|| {
        with_app(|a| a.eap_file(Slot::Ca));
    });
    g.on_eap_cert_chip(|| {
        with_app(|a| a.eap_file(Slot::Cert));
    });
    g.on_eap_key_chip(|| {
        with_app(|a| a.eap_file(Slot::Key));
    });
    g.on_eap_remember_chip(|| {
        with_app(App::eap_remember);
    });
    g.on_eap_skip_chip(|| {
        with_app(App::eap_skip_check);
    });
    g.on_eap_cancel(|| {
        with_app(App::close_eap_form);
    });
    g.on_eap_connect(|| {
        with_app(App::eap_connect);
    });
}
