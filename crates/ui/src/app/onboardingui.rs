use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};

use super::{App, with_app};
use crate::icons;
use crate::input::{Input, Key};
use crate::onboarding::{self, Step};
use crate::screen::Screen;
use crate::{Onboarding, SettingsRowData};

pub(super) fn choice(
    index: usize,
    icon: &str,
    title: &str,
    sub: &str,
    chosen: bool,
    lock: bool,
) -> SettingsRowData {
    SettingsRowData {
        id: index as i32,
        icon: icons::icon(icon),
        accent: chosen,
        title: title.into(),
        sub: sub.into(),
        tag: SharedString::new(),
        tag_kind: SharedString::new(),
        value: SharedString::new(),
        trailing_icon: if lock {
            icons::icon("lock")
        } else {
            Image::default()
        },
        trailing_icon_spin: false,
        chevron: false,
        checked: chosen,
        action_icon: Image::default(),
        button_text: SharedString::new(),
        button_opacity: 1.0,
        switch_state: 0,
        slider_on: false,
        slider: 0.0,
        divider: true,
        danger: false,
    }
}

pub(super) fn close(mut rows: Vec<SettingsRowData>) -> Vec<SettingsRowData> {
    if let Some(last) = rows.last_mut() {
        last.divider = false;
    }
    rows
}

impl App {
    pub(super) fn first_run_view(&self) -> bool {
        match self.screen {
            Screen::Wifi if self.net.password_for.is_some() => true,
            Screen::Keyboard | Screen::Theme | Screen::Wifi | Screen::SignInStep => {
                self.onboarding.is_some()
            }
            _ => false,
        }
    }

    pub(super) fn password_card(&self) -> bool {
        self.screen == Screen::Wifi && self.net.password_for.is_some()
    }

    pub(super) fn sync_onboarding(&mut self) {
        let Some(ui) = self.ui() else { return };
        let steps = onboarding::steps(self.wifi_needed());
        let step = self.onboarding.unwrap_or(Step::Layout);
        let at = steps.iter().position(|s| *s == step).unwrap_or(0);
        let labels: Vec<SharedString> = if self.onboarding.is_some() {
            steps.iter().map(|s| onboarding::label(*s).into()).collect()
        } else {
            Vec::new()
        };
        if let Some(network) = self
            .net
            .password_for
            .clone()
            .filter(|_| self.screen == Screen::Wifi)
        {
            let signal = match network.bars {
                0..=1 => "weak signal",
                2 => "fair signal",
                _ => "strong signal",
            };
            let shown = |part: &str| {
                if self.net.show_password {
                    part.to_string()
                } else {
                    "\u{2022}".repeat(part.chars().count())
                }
            };
            let caret = self.net.pw_caret.min(self.search.query.chars().count());
            let split = self
                .search
                .query
                .char_indices()
                .nth(caret)
                .map_or(self.search.query.len(), |(i, _)| i);
            let (value, after) = (
                shown(&self.search.query[..split]),
                shown(&self.search.query[split..]),
            );
            let error = self.net.list.error.as_deref().map_or(String::new(), |e| {
                e.strip_prefix(&format!("{}: ", network.ssid))
                    .unwrap_or(e)
                    .to_string()
            });
            let g = ui.global::<Onboarding>();
            g.set_kind(3);
            g.set_step_index(at as i32);
            g.set_labels(ModelRc::new(VecModel::from(labels)));
            g.set_network(network.ssid.as_str().into());
            g.set_detail(format!("Secured \u{b7} {signal}").into());
            g.set_value(value.into());
            g.set_after(after.into());
            g.set_revealed(self.net.show_password);
            g.set_error(error.into());
            g.set_join(
                if self.net.list.busy.is_some() {
                    "Joining..."
                } else {
                    "Join"
                }
                .into(),
            );
            return;
        }
        let mut rows = Vec::new();
        let mut selected: i32 = 0;
        let mut note = String::new();
        let kind = match step {
            Step::Layout => {
                let current = self
                    .store
                    .setting("kb_layout")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| self.current_layout_code());
                rows = close(
                    mio_system::LAYOUTS
                        .iter()
                        .enumerate()
                        .map(|(i, l)| choice(i, "keyboard", l.name, "", l.code == current, false))
                        .collect(),
                );
                selected = self.choices.layouts.index() as i32;
                0
            }
            Step::Wifi => {
                if self.net.list.networks.is_empty() {
                    rows = close(vec![choice(
                        0,
                        "wifi-low",
                        &self.net.list.note(),
                        "",
                        false,
                        false,
                    )]);
                } else {
                    rows = close(
                        self.net
                            .list
                            .networks
                            .iter()
                            .enumerate()
                            .map(|(i, n)| {
                                let sub = if n.connected {
                                    "Connected"
                                } else if n.known {
                                    "Saved"
                                } else if n.secured {
                                    "Secured"
                                } else {
                                    "Open"
                                };
                                let icon = if n.bars >= 3 { "wifi" } else { "wifi-low" };
                                choice(i, icon, &n.ssid, sub, n.connected, n.secured)
                            })
                            .collect(),
                    );
                    selected = if self.net.picked {
                        self.net.list.nav.index() as i32
                    } else {
                        -1
                    };
                    note = self
                        .net
                        .list
                        .busy
                        .clone()
                        .or_else(|| self.net.list.error.clone())
                        .unwrap_or_default();
                }
                1
            }
            Step::Theme => 2,
            Step::Accounts => {
                selected = self.accounts.nav.index() as i32;
                4
            }
        };
        let g = ui.global::<Onboarding>();
        g.set_kind(kind);
        g.set_step_index(at as i32);
        g.set_labels(ModelRc::new(VecModel::from(labels)));
        g.set_rows(ModelRc::new(VecModel::from(rows)));
        g.set_selected(selected);
        g.set_typed(self.choices.kb_test.as_str().into());
        g.set_osk(self.layout_osk());
        g.set_note(note.into());
        g.set_can_back(at > 0);
        let (lines, done) = self.sign_in_lines();
        g.set_account_lines(ModelRc::new(VecModel::from(lines)));
        g.set_account_done(ModelRc::new(VecModel::from(done)));
    }

    pub(super) fn onboarding_goto(&mut self, index: usize) {
        if self.password_card() || self.onboarding.is_none() {
            return;
        }
        let steps = onboarding::steps(self.wifi_needed());
        let Some(step) = steps.get(index).copied() else {
            return;
        };
        if self.onboarding == Some(Step::Wifi) {
            self.leave_wifi();
        }
        self.remember_step(Some(step));
        self.begin_onboarding(step);
    }

    fn onboarding_row(&mut self, index: usize) {
        if self.ignore_input {
            return;
        }
        if self.screen == Screen::Wifi && !(self.net.picked && self.net.list.nav.index() == index) {
            if index < self.net.list.networks.len() {
                self.net.list.nav.select(index);
                self.net.picked = true;
                self.show_screen();
            }
            return;
        }
        self.select(index);
        let action = self.activate(index);
        self.after_action(action);
    }

    pub(super) fn layout_osk(&self) -> bool {
        self.choices.kb_osk
            && self.onboarding == Some(Step::Layout)
            && self.screen == Screen::Keyboard
    }

    fn picked_network(&self) -> Option<usize> {
        if self.onboarding != Some(Step::Wifi) || self.screen != Screen::Wifi || !self.net.picked {
            return None;
        }
        let i = self.net.list.nav.index();
        self.net
            .list
            .networks
            .get(i)
            .filter(|n| !n.connected)
            .map(|_| i)
    }

    pub(super) fn onboarding_back(&mut self) {
        if self.password_card() {
            self.cancel_password();
            return;
        }
        let Some(step) = self.onboarding else { return };
        if step == Step::Wifi {
            self.leave_wifi();
        }
        if let Some(previous) = onboarding::previous(step, self.wifi_needed()) {
            self.begin_onboarding(previous);
        }
    }

    pub(super) fn input_layout_test(&mut self, input: Input) -> bool {
        if self.onboarding != Some(Step::Layout) || self.screen != Screen::Keyboard {
            return false;
        }
        match input.key {
            Key::Char(c) if !c.is_control() => self.choices.kb_test.push(c),
            Key::Space => self.choices.kb_test.push(' '),
            Key::Backspace => {
                self.choices.kb_test.pop();
            }
            _ => return false,
        }
        self.sync_onboarding();
        true
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Onboarding>();
    g.on_row_picked(|i| {
        with_app(move |a| a.onboarding_row(i as usize));
    });
    g.on_blank(|| {
        with_app(move |a| {
            if a.net.picked {
                a.net.picked = false;
                a.show_screen();
            }
        });
    });
    g.on_theme_picked(|i| {
        with_app(move |a| {
            a.choices.theme_nav.select(i as usize);
            a.pick_theme(i as usize);
            a.show_screen();
        });
    });
    g.on_account_tapped(|i| {
        with_app(move |a| {
            a.accounts.nav.select(i as usize);
            a.account_action(i as usize);
        });
    });
    g.on_step_picked(|i| {
        with_app(move |a| a.onboarding_goto(i as usize));
    });
    g.on_back(|| {
        with_app(App::onboarding_back);
    });
    g.on_skip(|| {
        with_app(App::onboarding_next);
    });
    g.on_next(|| {
        with_app(move |a| {
            if a.password_card() {
                a.choices.osk_kept = true;
                a.submit_password();
            } else if let Some(i) = a.picked_network() {
                let action = a.activate(i);
                a.after_action(action);
            } else {
                a.onboarding_next();
            }
        });
    });
    g.on_reveal(|| {
        with_app(move |a| {
            a.net.show_password = !a.net.show_password;
            a.choices.osk_kept = true;
            a.show_screen();
        });
    });
    g.on_field(|| {
        with_app(move |a| {
            if a.onboarding == Some(Step::Layout) && a.screen == Screen::Keyboard {
                a.choices.kb_osk = true;
                a.choices.osk_kept = true;
                a.show_screen();
            } else if a.password_card() && a.net.list.busy.is_none() {
                a.search.typing = true;
                a.search.osk = true;
                a.choices.osk_kept = true;
                a.show_screen();
            }
        });
    });
}
