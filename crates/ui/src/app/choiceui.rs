use mio_system::{local_hm, timezone};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::onboardingui::{choice, close};
use super::{App, with_app};
use crate::input::{Input, Key};
use crate::nav::ListNav;
use crate::screen::{Action, Screen};
use crate::{Choice, MapDot, TimezoneMap};

const MAP_TOP: f32 = 84.0;
const MAP_BOTTOM: f32 = -58.0;

fn on_map((lat, lon): (f32, f32)) -> (f32, f32) {
    (
        (lon + 180.0) / 360.0,
        ((MAP_TOP - lat) / (MAP_TOP - MAP_BOTTOM)).clamp(0.0, 1.0),
    )
}

pub(super) struct Choices {
    pub(super) zones: Vec<mio_system::timezone::Zone>,
    pub(super) tz_nav: ListNav,
    pub(super) theme_nav: ListNav,
    pub(super) layouts: ListNav,
    pub(super) kb_test: String,
    pub(super) kb_osk: bool,
    pub(super) osk_kept: bool,
    pub(super) layout_code: std::cell::RefCell<Option<String>>,
}

impl Choices {
    pub(super) fn new() -> Self {
        Self {
            zones: Vec::new(),
            tz_nav: ListNav::new(0),
            theme_nav: ListNav::default(),
            layouts: ListNav::new(mio_system::LAYOUTS.len()),
            kb_test: String::new(),
            kb_osk: false,
            osk_kept: false,
            layout_code: Default::default(),
        }
    }
}

impl App {
    pub(super) fn choice_view(&self) -> bool {
        (self.screen == Screen::Keyboard && self.onboarding.is_none())
            || self.screen == Screen::ExtensionChoice
    }

    fn choice_picked(&mut self, index: usize) {
        if self.screen == Screen::ExtensionChoice {
            self.extension_choice_picked(index);
        } else {
            self.row_clicked(index);
        }
    }

    pub(super) fn open_timezones(&mut self) {
        self.choices.zones = timezone::zones();
        let current = timezone::current();
        let current = current.trim_start_matches("Etc/");
        self.choices.tz_nav = ListNav::new(self.choices.zones.len());
        if let Some(at) = self.choices.zones.iter().position(|z| z.name == current) {
            self.choices.tz_nav.select(at);
        }
        self.screen = Screen::Timezone;
        self.show_screen();
    }

    pub(super) fn select_timezone(&mut self, index: usize, save: bool) {
        let Some(zone) = self.choices.zones.get(index) else {
            return;
        };
        let name = zone.name.clone();
        if save && let Err(e) = self.store.set_setting("timezone", &name) {
            eprintln!("mio: cannot save the time zone: {e:#}");
        }
        if self.choices.tz_nav.index() != index || timezone::current() != name {
            self.choices.tz_nav.select(index);
            timezone::apply(&name);
            self.sync_status();
            self.sync_timezone();
        }
    }

    fn map_tapped(&mut self, x: f32, y: f32, done: bool) {
        let lon = x.clamp(0.0, 1.0) * 360.0 - 180.0;
        let lat = MAP_TOP - y.clamp(0.0, 1.0) * (MAP_TOP - MAP_BOTTOM);
        if let Some(i) = timezone::nearest(&self.choices.zones, lat, lon) {
            self.select_timezone(i, done);
        }
    }

    pub(super) fn input_timezone(&mut self, input: Input) -> Option<Action> {
        if input.is_back() {
            return Some(Action::Back);
        }
        let from = self.choices.tz_nav.index();
        let (dlat, dlon) = match input.key {
            Key::Left => (0, -1),
            Key::Right => (0, 1),
            Key::Up => (1, 0),
            Key::Down => (-1, 0),
            _ => return None,
        };
        let to = timezone::step(&self.choices.zones, from, dlat, dlon).or_else(|| {
            self.choices
                .zones
                .get(from)
                .is_some_and(|z| z.at.is_none())
                .then_some(from + 1)
        });
        if let Some(to) = to {
            self.select_timezone(to, true);
        }
        None
    }

    fn step_timezone(&mut self, dir: i32) {
        let n = self.choices.zones.len() as i64;
        if n == 0 {
            return;
        }
        let to = (self.choices.tz_nav.index() as i64 + dir as i64).rem_euclid(n) as usize;
        self.select_timezone(to, true);
    }

    fn pick_utc(&mut self) {
        if let Some(i) = self.choices.zones.iter().position(|z| z.name == "UTC") {
            self.select_timezone(i, true);
        }
    }

    pub(super) fn apply_saved_timezone(&self) {
        if let Ok(Some(name)) = self.store.setting("timezone") {
            timezone::apply(&name);
        }
    }

    pub(super) fn sync_timezone(&self) {
        if self.screen != Screen::Timezone {
            return;
        }
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<TimezoneMap>();
        let cities = self.choices.zones.iter().filter(|z| z.at.is_some()).count();
        if g.get_dots().row_count() != cities {
            let dots: Vec<MapDot> = self
                .choices
                .zones
                .iter()
                .filter_map(|z| z.at)
                .map(|at| {
                    let (x, y) = on_map(at);
                    MapDot { x, y }
                })
                .collect();
            g.set_dots(ModelRc::new(VecModel::from(dots)));
        }
        let zone = self.choices.zones.get(self.choices.tz_nav.index());
        let (x, y) = zone.and_then(|z| z.at).map_or((-1.0, -1.0), on_map);
        g.set_picked_x(x);
        g.set_picked_y(y);
        g.set_city(zone.map_or_else(String::new, |z| z.city()).into());
        let place = match zone {
            Some(z) if z.at.is_some() => format!("{} · {}", z.place, z.name),
            Some(z) => z.place.clone(),
            None => String::new(),
        };
        g.set_place(place.into());
        let (h, m) = local_hm();
        g.set_time(format!("{h:02}:{m:02}").into());
        g.set_offset(timezone::offset_text().into());
    }

    pub(super) fn sync_choice(&mut self) {
        if self.screen == Screen::ExtensionChoice {
            return self.sync_extension_choice();
        }
        let Some(ui) = self.ui() else { return };
        let current = self
            .store
            .setting("kb_layout")
            .ok()
            .flatten()
            .unwrap_or_else(|| self.current_layout_code());
        let rows = mio_system::LAYOUTS
            .iter()
            .enumerate()
            .map(|(i, l)| choice(i, "keyboard", l.name, "", l.code == current, false))
            .collect();
        let g = ui.global::<Choice>();
        g.set_heading("Keyboard layout".into());
        g.set_sub("".into());
        g.set_rows(ModelRc::new(VecModel::from(close(rows))));
        g.set_selected(self.choices.layouts.index() as i32);
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Choice>();
    g.on_picked(|i| {
        with_app(move |a| a.choice_picked(i as usize));
    });
    g.on_back(|| {
        with_app(move |a| a.handle(Action::Back));
    });
    let t = ui.global::<TimezoneMap>();
    t.on_tapped(|x, y, done| {
        with_app(move |a| a.map_tapped(x, y, done));
    });
    t.on_step(|dir| {
        with_app(move |a| a.step_timezone(dir));
    });
    t.on_utc(|| {
        with_app(App::pick_utc);
    });
    t.on_back(|| {
        with_app(move |a| a.handle(Action::Back));
    });
}
