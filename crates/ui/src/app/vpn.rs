use std::path::Path;
use std::sync::LazyLock;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use mio_http::tunnel::{self, Via};
use mio_ui_state::vpn::{VpnAction, VpnView, profile_menu};
use mio_vpn::{Event, Job, Machine, Profiles, Route, Scope};
use slint::{Timer, TimerMode};

use super::picker::Pick;
use super::{App, post, with_app};
use crate::overlays::{Kind, Toast};
use crate::screen::{Action, BrowseMode, Screen};
use crate::settings::Category;

const MAX_CONF: u64 = 64 << 10;

#[derive(Default)]
pub(super) struct VpnUi {
    pub(super) profiles: Profiles,
    pub(super) machine: Machine,
    jobs: Option<Sender<(u64, Job)>>,
    generation: u64,
    timer: Timer,
    every: Option<Duration>,
}

fn now() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_secs()
}

fn read_conf(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > MAX_CONF {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

impl App {
    pub(super) fn init_vpn(&mut self) {
        self.vpn.profiles = Profiles::load(&*self.store);
        if self.vpn.profiles.wants_tunnel() {
            self.vpn_connect();
        } else if mio_vpn::leftover() {
            self.vpn_send(Job::Disconnect);
        }
    }

    fn vpn_send(&mut self, job: Job) {
        let jobs = self.vpn.jobs.get_or_insert_with(|| {
            mio_vpn::spawn_system(|generation, event| {
                post(move |app| app.vpn_event(generation, event))
            })
        });
        let _ = jobs.send((self.vpn.generation, job));
    }

    fn vpn_connect(&mut self) {
        let Some(profile) = self.vpn.profiles.active() else {
            return;
        };
        let job = Job::Connect {
            conf: Box::new(profile.conf.clone()),
            scope: self.vpn.profiles.scope,
            kill_switch: self.vpn.profiles.kill_switch,
        };
        self.vpn.machine.start(now());
        self.vpn.generation = self.vpn.generation.wrapping_add(1);
        self.vpn_send(job);
        self.vpn_changed();
    }

    fn vpn_disconnect(&mut self) {
        self.vpn.machine.stop();
        self.vpn.generation = self.vpn.generation.wrapping_add(1);
        self.vpn_send(Job::Disconnect);
        self.vpn_changed();
    }

    fn vpn_reconnect(&mut self) {
        if self.vpn.profiles.wants_tunnel() {
            self.vpn_connect();
        } else if self.vpn.machine.is_on() {
            self.vpn_disconnect();
        } else {
            self.vpn_changed();
        }
    }

    fn vpn_event(&mut self, generation: u64, event: Event) {
        if generation != self.vpn.generation {
            return;
        }
        let dropped = self.vpn.machine.on_event(event, now());
        let blocked = self.vpn_blocked();
        self.vpn_changed();
        if dropped && blocked && self.torrent_active() {
            self.push_toast(
                Toast::new(Kind::Warn, "shield-check", "VPN disconnected").body("Torrents paused"),
            );
        }
    }

    fn vpn_tick(&mut self) {
        let Some(profile) = self.vpn.profiles.active() else {
            return;
        };
        if self.vpn.machine.needs_reconnect() {
            let job = Job::Connect {
                conf: Box::new(profile.conf.clone()),
                scope: self.vpn.profiles.scope,
                kill_switch: self.vpn.profiles.kill_switch,
            };
            self.vpn_send(job);
            return;
        }
        let job = Job::Check {
            conf: Box::new(profile.conf.clone()),
            refresh: self.vpn.machine.needs_refresh(),
        };
        self.vpn_send(job);
    }

    pub(super) fn vpn_online(&mut self) {
        if self.vpn.machine.needs_reconnect() {
            self.vpn_tick();
        }
    }

    fn vpn_changed(&mut self) {
        let every = self.vpn.machine.check_every();
        if every != self.vpn.every {
            self.vpn.every = every;
            match every {
                Some(period) => self.vpn.timer.start(TimerMode::Repeated, period, || {
                    with_app(App::vpn_tick);
                }),
                None => self.vpn.timer.stop(),
            }
        }
        let via = match self.vpn_split() {
            Route::Direct => Via::Direct,
            Route::Tunnel => Via::Tunnel(mio_vpn::IFACE),
            Route::Blocked => Via::Blocked,
        };
        let dns = self.vpn.profiles.active().map(|p| p.conf.dns.as_slice());
        tunnel::set_via(via, dns.unwrap_or_default());
        self.torrents_follow_vpn();
        if self.screen == Screen::Settings {
            self.sync_settings();
        }
        if self.screen == Screen::Torrents {
            self.sync_torrents();
        }
        self.sync_sheet();
    }

    pub(super) fn vpn_route(&self) -> Route {
        self.vpn.machine.route(&self.vpn.profiles)
    }

    pub(super) fn vpn_split(&self) -> Route {
        self.vpn.machine.split_route(&self.vpn.profiles)
    }

    pub(super) fn vpn_blocked(&self) -> bool {
        self.vpn_route() == Route::Blocked
    }

    pub(super) fn vpn_bind(&self) -> Option<u64> {
        (self.vpn_route() != Route::Direct).then_some(self.vpn.machine.generation)
    }

    pub(super) fn vpn_view(&self) -> VpnView {
        VpnView::of(&self.vpn.profiles, &self.vpn.machine)
    }

    fn vpn_save(&self) {
        self.vpn.profiles.save(&*self.store);
    }

    pub(super) fn vpn_toggle(&mut self) {
        if self.vpn.profiles.active().is_none() {
            return;
        }
        self.vpn.profiles.on = !self.vpn.profiles.on;
        self.vpn_save();
        self.vpn_reconnect();
    }

    pub(super) fn vpn_action(&mut self, action: VpnAction) {
        match action {
            VpnAction::Profile(index) => {
                let view = self.vpn_view();
                let Some(name) = view.names.get(index).cloned() else {
                    return;
                };
                self.open_picker(
                    Pick::VpnProfile(index),
                    &name,
                    profile_menu(&view, index),
                    0,
                );
            }
            VpnAction::Scope => {
                let scopes = [Scope::Torrents, Scope::All];
                let current = scopes
                    .iter()
                    .position(|s| *s == self.vpn.profiles.scope)
                    .unwrap_or(0);
                self.open_picker_at(
                    Pick::VpnScope,
                    "Use VPN for",
                    scopes.iter().map(|s| s.label().to_owned()).collect(),
                    current,
                );
            }
            VpnAction::KillSwitch => {
                self.vpn.profiles.kill_switch = !self.vpn.profiles.kill_switch;
                self.vpn_save();
                if self.vpn.profiles.scope == Scope::All {
                    self.vpn_reconnect();
                } else {
                    self.vpn_changed();
                }
            }
            VpnAction::Import => self.handle(Action::OpenBrowser(BrowseMode::PickVpn)),
            VpnAction::File(path) => {
                std::thread::spawn(move || {
                    let text = read_conf(&path);
                    post(move |app| app.vpn_file_read(&path, text));
                });
            }
        }
    }

    fn vpn_file_read(&mut self, path: &Path, text: Option<String>) {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let imported = text.ok_or("Can't read this file".to_owned()).and_then(|t| {
            self.vpn
                .profiles
                .import(&name, &t)
                .map_err(|e| e.what.to_owned())
        });
        match imported {
            Ok(index) => {
                self.vpn_save();
                let title = self.vpn.profiles.list[index].name.clone();
                self.push_toast(
                    Toast::new(Kind::Ok, "shield-check", "VPN profile added").body(title),
                );
            }
            Err(what) => self.push_toast(Toast::new(Kind::Warn, "file", what)),
        }
        self.open_settings_at(Category::Network, None);
    }

    pub(super) fn vpn_pick_cancelled(&mut self) {
        self.open_settings_at(Category::Network, None);
    }

    pub(super) fn vpn_profile_picked(&mut self, index: usize, choice: usize) {
        let active = index == self.vpn.profiles.active;
        match choice {
            0 if active => self.vpn_toggle(),
            0 => {
                self.vpn.profiles.select(index);
                self.vpn_save();
                self.vpn_reconnect();
            }
            _ => {
                let was_on = self.vpn.profiles.wants_tunnel();
                self.vpn.profiles.remove(index);
                self.vpn_save();
                if active && was_on {
                    self.vpn_disconnect();
                } else {
                    self.vpn_changed();
                }
            }
        }
    }

    pub(super) fn vpn_scope_picked(&mut self, index: usize) {
        self.vpn.profiles.scope = if index == 1 {
            Scope::All
        } else {
            Scope::Torrents
        };
        self.vpn_save();
        self.vpn_reconnect();
    }
}
