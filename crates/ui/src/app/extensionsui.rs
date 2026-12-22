use std::collections::BTreeMap;
use std::sync::Arc;

use mio_anilist::ArtKind;
use mio_extensions::{
    Extensions, HostState, Options, RepositoryInfo, Setting, SettingKind, SettingOption,
    SourceInfo, Status, UpdateReport, loader, repository,
};
use mio_store::Store;
use serde_json::Value;
use slint::{ComponentHandle, ModelRc, VecModel};

use super::hostsui::{HostsAsk, needs_asking};
use super::settingsui::{choice, close};
use super::{App, field, post, with_app};
use crate::ext_page::{self, HostStop};
use crate::input::{self, Input, Key, TextField};
use crate::nav::ListNav;
use crate::overlays::{Kind, Toast};
use crate::screen::{Action, Screen};
use crate::settings::Item;
use crate::{Choice, Overlay, OverlayKind, Settings};

const FIELD: i32 = 0;
const CANCEL: i32 = 2;
const PRIMARY: i32 = 3;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Target {
    Repository,
    UpdateFeed,
    Host {
        source: String,
    },
    Setting {
        source: String,
        key: String,
        label: String,
        kind: SettingKind,
        secret: bool,
    },
}

pub(super) struct Sheet {
    pub target: Target,
    pub text: String,
    pub caret: usize,
    pub focus: i32,
    pub osk: bool,
    pub error: bool,
    pub busy: bool,
    pub token: u64,
}

impl Sheet {
    fn new(target: Target, text: String) -> Self {
        Self {
            target,
            caret: text.chars().count(),
            text,
            focus: FIELD,
            osk: false,
            error: false,
            busy: false,
            token: 0,
        }
    }
}

pub(super) struct ExtState {
    pub engine: Extensions,
    pub sources: Vec<SourceInfo>,
    pub repositories: Vec<RepositoryInfo>,
    pub checking: bool,
    pub source: Option<String>,
    pub source_nav: ListNav,
    pub choice: Option<usize>,
    pub choice_nav: ListNav,
    pub sheet: Sheet,
    pub ask: Option<HostsAsk>,
}

impl ExtState {
    pub(super) fn start(store: Arc<dyn Store>) -> Self {
        Self {
            engine: Extensions::start(store, Options::default()),
            sources: Vec::new(),
            repositories: Vec::new(),
            checking: false,
            source: None,
            source_nav: ListNav::default(),
            choice: None,
            choice_nav: ListNav::default(),
            sheet: Sheet::new(Target::Repository, String::new()),
            ask: None,
        }
    }
}

impl App {
    pub(super) fn restore_extensions(&mut self) {
        self.ext.engine.restore(
            |_| post(App::refresh_extensions),
            |_| post(App::refresh_extensions),
        );
    }

    pub(super) fn refresh_extensions(&mut self) {
        self.ext.sources = self.ext.engine.sources();
        self.ext.repositories = self.ext.engine.repository_info();
        if let Some(stops) = self.open_source().map(ext_page::page_stops) {
            self.ext.source_nav.resize(stops);
        }
        if self.sheet() == OverlayKind::AllowHosts {
            self.sync_hosts_ask();
        }
        if matches!(
            self.screen,
            Screen::Settings
                | Screen::ExtensionSource
                | Screen::ExtensionChoice
                | Screen::Onboarding
        ) {
            self.show_screen();
        }
    }

    fn open_source(&self) -> Option<&SourceInfo> {
        let id = self.ext.source.as_deref()?;
        self.ext.sources.iter().find(|s| s.id == id)
    }

    fn source_position(&self) -> Option<usize> {
        let id = self.ext.source.as_deref()?;
        self.ext.sources.iter().position(|s| s.id == id)
    }

    fn repository_name(&self, link: &str) -> String {
        self.ext
            .repositories
            .iter()
            .find(|r| r.link == link)
            .map_or_else(|| repository::name(link), |r| r.name.clone())
    }

    pub(super) fn check_extension_updates(&mut self) {
        if self.ext.checking || self.ignore_input {
            return;
        }
        self.ext.checking = true;
        self.show_screen();
        self.ext
            .engine
            .check_updates(|report| post(move |app| app.updates_checked(report)));
    }

    fn updates_checked(&mut self, report: UpdateReport) {
        self.ext.checking = false;
        self.refresh_extensions();
        if report.added > 0 {
            let text = match report.added {
                1 => "1 new extension".to_owned(),
                n => format!("{n} new extensions"),
            };
            self.push_toast(Toast::new(Kind::Ok, "circle-check", text));
        }
        if report.updated > 0 {
            let text = match report.updated {
                1 => "1 extension updated".to_owned(),
                n => format!("{n} extensions updated"),
            };
            self.push_toast(Toast::new(Kind::Ok, "circle-check", text));
        }
        if report.removed > 0 {
            let text = match report.removed {
                1 => "1 extension removed".to_owned(),
                n => format!("{n} extensions removed"),
            };
            self.push_toast(Toast::new(Kind::Ok, "circle-check", text));
        }
        if report.added == 0
            && report.updated == 0
            && report.removed == 0
            && report.failed.is_empty()
            && report.source_failures.is_empty()
        {
            self.push_toast(Toast::new(
                Kind::Ok,
                "circle-check",
                "Extensions are up to date",
            ));
        }
        for failure in &report.failed {
            let name = self.repository_name(&failure.link);
            self.push_toast(
                Toast::new(
                    Kind::Warn,
                    "triangle-alert",
                    format!("Could not check {name}"),
                )
                .body(&failure.message),
            );
        }
        for failure in &report.source_failures {
            self.push_toast(
                Toast::new(
                    Kind::Warn,
                    "triangle-alert",
                    format!("Could not load {}", failure.name),
                )
                .body(&failure.message),
            );
        }
        self.show_screen();
    }

    fn set_source_enabled(&mut self, id: &str, on: bool) {
        if !self
            .ext
            .sources
            .iter()
            .any(|s| s.id == id && s.status == Status::Ready)
        {
            return;
        }
        self.ext.engine.set_enabled(id, on);
        self.refresh_extensions();
    }

    pub(super) fn settings_switched(&mut self, id: usize, on: bool) {
        if self.ignore_input {
            return;
        }
        let source = match self.screen {
            Screen::Settings => match self.settings.item_at(id) {
                Some(Item::Extension(index)) => self.ext.sources.get(index).map(|s| s.id.clone()),
                _ => None,
            },
            Screen::ExtensionSource if id == 0 => self.open_source().map(|s| s.id.clone()),
            _ => None,
        };
        if let Some(source) = source {
            self.set_source_enabled(&source, on);
        }
    }

    pub(super) fn toggle_extension_row(&mut self, index: usize) {
        let Some(Item::Extension(at)) = self.settings.item_at(index) else {
            return;
        };
        let Some(source) = self.ext.sources.get(at) else {
            return;
        };
        let (id, on) = (source.id.clone(), source.enabled);
        self.set_source_enabled(&id, !on);
    }

    pub(super) fn settings_action(&mut self, id: usize) {
        if self.ignore_input {
            return;
        }
        if self.screen == Screen::ExtensionSource {
            self.extension_host_action(id);
            return;
        }
        match self.settings.item_at(id) {
            Some(Item::Repository(index)) => self.remove_repository_at(index),
            Some(Item::BtPaired(index)) => self.bt_forget_paired(index),
            Some(Item::PadPaired(index)) => self.bt_forget_pad(index),
            Some(Item::DevPaired(index)) => self.forget_pairing(index),
            Some(Item::Output(index)) => {
                let address = self
                    .sound
                    .visible()
                    .get(index)
                    .and_then(|o| super::bluetooth::address_of_output(&o.id));
                if let Some(address) = address {
                    self.bt_forget(&address);
                }
            }
            _ => {}
        }
    }

    pub(super) fn remove_repository_at(&mut self, index: usize) {
        let Some(repo) = self.ext.repositories.get(index) else {
            return;
        };
        let link = repo.link.clone();
        self.ext.engine.remove_repository(&link);
        self.refresh_extensions();
    }

    pub(super) fn open_extension(&mut self, index: usize) {
        self.ext.sources = self.ext.engine.sources();
        let Some(source) = self.ext.sources.get(index) else {
            return;
        };
        self.ext.source = Some(source.id.clone());
        self.ext.source_nav = ListNav::new(ext_page::page_stops(source));
        self.screen = Screen::ExtensionSource;
        self.show_screen();
    }

    pub(super) fn close_extension_source(&mut self) {
        let index = self.source_position();
        self.ext.source = None;
        self.screen = Screen::Settings;
        self.settings.in_page = true;
        if let Some(index) = index {
            self.settings.focus_item(Item::Extension(index));
        }
        self.show_screen();
    }

    pub(super) fn activate_extension_source(&mut self, stop: usize) {
        let Some(source) = self.open_source() else {
            return;
        };
        let (id, enabled, ready) = (
            source.id.clone(),
            source.enabled,
            source.status == Status::Ready,
        );
        if stop == 0 {
            if ready {
                self.set_source_enabled(&id, !enabled);
            }
            return;
        }
        if let Some(host) = ext_page::host_stop(source, stop) {
            self.activate_host(&id, host);
            return;
        }
        let Some(setting) = source.settings.get(stop - 1).cloned() else {
            return;
        };
        let current = source.values.get(&setting.key).cloned();
        match setting.kind {
            SettingKind::Toggle => {
                let on = current.as_ref().and_then(Value::as_bool).unwrap_or(false);
                self.set_value(&id, &setting.key, Value::Bool(!on));
            }
            SettingKind::Dropdown(_) | SettingKind::MultiSelect(_) => {
                let options = options_of(&setting.kind);
                let at = options
                    .iter()
                    .position(|o| is_chosen(&setting.kind, current.as_ref(), &o.value));
                self.ext.choice = Some(stop - 1);
                self.ext.choice_nav = ListNav::new(options.len());
                if let Some(at) = at {
                    self.ext.choice_nav.select(at);
                }
                self.screen = Screen::ExtensionChoice;
                self.show_screen();
            }
            SettingKind::Text | SettingKind::Number => self.edit_setting(stop - 1),
        }
    }

    fn activate_host(&mut self, id: &str, stop: HostStop) {
        match stop {
            HostStop::AllowAll => self.ext.engine.confirm_hosts(id),
            HostStop::Add => {
                self.open_text_sheet(
                    Target::Host {
                        source: id.to_owned(),
                    },
                    String::new(),
                );
                return;
            }
            HostStop::Host(at) => {
                let Some(host) = self.open_source().and_then(|s| s.hosts.get(at)).cloned() else {
                    return;
                };
                if !matches!(host.state, HostState::Proposed | HostState::Blocked) {
                    return;
                }
                self.ext.engine.allow_host(id, &host.host);
            }
        }
        self.refresh_extensions();
    }

    fn extension_host_action(&mut self, row: usize) {
        let Some(source) = self.open_source() else {
            return;
        };
        let Some(HostStop::Host(at)) = ext_page::host_stop(source, row) else {
            return;
        };
        let Some(host) = source.hosts.get(at) else {
            return;
        };
        if host.state != HostState::Allowed {
            return;
        }
        let (id, name) = (source.id.clone(), host.host.clone());
        self.ext.engine.remove_host(&id, &name);
        self.refresh_extensions();
    }

    fn set_value(&mut self, id: &str, key: &str, value: Value) {
        let Some(source) = self.ext.sources.iter().find(|s| s.id == id) else {
            return;
        };
        let mut values: BTreeMap<String, Value> = source.values.clone();
        values.insert(key.to_owned(), value);
        self.ext.engine.set_settings(id, values);
        self.refresh_extensions();
    }

    pub(super) fn choose_extension_option(&mut self, index: usize) -> Option<Action> {
        let source = self.open_source()?;
        let setting = source.settings.get(self.ext.choice?)?.clone();
        let option = options_of(&setting.kind).get(index)?.value.clone();
        let (id, current) = (source.id.clone(), source.values.get(&setting.key).cloned());
        if matches!(setting.kind, SettingKind::MultiSelect(_)) {
            let mut picked: Vec<String> = current
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            match picked.iter().position(|v| *v == option) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(option),
            }
            self.set_value(&id, &setting.key, Value::from(picked));
            None
        } else {
            self.set_value(&id, &setting.key, Value::String(option));
            Some(Action::Back)
        }
    }

    pub(super) fn extension_choice_picked(&mut self, index: usize) {
        self.ext.choice_nav.select(index);
        let action = self.choose_extension_option(index);
        self.after_action(action);
    }

    pub(super) fn close_extension_choice(&mut self) {
        self.ext.choice = None;
        self.screen = Screen::ExtensionSource;
        self.show_screen();
    }

    fn choice_setting(&self) -> Option<(&SourceInfo, &Setting)> {
        let source = self.open_source()?;
        let setting = source.settings.get(self.ext.choice?)?;
        Some((source, setting))
    }

    pub(super) fn sync_extension_source(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(source) = self.open_source() else {
            return;
        };
        let page = ext_page::source_page(source);
        let g = ui.global::<Settings>();
        g.set_source_name(source.name.as_str().into());
        g.set_source_picture(self.meta.data.image(&source.icon, ArtKind::Icon));
        g.set_source_sub(
            format!(
                "v{}, {}",
                source.version,
                ext_page::short_address(&source.repository)
            )
            .into(),
        );
        let (accuracy, kind) = ext_page::accuracy(source).unwrap_or(("", "normal"));
        g.set_source_accuracy(accuracy.into());
        g.set_source_accuracy_kind(kind.into());
        g.set_source_speed(ext_page::speed(source).into());
        g.set_source_unregulated(source.unregulated);
        super::settingsui::sync_groups(g.get_groups(), &page.groups, &self.meta.data, |groups| {
            g.set_groups(groups);
        });
        g.set_key_stop(self.ext.source_nav.index() as i32);
        g.set_nav_focused(false);
    }

    pub(super) fn sync_extension_choice(&self) {
        let Some(ui) = self.ui() else { return };
        let Some((source, setting)) = self.choice_setting() else {
            return;
        };
        let current = source.values.get(&setting.key);
        let rows = options_of(&setting.kind)
            .iter()
            .enumerate()
            .map(|(i, o)| {
                choice(
                    i,
                    "",
                    &o.label,
                    "",
                    is_chosen(&setting.kind, current, &o.value),
                    false,
                )
            })
            .collect();
        let g = ui.global::<Choice>();
        g.set_heading(setting.label.as_str().into());
        g.set_sub("".into());
        g.set_searchable(false);
        g.set_query("".into());
        g.set_searching(false);
        g.set_rows(ModelRc::new(VecModel::from(close(rows))));
        g.set_selected(self.ext.choice_nav.index() as i32);
    }

    fn edit_setting(&mut self, index: usize) {
        let (target, text) = {
            let Some(source) = self.open_source() else {
                return;
            };
            let Some(setting) = source.settings.get(index) else {
                return;
            };
            let target = Target::Setting {
                source: source.id.clone(),
                key: setting.key.clone(),
                label: setting.label.clone(),
                kind: setting.kind.clone(),
                secret: setting.secret,
            };
            (
                target,
                ext_page::edit_text(setting, source.values.get(&setting.key)),
            )
        };
        self.open_text_sheet(target, text);
    }

    pub(super) fn open_add_repository(&mut self) {
        if self.ignore_input {
            return;
        }
        self.open_text_sheet(Target::Repository, String::new());
    }

    pub(super) fn open_update_feed(&mut self, text: String) {
        self.open_text_sheet(Target::UpdateFeed, text);
    }

    fn open_text_sheet(&mut self, target: Target, text: String) {
        let token = self.ext.sheet.token + 1;
        self.ext.sheet = Sheet {
            token,
            ..Sheet::new(target, text)
        };
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::Repository);
        }
        self.sync_extension_sheet();
    }

    pub(super) fn sync_extension_sheet(&self) {
        let Some(ui) = self.ui() else { return };
        let s = &self.ext.sheet;
        let (title, sub, action) = match &s.target {
            Target::Repository => ("Add repository", "", "Add"),
            Target::Setting { label, .. } => (label.as_str(), "", "Save"),
            Target::UpdateFeed => ("Update feed", "", "Save"),
            Target::Host { .. } => ("Add host", "", "Add"),
        };
        let g = ui.global::<Overlay>();
        g.set_repo_title(title.into());
        g.set_repo_sub(sub.into());
        let (before, after) = field::split_at_caret(&s.text, s.caret);
        g.set_repo_text(before.into());
        g.set_repo_after(after.into());
        g.set_repo_action(action.into());
        g.set_repo_osk(s.osk);
        g.set_repo_error(s.error);
        g.set_repo_ready(self.sheet_ready());
        g.set_repo_busy(s.busy);
        g.set_focused(s.focus);
    }

    pub(super) fn sheet_ready(&self) -> bool {
        let s = &self.ext.sheet;
        !s.busy
            && !s.error
            && (matches!(s.target, Target::Setting { .. } | Target::UpdateFeed)
                || !s.text.trim().is_empty())
    }

    pub(super) fn sheet_field(&self) -> Option<TextField<'_>> {
        let s = &self.ext.sheet;
        (s.focus == FIELD).then(|| TextField {
            secret: matches!(s.target, Target::Setting { secret: true, .. }),
            caret: true,
            ..TextField::plain(&s.text)
        })
    }

    pub(super) fn input_extension_sheet(&mut self, input: Input) -> bool {
        let focus = self.ext.sheet.focus;
        match input.key {
            Key::Escape => {
                if self.ext.sheet.osk {
                    self.extension_osk_close();
                } else {
                    self.close_sheet();
                }
            }
            Key::Left | Key::Right | Key::Home | Key::End if focus == FIELD => {
                self.type_into_field(input.key);
            }
            Key::Up | Key::Down | Key::Left | Key::Right => {
                self.ext.sheet.focus = move_focus(focus, input.key);
                self.sync_extension_sheet();
            }
            Key::Enter => self.extension_sheet_enter(),
            Key::Space if focus != FIELD => self.extension_sheet_enter(),
            Key::Backspace if focus == FIELD && !self.ext.sheet.text.is_empty() => {
                self.type_into_field(input.key)
            }
            Key::Backspace => self.close_sheet(),
            key @ (Key::Char(_) | Key::Space) => self.type_into_field(key),
            _ => {}
        }
        true
    }

    fn extension_sheet_enter(&mut self) {
        match self.ext.sheet.focus {
            CANCEL => self.close_sheet(),
            PRIMARY => self.submit_extension_sheet(),
            _ => {
                if self.sheet_ready() {
                    self.submit_extension_sheet();
                } else {
                    self.ext.sheet.osk = false;
                    self.sync_extension_sheet();
                }
            }
        }
    }

    pub(super) fn reset_repository_field(&mut self) {
        let token = self.ext.sheet.token + 1;
        self.ext.sheet = Sheet {
            token,
            ..Sheet::new(Target::Repository, String::new())
        };
    }

    pub(super) fn type_repository_field(&mut self, key: Key) {
        let s = &mut self.ext.sheet;
        if !s.busy && field::typed_at(&mut s.text, &mut s.caret, key) {
            s.error = false;
        }
        self.show_screen();
    }

    pub(super) fn submit_repository_field(&mut self) {
        if self.sheet_ready() {
            self.add_repository_from_sheet();
            self.show_screen();
        }
    }

    fn type_into_field(&mut self, key: Key) {
        let s = &mut self.ext.sheet;
        if s.busy {
            return;
        }
        s.focus = FIELD;
        if field::typed_at(&mut s.text, &mut s.caret, key) {
            s.error = false;
        }
        self.sync_extension_sheet();
    }

    pub(super) fn extension_pad_osk(&mut self) -> bool {
        if self.ext.sheet.focus != FIELD || self.ext.sheet.osk {
            return false;
        }
        self.extension_field_tapped();
        true
    }

    fn extension_field_tapped(&mut self) {
        self.ext.sheet.focus = FIELD;
        self.ext.sheet.osk = true;
        self.sync_extension_sheet();
    }

    pub(super) fn extension_osk_typed(&mut self, text: &str) {
        if self.ignore_input || self.sheet() != OverlayKind::Repository {
            return;
        }
        let Some(input) = input::parse(text, false) else {
            return;
        };
        match input.key {
            Key::Enter => self.extension_sheet_enter(),
            Key::Escape => {}
            key => self.type_into_field(key),
        }
    }

    pub(super) fn extension_osk_close(&mut self) {
        self.ext.sheet.osk = false;
        self.sync_extension_sheet();
    }

    pub(super) fn submit_extension_sheet(&mut self) {
        if !self.sheet_ready() {
            return;
        }
        match self.ext.sheet.target.clone() {
            Target::Repository => self.add_repository_from_sheet(),
            Target::UpdateFeed => {
                let text = self.ext.sheet.text.clone();
                self.close_sheet();
                self.update_feed_saved(&text);
            }
            Target::Host { source } => {
                let text = self.ext.sheet.text.clone();
                match self.ext.engine.add_host(&source, &text) {
                    Ok(_) => {
                        self.close_sheet();
                        self.refresh_extensions();
                    }
                    Err(_) => {
                        self.ext.sheet.error = true;
                        self.sync_extension_sheet();
                    }
                }
            }
            Target::Setting {
                source,
                key,
                kind,
                secret,
                ..
            } => self.save_setting_from_sheet(&source, &key, &kind, secret),
        }
    }

    fn add_repository_from_sheet(&mut self) {
        let link = self.ext.sheet.text.trim().to_owned();
        let spec = loader::normalize_spec(&link);
        if self
            .ext
            .repositories
            .iter()
            .any(|r| loader::normalize_spec(&r.link) == spec)
        {
            if self.sheet() == OverlayKind::Repository {
                self.close_sheet();
            } else {
                self.reset_repository_field();
            }
            return;
        }
        let token = self.ext.sheet.token;
        self.ext.sheet.busy = true;
        self.sync_extension_sheet();
        let asked = link.clone();
        self.ext.engine.add_repository(&link, move |result| {
            post(move |app| app.repository_added(token, asked, result))
        });
    }

    fn repository_added(
        &mut self,
        token: u64,
        link: String,
        result: Result<Vec<SourceInfo>, String>,
    ) {
        let current = token == self.ext.sheet.token;
        match result {
            Ok(sources) => {
                if current && self.sheet() == OverlayKind::Repository {
                    self.close_sheet();
                } else if current {
                    self.reset_repository_field();
                }
                self.refresh_extensions();
                if self.sheet() == OverlayKind::None {
                    self.ask_hosts(link, needs_asking(&sources));
                }
            }
            Err(_) if current => {
                self.ext.sheet.busy = false;
                self.ext.sheet.error = true;
                if self.sheet() == OverlayKind::Repository {
                    self.sync_extension_sheet();
                } else if self.screen == Screen::Onboarding {
                    self.show_screen();
                }
            }
            Err(_) => {}
        }
    }

    fn save_setting_from_sheet(
        &mut self,
        source: &str,
        key: &str,
        kind: &SettingKind,
        secret: bool,
    ) {
        let text = self.ext.sheet.text.clone();
        let value = match kind {
            SettingKind::Number => {
                match text.trim().parse::<f64>().ok().filter(|n| n.is_finite()) {
                    Some(n) => Value::from(n),
                    None => {
                        self.ext.sheet.error = true;
                        self.sync_extension_sheet();
                        return;
                    }
                }
            }
            _ if secret && text.is_empty() => {
                self.close_sheet();
                return;
            }
            _ => Value::String(text),
        };
        self.set_value(source, key, value);
        self.close_sheet();
    }
}

fn move_focus(at: i32, key: Key) -> i32 {
    match (at, key) {
        (FIELD, Key::Down) => PRIMARY,
        (CANCEL, Key::Up) => FIELD,
        (CANCEL, Key::Right) => PRIMARY,
        (PRIMARY, Key::Left) => CANCEL,
        (PRIMARY, Key::Up) => FIELD,
        (focus, _) => focus,
    }
}

fn options_of(kind: &SettingKind) -> &[SettingOption] {
    match kind {
        SettingKind::Dropdown(options) | SettingKind::MultiSelect(options) => options,
        _ => &[],
    }
}

fn is_chosen(kind: &SettingKind, current: Option<&Value>, option: &str) -> bool {
    match kind {
        SettingKind::MultiSelect(_) => current
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(option))),
        _ => current.and_then(Value::as_str) == Some(option),
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Overlay>();
    g.on_repo_tapped(|| {
        with_app(App::extension_field_tapped);
    });
    g.on_repo_cancel(|| {
        with_app(App::close_sheet);
    });
    g.on_repo_primary(|| {
        with_app(App::submit_extension_sheet);
    });
    let s = ui.global::<Settings>();
    s.on_row_switched(|id, on| {
        with_app(move |a| a.settings_switched(id as usize, on));
    });
    s.on_row_action(|id| {
        with_app(move |a| a.settings_action(id as usize));
    });
    s.on_source_back(|| {
        with_app(App::close_extension_source);
    });
    s.on_device_back(|| {
        with_app(App::close_bt_device);
    });
}
