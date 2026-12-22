use std::time::Duration;

use mio_ui_state::screens::{
    self, Areas, Direction, Head, Placement, Role, Setup, built_in, key, name,
};
use slint::{ComponentHandle, TimerMode};

use super::picker::Pick;
use super::{App, with_app};
use crate::input::{Input, Key};
use crate::overlays::{Kind, Modal, Toast};
use crate::screen::{Action, Screen};
use crate::settings::{Category, Item, ScreensView};
use crate::wlr_outputs::{Client, Report};
use crate::{ScreenBox, ScreenCard, Settings};

const CONFIRM_SECS: u32 = 15;
const IDENTIFY: Duration = Duration::from_secs(3);
const HOLD: Duration = Duration::from_secs(3);
const MODAL: &str = "screens";

fn size_label((width, height): (i32, i32)) -> String {
    format!("{width} × {height}")
}

fn rate_label(mhz: i32) -> String {
    format!("{} Hz", screens::hertz(mhz))
}

#[derive(Default)]
pub(super) struct ScreensState {
    client: Option<Client>,
    pub(super) heads: Vec<Head>,
    pub(super) setup: Setup,
    pub(super) areas: Areas,
    sent: Option<Vec<Placement>>,
    pub(super) failed: Vec<String>,
    plain: bool,
    previous: Option<Setup>,
    left: u32,
    countdown: slint::Timer,
    identifying: bool,
    identify: slint::Timer,
    selected: String,
    moving: bool,
    hold: slint::Timer,
    holding: bool,
}

impl App {
    pub(super) fn start_screens(&mut self) {
        self.screens.setup = Setup::load(&*self.store);
        self.screens.client = Client::start(|report| {
            let _ = slint::invoke_from_event_loop(move || {
                with_app(move |a| a.screens_report(report));
            });
        });
    }

    fn screens_report(&mut self, report: Report) {
        match report {
            Report::Heads(heads) => self.screens_heads(heads),
            Report::Failed => self.screens_failed(),
        }
    }

    fn screens_heads(&mut self, mut heads: Vec<Head>) {
        let connectors =
            |h: &[Head]| -> Vec<String> { h.iter().map(|h| h.connector.clone()).collect() };
        if connectors(&heads) != connectors(&self.screens.heads) {
            self.screens.sent = None;
            self.screens.failed.clear();
            self.screens.plain = false;
            self.screens.moving = false;
            self.screens.identifying = false;
        }
        self.screens.setup.identify(&mut heads);
        if let Some(previous) = &mut self.screens.previous {
            previous.identify(&mut heads);
        }
        self.screens.heads = heads;
        self.meet_screens();
        self.apply_screens();
        self.screens_changed();
    }

    fn meet_screens(&mut self) {
        let main = self.main_screen();
        let new: Vec<(String, String)> = self
            .screens
            .heads
            .iter()
            .enumerate()
            .filter(|(_, h)| !self.screens.setup.known(&key(h)))
            .map(|(i, h)| {
                let greet = Some(i) != main && !built_in(h);
                (key(h), if greet { name(h) } else { String::new() })
            })
            .collect();
        if new.is_empty() {
            return;
        }
        for (key, greeting) in new {
            self.screens.setup.remember(&key);
            if let Some(previous) = &mut self.screens.previous {
                previous.remember(&key);
            }
            if !greeting.is_empty() {
                self.push_toast(
                    Toast::new(Kind::Info, "monitor", format!("{greeting} connected"))
                        .body("Mirroring")
                        .action("Screen settings", Action::OpenScreenSettings)
                        .lasting(Duration::from_secs(10))
                        .key("screen-new"),
                );
            }
        }
        let saved = self
            .screens
            .previous
            .as_ref()
            .unwrap_or(&self.screens.setup);
        saved.save(&*self.store);
    }

    fn screens_failed(&mut self) {
        eprintln!("mio: screens: the compositor refused the setup");
        if self.screens.previous.is_some() {
            self.revert_screens();
            return;
        }
        if !self.screens.plain {
            self.screens.plain = true;
            self.screens.sent = None;
            self.apply_screens();
            self.screens_changed();
            return;
        }
        if let Some(main) = self.main_screen() {
            let connector = self.screens.heads[main].connector.clone();
            if self.screens.failed.len() + 1 < self.screens.heads.len() {
                self.screens.failed.push(connector);
                self.screens.sent = None;
                self.apply_screens();
                self.screens_changed();
            }
        }
    }

    fn main_screen(&self) -> Option<usize> {
        self.screens
            .setup
            .main(&self.screens.heads, &self.screens.failed)
    }

    fn selected_screen(&self) -> Option<usize> {
        let heads = &self.screens.heads;
        let main = self.main_screen();
        heads
            .iter()
            .position(|h| h.connector == self.screens.selected)
            .or_else(|| (0..heads.len()).find(|i| Some(*i) != main))
    }

    fn apply_screens(&mut self) {
        let state = &mut self.screens;
        let Some(client) = &state.client else { return };
        let mut plan = if state.plain {
            state.setup.automatic().plan(&state.heads, &state.failed)
        } else {
            state.setup.plan(&state.heads, &state.failed)
        };
        if state.identifying
            && let Some(main) = state.setup.main(&state.heads, &state.failed)
        {
            plan = screens::side_by_side(&state.heads, &plan, &state.heads[main].connector);
        }
        if screens::applied(&state.heads, &plan) {
            state.sent = None;
            return;
        }
        if state.sent.as_ref() != Some(&plan) {
            eprintln!("mio: screens: {plan:?}");
            client.apply(plan.clone());
            state.sent = Some(plan);
        }
    }

    pub(super) fn screens_changed(&mut self) {
        #[cfg(target_os = "linux")]
        {
            let mode = |i: Option<usize>| {
                i.and_then(|i| self.screens.heads.get(i))
                    .and_then(crate::display::OutputMode::of_head)
            };
            let areas = self
                .screens
                .setup
                .areas(&self.screens.heads, &self.screens.failed);
            let video = areas
                .others
                .iter()
                .find(|a| a.role == Role::VideoOnly)
                .map(|a| a.head);
            let pacing = mode(video.or_else(|| screens::pacing(&self.screens.heads)));
            crate::display::set_main_output(mode(self.main_screen()).map(|m| m.paced_at(pacing)));
        }
        let had_split = self.split();
        self.screens.areas = self
            .screens
            .setup
            .areas(&self.screens.heads, &self.screens.failed);
        let Some(ui) = self.ui() else { return };
        let [x, y, w, h] = self.screens.areas.main;
        ui.set_screen_x(x);
        ui.set_screen_y(y);
        ui.set_screen_w(w);
        ui.set_screen_h(h);
        let cards = if self.screens.identifying {
            self.screen_cards()
        } else {
            Vec::new()
        };
        crate::models::sync(ui.get_screen_cards(), cards, |m| ui.set_screen_cards(m));
        ui.window().request_redraw();
        self.screens_moved(had_split);
        if matches!(self.screen, Screen::Settings) {
            self.sync_settings();
        }
    }

    fn screen_cards(&self) -> Vec<ScreenCard> {
        let heads = &self.screens.heads;
        let rects: Vec<_> = heads.iter().map(screens::geometry).collect();
        let Some(all) = rects.iter().flatten().copied().reduce(|a, b| a.union(b)) else {
            return Vec::new();
        };
        heads
            .iter()
            .zip(rects)
            .enumerate()
            .filter_map(|(i, (head, rect))| {
                let r = rect?;
                Some(ScreenCard {
                    x: (r.x - all.x) as f32 / all.w as f32,
                    y: (r.y - all.y) as f32 / all.h as f32,
                    h: r.h as f32 / all.h as f32,
                    number: i as i32 + 1,
                    name: name(head).into(),
                })
            })
            .collect()
    }

    pub(super) fn screens_view(&self) -> Option<ScreensView> {
        if self.screens.heads.len() < 2 {
            return None;
        }
        let at = self.selected_screen()?;
        let head = &self.screens.heads[at];
        let mode = head
            .current
            .or_else(|| screens::best_mode(head))
            .and_then(|m| head.modes.get(m).copied());
        Some(ScreensView {
            name: format!("{}. {}", at + 1, name(head)),
            mode: mode.map_or_else(String::new, |m| {
                format!(
                    "{} × {}, {:.0} Hz",
                    m.width,
                    m.height,
                    f64::from(m.mhz) / 1000.0
                )
            }),
            role: self.screens.setup.role(&key(head)).label(),
            main: Some(at) == self.main_screen(),
            size: Some(screens::sizes(head))
                .filter(|sizes| sizes.len() > 1)
                .filter(|_| {
                    Some(at) == self.main_screen() || self.screens.setup.role(&key(head)).extended()
                })
                .map(|_| {
                    self.screens
                        .setup
                        .size(&key(head))
                        .map_or_else(|| "Automatic".to_owned(), size_label)
                }),
            rate: head
                .current
                .or_else(|| screens::best_mode(head))
                .filter(|&m| screens::rates(head, m).len() > 1)
                .map(|_| {
                    self.screens
                        .setup
                        .rate(&key(head))
                        .map_or_else(|| "Automatic".into(), rate_label)
                }),
        })
    }

    pub(super) fn sync_screen_map(&self, settings: &Settings) {
        let heads = &self.screens.heads;
        let main = self.main_screen();
        let selected = self.selected_screen();
        let rects = self.screens.setup.map(heads);
        let Some(all) = rects.iter().copied().reduce(|a, b| a.union(b)) else {
            return;
        };
        let boxes: Vec<ScreenBox> = heads
            .iter()
            .zip(&rects)
            .enumerate()
            .map(|(i, (head, r))| ScreenBox {
                x: (r.x - all.x) as f32,
                y: (r.y - all.y) as f32,
                w: r.w as f32,
                h: r.h as f32,
                number: i as i32 + 1,
                label: if Some(i) == main {
                    "Main".into()
                } else {
                    self.screens.setup.role(&key(head)).label().into()
                },
                selected: Some(i) == selected,
            })
            .collect();
        settings.set_screen_map_w(all.w as f32);
        settings.set_screen_map_h(all.h as f32);
        crate::models::sync(settings.get_screen_boxes(), boxes, |m| {
            settings.set_screen_boxes(m)
        });
        settings.set_screen_moving(self.screens.moving);
    }

    pub(super) fn select_screen(&mut self, index: usize) {
        if let Some(head) = self.screens.heads.get(index) {
            self.screens.selected = head.connector.clone();
            self.sync_settings();
        }
    }

    pub(super) fn drag_screen(&mut self, index: usize, dx: f32, dy: f32) {
        let heads = &self.screens.heads;
        let Some(r) = self.screens.setup.map(heads).get(index).copied() else {
            return;
        };
        self.screens
            .setup
            .place(heads, index, r.x + dx as i32, r.y + dy as i32);
        self.screens_rearranged();
        self.select_screen(index);
    }

    fn screens_rearranged(&mut self) {
        self.save_places();
        self.apply_screens();
        self.screens_changed();
    }

    fn save_places(&mut self) {
        match &mut self.screens.previous {
            Some(previous) => {
                for screen in &mut previous.screens {
                    screen.place = self
                        .screens
                        .setup
                        .screens
                        .iter()
                        .find(|s| s.key == screen.key)
                        .and_then(|s| s.place);
                }
                previous.save(&*self.store);
            }
            None => self.screens.setup.save(&*self.store),
        }
    }

    pub(super) fn input_screen_map(&mut self, input: Input) -> bool {
        let item = self.settings.item_at(self.settings.nav.index());
        if item != Some(Item::ScreenMap) {
            self.screens.moving = false;
            return false;
        }
        let Some(at) = self.selected_screen() else {
            return false;
        };
        if self.screens.moving {
            let direction = match input.key {
                Key::Left => Direction::Left,
                Key::Right => Direction::Right,
                Key::Up => Direction::Up,
                Key::Down => Direction::Down,
                Key::Enter | Key::Space | Key::Escape | Key::Backspace => {
                    self.screens.moving = false;
                    return true;
                }
                _ => return true,
            };
            self.screens.setup.step(&self.screens.heads, at, direction);
            self.screens_rearranged();
            return true;
        }
        let next = match input.key {
            Key::Left => at.checked_sub(1),
            Key::Right => Some((at + 1).min(self.screens.heads.len() - 1)),
            _ => return false,
        };
        let Some(next) = next else { return false };
        self.screens.selected = self.screens.heads[next].connector.clone();
        true
    }

    pub(super) fn move_screen(&mut self) {
        if let Some(at) = self.selected_screen() {
            self.screens.selected = self.screens.heads[at].connector.clone();
            self.screens.moving = !self.screens.moving;
            self.sync_settings();
        }
    }

    pub(super) fn identify_screens(&mut self) {
        self.screens.identifying = true;
        self.apply_screens();
        self.screens_changed();
        self.screens
            .identify
            .start(TimerMode::SingleShot, IDENTIFY, || {
                with_app(|a| {
                    a.screens.identifying = false;
                    a.apply_screens();
                    a.screens_changed();
                });
            });
    }

    pub(super) fn choose_screen_role(&mut self) {
        let Some(at) = self.selected_screen() else {
            return;
        };
        self.screens.selected = self.screens.heads[at].connector.clone();
        let current = self.screens.setup.role(&key(&self.screens.heads[at]));
        self.open_picker_at(
            Pick::ScreenRole,
            "Use this screen as",
            Role::ALL.iter().map(|r| r.label().to_owned()).collect(),
            Role::ALL.iter().position(|r| *r == current).unwrap_or(0),
        );
    }

    pub(super) fn screen_role_chosen(&mut self, index: usize) {
        let (Some(at), Some(&role)) = (self.selected_screen(), Role::ALL.get(index)) else {
            return;
        };
        let key = key(&self.screens.heads[at]);
        self.change_screens(|setup| setup.set_role(&key, role));
    }

    pub(super) fn choose_screen_size(&mut self) {
        let Some(at) = self.selected_screen() else {
            return;
        };
        let head = &self.screens.heads[at];
        let sizes = screens::sizes(head);
        let selected = self
            .screens
            .setup
            .size(&key(head))
            .and_then(|size| sizes.iter().position(|s| *s == size))
            .map_or(0, |i| i + 1);
        let labels = std::iter::once("Automatic".to_owned())
            .chain(sizes.into_iter().map(size_label))
            .collect();
        self.screens.selected = self.screens.heads[at].connector.clone();
        self.open_picker_at(Pick::ScreenSize, "Resolution", labels, selected);
    }

    pub(super) fn screen_size_chosen(&mut self, index: usize) {
        let Some(at) = self.selected_screen() else {
            return;
        };
        let head = &self.screens.heads[at];
        let size = index
            .checked_sub(1)
            .and_then(|i| screens::sizes(head).get(i).copied());
        let key = key(head);
        self.change_screens(|setup| setup.set_size(&key, size));
    }

    fn selected_rates(&self) -> Option<(usize, Vec<i32>)> {
        let at = self.selected_screen()?;
        let head = &self.screens.heads[at];
        let mode = head.current.or_else(|| screens::best_mode(head))?;
        Some((at, screens::rates(head, mode)))
    }

    pub(super) fn choose_screen_rate(&mut self) {
        let Some((at, rates)) = self.selected_rates() else {
            return;
        };
        self.screens.selected = self.screens.heads[at].connector.clone();
        let current = self.screens.setup.rate(&key(&self.screens.heads[at]));
        let selected = current
            .and_then(|rate| {
                rates
                    .iter()
                    .position(|r| screens::hertz(*r) == screens::hertz(rate))
            })
            .map_or(0, |i| i + 1);
        let labels = std::iter::once("Automatic".to_owned())
            .chain(rates.into_iter().map(rate_label))
            .collect();
        self.open_picker_at(Pick::ScreenRate, "Refresh rate", labels, selected);
    }

    pub(super) fn screen_rate_chosen(&mut self, index: usize) {
        let Some((at, rates)) = self.selected_rates() else {
            return;
        };
        let rate = index.checked_sub(1).and_then(|i| rates.get(i).copied());
        let key = key(&self.screens.heads[at]);
        self.change_screens(|setup| setup.set_rate(&key, rate));
    }

    pub(super) fn make_screen_main(&mut self) {
        let Some(at) = self.selected_screen() else {
            return;
        };
        let previous = self.main_screen().map(|i| key(&self.screens.heads[i]));
        if Some(at) == self.main_screen() {
            return;
        }
        let new = key(&self.screens.heads[at]);
        self.screens.selected = self.screens.heads[at].connector.clone();
        self.change_screens(|setup| setup.set_main(&new, previous.as_deref()));
    }

    fn change_screens(&mut self, change: impl FnOnce(&mut Setup)) {
        let before = self.screens.setup.clone();
        let old = before.plan(&self.screens.heads, &self.screens.failed);
        change(&mut self.screens.setup);
        self.screens.failed.clear();
        self.screens.plain = false;
        if self
            .screens
            .setup
            .plan(&self.screens.heads, &self.screens.failed)
            == old
        {
            self.save_places();
            self.screens_changed();
            return;
        }
        self.screens.previous.get_or_insert(before);
        self.screens.left = CONFIRM_SECS;
        self.screens
            .countdown
            .start(TimerMode::Repeated, Duration::from_secs(1), || {
                with_app(App::screens_tick);
            });
        self.ask_screens();
        self.apply_screens();
        self.screens_changed();
    }

    fn ask_screens(&mut self) {
        self.overlays.replace_modal(
            Modal::new(
                Kind::Info,
                "monitor",
                "Keep these screens?",
                "Keep",
                Some(Action::KeepScreens),
            )
            .body(format!("Reverting in {} seconds", self.screens.left))
            .secondary("Revert", Some(Action::RevertScreens))
            .key(MODAL),
        );
        self.sync_overlays();
    }

    fn screens_tick(&mut self) {
        self.screens.left = self.screens.left.saturating_sub(1);
        if self.screens.left == 0 {
            self.revert_screens();
        } else {
            self.ask_screens();
        }
    }

    fn end_confirm(&mut self) -> Option<Setup> {
        self.screens.countdown.stop();
        if self.overlays.close_modal(MODAL) {
            self.sync_overlays();
        }
        self.screens.previous.take()
    }

    pub(super) fn keep_screens(&mut self) {
        if self.end_confirm().is_some() {
            self.screens.setup.save(&*self.store);
        }
    }

    pub(super) fn revert_screens(&mut self) {
        if let Some(previous) = self.end_confirm() {
            self.screens.setup = previous;
            self.screens.failed.clear();
            self.screens.sent = None;
            self.apply_screens();
            self.screens_changed();
        }
    }

    pub(super) fn reset_screens_held(&mut self, held: bool) {
        if !held {
            self.screens.holding = false;
            self.screens.hold.stop();
            return;
        }
        if self.screens.holding {
            return;
        }
        self.screens.holding = true;
        self.screens.hold.start(TimerMode::SingleShot, HOLD, || {
            with_app(App::reset_screens);
        });
    }

    fn reset_screens(&mut self) {
        if self.screens.heads.len() < 2 {
            return;
        }
        self.end_confirm();
        self.screens.identifying = false;
        self.screens.moving = false;
        self.screens.setup.mirror_all();
        self.screens.setup.save(&*self.store);
        self.screens.failed.clear();
        self.screens.sent = None;
        self.apply_screens();
        self.screens_changed();
        self.push_toast(Toast::new(
            Kind::Ok,
            "rotate-ccw",
            "Screens reset to mirroring",
        ));
    }

    pub(super) fn open_screen_settings(&mut self) {
        self.open_settings_at(Category::Appearance, Some(Item::ScreenMap));
    }

    pub(super) fn main_screen_hz(&self) -> Option<f64> {
        let head = self.screens.heads.get(self.main_screen()?)?;
        let mode = head.modes.get(head.current?)?;
        Some(f64::from(mode.mhz) / 1000.0)
    }

    pub(super) fn main_screen_size(&self) -> Option<(i32, i32)> {
        let head = self.screens.heads.get(self.main_screen()?)?;
        let mode = head.modes.get(head.current?)?;
        Some((mode.width, mode.height))
    }
}
