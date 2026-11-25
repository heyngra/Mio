use std::time::{Duration, Instant};

use std::collections::{HashMap, HashSet};

use mio_accounts::{
    Account, Accounts, Error, Gate, List, ListStatus, Poll, Provider, SignIn, Started,
    fetch_profile, now, pull,
};
use mio_anilist::pace::Priority;
use mio_system::Cancel;
use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};

use super::{App, with_app};
use crate::overlays::{Kind, Toast};
use crate::screen::{Action, Screen};
use crate::{AccountData, Overlay, OverlayKind, Settings};

const STARTING: i32 = 0;
const WAITING: i32 = 1;
const SCANNED: i32 = 2;
const FAILED: i32 = 3;
const UNREACHABLE: i32 = 4;
const POLL_FAILURES: u32 = 3;
const CHECK_DELAY: Duration = Duration::from_secs(4);
const PULL_EVERY: Duration = Duration::from_secs(15 * 60);

#[derive(Default)]
pub(super) struct AccountsState {
    pub(super) list: Accounts,
    pub(super) nav: crate::nav::ListNav,
    pub(super) refetched: HashMap<i64, Instant>,
    run: Option<Run>,
    generation: u64,
    checked: bool,
    checking: bool,
    checked_at: Option<Instant>,
    pub(super) lists: HashMap<Provider, List>,
    pub(super) ask: Option<super::listwrite::Ask>,
    pub(super) undo: Option<super::listwrite::Undo>,
    pub(super) queue: mio_accounts::Queue,
    pub(super) written: HashMap<Provider, HashSet<i64>>,
    pub(super) sending: bool,
    pub(super) queue_timer: slint::Timer,
    pub(super) favourites: HashMap<i64, bool>,
    pub(super) favourite_tapped: HashSet<i64>,
    pub(super) menu: Option<super::listui::MenuState>,
    pub(super) edit: Option<super::editui::EditState>,
    pub(super) mal_adult: Option<bool>,
}

struct Run {
    provider: Provider,
    generation: u64,
    stop: Cancel,
    session: Option<String>,
    phase: i32,
    qr: Vec<bool>,
    size: i32,
    code: String,
    message: String,
}

enum Step {
    Started(Started),
    Scanned,
    Done(Account),
    Refused(String),
    Unreachable,
}

enum Checked {
    Fresh(Box<Account>, Option<List>),
    Rejected(Provider),
}

pub(super) struct Paced(pub(super) Priority);

impl Gate for Paced {
    fn take(&self) -> bool {
        mio_anilist::pace_anilist(self.0)
    }

    fn limited(&self, secs: u64) {
        mio_anilist::anilist_limited(Duration::from_secs(secs));
    }

    fn blocked_for(&self) -> u64 {
        mio_anilist::anilist_blocked_for().as_secs_f64().ceil() as u64
    }
}

fn post(generation: u64, step: Step) {
    let _ = slint::invoke_from_event_loop(move || {
        with_app(move |app| app.sign_in_step(generation, step));
    });
}

fn qr(url: &str) -> (Vec<bool>, i32) {
    match qrcodegen::QrCode::encode_text(url, qrcodegen::QrCodeEcc::Low) {
        Ok(code) => {
            let size = code.size();
            let cells = (0..size)
                .flat_map(|y| (0..size).map(move |x| (x, y)))
                .map(|(x, y)| code.get_module(x, y))
                .collect();
            (cells, size)
        }
        Err(_) => (Vec::new(), 25),
    }
}

fn work(provider: Provider, generation: u64, stop: Cancel) {
    let client = SignIn::new();
    let started = match client.start(provider) {
        Ok(started) => started,
        Err(Error::Unreachable) => return post(generation, Step::Unreachable),
        Err(_) => {
            return post(
                generation,
                Step::Refused(format!("{} sign-in isn't available", provider.name())),
            );
        }
    };
    let session = started.session.clone();
    let deadline = Instant::now() + Duration::from_secs(started.expires_in);
    post(generation, Step::Started(started));
    let mut scanned = false;
    let mut failures = 0;
    while !stop.is_cancelled() {
        if Instant::now() >= deadline {
            return post(generation, Step::Refused("Sign-in expired".into()));
        }
        match client.poll(provider, &session, scanned) {
            Ok(Poll::Pending {
                scanned: now_scanned,
            }) => {
                failures = 0;
                if now_scanned && !scanned {
                    scanned = true;
                    post(generation, Step::Scanned);
                }
            }
            Ok(Poll::SignedIn(mut account)) => {
                if let Ok(profile) = fetch_profile(&account) {
                    account.profile = profile;
                    account.synced_at = Some(now());
                }
                return post(generation, Step::Done(account));
            }
            Ok(Poll::Denied(message) | Poll::Failed(message)) => {
                return post(generation, Step::Refused(message));
            }
            Err(Error::Expired) => {
                return post(generation, Step::Refused("Sign-in expired".into()));
            }
            Err(_) => {
                failures += 1;
                if failures >= POLL_FAILURES {
                    return post(generation, Step::Unreachable);
                }
                if !stop.sleep(Duration::from_secs(3)) {
                    break;
                }
            }
        }
    }
    client.cancel(provider, &session);
}

fn check(jobs: Vec<(Account, Option<List>)>, full: bool) {
    let client = SignIn::new();
    for (mut account, previous) in jobs {
        let original = account.clone();
        if account.wants_refresh(now()) {
            match client.refresh(&account) {
                Ok(fresh) => account = fresh,
                Err(Error::Rejected) => {
                    send(original, Checked::Rejected(account.provider));
                    continue;
                }
                Err(_) => {}
            }
        }
        match fetch_profile(&account) {
            Ok(profile) => account.profile = profile,
            Err(Error::Rejected) => {
                send(original, Checked::Rejected(account.provider));
                continue;
            }
            Err(_) => {}
        }
        let list = match pull(
            &account,
            previous.as_ref(),
            now(),
            &Paced(Priority::Background),
        ) {
            Ok(list) => {
                let counts: Vec<String> = mio_accounts::ListStatus::ALL
                    .into_iter()
                    .map(|s| format!("{} {}", s.label(), list.count(s)))
                    .collect();
                let unmatched = list.entries.iter().filter(|e| e.media < 0).count();
                eprintln!(
                    "accounts: {} list has {} entries ({}; {unmatched} without an AniList id)",
                    account.provider.slug(),
                    list.entries.len(),
                    counts.join(", ")
                );
                account.synced_at = Some(list.pulled_at);
                Some(list)
            }
            Err(Error::Rejected) => {
                send(original, Checked::Rejected(account.provider));
                continue;
            }
            Err(e) => {
                eprintln!(
                    "accounts: {} list pull failed: {e}",
                    account.provider.slug()
                );
                None
            }
        };
        send(original, Checked::Fresh(Box::new(account), list));
    }
    if full {
        let _ = slint::invoke_from_event_loop(|| {
            with_app(move |app| app.accounts.checking = false);
        });
    }
}

fn send(original: Account, checked: Checked) {
    let _ = slint::invoke_from_event_loop(move || {
        with_app(move |app| app.account_checked(&original, checked));
    });
}

pub(super) fn score_label(raw: f64, format: Option<&str>) -> Option<String> {
    if raw <= 0.0 {
        return None;
    }
    Some(match format {
        Some("POINT_100") => format!("{raw:.0} / 100"),
        Some("POINT_10_DECIMAL") => format!("{raw:.1} / 10"),
        Some("POINT_5") => format!("{raw:.0} / 5"),
        Some("POINT_3") => format!("{raw:.0} / 3"),
        _ => format!("{raw:.0} / 10"),
    })
}

pub(super) fn list_meta(entry: &mio_accounts::Entry) -> String {
    let format = entry
        .format
        .as_deref()
        .and_then(mio_anilist::format::known_label)
        .unwrap_or("TV");
    match entry.episodes {
        Some(1) if format == "Movie" => format.to_string(),
        Some(n) => format!("{format}, {n} eps"),
        None => format.to_string(),
    }
}

pub(super) fn badge_status(status: ListStatus) -> i32 {
    ListStatus::ALL
        .iter()
        .position(|s| *s == status)
        .map_or(0, |i| i as i32 + 1)
}

pub(super) fn badge_progress(entry: &mio_accounts::Entry) -> String {
    match (entry.progress, entry.episodes) {
        (0, _) if entry.status == ListStatus::Planning => String::new(),
        (p, Some(n)) => format!("{p}/{n}"),
        (0, None) => String::new(),
        (p, None) => p.to_string(),
    }
}

fn ago(at: Option<u64>) -> String {
    let Some(at) = at else { return String::new() };
    let secs = now().saturating_sub(at);
    match secs {
        0..60 => "synced just now".into(),
        60..3600 => format!("synced {} min ago", secs / 60),
        3600..86_400 => format!("synced {} h ago", secs / 3600),
        _ => format!("synced {} days ago", secs / 86_400),
    }
}

pub(super) fn tracker(provider: Provider) -> (Color, &'static str) {
    match provider {
        Provider::Anilist => (Color::from_rgb_u8(2, 169, 255), "AL"),
        Provider::Mal => (Color::from_rgb_u8(46, 81, 162), "MAL"),
    }
}

impl App {
    pub(super) fn load_accounts(&mut self) {
        self.accounts.list = Accounts::load(&*self.store);
        self.load_queue();
        for provider in Provider::ALL {
            if let Some(list) = self
                .accounts
                .list
                .get(provider)
                .and_then(|a| List::load(&*self.store, a))
            {
                self.accounts.lists.insert(provider, list);
            }
        }
        if !self.accounts.list.is_empty() {
            slint::Timer::single_shot(CHECK_DELAY, || {
                with_app(App::check_accounts);
            });
        }
    }

    pub(super) fn check_accounts(&mut self) {
        if self.accounts.checking {
            return;
        }
        let jobs = self.account_jobs(&Provider::ALL);
        if jobs.is_empty() {
            return;
        }
        self.accounts.checking = true;
        self.accounts.checked = true;
        self.accounts.checked_at = Some(Instant::now());
        std::thread::Builder::new()
            .name("accounts".into())
            .spawn(move || check(jobs, true))
            .ok();
    }

    fn account_jobs(&mut self, providers: &[Provider]) -> Vec<(Account, Option<List>)> {
        for provider in providers {
            self.accounts.written.remove(provider);
        }
        providers
            .iter()
            .filter(|p| !self.accounts.list.is_signed_out(**p))
            .filter_map(|p| {
                self.accounts
                    .list
                    .get(*p)
                    .map(|a| (a.clone(), self.accounts.lists.get(p).cloned()))
            })
            .collect()
    }

    fn pull_account(&mut self, provider: Provider) {
        let jobs = self.account_jobs(&[provider]);
        std::thread::Builder::new()
            .name("accounts".into())
            .spawn(move || check(jobs, false))
            .ok();
    }

    pub(super) fn accounts_tick(&mut self) {
        if self
            .accounts
            .checked_at
            .is_some_and(|at| at.elapsed() >= PULL_EVERY)
        {
            self.check_accounts();
        }
    }

    pub(super) fn accounts_online(&mut self) {
        if !self.accounts.checked {
            self.check_accounts();
        }
    }

    pub(super) fn account_session_is_current(&self, original: &Account) -> bool {
        !self.accounts.list.is_signed_out(original.provider)
            && self.accounts.list.get(original.provider).is_some_and(|a| {
                a.user_id == original.user_id && a.access_token == original.access_token
            })
    }

    pub(super) fn account_refreshed(&mut self, original: &Account, account: Account) {
        self.account_checked(original, Checked::Fresh(Box::new(account), None));
    }

    fn account_checked(&mut self, original: &Account, checked: Checked) {
        if !self.account_session_is_current(original) {
            return;
        }
        match checked {
            Checked::Fresh(account, list) => {
                if self
                    .accounts
                    .list
                    .get(account.provider)
                    .is_some_and(|a| a.user_id == account.user_id)
                {
                    let provider = account.provider;
                    self.accounts.list.put(*account);
                    self.save_accounts();
                    if let Some(mut list) = list {
                        self.keep_pending(provider, &mut list);
                        if let Err(e) = list.save(&*self.store) {
                            eprintln!("accounts: saving the list failed: {e:#}");
                        }
                        self.accounts.lists.insert(provider, list);
                        self.lists_touched();
                    }
                }
            }
            Checked::Rejected(provider) => self.account_rejected(provider),
        }
        self.refresh_account_views();
        self.drain_queue();
    }

    pub(super) fn account_rejected(&mut self, provider: Provider) {
        if self.accounts.list.get(provider).is_some() && !self.accounts.list.is_signed_out(provider)
        {
            self.accounts.list.mark_signed_out(provider);
            self.save_accounts();
            self.push_toast(
                Toast::new(
                    Kind::Warn,
                    "log-out",
                    format!("{} signed out", provider.name()),
                )
                .action("Sign in", Action::SignIn(provider.index())),
            );
            self.refresh_account_views();
        }
    }

    fn keep_pending(&self, provider: Provider, pulled: &mut List) {
        let mut pending: HashSet<i64> = self
            .accounts
            .queue
            .jobs
            .iter()
            .filter(|j| j.provider == provider)
            .map(|j| j.media)
            .collect();
        pending.extend(self.accounts.written.get(&provider).into_iter().flatten());
        if pending.is_empty() {
            return;
        }
        let kept: Vec<mio_accounts::Entry> = self
            .accounts
            .lists
            .get(&provider)
            .into_iter()
            .flat_map(|l| l.entries.iter())
            .filter(|e| pending.contains(&e.media))
            .cloned()
            .collect();
        let kept_mal: HashSet<i64> = kept.iter().filter_map(|e| e.mal).collect();
        pulled.entries.retain(|e| {
            !pending.contains(&e.media) && !e.mal.is_some_and(|m| kept_mal.contains(&m))
        });
        pulled.entries.extend(kept);
    }

    fn save_accounts(&mut self) {
        if let Err(e) = self.accounts.list.save(&*self.store) {
            eprintln!("accounts: saving failed: {e:#}");
        }
    }

    pub(super) fn accounts_primary_name(&self) -> String {
        self.accounts
            .list
            .primary
            .map_or_else(|| "No account".into(), |p| p.name().into())
    }

    pub(super) fn primary_list(&self) -> Option<&List> {
        let provider = self.accounts.list.primary?;
        if self.accounts.list.is_signed_out(provider) {
            return None;
        }
        self.accounts.lists.get(&provider)
    }

    pub(super) fn list_entry(&self, show: i64) -> Option<&mio_accounts::Entry> {
        self.primary_list()?.get(show)
    }

    pub(super) fn list_summary(
        &self,
        show: Option<i64>,
        episodes: Option<u32>,
    ) -> (i32, SharedString, SharedString) {
        let Some(entry) = show.and_then(|id| self.list_entry(id)) else {
            return (0, SharedString::new(), SharedString::new());
        };
        let total = entry.episodes.or(episodes);
        let line = match (entry.status, total) {
            (ListStatus::Planning, _) if entry.progress == 0 => entry.status.label().to_string(),
            (status, Some(n)) => format!("{}, {} / {n}", status.label(), entry.progress),
            (status, None) => format!("{}, {}", status.label(), entry.progress),
        };
        let format = self
            .accounts
            .list
            .primary
            .and_then(|p| self.accounts.list.get(p))
            .and_then(|a| a.profile.score_format.clone());
        let score = score_label(entry.score_raw, format.as_deref())
            .map_or_else(SharedString::new, |s| format!("Your score {s}").into());
        (badge_status(entry.status), line.into(), score)
    }

    pub(super) fn list_watched(&self, show: i64, episode: u32) -> bool {
        self.list_entry(show).is_some_and(|e| episode <= e.progress)
    }

    pub(super) fn apply_series_list(&mut self) {
        if let Some(show) = self
            .series
            .as_ref()
            .and_then(|s| self.library.series.get(s.index))
            .and_then(|s| self.meta.data.series(s))
            .map(|s| s.id)
        {
            self.ask_favourite(show);
        }
        let Some(state) = self.series.as_mut() else {
            return;
        };
        let Some(series) = self.library.series.get(state.index) else {
            return;
        };
        let list = self
            .accounts
            .list
            .primary
            .filter(|p| !self.accounts.list.is_signed_out(*p))
            .and_then(|p| self.accounts.lists.get(&p));
        if let Some(list) = list {
            let meta = &self.meta.data;
            state.apply_list(
                series,
                |e| super::listwrite::list_key(meta, series, e),
                |show, n| list.get(show).is_some_and(|e| n <= e.progress),
                |show| {
                    list.get(show).is_some_and(|e| {
                        matches!(e.status, ListStatus::Watching | ListStatus::Rewatching)
                    })
                },
            );
        }
    }

    pub(super) fn list_badge(&self, show: Option<i64>) -> (i32, SharedString) {
        match show.and_then(|id| self.list_entry(id)) {
            Some(entry) => (badge_status(entry.status), badge_progress(entry).into()),
            None => (0, SharedString::new()),
        }
    }

    pub(super) fn show_adult(&self) -> bool {
        match self.accounts.list.primary {
            Some(Provider::Mal) => self.prefs.mal_adult,
            _ => self
                .accounts
                .list
                .get(Provider::Anilist)
                .is_none_or(|a| a.profile.show_adult == Some(true)),
        }
    }

    pub(super) fn refresh_library_list(&mut self) {
        let Some(list) = self.primary_list() else {
            self.library_view.set_list(false, |_| None, Vec::new());
            return;
        };
        let adult = self.show_adult();
        let (library, meta) = (&self.library, &self.meta.data);
        let local: HashMap<usize, i64> = library
            .series
            .iter()
            .enumerate()
            .filter_map(|(i, s)| meta.series(s).map(|show| (i, show.id)))
            .collect();
        let on_pc: std::collections::HashSet<i64> = local.values().copied().collect();
        let by_media = list.by_media();
        let statuses: HashMap<usize, ListStatus> = local
            .iter()
            .filter_map(|(i, id)| by_media.get(id).map(|e| (*i, e.status)))
            .collect();
        let listed: Vec<crate::library::Listed> = list
            .visible(adult)
            .filter(|e| !on_pc.contains(&e.media))
            .map(|e| crate::library::Listed {
                show: e.media,
                status: e.status,
                title: super::listhome::list_title(e),
                meta: list_meta(e),
                episodes: e.episodes.unwrap_or(0) as usize,
                progress: e.progress as usize,
                updated_at: e.updated_at as i64,
            })
            .collect();
        self.library_view
            .set_list(true, |i| statuses.get(&i).copied(), listed);
    }

    pub(super) fn switch_primary(&mut self) {
        let next = match self.accounts.list.primary {
            Some(Provider::Anilist) => Provider::Mal,
            _ => Provider::Anilist,
        };
        if self.accounts.list.get(next).is_some() {
            self.accounts.list.set_primary(next);
            self.save_accounts();
            self.lists_touched();
            self.refresh_account_views();
        }
    }

    pub(super) fn account_action(&mut self, index: usize) {
        let Some(provider) = Provider::from_index(index) else {
            return;
        };
        if self.accounts.list.get(provider).is_some() && !self.accounts.list.is_signed_out(provider)
        {
            self.accounts.list.remove(provider);
            self.save_accounts();
            self.accounts.lists.remove(&provider);
            let _ = List::forget(&*self.store, provider);
            self.accounts.queue.drop_provider(provider);
            self.save_queue();
            self.lists_touched();
            self.push_toast(Toast::new(
                Kind::Info,
                "log-out",
                format!("Signed out of {}", provider.name()),
            ));
            self.refresh_account_views();
        } else {
            self.start_sign_in(provider);
        }
    }

    pub(super) fn start_sign_in(&mut self, provider: Provider) {
        if let Some(run) = self.accounts.run.take() {
            run.stop.cancel();
        }
        self.accounts.generation += 1;
        let generation = self.accounts.generation;
        let stop = Cancel::new();
        self.accounts.run = Some(Run {
            provider,
            generation,
            stop: stop.clone(),
            session: None,
            phase: STARTING,
            qr: Vec::new(),
            size: 25,
            code: String::new(),
            message: String::new(),
        });
        std::thread::Builder::new()
            .name("sign-in".into())
            .spawn(move || work(provider, generation, stop))
            .ok();
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::SignIn);
        }
        self.sync_sign_in();
    }

    fn sign_in_step(&mut self, generation: u64, step: Step) {
        let Some(run) = self
            .accounts
            .run
            .as_mut()
            .filter(|r| r.generation == generation)
        else {
            return;
        };
        match step {
            Step::Started(started) => {
                (run.qr, run.size) = qr(&started.login_url);
                run.code = started.user_code;
                run.session = Some(started.session);
                run.phase = WAITING;
            }
            Step::Scanned => run.phase = SCANNED,
            Step::Refused(message) => {
                run.phase = FAILED;
                run.message = message;
            }
            Step::Unreachable => run.phase = UNREACHABLE,
            Step::Done(account) => {
                let name = account.name.clone();
                let provider = account.provider;
                self.accounts.run = None;
                let other_user = self
                    .accounts
                    .list
                    .get(provider)
                    .is_some_and(|old| old.user_id != account.user_id);
                if other_user {
                    self.accounts.lists.remove(&provider);
                    let _ = List::forget(&*self.store, provider);
                    self.accounts.queue.drop_provider(provider);
                    self.save_queue();
                    self.lists_touched();
                }
                self.accounts.list.put(account);
                self.save_accounts();
                self.pull_account(provider);
                if let Some(ui) = self.ui() {
                    ui.global::<Overlay>().set_open(OverlayKind::None);
                }
                self.sync_overlays();
                self.push_toast(Toast::new(
                    Kind::Ok,
                    "circle-check",
                    format!("Signed in to {} as {name}", provider.name()),
                ));
                self.refresh_account_views();
                return;
            }
        }
        self.sync_sign_in();
    }

    pub(super) fn sign_in_enter(&mut self) {
        if self
            .accounts
            .run
            .as_ref()
            .is_some_and(|r| r.phase >= FAILED)
        {
            self.sign_in_retry();
        }
    }

    pub(super) fn sign_in_retry(&mut self) {
        if let Some(provider) = self.accounts.run.as_ref().map(|r| r.provider) {
            self.start_sign_in(provider);
        }
    }

    pub(super) fn sign_in_closed(&mut self) {
        if let Some(run) = self.accounts.run.take() {
            run.stop.cancel();
            if let Some(session) = run.session {
                let provider = run.provider;
                std::thread::Builder::new()
                    .name("sign-in-cancel".into())
                    .spawn(move || SignIn::new().cancel(provider, &session))
                    .ok();
            }
        }
    }

    pub(super) fn sign_in_cancel(&mut self) {
        self.sign_in_closed();
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::None);
        }
        self.sync_overlays();
    }

    fn sync_sign_in(&self) {
        let (Some(ui), Some(run)) = (self.ui(), self.accounts.run.as_ref()) else {
            return;
        };
        let g = ui.global::<Overlay>();
        let (color, logo) = tracker(run.provider);
        g.set_sign_in_color(color);
        g.set_sign_in_logo(logo.into());
        g.set_sign_in_title(format!("Sign in to {}", run.provider.name()).into());
        g.set_sign_in_size(run.size);
        g.set_sign_in_qr(ModelRc::new(VecModel::from(run.qr.clone())));
        g.set_sign_in_phase(run.phase);
        g.set_sign_in_code(run.code.as_str().into());
        g.set_sign_in_message(run.message.as_str().into());
    }

    pub(super) fn account_data(&self, provider: Provider) -> AccountData {
        let (logo, text) = tracker(provider);
        let list = &self.accounts.list;
        let account = list.get(provider);
        let signed_out = list.is_signed_out(provider);
        let line = match account {
            None => "Not signed in".to_string(),
            Some(a) if signed_out => format!("{}, signed out", a.name),
            Some(a) => match ago(a.synced_at) {
                synced if synced.is_empty() => a.name.clone(),
                synced => format!("{}, {synced}", a.name),
            },
        };
        let profile = account.map(|a| &a.profile);
        AccountData {
            logo,
            logo_text: text.into(),
            name: provider.name().into(),
            primary: account.is_some() && list.primary == Some(provider),
            signed_in: account.is_some(),
            signed_out,
            line: line.into(),
            episodes: profile
                .and_then(|p| p.episodes)
                .map_or_else(SharedString::new, |n| format!("{n} episodes").into()),
            days: profile
                .and_then(|p| p.days)
                .map_or_else(SharedString::new, |d| format!("{d:.1} days").into()),
        }
    }

    fn refresh_account_views(&mut self) {
        match self.screen {
            Screen::Settings => self.sync_settings(),
            Screen::SignInStep => self.show_screen(),
            _ => {}
        }
    }

    pub(super) fn sign_in_rows(&self) -> Vec<crate::rows::Row> {
        Provider::ALL
            .into_iter()
            .map(|p| crate::rows::Row::new(p.index(), p.name()).icon("log-in"))
            .collect()
    }

    pub(super) fn sign_in_lines(&self) -> (Vec<SharedString>, Vec<bool>) {
        Provider::ALL
            .into_iter()
            .map(|p| match self.accounts.list.get(p) {
                Some(a) if !self.accounts.list.is_signed_out(p) => (a.name.as_str().into(), true),
                _ => (SharedString::new(), false),
            })
            .unzip()
    }

    pub(super) fn input_sign_in_step(&mut self, input: crate::input::Input) -> Option<Action> {
        use crate::input::Key;
        if self.accounts.nav.apply(input) {
            self.show_screen();
            return None;
        }
        match input.key {
            Key::Enter | Key::Space => Some(Action::AccountButton(self.accounts.nav.index())),
            Key::Escape | Key::Backspace => {
                self.onboarding_back();
                None
            }
            _ => None,
        }
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Overlay>();
    g.on_sign_in_cancel(|| {
        with_app(App::sign_in_cancel);
    });
    g.on_sign_in_retry(|| {
        with_app(App::sign_in_retry);
    });
    ui.global::<Settings>().on_account_action(|i| {
        with_app(move |app| app.account_action(i.max(0) as usize));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_link_fits_a_small_qr_code() {
        let (cells, size) = qr("https://api.heyn.live/mio/anilist/go/ABCD2345");
        assert_eq!(size, 29);
        assert_eq!(cells.len(), 29 * 29);
        assert!(cells[0]);
    }

    #[test]
    fn scores_read_in_the_account_format() {
        assert_eq!(score_label(0.0, Some("POINT_100")), None);
        assert_eq!(
            score_label(85.0, Some("POINT_100")).as_deref(),
            Some("85 / 100")
        );
        assert_eq!(
            score_label(8.5, Some("POINT_10_DECIMAL")).as_deref(),
            Some("8.5 / 10")
        );
        assert_eq!(score_label(4.0, Some("POINT_5")).as_deref(), Some("4 / 5"));
        assert_eq!(score_label(2.0, Some("POINT_3")).as_deref(), Some("2 / 3"));
        assert_eq!(
            score_label(8.0, Some("POINT_10")).as_deref(),
            Some("8 / 10")
        );
        assert_eq!(score_label(7.0, None).as_deref(), Some("7 / 10"));
    }

    #[test]
    fn synced_times_read_naturally() {
        assert_eq!(ago(None), "");
        assert_eq!(ago(Some(now())), "synced just now");
        assert_eq!(ago(Some(now() - 120)), "synced 2 min ago");
        assert_eq!(ago(Some(now() - 7200)), "synced 2 h ago");
    }
}
