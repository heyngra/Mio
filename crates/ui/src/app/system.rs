use std::sync::atomic::Ordering;
use std::time::Duration;

use mio_system::stick::Stick;
use mio_system::wifi::{self, Link, Network, Wifi};
use mio_system::{Backlight, Cancel, LAYOUTS, current_layout, request_layout, routed, wired_up};
use slint::TimerMode;

use super::{App, post, with_app};
use crate::onboarding::{self, Step};
use crate::overlays::{Kind, Modal, Toast};
use crate::screen::{Action, Screen};
use crate::settings::DataState;
use crate::wifi_screen::{Adapter, HiddenJoin, HiddenNext, HiddenStep, PASSWORD_RULE, WifiState};

pub(super) const WIFI_REFRESH: Duration = Duration::from_secs(5);
const FIRST_RESULTS: Duration = Duration::from_millis(2500);
const ROUTE_POLL: Duration = Duration::from_secs(2);

pub struct Hardware {
    pub backlight: Option<Backlight>,
}

impl Hardware {
    pub fn probe() -> Self {
        Self {
            backlight: Backlight::find(),
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) enum NetStatus {
    #[default]
    Unknown,
    NotConnected,
    NoWifi,
    Off,
    Connected(String),
}

impl NetStatus {
    pub(super) fn offline(&self) -> bool {
        !matches!(self, NetStatus::Connected(ssid) if !ssid.is_empty())
    }

    pub(super) fn label(&self) -> &str {
        match self {
            NetStatus::Unknown => "",
            NetStatus::NotConnected => "Not connected",
            NetStatus::NoWifi => "No Wi-Fi",
            NetStatus::Off => "Wi-Fi off",
            NetStatus::Connected(ssid) => ssid,
        }
    }
}

pub(super) struct NetUi {
    pub(super) list: crate::wifi_screen::WifiState,
    pub(super) client: Option<mio_system::wifi::Wifi>,
    pub(super) refreshing: bool,
    pub(super) timer: slint::Timer,
    first: slint::Timer,
    background: Cancel,
    pub(super) wired: bool,
    pub(super) password_for: Option<mio_system::wifi::Network>,
    pub(super) hidden: Option<HiddenJoin>,
    pub(super) link: Link,
    pub(super) status: NetStatus,
    pub(super) off: bool,
    pub(super) picked: bool,
    pub(super) password: String,
    pub(super) pw_typing: bool,
    pub(super) pw_osk: bool,
    pub(super) pw_caret: usize,
    pub(super) show_password: bool,
}

impl NetUi {
    pub(super) fn new() -> Self {
        Self {
            list: crate::wifi_screen::WifiState::new(),
            client: None,
            refreshing: false,
            timer: slint::Timer::default(),
            first: slint::Timer::default(),
            background: Cancel::new(),
            wired: wired_up(),
            password_for: None,
            hidden: None,
            link: Link::default(),
            status: NetStatus::Unknown,
            off: false,
            picked: false,
            password: String::new(),
            pw_typing: false,
            pw_osk: false,
            pw_caret: 0,
            show_password: false,
        }
    }
    fn clear_password(&mut self) {
        self.password_for = None;
        self.password.clear();
        self.pw_caret = 0;
        self.pw_typing = false;
        self.pw_osk = false;
        self.show_password = false;
    }
}

impl App {
    pub(super) fn toggle_developer_mode(&mut self) {
        if self.developer_busy {
            return;
        }
        if self.developer || self.developer_pending {
            self.set_developer_mode(false);
            return;
        }
        self.overlays.push_modal(
            Modal::new(
                Kind::Warn,
                "triangle-alert",
                "Turn on developer mode?",
                "Turn on",
                Some(Action::DeveloperModeOn),
            )
            .body("Paired PCs can run commands as root on this machine.")
            .secondary("Cancel", None)
            .danger()
            .key("developer-mode"),
        );
        self.sync_overlays();
    }

    pub(super) fn set_developer_mode(&mut self, on: bool) {
        if self.developer_busy || on == (self.developer || self.developer_pending) {
            return;
        }
        if !cfg!(target_os = "linux") {
            if on {
                self.developer_pending = true;
                self.refresh_developer_row();
            } else {
                self.developer_mode_is(mio_system::DeveloperMode::Off);
            }
            return;
        }
        self.developer_busy = true;
        std::thread::spawn(move || {
            let result = mio_system::try_developer_services(on);
            post(move |app| app.developer_mode_finished(result, true));
        });
    }

    fn developer_mode_finished(
        &mut self,
        result: anyhow::Result<mio_system::DeveloperMode>,
        notify: bool,
    ) {
        self.developer_busy = false;
        match result {
            Ok(mode) => self.developer_mode_is(mode),
            Err(error) => {
                eprintln!("mio: developer mode: {error:#}");
                if notify {
                    self.push_toast(
                        Toast::new(
                            Kind::Warn,
                            "triangle-alert",
                            "Developer mode operation failed",
                        )
                        .body(format!("{error:#}")),
                    );
                }
            }
        }
    }

    pub(super) fn developer_mode_is(&mut self, mode: mio_system::DeveloperMode) {
        let on = mode == mio_system::DeveloperMode::On;
        self.developer_pending = mode == mio_system::DeveloperMode::Pending;
        let wanted = on || self.developer_pending;
        if self.store.flag(DEVELOPER, false) != wanted {
            self.persisted("developer mode", self.store.set_flag(DEVELOPER, wanted));
        }
        if self.developer != on {
            self.developer = on;
            if !on {
                self.set_control(false, false);
                self.drop_update_request();
            }
            self.player.set_log_level(if on { "v" } else { "warn" });
            self.dev_link(on);
        }
        self.refresh_developer_row();
    }

    fn refresh_developer_row(&mut self) {
        if self.screen == Screen::Settings {
            self.sync_settings();
        }
    }

    pub(super) fn init_system(&mut self) {
        if let (Some(light), Some(percent)) = (&self.energy.backlight, self.prefs.brightness)
            && let Err(e) = light.set_percent(percent)
        {
            eprintln!("mio: cannot set the brightness: {e:#}");
        }
        let saved = self.restore_wifi_profiles();
        self.auto_join(saved);
        self.init_pppoe();
        watch_routes();
        self.init_releases();
        self.check_boot();
        self.restore_sleep();
        self.init_vpn();
        self.init_sound();
        self.init_bluetooth();
        self.load_pairings();
        let wanted = self.store.flag(DEVELOPER, false);
        if cfg!(target_os = "linux") {
            self.developer_busy = true;
            std::thread::spawn(move || {
                let result = mio_system::try_developer_at_start(wanted);
                post(move |app| app.developer_mode_finished(result, false));
            });
        }
        if let Err(e) = mio_system::keys::watch(
            |key, source| {
                let source = source.clone();
                post(move |app| app.media_key(key, &source))
            },
            |event| post(move |app| app.pad_event(event)),
        ) {
            eprintln!("mio: media keys unavailable: {e:#}");
        }
        if self.data == DataState::Stick
            && let Some(stick) = self.stick.clone()
            && let Err(e) = stick.watch(|| post(App::stick_removed))
        {
            eprintln!("mio: cannot watch the stick: {e:#}");
        }
        if matches!(
            self.data,
            DataState::NoRoom | DataState::Failed | DataState::Ventoy
        ) && let Some(boot) = Stick::boot()
            && let Err(e) = boot.watch(|| post(App::boot_stick_removed))
        {
            eprintln!("mio: cannot watch the boot stick: {e:#}");
        }
        if let Err(e) = Stick::watch_drives(|| post(App::drives_changed)) {
            eprintln!("mio: cannot watch for drives: {e:#}");
        }
        let back = |back| post(move |app| app.stick_returned(back));
        let attached = self.stick_attached.clone();
        let watched = match &self.stick {
            Some(stick) => stick.watch_return(attached, back).map(Some),
            None if matches!(self.data, DataState::Removed | DataState::NoRoom) => {
                mio_system::stick::watch_return_at(
                    mio_system::stick::STICK_MOUNT.into(),
                    Vec::new(),
                    attached,
                    back,
                )
                .map(Some)
            }
            None => Ok(None),
        };
        match watched {
            Ok(watcher) => self.stick_return = watcher,
            Err(e) => eprintln!("mio: cannot watch for the stick coming back: {e:#}"),
        }
        if mio_system::stick::running_from_stick() {
            let body = if mio_system::stick::ram_copy_failed() {
                "Copying Mio into memory failed"
            } else {
                "Not enough RAM to copy Mio into memory"
            };
            self.push_toast(
                Toast::new(Kind::Warn, "usb", "Running from the stick")
                    .body(body)
                    .logged(),
            );
        }
        if self.unbound {
            self.push_toast(
                Toast::new(Kind::Warn, "usb", "Data on this PC isn't protected")
                    .body("Anyone with the stick can read it.")
                    .logged(),
            );
        }
        self.refresh_net_status();
        self.guess_timezone_once();
        let onboarded = self
            .store
            .setting(onboarding::ONBOARDED)
            .ok()
            .flatten()
            .is_some()
            || std::env::var_os("MIO_SKIP_ONBOARDING").is_some();
        let saved = self.store.setting(onboarding::STEP).ok().flatten();
        if let Some(step) = onboarding::start_step(onboarded, saved.as_deref()) {
            if saved.is_none() {
                self.default_to_amoled();
            }
            self.begin_onboarding(step);
        }
        if self.data == DataState::Ventoy {
            self.overlays.push_modal(
                Modal::new(
                    Kind::Info,
                    "usb",
                    "Save data on this Ventoy USB?",
                    "Allow",
                    Some(Action::VentoySetup),
                )
                .body(
                    "Mio can create a 64 MiB file (/ventoy/mio-data.dat) on your Ventoy stick \
                     to save settings, Wi-Fi, and watch history. Your partition table and other \
                     files are not touched.",
                )
                .secondary("Not now", None)
                .key("ventoy-setup"),
            );
            self.sync_overlays();
        }
    }

    fn setup_ventoy_storage(&mut self) {
        self.overlays.push_modal(
            Modal::new(
                Kind::Info,
                "loader-circle",
                "Setting up Ventoy storage...",
                "Please wait",
                None,
            )
            .body("Creating /ventoy/mio-data.dat on your USB stick.")
            .key("ventoy-busy"),
        );
        self.sync_overlays();
        std::thread::spawn(|| {
            let result = mio_system::stick::setup_ventoy_data();
            post(move |app| app.ventoy_setup_finished(result));
        });
    }

    fn ventoy_setup_finished(&mut self, result: anyhow::Result<()>) {
        self.overlays.close_modal("ventoy-busy");
        match result {
            Ok(()) => {
                eprintln!("mio: Ventoy storage is ready, restarting to use it");
                mio_sources::drives::close_all();
                std::process::exit(129);
            }
            Err(e) => {
                self.sync_overlays();
                eprintln!("mio: cannot set up Ventoy storage: {e:#}");
                self.push_toast(
                    Toast::new(Kind::Warn, "usb", "Could not set up storage")
                        .body(e.to_string())
                        .logged(),
                );
            }
        }
    }

    pub(super) fn refresh_net_status(&mut self) {
        if !cfg!(target_os = "linux") {
            return;
        }
        if self.net.off {
            return;
        }
        let cancel = self.net.background.clone();
        std::thread::spawn(move || {
            let (status, link) = match Wifi::open_until(&cancel) {
                Ok(w) => match w.connected_ssid() {
                    Ok(Some(ssid)) => (NetStatus::Connected(ssid), w.link().unwrap_or_default()),
                    _ => (NetStatus::NotConnected, Link::default()),
                },
                Err(_) => (NetStatus::NoWifi, Link::default()),
            };
            post(move |app| {
                if !cancel.is_cancelled() && (app.net.status != status || app.net.link != link) {
                    app.net.status = status;
                    app.net.link = link;
                    app.sync_status();
                    if app.screen == Screen::Settings {
                        app.show_screen();
                    }
                }
            });
        });
    }

    fn restore_wifi_profiles(&self) -> Vec<String> {
        if !cfg!(target_os = "linux") {
            return Vec::new();
        }
        let Ok(saved) = self.store.settings_with_prefix("wifi.") else {
            return Vec::new();
        };
        let mut names = Vec::new();
        for (name, passphrase) in saved {
            let Some(ssid) = wifi::ssid_from_setting(&name) else {
                continue;
            };
            let hidden = matches!(
                self.store.setting(&wifi::hidden_setting_name(&ssid)),
                Ok(Some(_))
            );
            match wifi::save_profile(&ssid, &passphrase, hidden, true) {
                Ok(()) => names.push(ssid),
                Err(e) => eprintln!("mio: cannot restore the Wi-Fi profile for {ssid}: {e}"),
            }
        }
        if let Ok(enterprise) = self.store.settings_with_prefix("wifi-8021x.") {
            for (name, text) in enterprise {
                let Some(ssid) = wifi::ssid_from_enterprise_setting(&name) else {
                    continue;
                };
                let Ok(profile) = serde_json::from_str::<mio_system::eap::Enterprise>(&text) else {
                    continue;
                };
                match wifi::save_enterprise(&ssid, &profile, true) {
                    Ok(()) => names.push(ssid),
                    Err(e) => eprintln!("mio: cannot restore the Wi-Fi sign-in for {ssid}: {e:#}"),
                }
            }
        }
        names
    }

    fn auto_join(&self, saved: Vec<String>) {
        if !cfg!(target_os = "linux") || saved.is_empty() || self.net.off {
            return;
        }
        let cancel = self.net.background.clone();
        std::thread::spawn(move || {
            let Ok(client) = Wifi::open_until(&cancel) else {
                return;
            };
            let mut scanned = false;
            let found = wifi::wait(
                &cancel,
                Duration::from_secs(15),
                Duration::from_secs(1),
                || {
                    if let Ok(Some(ssid)) = client.connected_ssid() {
                        return Some(Err(ssid));
                    }
                    if !scanned {
                        scanned = client.scan().is_ok();
                    }
                    let networks = client.networks().unwrap_or_default();
                    networks
                        .into_iter()
                        .find(|n| saved.contains(&n.ssid))
                        .map(Ok)
                },
            );
            match found {
                Some(Err(ssid)) => post(move |app| app.joined(ssid)),
                Some(Ok(network)) => {
                    let ssid = network.ssid.clone();
                    match connect_blocking(&client, &network, None, &cancel) {
                        Ok(()) => post(move |app| app.joined(ssid)),
                        Err(e) => eprintln!("mio: cannot join {ssid} at start: {e}"),
                    }
                }
                None => {}
            }
        });
    }

    fn joined(&mut self, ssid: String) {
        self.net.status = NetStatus::Connected(ssid);
        self.meta.data.retry(&self.scanned);
        self.sync_status();
        if self.screen == Screen::Settings {
            self.show_screen();
        }
    }

    pub(super) fn open_wifi(&mut self) {
        self.screen = Screen::Wifi;
        self.net.picked = false;
        self.net.list = WifiState::new();
        self.net.hidden = None;
        self.net.clear_password();
        self.show_screen();
        self.wifi_refresh();
        self.net
            .first
            .start(TimerMode::SingleShot, FIRST_RESULTS, || {
                with_app(App::wifi_refresh);
            });
        self.net.timer.start(TimerMode::Repeated, WIFI_REFRESH, || {
            with_app(App::wifi_refresh);
        });
    }

    pub(super) fn leave_wifi(&mut self) {
        self.net.timer.stop();
        self.net.first.stop();
        self.net.hidden = None;
        self.net.clear_password();
    }

    pub(super) fn wifi_live(&self) -> bool {
        !self.net.off
            && (self.screen == Screen::Wifi
                || (self.screen == Screen::Settings
                    && self.settings.category() == crate::settings::Category::Network))
    }

    pub(super) fn toggle_wifi(&mut self) {
        self.net.off = !self.net.off;
        let on = !self.net.off;
        if on {
            self.net.status = NetStatus::NotConnected;
        } else {
            self.net.list.set_networks(Vec::new());
            self.net.client = None;
            self.net.status = NetStatus::Off;
        }
        self.net.background.cancel();
        self.net.background = Cancel::new();
        let cancel = self.net.background.clone();
        std::thread::spawn(move || {
            if let Err(e) = Wifi::set_powered(on) {
                eprintln!("mio: cannot switch Wi-Fi: {e:#}");
            }
            post(App::wifi_refresh);
            if !on {
                return;
            }
            let mut client: Option<Wifi> = None;
            let joined = wifi::wait(
                &cancel,
                Duration::from_secs(20),
                Duration::from_secs(1),
                || {
                    if client.is_none() {
                        client = Wifi::open_until(&cancel).ok();
                    }
                    client
                        .as_ref()
                        .is_some_and(|w| matches!(w.connected_ssid(), Ok(Some(_))))
                        .then_some(())
                },
            );
            if joined.is_some() {
                post(App::refresh_net_status);
            }
        });
        self.sync_status();
        self.show_screen();
    }

    pub(super) fn wifi_refresh(&mut self) {
        if !self.wifi_live() {
            self.net.timer.stop();
            return;
        }
        if self.net.refreshing || self.net.list.busy.is_some() {
            return;
        }
        self.net.refreshing = true;
        let client = self.net.client.clone();
        let cancel = self.net.background.clone();
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<(Wifi, Vec<Network>)> {
                let client = match client {
                    Some(c) => c,
                    None => Wifi::open_until(&cancel)?,
                };
                if let Err(e) = client.scan() {
                    eprintln!("mio: wifi: {e:#}");
                }
                let networks = client.networks()?;
                Ok((client, networks))
            })();
            post(move |app| {
                if cancel.is_cancelled() {
                    app.net.refreshing = false;
                    app.wifi_refresh();
                } else {
                    app.wifi_refreshed(result.map_err(|e| format!("{e:#}")));
                }
            });
        });
    }

    fn wifi_refreshed(&mut self, result: Result<(Wifi, Vec<Network>), String>) {
        self.net.refreshing = false;
        if self.net.off {
            return;
        }
        let before = (
            self.net.list.networks.clone(),
            self.net.list.adapter.clone(),
        );
        match result {
            Ok((client, networks)) => {
                let status = networks
                    .iter()
                    .find(|n| n.connected)
                    .map_or(NetStatus::NotConnected, |n| {
                        NetStatus::Connected(n.ssid.clone())
                    });
                if status != self.net.status {
                    self.net.status = status;
                    self.refresh_net_status();
                }
                self.net.client = Some(client);
                self.net.list.adapter = Adapter::Ready;
                self.net.list.set_networks(networks);
                self.sync_status();
            }
            Err(why) => {
                self.net.list.adapter = Adapter::Missing(format!("Wi-Fi is not available. {why}"));
                self.net.client = None;
            }
        }
        if self.wifi_live()
            && before
                != (
                    self.net.list.networks.clone(),
                    self.net.list.adapter.clone(),
                )
        {
            self.show_screen();
        }
    }

    pub(super) fn connect_network(&mut self, network: Network, passphrase: Option<String>) {
        let Some(client) = self.net.client.clone() else {
            return;
        };
        self.net.list.busy = Some(format!("Connecting to {}...", network.ssid));
        self.net.list.error = None;
        self.show_screen();
        let store = self.store.clone();
        std::thread::spawn(move || {
            let result = connect_blocking(&client, &network, passphrase.as_deref(), &Cancel::new());
            if result.is_ok() {
                save_wifi_connection(&*store, &network, passphrase.as_deref(), false);
            } else if passphrase.is_some() {
                let _ = client.forget(&network);
                wifi::forget_profile(&network.ssid);
            }
            let supplied_password = passphrase.is_some();
            post(move |app| app.connected(network, supplied_password, result));
        });
    }

    fn connected(&mut self, network: Network, supplied_password: bool, result: Result<(), String>) {
        self.net.list.busy = None;
        match result {
            Ok(()) => {
                self.net.hidden = None;
                self.net.status = NetStatus::Connected(network.ssid.clone());
                self.refresh_net_status();
                self.meta.data.retry(&self.scanned);
                self.net.list.error = None;
                self.net.clear_password();
                if self.screen == Screen::Wifi && self.onboarding == Some(Step::Wifi) {
                    self.onboarding_next();
                    return;
                }
                if self.screen == Screen::Wifi && self.onboarding.is_none() {
                    self.leave_wifi();
                    self.screen = Screen::Settings;
                    self.show_screen();
                    return;
                }
            }
            Err(why) => {
                if network.enterprise && !supplied_password {
                    self.open_eap_form(network, Some(why));
                    return;
                }
                self.net.list.error = Some(format!("{}: {why}", network.ssid));
                if self.net.password_for.is_some()
                    && self.net.hidden.as_ref().is_none_or(HiddenJoin::typing)
                {
                    self.net.pw_typing = true;
                    self.net.pw_osk = true;
                    self.choices.osk_kept = true;
                }
            }
        }
        self.net.refreshing = false;
        self.wifi_refresh();
        self.show_screen();
    }

    pub(super) fn disconnect_network(&mut self) {
        let Some(client) = self.net.client.clone() else {
            return;
        };
        std::thread::spawn(move || {
            let _ = client.disconnect();
            post(|app| {
                app.net.status = NetStatus::NotConnected;
                app.net.refreshing = false;
                app.wifi_refresh();
            });
        });
    }

    pub(super) fn forget_network(&mut self) {
        let Some(network) = self.net.list.selected().cloned() else {
            return;
        };
        if !network.known {
            return;
        }
        let _ = self
            .store
            .remove_setting(&wifi::setting_name(&network.ssid));
        let _ = self
            .store
            .remove_setting(&wifi::hidden_setting_name(&network.ssid));
        let _ = self
            .store
            .remove_setting(&wifi::enterprise_setting_name(&network.ssid));
        wifi::forget_profile(&network.ssid);
        let Some(client) = self.net.client.clone() else {
            return;
        };
        std::thread::spawn(move || {
            let _ = client.forget(&network);
            post(|app| {
                app.net.refreshing = false;
                app.wifi_refresh();
            });
        });
    }

    pub(super) fn ask_wifi_password(&mut self, network: Network) {
        self.net.clear_password();
        self.net.password_for = Some(network);
        self.net.pw_typing = true;
        self.net.pw_osk = true;
        self.net.list.error = None;
        self.choices.osk_kept = true;
    }

    pub(super) fn submit_password(&mut self) {
        if self.net.list.busy.is_some() {
            return;
        }
        if self.net.hidden.is_some() {
            self.submit_hidden();
            return;
        }
        let Some(network) = self.net.password_for.clone() else {
            return;
        };
        let passphrase = self.net.password.clone();
        if !wifi::valid_passphrase(&passphrase) {
            self.net.list.error = Some(PASSWORD_RULE.into());
            self.show_screen();
            return;
        }
        self.net.list.error = None;
        self.net.pw_typing = false;
        self.net.pw_osk = false;
        self.connect_network(network, Some(passphrase));
    }

    pub(super) fn join_hidden(&mut self) {
        self.screen = Screen::Wifi;
        self.net.hidden = Some(HiddenJoin::new());
        self.net.list.error = None;
        self.net.password.clear();
        self.show_hidden_step();
    }

    fn show_hidden_step(&mut self) {
        let Some(join) = &self.net.hidden else { return };
        self.net.password_for = Some(join.network());
        self.net.show_password = join.step == HiddenStep::Name;
        self.net.pw_caret = self.net.password.chars().count();
        self.net.pw_typing = join.typing();
        self.net.pw_osk = join.typing();
        self.choices.osk_kept = true;
        self.show_screen();
    }

    fn submit_hidden(&mut self) {
        let Some(join) = self.net.hidden.as_mut() else {
            return;
        };
        match join.submit(&self.net.password) {
            HiddenNext::Invalid(why) => {
                self.net.list.error = Some(why.into());
                self.show_screen();
            }
            HiddenNext::Ask => {
                self.net.list.error = None;
                self.net.password.clear();
                self.show_hidden_step();
            }
            HiddenNext::Connect { ssid, passphrase } => {
                self.net.list.error = None;
                self.net.pw_typing = false;
                self.net.pw_osk = false;
                self.connect_hidden(ssid, passphrase);
            }
        }
    }

    pub(super) fn pick_hidden_security(&mut self, secured: bool) {
        if let Some(join) = self.net.hidden.as_mut()
            && join.step == HiddenStep::Security
            && self.net.list.busy.is_none()
        {
            join.secured = secured;
            self.show_screen();
        }
    }

    pub(super) fn input_hidden_security(&mut self, input: crate::input::Input) {
        use crate::input::Key;
        if self.net.list.busy.is_some() {
            return;
        }
        match input.key {
            Key::Up => self.pick_hidden_security(false),
            Key::Down => self.pick_hidden_security(true),
            Key::Enter | Key::Space => self.submit_hidden(),
            Key::Escape | Key::Backspace => self.cancel_password(),
            _ => {}
        }
    }

    fn connect_hidden(&mut self, ssid: String, passphrase: Option<String>) {
        let client = self.net.client.clone();
        let Some(mut network) = self.net.hidden.as_ref().map(HiddenJoin::network) else {
            return;
        };
        network.ssid = ssid;
        self.net.list.busy = Some(format!("Connecting to {}...", network.ssid));
        self.show_screen();
        let store = self.store.clone();
        std::thread::spawn(move || {
            let client = client.map_or_else(Wifi::open, Ok);
            let result = (|| {
                let client = client.as_ref().map_err(|e| format!("{e:#}"))?;
                wifi::save_profile(
                    &network.ssid,
                    passphrase.as_deref().unwrap_or_default(),
                    true,
                    false,
                )
                .map_err(|e| format!("cannot save the password: {e:#}"))?;
                client
                    .connect_hidden(&network.ssid)
                    .map_err(|e| format!("{e:#}"))
            })();
            if result.is_ok() {
                save_wifi_connection(&*store, &network, passphrase.as_deref(), true);
            } else {
                if passphrase.is_some()
                    && let Ok(client) = client
                {
                    let _ = client.forget(&network);
                }
                wifi::forget_profile(&network.ssid);
            }
            let supplied_password = passphrase.is_some();
            post(move |app| app.connected(network, supplied_password, result));
        });
    }

    pub(super) fn cancel_password(&mut self) {
        if let Some(join) = self.net.hidden.as_mut()
            && self.net.list.busy.is_none()
            && join.back()
        {
            self.net.password = if join.step == HiddenStep::Name {
                join.name.clone()
            } else {
                String::new()
            };
            self.net.list.error = None;
            self.show_hidden_step();
            return;
        }
        self.net.hidden = None;
        self.net.clear_password();
        self.net.list.error = None;
        if self.onboarding.is_none() && self.screen == Screen::Wifi {
            self.leave_wifi();
            self.screen = Screen::Settings;
        }
        self.show_screen();
    }

    pub(super) fn stick_removed(&mut self) {
        if !self.data.on_stick() {
            return;
        }
        self.data = DataState::Removed;
        self.stick_attached.store(false, Ordering::Release);
        self.sync_status();
        self.store.detach();
        if let Some(stick) = self.stick.clone() {
            let watcher = self.stick_return.clone();
            std::thread::spawn(move || {
                stick.cleanup();
                if let Some(watcher) = watcher {
                    watcher.recheck();
                }
            });
        }
        self.rebuild_settings();
        self.show_screen();
        self.announce_stick_removed();
    }

    pub(super) fn reconcile_stick_on_resume(&mut self) {
        if self.data.on_stick() && self.stick.as_ref().is_some_and(|stick| !stick.is_present()) {
            self.stick_removed();
            return;
        }
        self.recheck_stick_return();
    }

    pub(super) fn recheck_stick_return(&mut self) {
        if matches!(self.data, DataState::Removed | DataState::NoRoom)
            && let Some(watcher) = &self.stick_return
        {
            watcher.recheck();
        }
    }

    pub(super) fn boot_stick_removed(&mut self) {
        if !matches!(
            self.data,
            DataState::NoRoom | DataState::Failed | DataState::Ventoy
        ) {
            return;
        }
        self.overlays.close_modal("ventoy-setup");
        self.data = DataState::Removed;
        self.rebuild_settings();
        self.show_screen();
        self.announce_stick_removed();
    }

    pub(super) fn stick_returned(&mut self, back: Stick) {
        let Some(old) = &self.stick else {
            if matches!(self.data, DataState::Removed | DataState::NoRoom) {
                self.stick_back_waiting = true;
                self.restart_for_stick();
            }
            return;
        };
        if !matches!(self.data, DataState::Removed | DataState::Ejected) {
            return;
        }
        if old.id.is_none() || old.id != back.id {
            eprintln!("mio: a different stick was plugged in, so it is not used");
            std::thread::spawn(move || {
                let _ = back.eject();
            });
            return;
        }
        if let Err(e) = back.watch(|| post(App::stick_removed)) {
            eprintln!("mio: cannot watch the stick: {e:#}");
        }
        self.stick = Some(back);
        self.data = DataState::Stick;
        self.stick_attached.store(true, Ordering::Release);
        self.store.reattach();
        if !self.store.is_persistent() {
            return;
        }
        self.notice.clear();
        self.rebuild_settings();
        self.show_screen();
        self.announce_stick_back();
    }

    pub(super) fn restart_for_stick(&mut self) {
        if !self.stick_back_waiting || self.live.playing.is_some() {
            return;
        }
        eprintln!("mio: the stick is back, so Mio starts again to use it");
        mio_sources::drives::close_all();
        std::process::exit(129);
    }

    pub(super) fn store_detached(&mut self) {
        if self.ejecting || !self.data.on_stick() {
            return;
        }
        match self.data {
            DataState::Stick | DataState::Full if !self.store.is_persistent() => {
                self.stick_removed()
            }
            DataState::Stick if self.store.is_full() => {
                self.data = DataState::Full;
                self.rebuild_settings();
                self.show_screen();
                self.announce_stick_full();
            }
            DataState::Full if !self.store.is_full() => {
                self.data = DataState::Stick;
                self.rebuild_settings();
                self.show_screen();
                self.announce_stick_has_room();
            }
            _ => {}
        }
    }

    pub(super) fn eject_stick(&mut self) {
        let Some(stick) = self.stick.clone() else {
            return;
        };
        if self.ejecting || !self.data.on_stick() {
            return;
        }
        self.ejecting = true;
        self.notice = "Ejecting...".into();
        self.show_screen();
        let store = self.store.clone();
        std::thread::spawn(move || {
            let result = store.flush_and_detach().and_then(|()| {
                if let Err(e) = stick.eject() {
                    if stick.is_present()
                        && mio_system::stick::Stick::find(&stick.mount)
                            .is_some_and(|mounted| mounted.partition == stick.partition)
                    {
                        store.reattach();
                    }
                    return Err(e);
                }
                Ok(())
            });
            let result = result.map_err(|e| format!("{e:#}"));
            post(move |app| app.ejected(result));
        });
    }

    fn ejected(&mut self, result: Result<(), String>) {
        self.ejecting = false;
        match result {
            Ok(()) => {
                self.data = DataState::Ejected;
                self.stick_attached.store(false, Ordering::Release);
                self.notice.clear();
                self.rebuild_settings();
                if let Some(toast) = super::shell::data_toast(self.data) {
                    self.push_toast(toast);
                }
                self.sync_status();
            }
            Err(why) => {
                self.store_detached();
                self.notice = format!("Could not eject the stick: {why}");
            }
        }
        self.show_screen();
    }

    pub(super) fn rebuild_settings(&mut self) {
        self.settings
            .reset_hardware(self.energy.backlight.is_some(), self.data.on_stick());
    }

    pub(super) fn forget_device(&mut self) {
        if self.ejecting {
            return;
        }
        self.ejecting = true;
        self.notice = "Forgetting this device...".into();
        self.show_screen();
        let store = self.store.clone();
        std::thread::spawn(move || {
            let mut ssids = std::collections::BTreeSet::new();
            for prefix in ["wifi.", "wifi-8021x.", "wifi-hidden."] {
                for (name, _) in store.settings_with_prefix(prefix).unwrap_or_default() {
                    ssids.extend(wifi::ssid_from_any_setting(&name));
                }
            }
            match store.forget_device() {
                Ok(()) => {
                    for ssid in &ssids {
                        wifi::forget_profile(ssid);
                    }
                    mio_sources::drives::close_all();
                    std::process::exit(129);
                }
                Err(e) => {
                    let notice = format!("Could not forget this device: {e:#}");
                    post(move |app| {
                        app.ejecting = false;
                        app.notice = notice;
                        app.show_screen();
                    });
                }
            }
        });
    }

    pub(super) fn step_brightness(&mut self, delta: i32) {
        let Some(light) = &self.energy.backlight else {
            return;
        };
        match light.step(delta) {
            Ok(percent) => {
                self.prefs.brightness = Some(percent);
                self.save_prefs_soon();
            }
            Err(e) => self.notice = format!("Could not change the brightness: {e:#}"),
        }
    }

    fn media_key(&mut self, key: mio_system::keys::MediaKey, source: &mio_system::keys::KeySource) {
        use crate::buttons::Button;
        use mio_system::keys::MediaKey::*;
        self.user_active();
        match key {
            BrightnessUp => self.step_brightness(5),
            BrightnessDown => self.step_brightness(-5),
            VolumeUp => self.step_volume(i32::from(self.prefs.volume_step)),
            VolumeDown => self.step_volume(-i32::from(self.prefs.volume_step)),
            Mute => self.toggle_mute(),
            PlayPause => self.media_button(Button::PlayPause, source),
            Next => self.media_button(Button::Next, source),
            Previous => self.media_button(Button::Previous, source),
        }
        if matches!(key, BrightnessUp | BrightnessDown) {
            self.show_screen();
        }
    }

    pub(super) fn brightness_now(&self) -> Option<u8> {
        self.energy.backlight.as_ref().and_then(|b| b.percent())
    }

    pub(super) fn layout_name(&self) -> String {
        let code = self
            .store
            .setting("kb_layout")
            .ok()
            .flatten()
            .unwrap_or_else(current_layout);
        LAYOUTS
            .iter()
            .find(|l| l.code == code)
            .map_or(code.clone(), |l| l.name.to_string())
    }

    pub(super) fn current_layout_code(&self) -> String {
        self.choices
            .layout_code
            .borrow_mut()
            .get_or_insert_with(current_layout)
            .clone()
    }

    pub(super) fn select_layout(&mut self, code: &'static str) {
        if let Err(e) = self.store.set_setting("kb_layout", code) {
            eprintln!("mio: cannot save the keyboard layout: {e:#}");
        }
        let during_onboarding = self.onboarding == Some(Step::Layout);
        let unchanged = code == self.current_layout_code();
        let was_searching = self.choices.kb_searching;
        self.choices.kb_searching = false;
        self.choices.kb_osk = false;
        let requested = request_layout(code);
        *self.choices.layout_code.borrow_mut() = None;
        if during_onboarding && was_searching {
            self.reset_keyboard_search();
        }
        match requested {
            Ok(()) => self.after_layout(during_onboarding, unchanged && !was_searching),
            Err(e) => {
                self.notice = format!("Could not change the keyboard layout: {e:#}");
                self.after_layout(during_onboarding, false);
            }
        }
    }

    fn after_layout(&mut self, during_onboarding: bool, confirmed: bool) {
        if during_onboarding {
            if confirmed {
                self.onboarding_next();
            } else {
                self.show_screen();
            }
        } else {
            self.screen = Screen::Settings;
            self.show_screen();
        }
    }

    pub(super) fn wifi_needed(&self) -> bool {
        cfg!(target_os = "linux") && !(self.pppoe.status.connected || (self.net.wired && routed()))
    }

    pub(super) fn remember_step(&self, step: Option<Step>) {
        let name = step.map_or("done", onboarding::saved_name);
        let _ = self.store.set_setting(onboarding::STEP, name);
    }

    fn default_to_amoled(&mut self) {
        let chosen = self.store.setting("theme").ok().flatten().is_some();
        if !chosen && mio_system::oled_panel() {
            self.prefs.theme = crate::theme::Theme::Amoled;
            self.apply_look();
            self.save_prefs();
        }
    }

    pub(super) fn begin_onboarding(&mut self, step: Step) {
        self.onboarding = Some(step);
        self.setup.focus = onboarding::first_stop(step);
        match step {
            Step::Welcome => {
                self.screen = Screen::Onboarding;
                self.show_screen();
            }
            Step::Layout => {
                self.reset_keyboard_search();
                self.screen = Screen::Keyboard;
                self.show_screen();
            }
            Step::Wifi => self.open_wifi(),
            Step::Theme => {
                let at = crate::theme::Theme::ALL
                    .iter()
                    .position(|t| *t == self.prefs.theme)
                    .unwrap_or(0);
                self.choices.theme_nav = crate::nav::ListNav::new(crate::theme::Theme::ALL.len());
                self.choices.theme_nav.select(at);
                self.screen = Screen::Theme;
                self.show_screen();
            }
            Step::Accounts => {
                self.accounts.nav = crate::nav::ListNav::new(2);
                self.screen = Screen::SignInStep;
                self.show_screen();
            }
            Step::Time | Step::Sources | Step::Library | Step::Player => {
                self.begin_setup_step(step)
            }
        }
    }

    pub(super) fn onboarding_next(&mut self) {
        let Some(step) = self.onboarding else { return };
        if step == Step::Wifi {
            self.leave_wifi();
        }
        match onboarding::next(step, self.wifi_needed()) {
            Some(next) => {
                self.remember_step(Some(next));
                self.begin_onboarding(next);
            }
            None => self.finish_onboarding(),
        }
    }

    pub(super) fn finish_onboarding(&mut self) {
        self.leave_wifi();
        self.onboarding = None;
        let _ = self.store.set_setting(onboarding::ONBOARDED, "1");
        let _ = self.store.remove_setting(onboarding::STEP);
        self.screen = Screen::Home;
        self.rebuild_home();
        self.show_screen();
    }

    pub(super) fn handle_system(&mut self, action: Action) -> Option<Action> {
        match action {
            Action::OpenKeyboard => self.open_keyboard(),
            Action::SelectLayout(code) => self.select_layout(code),
            Action::OpenTimezone => self.open_timezones(),
            Action::OpenScreenSettings => self.open_screen_settings(),
            Action::IdentifyScreens => self.identify_screens(),
            Action::MoveScreen => self.move_screen(),
            Action::ChooseScreenRole => self.choose_screen_role(),
            Action::ChooseScreenSize => self.choose_screen_size(),
            Action::ChooseScreenRate => self.choose_screen_rate(),
            Action::MakeScreenMain => self.make_screen_main(),
            Action::KeepScreens => self.keep_screens(),
            Action::RevertScreens => self.revert_screens(),
            Action::EjectStick => self.eject_stick(),
            Action::OpenPartitions => self.open_partitions(),
            Action::ShowPartitions => self.show_partitions(),
            Action::Partition(action) => self.partition_action(action),
            Action::DeletePartition(partuuid) => self.delete_partition(partuuid),
            Action::VentoySetup => self.setup_ventoy_storage(),
            Action::SelectOutput(id) => self.choose_output(&id),
            Action::PauseOnDisconnect => self.toggle_pause_on_disconnect(),
            Action::DeveloperMode => self.toggle_developer_mode(),
            Action::DeveloperModeOn => self.set_developer_mode(true),
            Action::Update(action) => self.update_action(action),
            Action::InstallUpdate => self.install_update(),
            Action::DeclineUpdate => self.decline_update(),
            Action::HideUpdateProgress => self.hide_update_progress(),
            Action::AcceptPair => self.answer_pair(true),
            Action::DeclinePair => self.answer_pair(false),
            Action::CancelBtPairing => self.cancel_bt_pairing(),
            Action::ForgetPairing(i) => self.forget_pairing(i),
            Action::RemoteControl => self.toggle_remote_control(),
            Action::SwitchPrimary => self.switch_primary(),
            Action::AccountButton(i) => self.account_action(i),
            Action::ListMove => self.list_move(),
            Action::ListUndo => self.list_undo(),
            Action::SignIn(i) => {
                if let Some(provider) = mio_accounts::Provider::from_index(i) {
                    self.start_sign_in(provider);
                }
            }
            Action::ConfirmRemoteControl => self.set_control(true, true),
            Action::ForgetDevice => self.forget_device(),
            Action::JoinHiddenNetwork => self.join_hidden(),
            Action::OpenPppoe => self.open_pppoe_form(),
            Action::Vpn(action) => self.vpn_action(action),
            Action::OpenLicences => {
                self.settings.open_licences();
                self.show_screen();
            }
            Action::ClearCache => self.clear_cache(),
            Action::RescanWifi => {
                self.net.refreshing = false;
                self.wifi_refresh();
            }
            Action::ForgetNetwork => {
                self.forget_network();
                self.show_screen();
            }
            Action::OnboardingNext => self.onboarding_next(),
            _ => return Some(action),
        }
        None
    }
}

fn watch_routes() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let started = std::thread::Builder::new().name("routes".into()).spawn(|| {
        let mut was: Option<bool> = None;
        let mut wired: Option<bool> = None;
        let mut check = || {
            let link = wired_up();
            if wired != Some(link) {
                wired = Some(link);
                post(move |app| {
                    app.net.wired = link;
                    app.sync_status();
                    app.sync_sheet();
                });
            }
            let now = routed();
            match (was, now) {
                (Some(false), true) => post(|app| {
                    app.refresh_pppoe_status();
                    app.network_up();
                }),
                (Some(true), false) => post(|app| {
                    app.refresh_pppoe_status();
                    app.refresh_net_status();
                }),
                (None, true) => post(App::releases_online),
                _ => {}
            }
            was = Some(now);
        };
        loop {
            #[cfg(target_os = "linux")]
            if let Ok(watcher) = mio_system::RouteWatcher::open() {
                check();
                while watcher.wait().is_ok() {
                    check();
                }
            }
            check();
            std::thread::sleep(ROUTE_POLL);
        }
    });
    if let Err(e) = started {
        eprintln!("mio: cannot watch the network: {e}");
    }
}

fn save_wifi_connection(
    store: &dyn mio_store::Store,
    network: &Network,
    passphrase: Option<&str>,
    hidden: bool,
) {
    if hidden && let Err(e) = store.set_setting(&wifi::hidden_setting_name(&network.ssid), "1") {
        eprintln!("mio: cannot save the hidden network: {e:#}");
    }
    if let Some(password) = passphrase.or_else(|| (!network.secured).then_some(""))
        && let Err(e) = store.set_setting(&wifi::setting_name(&network.ssid), password)
    {
        eprintln!("mio: cannot save the Wi-Fi password: {e:#}");
    }
}

fn connect_blocking(
    client: &Wifi,
    network: &Network,
    passphrase: Option<&str>,
    cancel: &Cancel,
) -> Result<(), String> {
    let mut target = network.clone();
    if let Some(p) = passphrase {
        wifi::save_profile(&network.ssid, p, false, false)
            .map_err(|e| format!("cannot save the password: {e:#}"))?;
        let known = wifi::wait(
            cancel,
            Duration::from_secs(5),
            Duration::from_millis(250),
            || {
                client
                    .networks()
                    .ok()?
                    .into_iter()
                    .find(|n| n.ssid == network.ssid && n.known)
            },
        );
        if let Some(known) = known {
            target = known;
        }
    }
    client.connect(&target).map_err(|e| format!("{e:#}"))
}

pub(super) fn connect_enterprise(client: &Wifi, network: &Network) -> Result<(), String> {
    let known = wifi::wait(
        &Cancel::new(),
        Duration::from_secs(5),
        Duration::from_millis(250),
        || {
            client
                .networks()
                .ok()?
                .into_iter()
                .find(|n| n.ssid == network.ssid && n.known)
        },
    );
    let target = known.unwrap_or_else(|| network.clone());
    client.connect(&target).map_err(|e| format!("{e:#}"))
}

const DEVELOPER: &str = "developer_mode";

#[cfg(test)]
mod tests {
    use super::NetStatus;

    #[test]
    fn only_a_named_network_counts_as_online() {
        for status in [
            NetStatus::Unknown,
            NetStatus::NotConnected,
            NetStatus::NoWifi,
            NetStatus::Off,
            NetStatus::Connected(String::new()),
        ] {
            assert!(status.offline(), "{}", status.label());
        }
        assert!(!NetStatus::Connected("home".into()).offline());
        assert_eq!(NetStatus::Connected("home".into()).label(), "home");
        assert_eq!(NetStatus::Off.label(), "Wi-Fi off");
    }
}
