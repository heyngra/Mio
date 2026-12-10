use mio_system::{local_hm, timezone};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::settingsui::{choice, close};
use super::{App, post, with_app};
use crate::input::{Input, Key};
use crate::layout_search::LayoutSearch;
use crate::nav::ListNav;
use crate::screen::{Action, Screen};
use crate::zone_search::{ZonePick, ZoneSearch};
use crate::{Choice, MapDot, TimezoneMap};

const TIMEZONE_AUTO: &str = "timezone_auto";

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
    pub(super) tz_search: ZoneSearch,
    pub(super) tz_guessed: bool,
    pub(super) theme_nav: ListNav,
    pub(super) kb_search: LayoutSearch,
    pub(super) kb_searching: bool,
    pub(super) kb_test: String,
    pub(super) kb_osk: bool,
    pub(super) osk_kept: bool,
    pub(super) multi_touch: bool,
    pub(super) layout_code: std::cell::RefCell<Option<String>>,
    pub(super) sub_still: std::cell::RefCell<Option<Option<String>>>,
}

impl Choices {
    pub(super) fn new() -> Self {
        Self {
            zones: Vec::new(),
            tz_nav: ListNav::new(0),
            tz_search: ZoneSearch::default(),
            tz_guessed: false,
            theme_nav: ListNav::default(),
            kb_search: LayoutSearch::all(),
            kb_searching: false,
            kb_test: String::new(),
            kb_osk: false,
            osk_kept: false,
            multi_touch: false,
            layout_code: Default::default(),
            sub_still: Default::default(),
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

    pub(super) fn reset_keyboard_search(&mut self) {
        self.choices.kb_searching = false;
        self.choices.kb_osk = false;
        self.choices.kb_search.set_query(String::new());
        let current = self
            .store
            .setting("kb_layout")
            .ok()
            .flatten()
            .unwrap_or_else(|| self.current_layout_code());
        if let Some(at) = mio_system::LAYOUTS.iter().position(|l| l.code == current) {
            self.choices.kb_search.select_layout(at);
        }
    }

    pub(super) fn open_keyboard(&mut self) {
        self.reset_keyboard_search();
        self.screen = Screen::Keyboard;
        self.show_screen();
    }

    pub(super) fn keyboard_searching(&self) -> bool {
        if self.screen != Screen::Keyboard {
            return false;
        }
        if self.onboarding.is_some() {
            self.choices.kb_searching
        } else {
            self.choices.kb_searching || !self.choices.kb_search.query.is_empty()
        }
    }

    pub(super) fn open_keyboard_search(&mut self) {
        self.choices.kb_searching = true;
        self.choices.kb_osk = true;
        self.choices.osk_kept = true;
        self.show_screen();
    }

    pub(super) fn close_keyboard_search(&mut self) {
        self.reset_keyboard_search();
        self.show_screen();
    }

    fn type_keyboard_query(&mut self, edit: impl FnOnce(&mut String)) {
        let mut query = self.choices.kb_search.query.clone();
        edit(&mut query);
        self.choices.kb_search.set_query(query);
        self.show_screen();
    }

    pub(super) fn input_keyboard(&mut self, input: Input) -> Option<Action> {
        if self.keyboard_searching() {
            match input.key {
                Key::Char(c) if !c.is_control() => self.type_keyboard_query(|q| q.push(c)),
                Key::Space => self.type_keyboard_query(|q| q.push(' ')),
                Key::Backspace if self.choices.kb_search.query.is_empty() => {
                    self.close_keyboard_search();
                }
                Key::Backspace => self.type_keyboard_query(|q| {
                    q.pop();
                }),
                Key::Escape => self.close_keyboard_search(),
                Key::Enter => {
                    let row = self.choices.kb_search.nav.index();
                    return self.activate(row);
                }
                _ => {
                    if self.choices.kb_search.nav.apply(input) {
                        self.show_screen();
                    }
                }
            }
            return None;
        }
        if self.onboarding.is_some() {
            if self.input_layout_test(input) {
                return None;
            }
        } else if let Key::Char(c) = input.key
            && !c.is_control()
        {
            self.choices.kb_search.set_query(c.to_string());
            self.choices.kb_searching = true;
            self.show_screen();
            return None;
        }
        if self.choices.kb_search.nav.apply(input) {
            return None;
        }
        match input.key {
            Key::Enter => {
                let row = self.choices.kb_search.nav.index();
                self.activate(row)
            }
            Key::Escape | Key::Backspace => {
                if self.onboarding.is_some() {
                    Some(Action::OnboardingNext)
                } else {
                    Some(Action::Back)
                }
            }
            _ => None,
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
        self.choices.tz_search = ZoneSearch::new(&self.choices.zones);
        self.search.typing = false;
        self.search.osk = false;
        self.screen = Screen::Timezone;
        self.show_screen();
    }

    pub(super) fn select_timezone(&mut self, index: usize, save: bool) {
        let Some(zone) = self.choices.zones.get(index) else {
            return;
        };
        let name = zone.name.clone();
        if save && self.timezone_auto() {
            self.set_timezone_auto(false);
        }
        if save && let Err(e) = self.store.set_setting("timezone", &name) {
            eprintln!("mio: cannot save the time zone: {e:#}");
        }
        if self.choices.tz_nav.index() != index || timezone::current() != name {
            self.choices.tz_nav.select(index);
            timezone::apply(&name);
            self.apply_night_light(true);
            self.sync_status();
            self.sync_timezone();
        }
    }

    fn map_tapped(&mut self, x: f32, y: f32, done: bool) {
        if self.choices.multi_touch {
            return;
        }
        let lon = x.clamp(0.0, 1.0) * 360.0 - 180.0;
        let lat = MAP_TOP - y.clamp(0.0, 1.0) * (MAP_TOP - MAP_BOTTOM);
        if let Some(i) = timezone::nearest(&self.choices.zones, lat, lon) {
            self.select_timezone(i, done);
        }
    }

    pub(super) fn timezone_searching(&self) -> bool {
        self.screen == Screen::Timezone
            && (self.search.typing || !self.choices.tz_search.query.is_empty())
    }

    fn open_timezone_search(&mut self) {
        self.search.typing = true;
        self.search.osk = true;
        self.choices.osk_kept = true;
        self.show_screen();
    }

    fn close_timezone_search(&mut self) {
        self.search.typing = false;
        self.search.osk = false;
        self.choices.tz_search.set_query(String::new());
        self.show_screen();
    }

    fn type_timezone_query(&mut self, edit: impl FnOnce(&mut String)) {
        let mut query = self.choices.tz_search.query.clone();
        edit(&mut query);
        self.choices.tz_search.set_query(query);
        self.show_screen();
    }

    fn input_timezone_search(&mut self, input: Input) {
        match input.key {
            Key::Char(c) if !c.is_control() => self.type_timezone_query(|q| q.push(c)),
            Key::Space => self.type_timezone_query(|q| q.push(' ')),
            Key::Backspace if self.choices.tz_search.query.is_empty() => {
                self.close_timezone_search()
            }
            Key::Backspace => self.type_timezone_query(|q| {
                q.pop();
            }),
            Key::Escape => self.close_timezone_search(),
            Key::Enter => self.pick_timezone_row(self.choices.tz_search.nav.index()),
            _ => {
                if self.choices.tz_search.nav.apply(input) {
                    self.show_screen();
                }
            }
        }
    }

    fn pick_timezone_row(&mut self, row: usize) {
        match self.choices.tz_search.pick(row) {
            Some(ZonePick::Automatic) => {
                self.set_timezone_auto(true);
                self.close_timezone_search();
                self.guess_timezone();
            }
            Some(ZonePick::Zone(i)) => {
                self.set_timezone_auto(false);
                self.close_timezone_search();
                self.select_timezone(i, true);
            }
            None => {}
        }
    }

    fn timezone_auto(&self) -> bool {
        match self.store.setting(TIMEZONE_AUTO) {
            Ok(Some(v)) => v == "on",
            Ok(None) => matches!(self.store.setting("timezone"), Ok(None)),
            Err(_) => false,
        }
    }

    fn set_timezone_auto(&mut self, on: bool) {
        if let Err(e) = self
            .store
            .set_setting(TIMEZONE_AUTO, if on { "on" } else { "off" })
        {
            eprintln!("mio: cannot save the time zone mode: {e:#}");
        }
    }

    pub(super) fn guess_timezone(&self) {
        std::thread::spawn(|| {
            let zone = timezone::guess();
            post(move |app| app.timezone_guessed(zone));
        });
    }

    pub(super) fn guess_timezone_once(&self) {
        if !self.choices.tz_guessed && self.timezone_auto() {
            self.guess_timezone();
        }
    }

    fn timezone_guessed(&mut self, zone: Option<String>) {
        let Some(name) = zone.filter(|_| self.timezone_auto()) else {
            return;
        };
        self.choices.tz_guessed = true;
        if let Some(i) = self.choices.zones.iter().position(|z| z.name == name) {
            self.choices.tz_nav.select(i);
        }
        if let Err(e) = self.store.set_setting("timezone", &name) {
            eprintln!("mio: cannot save the time zone: {e:#}");
        }
        timezone::apply(&name);
        self.sync_status();
        self.sync_timezone();
        if matches!(self.screen, Screen::Settings | Screen::Onboarding) {
            self.show_screen();
        }
    }

    pub(super) fn input_timezone(&mut self, input: Input) -> Option<Action> {
        if self.timezone_searching() {
            self.input_timezone_search(input);
            return None;
        }
        if let Key::Char(c) = input.key
            && !c.is_control()
        {
            self.choices.tz_search.set_query(c.to_string());
            self.open_timezone_search();
            return None;
        }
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
            Some(z) if z.at.is_some() => format!("{}, {}", z.place, z.name),
            Some(z) => z.place.clone(),
            None => String::new(),
        };
        g.set_place(place.into());
        let (h, m) = local_hm();
        g.set_time(mio_ui_state::fmt::clock(u32::from(h), u32::from(m)).into());
        g.set_offset(timezone::offset_text().into());
        let search = &self.choices.tz_search;
        let searching = self.timezone_searching();
        g.set_query(search.query.as_str().into());
        g.set_searching(searching);
        g.set_result(search.nav.index() as i32);
        let rows = if searching {
            let auto = self.timezone_auto();
            let current = timezone::current();
            let mut rows = vec![choice(
                0,
                "locate-fixed",
                "Automatic",
                if auto { current.as_str() } else { "" },
                auto,
                false,
            )];
            rows.extend(search.hits.iter().enumerate().map(|(row, &i)| {
                let z = &self.choices.zones[i];
                choice(row + 1, "globe", &z.city(), &z.place, false, false)
            }));
            close(rows)
        } else {
            Vec::new()
        };
        g.set_results(ModelRc::new(VecModel::from(rows)));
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
        let rows = self
            .choices
            .kb_search
            .hits
            .iter()
            .enumerate()
            .map(|(row, &i)| {
                let l = &mio_system::LAYOUTS[i];
                choice(row, "keyboard", l.name, l.code, l.code == current, false)
            })
            .collect();
        let g = ui.global::<Choice>();
        g.set_heading("Keyboard layout".into());
        g.set_sub("".into());
        g.set_searchable(true);
        g.set_query(self.choices.kb_search.query.as_str().into());
        g.set_searching(self.keyboard_searching());
        g.set_rows(ModelRc::new(VecModel::from(close(rows))));
        g.set_selected(self.choices.kb_search.nav.index() as i32);
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Choice>();
    g.on_picked(|i| {
        with_app(move |a| a.choice_picked(i as usize));
    });
    g.on_search_tapped(|| {
        with_app(App::open_keyboard_search);
    });
    g.on_back(|| {
        with_app(move |a| {
            a.choices.kb_searching = false;
            a.choices.kb_osk = false;
            a.handle(Action::Back);
        });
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
        with_app(move |a| {
            a.search.typing = false;
            a.search.osk = false;
            a.handle(Action::Back);
        });
    });
    t.on_search_tapped(|| {
        with_app(App::open_timezone_search);
    });
    t.on_result_picked(|i| {
        with_app(move |a| a.pick_timezone_row(i as usize));
    });
}
