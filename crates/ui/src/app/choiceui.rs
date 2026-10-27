use animeos_system::timezone;
use slint::{ComponentHandle, ModelRc, VecModel};

use super::onboardingui::{choice, close};
use super::{App, with_app};
use crate::Choice;
use crate::nav::ListNav;
use crate::screen::Screen;

impl App {
    pub(super) fn choice_view(&self) -> bool {
        match self.screen {
            Screen::Timezone => true,
            Screen::Keyboard => self.onboarding.is_none(),
            _ => false,
        }
    }

    pub(super) fn open_timezones(&mut self) {
        self.zones = timezone::zones();
        let current = timezone::current();
        self.tz_nav = ListNav::new(self.zones.len());
        if let Some(at) = self.zones.iter().position(|z| z.name == current) {
            self.tz_nav.select(at);
        }
        self.screen = Screen::Timezone;
        self.show_screen();
    }

    pub(super) fn select_timezone(&mut self, index: usize) {
        let Some(zone) = self.zones.get(index) else { return };
        let name = zone.name.clone();
        if let Err(e) = self.store.set_setting("timezone", &name) {
            eprintln!("animeos: cannot save the time zone: {e:#}");
        }
        timezone::apply(&name);
        self.sync_status();
        self.screen = Screen::Settings;
        self.show_screen();
    }

    pub(super) fn apply_saved_timezone(&self) {
        if let Ok(Some(name)) = self.store.setting("timezone") {
            timezone::apply(&name);
        }
    }

    pub(super) fn sync_choice(&mut self) {
        let Some(ui) = self.ui() else { return };
        let (heading, sub, rows, selected) = match self.screen {
            Screen::Timezone => {
                let current = timezone::current();
                let rows = self
                    .zones
                    .iter()
                    .enumerate()
                    .map(|(i, z)| choice(i, "globe", &z.name, &z.place, z.name == current, false))
                    .collect();
                (
                    "Time zone",
                    "The clock follows it.".to_string(),
                    close(rows),
                    self.tz_nav.index(),
                )
            }
            _ => {
                let current = self
                    .store
                    .setting("kb_layout")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| self.current_layout_code());
                let rows = animeos_system::LAYOUTS
                    .iter()
                    .enumerate()
                    .map(|(i, l)| choice(i, "keyboard", l.name, "", l.code == current, false))
                    .collect();
                (
                    "Keyboard layout",
                    "Changing it restarts the player for a moment.".to_string(),
                    close(rows),
                    self.layouts.index(),
                )
            }
        };
        let g = ui.global::<Choice>();
        g.set_heading(heading.into());
        g.set_sub(sub.into());
        g.set_rows(ModelRc::new(VecModel::from(rows)));
        g.set_selected(selected as i32);
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Choice>();
    g.on_picked(|i| {
        with_app(|a| a.row_clicked(i as usize));
    });
    g.on_back(|| {
        with_app(|a| a.handle(crate::screen::Action::Back));
    });
}
