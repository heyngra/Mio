use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{SendError, Sender, channel};

use mio_sources::drives::Place;
use mio_sources::net::{Auth, Failure, Net, Outcome, Protocol, Share};
use mio_ui_state::shares::{Entry, Field, Link, ShareForm, Shares, Step, read_key};
use slint::{ComponentHandle, Timer, TimerMode};

use super::latest::Latest;
use super::{App, post, with_app};
use crate::input::{self, Input, Key, TextField};
use crate::screen::{BrowseMode, Screen};
use crate::{Overlay, OverlayKind};

#[derive(Default)]
pub(super) struct SharesUi {
    pub(super) list: Shares,
    form: Option<ShareForm>,
    form_gen: Latest,
    retries: HashMap<String, Timer>,
    workers: HashMap<String, Sender<ShareJob>>,
    health_checks: HashSet<String>,
}

type ShareJob = Box<dyn FnOnce() + Send>;

impl SharesUi {
    fn on_share(&mut self, id: &str, job: impl FnOnce() + Send + 'static) {
        let mut job: ShareJob = Box::new(job);
        if let Some(worker) = self.workers.get(id) {
            match worker.send(job) {
                Ok(()) => return,
                Err(SendError(back)) => job = back,
            }
        }
        let (tx, rx) = channel::<ShareJob>();
        let started = std::thread::Builder::new()
            .name("share".into())
            .spawn(move || {
                for job in rx {
                    job();
                }
            });
        if started.is_ok() && tx.send(job).is_ok() {
            self.workers.insert(id.to_string(), tx);
        }
    }
}

pub(super) const DISCONNECT: &str = "Disconnect";
pub(super) const RETRY: &str = "Retry";
pub(super) const EDIT: &str = "Edit";
pub(super) const FORGET: &str = "Forget";

fn new_id() -> String {
    mio_util::random::random_hex(4).unwrap_or_else(|_| {
        format!(
            "{:x}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        )
    })
}

fn outcome_result(outcome: &Outcome) -> Result<(), Failure> {
    match outcome {
        Outcome::Mounted(_) => Ok(()),
        Outcome::Failed(failure) => Err(*failure),
        Outcome::Trust { .. } => Err(Failure::KeyChanged),
    }
}

impl App {
    pub(super) fn restore_shares(&mut self) {
        if !cfg!(target_os = "linux") {
            return;
        }
        self.shares.list = Shares::load(&*self.store);
        let ids: Vec<String> = self
            .shares
            .list
            .entries
            .iter()
            .map(|e| e.share.id.clone())
            .collect();
        for id in ids {
            self.shares.list.set_link(&id, Link::Disconnected);
            self.connect_share(&id);
        }
    }

    pub(super) fn shares_network_back(&mut self) {
        for id in self.shares.list.network_back() {
            self.connect_share(&id);
        }
    }

    pub(super) fn with_shares(&self, mut places: Vec<Place>) -> Vec<Place> {
        places.extend(self.shares.list.entries.iter().map(|entry| Place {
            name: entry.share.host.clone(),
            path: Net::system().mount_dir(&entry.share.id),
            locked: entry.link != Link::Connected,
            encryption: None,
            unsupported: false,
            detail: entry.share.summary(),
            used: None,
        }));
        places
    }

    pub(super) fn share_at(&self, path: &Path) -> Option<&Entry> {
        let net = Net::system();
        self.shares
            .list
            .entries
            .iter()
            .find(|e| net.mount_dir(&e.share.id) == path)
    }

    fn connect_share(&mut self, id: &str) {
        self.shares.retries.remove(id);
        let Some(share) = self.shares.list.connecting(id) else {
            return;
        };
        self.places_changed();
        let id = id.to_string();
        self.shares.on_share(&id.clone(), move || {
            let outcome = Net::system().connect(&share, false);
            post(move |app| app.share_connected(id, outcome));
        });
    }

    fn share_connected(&mut self, id: String, outcome: Outcome) {
        let mounted = matches!(outcome, Outcome::Mounted(_));
        if let Some(wait) = self.shares.list.finished(&id, outcome_result(&outcome)) {
            let timer = Timer::default();
            let again = id.clone();
            timer.start(TimerMode::SingleShot, wait, move || {
                let id = again.clone();
                with_app(move |app| app.connect_share(&id));
            });
            self.shares.retries.insert(id.clone(), timer);
        }
        if !mounted {
            self.places_changed();
            return;
        }
        if self.shares.list.get(&id).is_none() {
            self.release_share_dir(&id);
            return;
        }
        self.share_mount_changed(&id);
    }

    fn share_mount_changed(&mut self, id: &str) {
        let dir = self
            .shares
            .list
            .get(id)
            .map(|e| Net::system().mount_dir(&e.share.id));
        match dir {
            Some(dir) => self.share_dir_changed(&dir),
            None => self.places_changed(),
        }
    }

    fn share_dir_changed(&mut self, dir: &Path) {
        self.places_changed();
        let holds_library = self
            .store
            .folders()
            .unwrap_or_default()
            .iter()
            .any(|folder| folder.starts_with(dir));
        if holds_library {
            self.start_scan();
        }
    }

    fn release_share_dir(&mut self, id: &str) {
        let id = id.to_string();
        self.shares
            .on_share(&id.clone(), move || Net::system().unmount(&id));
    }

    fn unmount_share(&mut self, id: &str) {
        self.shares.retries.remove(id);
        if self.shares.list.get(id).is_none() {
            return;
        }
        let dir = Net::system().mount_dir(id);
        if let Some(browser) = &mut self.browser {
            browser.leave(&dir);
        }
        let id = id.to_string();
        self.shares.on_share(&id.clone(), move || {
            Net::system().unmount(&id);
            post(move |app| app.share_dir_changed(&dir));
        });
    }

    pub(super) fn share_holding(&self, dir: &Path) -> Option<Share> {
        let net = Net::system();
        self.shares
            .list
            .entries
            .iter()
            .find(|e| e.link == Link::Connected && dir.starts_with(net.mount_dir(&e.share.id)))
            .map(|e| e.share.clone())
    }

    pub(super) fn check_share_health(&mut self, share: Share) {
        if self.shares.health_checks.len() >= 2
            || !self.shares.health_checks.insert(share.id.clone())
        {
            return;
        }
        std::thread::spawn(move || {
            let net = Net::system();
            let answers = net.answers(&share);
            let dir = net.mount_dir(&share.id);
            let mounted = answers
                && mio_util::mountinfo::read()
                    .iter()
                    .any(|mount| Path::new(&mount.point) == dir);
            post(move |app| {
                app.shares.health_checks.remove(&share.id);
                if app
                    .shares
                    .list
                    .get(&share.id)
                    .is_some_and(|entry| entry.share == share)
                {
                    app.share_health(share.id, answers, mounted);
                }
            });
        });
    }

    fn share_health(&mut self, id: String, answers: bool, mounted: bool) {
        let connected = self
            .shares
            .list
            .get(&id)
            .is_some_and(|e| e.link == Link::Connected);
        if !connected || (answers && mounted) {
            return;
        }
        if answers {
            let dir = Net::system().mount_dir(&id);
            if let Some(browser) = &mut self.browser {
                browser.leave(&dir);
            }
            self.connect_share(&id);
        } else {
            self.shares_lost(vec![id]);
        }
    }

    pub(super) fn shares_lost(&mut self, ids: Vec<String>) {
        for id in ids {
            let connected = self
                .shares
                .list
                .get(&id)
                .is_some_and(|e| e.link == Link::Connected);
            if !connected {
                continue;
            }
            self.unmount_share(&id);
            self.shares.list.connecting(&id);
            self.share_connected(id, Outcome::Failed(Failure::NoAnswer));
        }
        self.places_changed();
    }

    pub(super) fn share_card(&mut self, path: &Path) -> bool {
        let Some(entry) = self.share_at(path) else {
            return false;
        };
        let id = entry.share.id.clone();
        match entry.link {
            Link::Connected => self.check_share(id, path.to_path_buf()),
            Link::Connecting => {}
            Link::Offline(failure) if failure.needs_user() => {
                let mut form = ShareForm::edit(entry);
                form.failed(failure);
                self.open_share_form(form);
            }
            Link::Offline(_) | Link::Disconnected => self.connect_share(&id),
        }
        true
    }

    fn check_share(&mut self, id: String, dir: PathBuf) {
        let Some(share) = self.shares.list.connecting(&id) else {
            return;
        };
        self.places_changed();
        self.shares.on_share(&id.clone(), move || {
            let net = Net::system();
            let answers = net.answers(&share);
            let mounted = answers && net.mounted(&share.id);
            post(move |app| app.share_checked(id, dir, answers, mounted));
        });
    }

    fn share_checked(&mut self, id: String, dir: PathBuf, answers: bool, mounted: bool) {
        let checking = self
            .shares
            .list
            .get(&id)
            .is_some_and(|e| e.link == Link::Connecting);
        if !checking {
            return;
        }
        if !answers {
            self.unmount_share(&id);
            self.share_connected(id, Outcome::Failed(Failure::NoAnswer));
            return;
        }
        if !mounted {
            self.shares.list.set_link(&id, Link::Disconnected);
            self.connect_share(&id);
            return;
        }
        self.shares.list.set_link(&id, Link::Connected);
        self.places_changed();
        if self.screen != Screen::Browser {
            return;
        }
        if let Some(browser) = &mut self.browser {
            browser.enter_dir(dir);
        }
        self.sync_files();
    }

    pub(super) fn share_menu(&self, path: &Path) -> Option<(String, Vec<&'static str>)> {
        let entry = self.share_at(path)?;
        let first = if entry.link == Link::Connected {
            DISCONNECT
        } else {
            RETRY
        };
        Some((entry.share.id.clone(), vec![first, EDIT, FORGET]))
    }

    pub(super) fn share_menu_picked(&mut self, id: &str, choice: &str) {
        match choice {
            DISCONNECT => {
                self.unmount_share(id);
                self.shares.list.set_link(id, Link::Disconnected);
                self.places_changed();
            }
            RETRY => self.connect_share(id),
            EDIT => {
                if let Some(entry) = self.shares.list.get(id) {
                    let form = ShareForm::edit(entry);
                    self.open_share_form(form);
                }
            }
            FORGET => {
                self.unmount_share(id);
                self.shares.list.remove(id);
                self.shares.list.save(&*self.store);
                self.places_changed();
            }
            _ => {}
        }
    }

    pub(super) fn open_new_share(&mut self) {
        self.open_share_form(ShareForm::default());
    }

    fn open_share_form(&mut self, form: ShareForm) {
        if self.ignore_input {
            return;
        }
        self.shares.form_gen.bump();
        self.shares.form = Some(form);
        self.show_share_form();
    }

    fn show_share_form(&mut self) {
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::NetworkShare);
        }
        self.sync_share_form();
    }

    pub(super) fn share_form_closed(&mut self) {
        let picking = self
            .browser
            .as_ref()
            .is_some_and(|b| b.mode == BrowseMode::PickKey);
        if !picking {
            self.shares.form = None;
            self.shares.form_gen.bump();
            self.prune_share_workers();
        }
    }

    fn prune_share_workers(&mut self) {
        let list = &self.shares.list;
        self.shares.workers.retain(|id, _| list.get(id).is_some());
    }

    fn share_cancel(&mut self) {
        match &mut self.shares.form {
            Some(form) if matches!(form.step, Step::Trust { .. }) => {
                form.step = Step::Form;
                self.sync_share_form();
            }
            _ => self.close_share_form(),
        }
    }

    fn close_share_form(&mut self) {
        self.shares.form = None;
        self.shares.form_gen.bump();
        self.prune_share_workers();
        self.close_sheet();
    }

    fn sync_share_form(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(form) = &self.shares.form else {
            return;
        };
        let g = ui.global::<Overlay>();
        g.set_share_title(
            if form.id.is_some() {
                "Edit network share"
            } else {
                "Add network share"
            }
            .into(),
        );
        g.set_share_protocol(
            Protocol::ALL
                .iter()
                .position(|p| *p == form.protocol)
                .unwrap_or(0) as i32,
        );
        g.set_share_address(form.address.as_str().into());
        g.set_share_port(form.port.as_str().into());
        g.set_share_user(form.user.as_str().into());
        g.set_share_password("\u{2022}".repeat(form.password.chars().count()).into());
        g.set_share_folder(form.folder.as_str().into());
        g.set_share_key(
            form.key
                .as_ref()
                .filter(|_| form.protocol.takes_key())
                .map_or("", |k| k.name.as_str())
                .into(),
        );
        g.set_share_remember(form.remember);
        g.set_share_error(form.error.map_or("", Failure::message).into());
        g.set_share_busy(form.step == Step::Busy);
        g.set_share_ready(form.ready());
        g.set_share_osk(form.osk);
        g.set_share_host(format!("{}:{}", form.address.trim(), form.port).into());
        match &form.step {
            Step::Trust {
                fingerprint,
                changed,
                ..
            } => {
                g.set_share_trust(true);
                g.set_share_changed(*changed);
                g.set_share_fingerprint(fingerprint.as_str().into());
                g.set_focused(form.trust_focus as i32);
            }
            _ => {
                g.set_share_trust(false);
                g.set_share_changed(false);
                g.set_focused(form.focus.index() as i32);
            }
        }
    }

    pub(super) fn share_field(&self) -> Option<TextField<'_>> {
        let form = self.shares.form.as_ref()?;
        (form.step == Step::Form && form.focus.is_text()).then(|| TextField {
            secret: form.focus == Field::Password,
            ..TextField::plain(form.text(form.focus))
        })
    }

    pub(super) fn input_share_form(&mut self, input: Input) -> bool {
        let Some(form) = &mut self.shares.form else {
            return false;
        };
        match &form.step {
            Step::Trust { .. } => match input.key {
                Key::Left | Key::Right | Key::Up | Key::Down | Key::Tab => {
                    form.trust_focus = 1 - form.trust_focus;
                }
                Key::Enter | Key::Space if form.trust_focus == 1 => {
                    self.share_trusted();
                    return true;
                }
                Key::Enter | Key::Space | Key::Escape | Key::Backspace => form.step = Step::Form,
                _ => {}
            },
            Step::Busy => {
                if input.key == Key::Escape {
                    self.close_share_form();
                }
                return true;
            }
            Step::Form => {
                let focus = form.focus;
                match input.key {
                    Key::Escape if form.osk => form.osk = false,
                    Key::Escape => {
                        self.close_share_form();
                        return true;
                    }
                    Key::Enter => {
                        self.share_enter();
                        return true;
                    }
                    Key::Space if !focus.is_text() => {
                        self.share_enter();
                        return true;
                    }
                    key @ (Key::Char(_) | Key::Space | Key::Backspace) => {
                        form.type_key(key);
                    }
                    _ => {
                        form.move_focus(input);
                    }
                }
            }
        }
        self.sync_share_form();
        true
    }

    fn share_enter(&mut self) {
        let Some(form) = &mut self.shares.form else {
            return;
        };
        match form.focus {
            Field::Protocol => {
                let at = Protocol::ALL
                    .iter()
                    .position(|p| *p == form.protocol)
                    .unwrap_or(0);
                let next = Protocol::ALL[(at + 1) % Protocol::ALL.len()];
                self.share_protocol(next);
            }
            Field::KeyFile => self.share_key_chip(),
            Field::Remember => self.share_remember_chip(),
            Field::Cancel => self.close_share_form(),
            Field::Connect => self.share_connect(),
            _ if form.ready() => self.share_connect(),
            _ => {
                form.move_focus(Input::plain(Key::Tab));
                self.sync_share_form();
            }
        }
    }

    pub(super) fn share_pad_osk(&mut self) -> bool {
        let Some(form) = &mut self.shares.form else {
            return false;
        };
        if form.step != Step::Form || form.osk || !form.focus.is_text() {
            return false;
        }
        form.osk = true;
        self.sync_share_form();
        true
    }

    fn share_tapped(&mut self, index: usize) {
        let Some(form) = &mut self.shares.form else {
            return;
        };
        let Some(field) = Field::ORDER.get(index).copied().filter(|f| f.is_text()) else {
            return;
        };
        if form.step == Step::Form {
            form.focus = field;
            form.osk = true;
        }
        self.sync_share_form();
    }

    pub(super) fn share_osk_typed(&mut self, text: &str) {
        if self.ignore_input || self.shares.form.is_none() {
            return;
        }
        let Some(input) = input::parse(text, false) else {
            return;
        };
        match input.key {
            Key::Enter => self.share_enter(),
            Key::Escape => {}
            key => {
                if let Some(form) = &mut self.shares.form {
                    form.type_key(key);
                }
                self.sync_share_form();
            }
        }
    }

    pub(super) fn share_osk_close(&mut self) {
        if let Some(form) = &mut self.shares.form {
            form.osk = false;
        }
        self.sync_share_form();
    }

    fn share_key_chip(&mut self) {
        let Some(form) = &mut self.shares.form else {
            return;
        };
        if form.step != Step::Form || !form.protocol.takes_key() {
            return;
        }
        form.focus = Field::KeyFile;
        if form.key.take().is_some() {
            form.password.clear();
            self.sync_share_form();
            return;
        }
        let Some(browser) = &mut self.browser else {
            return;
        };
        browser.mode = BrowseMode::PickKey;
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::None);
        }
        self.show_screen();
    }

    pub(super) fn share_key_picked(&mut self, path: PathBuf) {
        let key = read_key(&path);
        self.share_pick_done();
        let Some(form) = &mut self.shares.form else {
            return;
        };
        match key {
            Some(key) => {
                form.key = Some(key);
                form.password.clear();
                form.focus = Field::Password;
                form.error = None;
            }
            None => form.error = Some(Failure::Unknown),
        }
        self.sync_share_form();
    }

    pub(super) fn share_pick_done(&mut self) {
        if let Some(browser) = &mut self.browser {
            browser.mode = BrowseMode::Play;
        }
        self.show_screen();
        if self.shares.form.is_some() {
            self.show_share_form();
        }
    }

    pub(super) fn picking_share_key(&self) -> bool {
        self.screen == Screen::Browser
            && self
                .browser
                .as_ref()
                .is_some_and(|b| b.mode == BrowseMode::PickKey)
    }

    fn share_protocol(&mut self, protocol: Protocol) {
        if let Some(form) = &mut self.shares.form {
            form.set_protocol(protocol);
        }
        self.sync_share_form();
    }

    fn share_remember_chip(&mut self) {
        if let Some(form) = &mut self.shares.form {
            form.focus = Field::Remember;
            form.remember = !form.remember;
        }
        self.sync_share_form();
    }

    fn share_connect(&mut self) {
        let Some(form) = &mut self.shares.form else {
            return;
        };
        if !form.ready() {
            return;
        }
        form.step = Step::Busy;
        form.osk = false;
        form.error = None;
        self.run_share_connect();
    }

    fn share_trusted(&mut self) {
        let trusted = self.shares.form.as_mut().is_some_and(ShareForm::trusted);
        if trusted {
            self.run_share_connect();
        }
    }

    fn run_share_connect(&mut self) {
        let Some(form) = self.shares.form.clone() else {
            return;
        };
        self.sync_share_form();
        let token = self.shares.form_gen.bump();
        let latest = self.shares.form_gen.clone();
        let id = form.id.clone().unwrap_or_else(|| {
            let place = form
                .share(String::new(), Auth::Password(String::new()))
                .place_id();
            if self.shares.list.get(&place).is_some() {
                new_id()
            } else {
                place
            }
        });
        self.shares.on_share(&id.clone(), move || {
            let net = Net::system();
            let key = form.key.as_ref().filter(|_| form.protocol.takes_key());
            let auth = match key {
                Some(key) => match net.sftp().unlock_key(&id, &key.pem, &form.password) {
                    Ok(pem) => Auth::Key {
                        name: key.name.clone(),
                        pem,
                    },
                    Err(failure) => {
                        post(move |app| app.share_form_failed(token, failure));
                        return;
                    }
                },
                None => Auth::Password(form.password.clone()),
            };
            let share = form.share(id, auth);
            let outcome = net.connect(&share, true);
            if !latest.is(token) {
                if matches!(outcome, Outcome::Mounted(_)) {
                    post(move |app| {
                        if app.shares.list.get(&share.id).is_none() {
                            app.release_share_dir(&share.id);
                        }
                    });
                }
                return;
            }
            post(move |app| app.share_form_done(token, share, outcome));
        });
    }

    fn share_form_failed(&mut self, token: u64, failure: Failure) {
        if !self.shares.form_gen.is(token) {
            return;
        }
        if let Some(form) = &mut self.shares.form {
            form.failed(failure);
        }
        self.sync_share_form();
    }

    fn share_form_done(&mut self, token: u64, share: Share, outcome: Outcome) {
        if !self.shares.form_gen.is(token) {
            return;
        }
        let Some(form) = &mut self.shares.form else {
            return;
        };
        match outcome {
            Outcome::Mounted(_) => {
                let id = share.id.clone();
                let remember = form.remember;
                self.shares.retries.remove(&id);
                self.shares.list.put(share, remember);
                self.shares.list.save(&*self.store);
                self.close_share_form();
                self.share_mount_changed(&id);
            }
            Outcome::Trust {
                keys,
                fingerprint,
                changed,
            } => {
                form.ask_trust(keys, fingerprint, changed);
                self.sync_share_form();
            }
            Outcome::Failed(failure) => {
                form.failed(failure);
                self.sync_share_form();
            }
        }
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Overlay>();
    g.on_share_tapped(|i| {
        with_app(move |a| a.share_tapped(i.max(0) as usize));
    });
    g.on_share_protocol_picked(|i| {
        let protocol = Protocol::ALL
            .get(i.max(0) as usize)
            .copied()
            .unwrap_or_default();
        with_app(move |a| a.share_protocol(protocol));
    });
    g.on_share_key_chip(|| {
        with_app(App::share_key_chip);
    });
    g.on_share_remember_chip(|| {
        with_app(App::share_remember_chip);
    });
    g.on_share_cancel(|| {
        with_app(App::share_cancel);
    });
    g.on_share_connect(|| {
        with_app(App::share_connect);
    });
    g.on_share_trusted(|| {
        with_app(App::share_trusted);
    });
}
