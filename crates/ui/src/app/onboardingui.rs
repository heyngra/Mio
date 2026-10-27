use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};

use super::{App, with_app};
use crate::icons;
use crate::input::{Input, Key};
use crate::onboarding::{self, Step};
use crate::screen::Screen;
use crate::{Onboarding, SettingsRowData};

fn choice(index: usize, icon: &str, title: &str, sub: &str, chosen: bool, lock: bool) -> SettingsRowData {
    SettingsRowData {
        id: index as i32,
        icon: icons::icon(icon),
        accent: chosen,
        title: title.into(),
        sub: sub.into(),
        tag: SharedString::new(),
        tag_kind: SharedString::new(),
        value: SharedString::new(),
        trailing_icon: if lock { icons::icon("lock") } else { Image::default() },
        chevron: false,
        checked: chosen,
        action_icon: Image::default(),
        button_text: SharedString::new(),
        button_opacity: 1.0,
        switch_state: 0,
        divider: true,
    }
}

fn close(mut rows: Vec<SettingsRowData>) -> Vec<SettingsRowData> {
    if let Some(last) = rows.last_mut() {
        last.divider = false;
    }
    rows
}

impl App {
    pub(super) fn first_run_view(&self) -> bool {
        self.onboarding.is_some()
            && match self.screen {
                Screen::Keyboard | Screen::Theme => true,
                Screen::Wifi => self.password_for.is_none(),
                _ => false,
            }
    }

    pub(super) fn sync_onboarding(&mut self) {
        let Some(ui) = self.ui() else { return };
        let steps = onboarding::steps(self.wifi_needed());
        let step = self.onboarding.unwrap_or(Step::Layout);
        let at = steps.iter().position(|s| *s == step).unwrap_or(0);
        let labels: Vec<SharedString> = steps.iter().map(|s| onboarding::label(*s).into()).collect();
        let mut rows = Vec::new();
        let mut selected = 0;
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
                    animeos_system::LAYOUTS
                        .iter()
                        .enumerate()
                        .map(|(i, l)| choice(i, "keyboard", l.name, "", l.code == current, false))
                        .collect(),
                );
                selected = self.layouts.index();
                0
            }
            Step::Wifi => {
                if self.wifi.networks.is_empty() {
                    rows = close(vec![choice(0, "wifi-low", &self.wifi.note(), "", false, false)]);
                } else {
                    rows = close(
                        self.wifi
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
                    selected = self.wifi.nav.index();
                    note = self
                        .wifi
                        .busy
                        .clone()
                        .or_else(|| self.wifi.error.clone())
                        .unwrap_or_default();
                }
                1
            }
            Step::Theme => 2,
        };
        let g = ui.global::<Onboarding>();
        g.set_kind(kind);
        g.set_step_index(at as i32);
        g.set_labels(ModelRc::new(VecModel::from(labels)));
        g.set_rows(ModelRc::new(VecModel::from(rows)));
        g.set_selected(selected as i32);
        g.set_typed(self.kb_test.as_str().into());
        g.set_note(note.into());
        g.set_can_back(at > 0);
    }

    pub(super) fn onboarding_back(&mut self) {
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
            Key::Char(c) if !c.is_control() => self.kb_test.push(c),
            Key::Space => self.kb_test.push(' '),
            Key::Backspace if !self.kb_test.is_empty() => {
                self.kb_test.pop();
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
        with_app(|a| a.row_clicked(i as usize));
    });
    g.on_theme_picked(|i| {
        with_app(|a| {
            a.theme_nav.select(i as usize);
            a.pick_theme(i as usize);
            a.show_screen();
        });
    });
    g.on_back(|| {
        with_app(App::onboarding_back);
    });
    g.on_skip(|| {
        with_app(App::onboarding_next);
    });
    g.on_next(|| {
        with_app(App::onboarding_next);
    });
}
