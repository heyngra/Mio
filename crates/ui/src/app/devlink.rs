use std::time::Duration;

use mio_dev::wire::{Pairing, ToApp, ToDevd};
use mio_system::Cancel;
use slint::{ComponentHandle, Timer, TimerMode};

use super::{App, with_app};
use crate::overlays::{Kind, Modal};
use crate::screen::Action;

const CERT: &str = "dev_cert";
const KEY: &str = "dev_key";
const PAIRED: &str = "dev_paired";
const CONTROL: &str = "dev_control";
const CONFIRM_CONTROL: &str = "dev-control";
const ASK: &str = "dev-pair";
const RETRY: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct DevLink {
    pub(super) paired: Vec<Pairing>,
    pub(super) control: bool,
    ask: Option<u64>,
    retry: Timer,
    cancel: Cancel,
    #[cfg(unix)]
    writer: Option<std::os::unix::net::UnixStream>,
}

impl App {
    pub(super) fn load_pairings(&mut self) {
        self.devlink.paired = self
            .store
            .setting(PAIRED)
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default();
        self.devlink.control = self
            .store
            .setting(CONTROL)
            .ok()
            .flatten()
            .is_some_and(|v| v == "on");
    }

    fn save_pairings(&mut self) {
        let value = serde_json::to_string(&self.devlink.paired).unwrap_or_default();
        if self.store.set_setting(PAIRED, &value).is_err() {
            self.save_failed = true;
        }
    }

    pub(super) fn dev_link(&mut self, on: bool) {
        self.devlink.retry.stop();
        if !on {
            self.dev_disconnect();
            if self.devlink.ask.take().is_some() {
                self.overlays.close_modal(ASK);
                self.sync_overlays();
            }
            return;
        }
        self.dev_connect();
    }

    #[cfg(unix)]
    fn dev_disconnect(&mut self) {
        self.devlink.cancel.cancel();
        if let Some(w) = self.devlink.writer.take() {
            let _ = w.shutdown(std::net::Shutdown::Both);
        }
    }

    #[cfg(not(unix))]
    fn dev_disconnect(&mut self) {
        self.devlink.cancel.cancel();
    }

    #[cfg(not(unix))]
    fn dev_connect(&mut self) {}

    #[cfg(unix)]
    fn dev_connect(&mut self) {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;

        if self.devlink.writer.is_some() || !cfg!(target_os = "linux") {
            return;
        }
        let setting = |name| self.store.setting(name).ok().flatten();
        let hello = mio_dev::wire::line(&ToDevd::Hello {
            cert: setting(CERT),
            key: setting(KEY),
            paired: self.devlink.paired.clone(),
            control: self.devlink.control,
        });
        self.devlink.cancel.cancel();
        self.devlink.cancel = Cancel::new();
        let cancel = self.devlink.cancel.clone();
        std::thread::spawn(move || {
            let mut stream = None;
            for _ in 0..40 {
                if let Ok(s) = UnixStream::connect(mio_dev::SOCKET) {
                    stream = Some(s);
                    break;
                }
                if !cancel.sleep(Duration::from_millis(250)) {
                    return;
                }
            }
            let Some(mut stream) = stream else {
                eprintln!("mio: cannot reach mio-devd");
                super::post(App::dev_lost);
                return;
            };
            let (Ok(reader), Ok(writer)) = (stream.try_clone(), stream.try_clone()) else {
                return;
            };
            if stream.write_all(hello.as_bytes()).is_err() {
                super::post(App::dev_lost);
                return;
            }
            super::post(move |app| app.devlink.writer = Some(writer));
            for text in BufReader::new(reader).lines() {
                let Ok(text) = text else { break };
                match serde_json::from_str::<ToApp>(&text) {
                    Ok(m) => super::post(move |app| app.dev_message(m)),
                    Err(e) => eprintln!("mio: bad message from mio-devd: {e}"),
                }
            }
            super::post(App::dev_lost);
        });
    }

    fn dev_lost(&mut self) {
        #[cfg(unix)]
        {
            self.devlink.writer = None;
        }
        if self.devlink.ask.take().is_some() {
            self.overlays.close_modal(ASK);
            self.sync_overlays();
        }
        if !self.developer {
            return;
        }
        self.devlink.retry.start(TimerMode::SingleShot, RETRY, || {
            with_app(move |app| {
                if app.developer {
                    app.dev_connect();
                }
            });
        });
    }

    fn dev_send(&mut self, message: &ToDevd) {
        #[cfg(unix)]
        {
            use std::io::Write;
            if let Some(w) = &mut self.devlink.writer
                && w.write_all(mio_dev::wire::line(message).as_bytes())
                    .is_err()
            {
                self.devlink.writer = None;
            }
        }
        #[cfg(not(unix))]
        let _ = message;
    }

    fn dev_message(&mut self, message: ToApp) {
        match message {
            ToApp::SaveCert { cert, key } => {
                if self.store.set_setting(CERT, &cert).is_err()
                    || self.store.set_setting(KEY, &key).is_err()
                {
                    self.save_failed = true;
                }
            }
            ToApp::AskPair { id, name, code } => {
                self.overlays.close_modal(ASK);
                self.overlays.push_modal(
                    Modal::new(
                        Kind::Info,
                        "code",
                        "Pair with this PC?",
                        "Cancel",
                        Some(Action::DeclinePair),
                    )
                    .secondary("Pair", Some(Action::AcceptPair))
                    .secondary_icon("link")
                    .body(format!("{name}\nCode {code}"))
                    .key(ASK),
                );
                self.devlink.ask = Some(id);
                self.sync_overlays();
            }
            ToApp::Cancel { id } => {
                if self.devlink.ask == Some(id) {
                    self.devlink.ask = None;
                    self.overlays.close_modal(ASK);
                    self.sync_overlays();
                }
            }
            ToApp::AddPairing { pairing } => {
                self.devlink.paired.retain(|p| p.id != pairing.id);
                self.devlink.paired.push(pairing);
                self.save_pairings();
                self.refresh_settings();
            }
            ToApp::AskControl { id, name, code } => {
                self.overlays.close_modal(ASK);
                self.overlays.push_modal(
                    Modal::new(
                        Kind::Warn,
                        "code",
                        "Turn on remote control?",
                        "Cancel",
                        Some(Action::DeclinePair),
                    )
                    .secondary("Turn on", Some(Action::AcceptPair))
                    .secondary_icon("code")
                    .body(format!(
                        "{name}
Code {code}"
                    ))
                    .key(ASK),
                );
                self.devlink.ask = Some(id);
                self.sync_overlays();
            }
            ToApp::SetControl { on } => self.set_control(on, false),
            ToApp::Query { id, what, arg } if what == "type" => {
                let text = arg.as_str().unwrap_or_default().to_owned();
                let ui = self.ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui.upgrade() {
                        use slint::platform::WindowEvent;
                        for ch in text.chars() {
                            let text: slint::SharedString = ch.to_string().into();
                            ui.window()
                                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                            ui.window()
                                .dispatch_event(WindowEvent::KeyReleased { text });
                        }
                    }
                    with_app(move |app| {
                        app.dev_send(&ToDevd::Reply {
                            id,
                            data: serde_json::json!({ "typed": true }),
                        })
                    });
                });
            }
            ToApp::Query { id, what, arg } => {
                let data = match what.as_str() {
                    "update" => self.dev_update(&arg),
                    "update_status" => self.dev_update_status(),
                    "player" => self.dev_player(&arg),
                    "profile" => self.dev_profile(),
                    "flush" => {
                        self.save_before_power();
                        serde_json::json!({ "ok": !self.save_failed })
                    }
                    _ => self.dev_query(&what),
                };
                self.dev_send(&ToDevd::Reply { id, data });
            }
        }
    }

    pub(super) fn answer_pair(&mut self, ok: bool) {
        if let Some(id) = self.devlink.ask.take() {
            self.dev_send(&ToDevd::Answer { id, ok });
        }
    }

    pub(super) fn forget_pairing(&mut self, index: usize) {
        if index >= self.devlink.paired.len() {
            return;
        }
        self.devlink.paired.remove(index);
        self.save_pairings();
        let paired = self.devlink.paired.clone();
        self.dev_send(&ToDevd::Paired { paired });
        self.refresh_settings();
    }

    fn refresh_settings(&mut self) {
        if self.screen == crate::screen::Screen::Settings {
            self.sync_settings();
        }
    }
}

impl App {
    pub(super) fn toggle_remote_control(&mut self) {
        if self.devlink.control {
            self.set_control(false, true);
            return;
        }
        self.overlays.close_modal(CONFIRM_CONTROL);
        self.overlays.push_modal(
            Modal::new(
                Kind::Warn,
                "code",
                "Turn on remote control?",
                "Cancel",
                None,
            )
            .secondary("Turn on", Some(Action::ConfirmRemoteControl))
            .secondary_icon("code")
            .key(CONFIRM_CONTROL),
        );
        self.sync_overlays();
    }

    pub(super) fn set_control(&mut self, on: bool, tell_devd: bool) {
        if self.devlink.control == on {
            return;
        }
        self.devlink.control = on;
        if self
            .store
            .set_setting(CONTROL, if on { "on" } else { "off" })
            .is_err()
        {
            self.save_failed = true;
        }
        if tell_devd {
            self.dev_send(&ToDevd::Control { on });
        }
        self.refresh_settings();
    }
}
