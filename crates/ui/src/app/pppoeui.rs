use mio_system::pppoe::{self, Config, Status};
use mio_ui_state::pppoe_form::{Field, PppoeForm, PppoeView};
use slint::ComponentHandle;

use super::{App, post, with_app};
use crate::input::{self, Input, Key, TextField};
use crate::screen::Screen;
use crate::{Overlay, OverlayKind};

#[derive(Default)]
pub(super) struct PppoeUi {
    form: Option<PppoeForm>,
    pub(super) status: Status,
    busy: bool,
    attempt: u64,
}

pub(super) fn saved(store: &dyn mio_store::Store) -> Option<Config> {
    let text = store.setting(pppoe::SETTING_KEY).ok().flatten()?;
    serde_json::from_str(&text).ok()
}

impl App {
    pub(super) fn init_pppoe(&mut self) {
        if !cfg!(target_os = "linux") {
            return;
        }
        let current = pppoe::status();
        self.pppoe.status = current.clone();
        if current.connected {
            return;
        }
        let Some(config) = saved(&*self.store) else {
            return;
        };
        if !mio_system::wired_present() {
            return;
        }
        self.pppoe.busy = true;
        self.pppoe.attempt += 1;
        let attempt = self.pppoe.attempt;
        std::thread::spawn(move || {
            let result = pppoe::connect(&config);
            post(move |app| app.pppoe_auto_finished(attempt, result));
        });
    }

    fn pppoe_auto_finished(&mut self, attempt: u64, result: anyhow::Result<Status>) {
        if attempt != self.pppoe.attempt {
            return;
        }
        self.pppoe.busy = false;
        match result {
            Ok(status) => {
                self.pppoe.status = status;
                self.network_up();
            }
            Err(e) => {
                eprintln!("mio: PPPoE auto-connect failed: {e:#}");
                self.pppoe.status = pppoe::status();
            }
        }
        self.refresh_pppoe_views();
    }

    pub(super) fn refresh_pppoe_status(&mut self) {
        if !cfg!(target_os = "linux") {
            return;
        }
        let now = pppoe::status();
        if now != self.pppoe.status {
            self.pppoe.status = now;
            if let Some(form) = &mut self.pppoe.form {
                form.connected = self.pppoe.status.connected;
                form.ipv4 = self.pppoe.status.ipv4.map(|ip| ip.to_string());
            }
            self.sync_pppoe_form();
            self.refresh_pppoe_views();
        }
    }

    pub(super) fn pppoe_view(&self) -> PppoeView {
        let saved_user = saved(&*self.store).map(|c| c.username);
        PppoeView {
            connected: self.pppoe.status.connected,
            busy: self.pppoe.busy,
            ipv4: self.pppoe.status.ipv4.map(|ip| ip.to_string()),
            username: saved_user,
        }
    }

    pub(super) fn open_pppoe_form(&mut self) {
        if cfg!(target_os = "linux") {
            self.pppoe.status = pppoe::status();
        }
        let saved_cfg = saved(&*self.store);
        let ipv4 = self.pppoe.status.ipv4.map(|ip| ip.to_string());
        let mut form = PppoeForm::new(saved_cfg, self.pppoe.status.connected, ipv4);
        form.busy = self.pppoe.busy;
        self.pppoe.form = Some(form);
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::Pppoe);
        }
        self.sync_pppoe_form();
    }

    pub(super) fn pppoe_form_closed(&mut self) {
        self.pppoe.form = None;
    }

    fn close_pppoe_form(&mut self) {
        self.pppoe.form = None;
        self.close_sheet();
    }

    fn sync_pppoe_form(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(form) = &self.pppoe.form else { return };
        let g = ui.global::<Overlay>();
        g.set_pppoe_subtitle(form.subtitle().into());
        g.set_pppoe_username(form.username.as_str().into());
        g.set_pppoe_password("\u{2022}".repeat(form.password.chars().count()).into());
        g.set_pppoe_service(form.service.as_str().into());
        g.set_pppoe_vlan(form.vlan.as_str().into());
        g.set_pppoe_remember(form.remember);
        g.set_pppoe_has_saved(form.has_saved);
        g.set_pppoe_connected(form.connected);
        g.set_pppoe_will_disconnect(form.will_disconnect());
        g.set_pppoe_action_label(form.action_label().into());
        g.set_pppoe_error(form.error.as_deref().unwrap_or("").into());
        g.set_pppoe_busy(form.busy);
        g.set_pppoe_ready(form.ready());
        g.set_pppoe_osk(form.osk);
        g.set_focused(form.focus.index() as i32);
    }

    pub(super) fn pppoe_focus(&self) -> i32 {
        self.pppoe
            .form
            .as_ref()
            .map_or(-1, |f| f.focus.index() as i32)
    }

    pub(super) fn pppoe_field(&self) -> Option<TextField<'_>> {
        let form = self.pppoe.form.as_ref()?;
        (!form.busy && form.focus.is_text()).then(|| TextField {
            secret: form.focus == Field::Password,
            ..TextField::plain(form.text(form.focus))
        })
    }

    pub(super) fn input_pppoe_form(&mut self, input: Input) -> bool {
        let Some(form) = &mut self.pppoe.form else {
            return false;
        };
        if form.busy {
            if input.key == Key::Escape {
                self.close_pppoe_form();
            }
            return true;
        }
        let focus = form.focus;
        match input.key {
            Key::Escape if form.osk => form.osk = false,
            Key::Escape => {
                self.close_pppoe_form();
                return true;
            }
            Key::Enter => {
                self.pppoe_enter();
                return true;
            }
            Key::Space if !focus.is_text() => {
                self.pppoe_enter();
                return true;
            }
            key @ (Key::Char(_) | Key::Space | Key::Backspace) => {
                form.type_key(key);
            }
            _ => {
                form.move_focus(input);
            }
        }
        self.sync_pppoe_form();
        true
    }

    fn pppoe_enter(&mut self) {
        let Some(form) = &mut self.pppoe.form else {
            return;
        };
        match form.focus {
            Field::Remember => self.pppoe_remember(),
            Field::Forget => self.pppoe_forget(),
            Field::Cancel => self.close_pppoe_form(),
            Field::Connect => self.pppoe_submit(),
            _ if form.ready() => self.pppoe_submit(),
            _ => {
                form.move_focus(Input::plain(Key::Tab));
                self.sync_pppoe_form();
            }
        }
    }

    pub(super) fn pppoe_pad_osk(&mut self) -> bool {
        let Some(form) = &mut self.pppoe.form else {
            return false;
        };
        if form.busy || form.osk || !form.focus.is_text() {
            return false;
        }
        form.osk = true;
        self.sync_pppoe_form();
        true
    }

    fn pppoe_tapped(&mut self, index: usize) {
        let Some(form) = &mut self.pppoe.form else {
            return;
        };
        let Some(field) = Field::ORDER.get(index).copied().filter(|f| f.is_text()) else {
            return;
        };
        if !form.busy {
            form.focus = field;
            form.osk = true;
        }
        self.sync_pppoe_form();
    }

    pub(super) fn pppoe_osk_typed(&mut self, text: &str) {
        if self.ignore_input || self.pppoe.form.is_none() {
            return;
        }
        let Some(input) = input::parse(text, false) else {
            return;
        };
        match input.key {
            Key::Enter => self.pppoe_enter(),
            Key::Escape => {}
            key => {
                if let Some(form) = &mut self.pppoe.form {
                    form.type_key(key);
                }
                self.sync_pppoe_form();
            }
        }
    }

    pub(super) fn pppoe_osk_close(&mut self) {
        if let Some(form) = &mut self.pppoe.form {
            form.osk = false;
        }
        self.sync_pppoe_form();
    }

    fn pppoe_remember(&mut self) {
        if let Some(form) = &mut self.pppoe.form {
            form.focus = Field::Remember;
            form.remember = !form.remember;
        }
        self.sync_pppoe_form();
    }

    fn pppoe_forget(&mut self) {
        let Some(form) = &mut self.pppoe.form else {
            return;
        };
        if form.busy {
            return;
        }
        let _ = self.store.remove_setting(pppoe::SETTING_KEY);
        let was_connected = self.pppoe.status.connected;
        form.has_saved = false;
        form.username.clear();
        form.password.clear();
        form.service.clear();
        form.vlan.clear();
        form.focus = Field::Username;
        form.error = None;
        if was_connected {
            self.pppoe_disconnect();
        } else {
            self.sync_pppoe_form();
            self.refresh_pppoe_views();
        }
    }

    fn pppoe_submit(&mut self) {
        let Some(form) = &self.pppoe.form else {
            return;
        };
        if form.busy {
            return;
        }
        if form.will_disconnect() {
            self.pppoe_disconnect();
            return;
        }
        let config = match form.config() {
            Ok(cfg) => cfg,
            Err(msg) => {
                if let Some(form) = &mut self.pppoe.form {
                    form.error = Some(msg.to_string());
                }
                self.sync_pppoe_form();
                return;
            }
        };
        let remember = form.remember;
        if let Some(form) = &mut self.pppoe.form {
            form.busy = true;
            form.osk = false;
            form.error = None;
        }
        self.pppoe.busy = true;
        self.pppoe.attempt += 1;
        let attempt = self.pppoe.attempt;
        self.sync_pppoe_form();
        self.refresh_pppoe_views();

        std::thread::spawn(move || {
            let result = pppoe::connect(&config);
            post(move |app| app.pppoe_connect_finished(attempt, config, remember, result));
        });
    }

    fn pppoe_connect_finished(
        &mut self,
        attempt: u64,
        config: Config,
        remember: bool,
        result: anyhow::Result<Status>,
    ) {
        if attempt != self.pppoe.attempt {
            return;
        }
        self.pppoe.busy = false;
        match result {
            Ok(status) => {
                self.pppoe.status = status;
                if remember {
                    if let Ok(json) = serde_json::to_string(&config) {
                        let _ = self.store.set_setting(pppoe::SETTING_KEY, &json);
                    }
                } else {
                    let _ = self.store.remove_setting(pppoe::SETTING_KEY);
                }
                self.close_pppoe_form();
                self.network_up();
                self.refresh_pppoe_views();
            }
            Err(e) => {
                self.pppoe.status = pppoe::status();
                if let Some(form) = &mut self.pppoe.form {
                    form.busy = false;
                    form.error = Some(format!("{e:#}"));
                }
                self.sync_pppoe_form();
                self.refresh_pppoe_views();
            }
        }
    }

    fn pppoe_disconnect(&mut self) {
        if let Some(form) = &mut self.pppoe.form {
            form.busy = true;
            form.osk = false;
            form.error = None;
        }
        self.pppoe.busy = true;
        self.pppoe.attempt += 1;
        let attempt = self.pppoe.attempt;
        self.sync_pppoe_form();
        self.refresh_pppoe_views();

        std::thread::spawn(move || {
            let result = pppoe::disconnect();
            post(move |app| app.pppoe_disconnect_finished(attempt, result));
        });
    }

    fn pppoe_disconnect_finished(&mut self, attempt: u64, result: anyhow::Result<()>) {
        if attempt != self.pppoe.attempt {
            return;
        }
        self.pppoe.busy = false;
        self.pppoe.status = pppoe::status();
        if let Err(e) = result {
            if let Some(form) = &mut self.pppoe.form {
                form.busy = false;
                form.error = Some(format!("{e:#}"));
            }
            self.sync_pppoe_form();
        } else {
            self.close_pppoe_form();
            self.refresh_net_status();
        }
        self.refresh_pppoe_views();
    }

    fn refresh_pppoe_views(&mut self) {
        self.sync_status();
        self.sync_sheet();
        if self.screen == Screen::Settings {
            self.sync_settings();
        }
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Overlay>();
    g.on_pppoe_tapped(|i| {
        with_app(move |a| a.pppoe_tapped(i as usize));
    });
    g.on_pppoe_remember_chip(|| {
        with_app(App::pppoe_remember);
    });
    g.on_pppoe_forget_chip(|| {
        with_app(App::pppoe_forget);
    });
    g.on_pppoe_cancel(|| {
        with_app(App::close_pppoe_form);
    });
    g.on_pppoe_connect(|| {
        with_app(App::pppoe_submit);
    });
}
