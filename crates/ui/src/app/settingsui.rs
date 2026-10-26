use std::sync::atomic::Ordering;

use slint::ComponentHandle;

use super::App;
use crate::input::{Input, Key};
use crate::screen::Action;
use crate::settings::Adjusted;
use crate::theme::Theme;

impl App {
    pub(super) fn apply_look(&mut self) {
        let Some(ui) = self.ui() else { return };
        let theme = ui.global::<crate::Theme>();
        theme.set_palette(self.prefs.theme.palette());
        theme.set_reduce_motion(self.prefs.reduce_motion);
        let swatches: Vec<crate::ThemeSwatch> = Theme::ALL
            .iter()
            .map(|t| {
                let p = t.palette();
                crate::ThemeSwatch {
                    name: t.name().into(),
                    bg: p.bg,
                    surface: p.surface,
                    surface_2: p.surface_2,
                    accent: p.accent,
                    on_accent: p.on_accent,
                    on: *t == self.prefs.theme,
                }
            })
            .collect();
        theme.set_swatches(slint::ModelRc::new(slint::VecModel::from(swatches)));
        if std::env::var_os("ANIMEOS_SCALE").is_none() {
            self.scale.set_pick(self.prefs.scale);
            super::set_scale(&ui.as_weak(), self.scale.effective());
        }
    }

    pub(super) fn screen_info(&self) -> String {
        let hz = f64::from_bits(self.display_hz.load(Ordering::Acquire));
        let panel = self.panel_info();
        if hz.is_nan() {
            panel
        } else {
            format!("{panel} · {hz:.0} Hz")
        }
    }

    pub(super) fn panel_info(&self) -> String {
        let Some(ui) = self.ui() else {
            return String::new();
        };
        let size = ui.window().size();
        format!("{} × {}", size.width, size.height)
    }

    pub(super) fn input_settings(&mut self, input: Input) -> Option<Action> {
        if !self.settings.in_page {
            return match input.key {
                Key::Up | Key::Down | Key::Home | Key::End | Key::PageUp | Key::PageDown => {
                    if self.settings.cat.apply(input) {
                        let at = self.settings.cat.index();
                        self.settings.select_category(at);
                    }
                    None
                }
                Key::Right | Key::Enter | Key::Space => {
                    self.settings.in_page = true;
                    None
                }
                Key::Escape | Key::Backspace | Key::Left => Some(Action::Back),
                _ => None,
            };
        }
        if self.settings.nav.apply(input) {
            self.settings.confirm_forget = false;
            return None;
        }
        let index = self.settings.nav.index();
        match input.key {
            Key::Enter | Key::Space => {
                let action = self.activate(index);
                if action.is_some() {
                    return action;
                }
                None
            }
            Key::Left | Key::Right => {
                let delta = if input.key == Key::Right { 1 } else { -1 };
                match self.settings.adjust(index, delta, &mut self.prefs) {
                    Adjusted::Prefs => {
                        self.apply_prefs_to_player();
                        self.apply_look();
                        self.save_prefs();
                    }
                    Adjusted::Brightness(step) => self.step_brightness(step),
                    Adjusted::Nothing => {
                        if input.key == Key::Left {
                            self.settings.in_page = false;
                        }
                    }
                }
                None
            }
            Key::Escape | Key::Backspace => {
                self.settings.in_page = false;
                None
            }
            _ => None,
        }
    }

    pub(super) fn theme_rows(&self) -> Vec<crate::rows::Row> {
        Theme::ALL
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let row = crate::rows::Row::new(i, t.name()).icon("palette");
                if *t == self.prefs.theme {
                    row.marker(crate::rows::Marker::Accent).trailing("Current")
                } else {
                    row
                }
            })
            .collect()
    }

    pub(super) fn pick_theme(&mut self, index: usize) {
        if let Some(theme) = Theme::ALL.get(index) {
            self.prefs.theme = *theme;
            self.apply_look();
            self.save_prefs();
        }
    }

    pub(super) fn input_theme(&mut self, input: Input) -> Option<Action> {
        if self.theme_nav.apply(input) {
            let at = self.theme_nav.index();
            self.pick_theme(at);
            return None;
        }
        match input.key {
            Key::Enter | Key::Space | Key::Escape | Key::Backspace => Some(if self.onboarding.is_some() {
                Action::OnboardingNext
            } else {
                Action::Back
            }),
            _ => None,
        }
    }

    pub(super) fn cat_clicked(&mut self, index: usize) {
        if self.ignore_input || self.screen != crate::screen::Screen::Settings {
            return;
        }
        self.settings.select_category(index);
        self.settings.in_page = true;
        self.show_screen();
    }
}
