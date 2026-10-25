use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use animeos_core::chapters::skip_target;
use animeos_player::{Player, State, Track};
use egui::{Align2, Key, Sense, Ui};

use crate::action::Action;
use crate::fmt;
use crate::gesture::{self, DragSeek};
use crate::metrics::Counters;
use crate::nav::{Keys, ListNav};
use crate::screen::Screen;
use crate::theme;
use crate::widgets::{self, Row};

pub const OVERLAY_TIMEOUT: Duration = Duration::from_secs(3);
pub const NEXT_PROMPT: Duration = Duration::from_secs(5);
const SEEK_STEP: f64 = 5.0;
const SEEK_STEP_LONG: f64 = 30.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Audio,
    Subs,
    Chapters,
}

pub struct PlayCtx<'a> {
    pub player: &'a Player,
    pub state: &'a State,
    pub counters: &'a Arc<Counters>,
    pub title: &'a str,
    pub next: Option<&'a Path>,
    pub display_hz: Option<f64>,
}

pub struct PlayerView {
    pub back_to: Screen,
    pub show_stats: bool,
    pub next_deadline: Option<Instant>,
    overlay_until: Option<Instant>,
    menu: Option<Menu>,
    menu_nav: ListNav,
    drag: DragSeek,
    last_pointer: Option<egui::Pos2>,
    stats_window: (Instant, u64, f64),
}

impl PlayerView {
    pub fn new(show_stats: bool) -> Self {
        Self {
            back_to: Screen::Home,
            show_stats,
            next_deadline: None,
            overlay_until: None,
            menu: None,
            menu_nav: ListNav::default(),
            drag: DragSeek::default(),
            last_pointer: None,
            stats_window: (Instant::now(), 0, 0.0),
        }
    }

    pub fn reset(&mut self, back_to: Screen) {
        self.back_to = back_to;
        self.next_deadline = None;
        self.menu = None;
        self.drag = DragSeek::default();
        self.overlay_until = Some(Instant::now() + OVERLAY_TIMEOUT);
    }

    fn poke(&mut self, ctx: &egui::Context) {
        self.overlay_until = Some(Instant::now() + OVERLAY_TIMEOUT);
        ctx.request_repaint_after(OVERLAY_TIMEOUT);
    }

    fn overlay_visible(&self, paused: bool) -> bool {
        paused || self.menu.is_some() || self.overlay_until.is_some_and(|t| t > Instant::now())
    }

    pub fn show(&mut self, ui: &mut Ui, c: &PlayCtx, keys: &Keys) -> Option<Action> {
        let ctx = ui.ctx().clone();
        let mut action = None;

        let visible_before = self.overlay_visible(c.state.paused);
        let (mouse_moved, released, letters) = ui.input(|i| {
            let pos = i.pointer.latest_pos();
            let moved = pos.is_some() && pos != self.last_pointer && !i.any_touches();
            self.last_pointer = pos;
            let k = |key| i.key_pressed(key);
            (
                moved,
                i.pointer.any_released(),
                Letters {
                    space: k(Key::Space),
                    audio: k(Key::A),
                    subs: k(Key::V),
                    chapters: k(Key::C),
                    skip: k(Key::S),
                    next: k(Key::N),
                    fullscreen: k(Key::F),
                    stats: k(Key::I),
                    quit: k(Key::Q),
                },
            )
        });
        let any_key = keys.up || keys.down || keys.left || keys.right || keys.enter || keys.back || letters.any();

        self.paint_video(ui, c);
        if !c.state.loaded && c.state.error.is_none() {
            loading_label(ui);
        }

        let rect = ui.max_rect();
        let video = ui.interact(rect, ui.scope_id().with("video-surface"), Sense::click_and_drag());
        if video.clicked() {
            if visible_before && !c.state.paused {
                self.overlay_until = None;
            } else {
                self.poke(&ctx);
            }
        } else if mouse_moved || released || any_key || video.dragged() {
            self.poke(&ctx);
        }
        let mut preview = None;
        if video.dragged() {
            preview = self.drag.drag(video.drag_delta().x, rect.width());
        }
        if video.drag_stopped()
            && let Some(delta) = self.drag.finish(rect.width())
        {
            let target = gesture::target(c.player.position().unwrap_or(0.0), delta, c.state.duration);
            c.player.seek_absolute(target);
        }

        if letters.space || (keys.enter && self.menu.is_none() && self.next_deadline.is_none()) {
            c.player.set_pause(!c.state.paused);
        }
        let step = if keys.shift { SEEK_STEP_LONG } else { SEEK_STEP };
        if self.menu.is_none() {
            if keys.left {
                c.player.seek_relative(-step);
            }
            if keys.right {
                c.player.seek_relative(step);
            }
        }
        if letters.fullscreen {
            let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
        }
        if letters.stats {
            self.show_stats = !self.show_stats;
        }
        if letters.audio {
            cycle(&c.state.audio_tracks, c.state.audio_id, false, |id| c.player.set_audio_track(id));
        }
        if letters.subs {
            cycle(&c.state.sub_tracks, c.state.sub_id, true, |id| c.player.set_sub_track(id));
        }
        if letters.chapters {
            self.toggle_menu(Menu::Chapters, c.state);
        }

        let position = c.player.position().unwrap_or(0.0);
        let skip = skip_target(&c.state.chapters, position);
        if letters.skip
            && let Some(to) = skip
        {
            c.player.seek_absolute(to);
        }
        if (letters.next || self.next_deadline.is_some_and(|d| d <= Instant::now()))
            && let Some(next) = c.next
        {
            action = Some(Action::Play { path: next.to_path_buf(), series: None });
        }
        if letters.quit {
            action = Some(Action::Quit);
        }
        if keys.back {
            if self.menu.is_some() {
                self.menu = None;
            } else if self.next_deadline.is_some() {
                self.next_deadline = None;
            } else {
                action = Some(Action::Back);
            }
        }
        if let Some(menu) = self.menu {
            self.menu_keys(menu, keys, c);
        }

        let visible = self.overlay_visible(c.state.paused);
        if !visible {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
        if visible {
            action = self.controls(ui, c, position).or(action);
        }
        if let Some(to) = skip
            && ui_skip_button(ui)
        {
            c.player.seek_absolute(to);
        }
        if let Some(menu) = self.menu {
            self.menu_panel(ui, menu, c);
        }
        if let Some(delta) = preview {
            let target = gesture::target(position, delta, c.state.duration);
            let text = format!("{}   {}", fmt::signed_time(target - position), fmt::time(target));
            let painter = ui.painter();
            let center = rect.center();
            let galley = painter.layout_no_wrap(text, egui::FontId::proportional(40.0), theme::TEXT);
            let box_rect = egui::Rect::from_center_size(center, galley.size() + egui::vec2(48.0, 28.0));
            painter.rect_filled(box_rect, 12.0, egui::Color32::from_black_alpha(190));
            painter.galley(box_rect.center() - galley.size() / 2.0, galley, theme::TEXT);
        }
        if let Some(a) = self.next_prompt(ui, c) {
            action = Some(a);
        }
        if self.show_stats {
            self.stats(ui, c);
        }
        action
    }

    fn paint_video(&self, ui: &Ui, c: &PlayCtx) {
        let player = c.player.clone();
        let counters = c.counters.clone();
        let callback = egui_glow::CallbackFn::new(move |info, painter| {
            let [w, h] = info.screen_size_px;
            let fbo = painter.intermediate_fbo().map(|f| f.0.get() as i32).unwrap_or(0);
            player.render(fbo, w as i32, h as i32);
            counters.video_draws.fetch_add(1, Ordering::Relaxed);
        });
        ui.painter().add(egui::PaintCallback { rect: ui.max_rect(), callback: Arc::new(callback) });
    }

    fn toggle_menu(&mut self, menu: Menu, state: &State) {
        if self.menu == Some(menu) {
            self.menu = None;
            return;
        }
        self.menu = Some(menu);
        let (len, current) = match menu {
            Menu::Audio => (state.audio_tracks.len(), index_of(&state.audio_tracks, state.audio_id)),
            Menu::Subs => {
                (state.sub_tracks.len() + 1, index_of(&state.sub_tracks, state.sub_id).map(|i| i + 1).or(Some(0)))
            }
            Menu::Chapters => (state.chapters.len(), None),
        };
        self.menu_nav = ListNav::new(len);
        self.menu_nav.select(current.unwrap_or(0));
    }

    fn menu_keys(&mut self, menu: Menu, keys: &Keys, c: &PlayCtx) {
        keys.apply(&mut self.menu_nav);
        if keys.enter {
            self.pick(menu, self.menu_nav.index(), c);
        }
    }

    fn pick(&mut self, menu: Menu, index: usize, c: &PlayCtx) {
        match menu {
            Menu::Audio => c.player.set_audio_track(c.state.audio_tracks.get(index).map(|t| t.id)),
            Menu::Subs => {
                c.player.set_sub_track(index.checked_sub(1).and_then(|i| c.state.sub_tracks.get(i)).map(|t| t.id))
            }
            Menu::Chapters => {
                if let Some(ch) = c.state.chapters.get(index) {
                    c.player.seek_absolute(ch.start);
                }
            }
        }
        self.menu = None;
    }

    fn controls(&mut self, ui: &mut Ui, c: &PlayCtx, position: f64) -> Option<Action> {
        let mut action = None;
        let mut pos = position;
        let duration = c.state.duration.max(0.1);
        let paused = c.state.paused;
        egui::Area::new(ui.scope_id().with("controls"))
            .anchor(Align2::CENTER_BOTTOM, [0.0, -16.0])
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(c.title).color(theme::TEXT));
                        ui.horizontal(|ui| {
                            if ui.button(if paused { "Play" } else { "Pause" }).clicked() {
                                c.player.set_pause(!paused);
                            }
                            ui.label(format!("{} / {}", fmt::time(pos), fmt::time(duration)));
                            ui.spacing_mut().slider_width = (ui.ctx().content_rect().width() * 0.4).max(100.0);
                            let slider = ui.add(egui::Slider::new(&mut pos, 0.0..=duration).show_value(false));
                            if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                                c.player.seek_absolute(pos);
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Audio (A)").clicked() {
                                self.toggle_menu(Menu::Audio, c.state);
                            }
                            if ui.button("Subtitles (V)").clicked() {
                                self.toggle_menu(Menu::Subs, c.state);
                            }
                            if ui.button("Chapters (C)").clicked() {
                                self.toggle_menu(Menu::Chapters, c.state);
                            }
                            if c.next.is_some() && ui.button("Next (N)").clicked() {
                                action = c.next.map(|p| Action::Play { path: p.to_path_buf(), series: None });
                            }
                            if ui.button("Back").clicked() {
                                action = Some(Action::Back);
                            }
                        });
                    });
                });
            });
        action
    }

    fn menu_panel(&mut self, ui: &mut Ui, menu: Menu, c: &PlayCtx) {
        let title = match menu {
            Menu::Audio => "Audio track",
            Menu::Subs => "Subtitles",
            Menu::Chapters => "Chapters",
        };
        let labels = self.menu_labels(menu, c.state);
        let selected = self.menu_nav.index();
        let mut clicked = None;
        egui::Area::new(ui.scope_id().with("menu"))
            .anchor(Align2::CENTER_CENTER, [0.0, -40.0])
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width((ui.ctx().content_rect().width() * 0.5).clamp(280.0, 640.0));
                    ui.label(egui::RichText::new(title).heading().color(theme::TEXT));
                    egui::ScrollArea::vertical().max_height(ui.ctx().content_rect().height() * 0.5).show(ui, |ui| {
                        for (i, label) in labels.iter().enumerate() {
                            if widgets::row(ui, i == selected, true, Row::new(label)).clicked() {
                                clicked = Some(i);
                            }
                        }
                        if labels.is_empty() {
                            widgets::note(ui, "Nothing here");
                        }
                    });
                });
            });
        if let Some(i) = clicked {
            self.pick(menu, i, c);
        }
    }

    fn menu_labels(&self, menu: Menu, state: &State) -> Vec<String> {
        match menu {
            Menu::Audio => state.audio_tracks.iter().map(track_label).collect(),
            Menu::Subs => std::iter::once("Off".to_string()).chain(state.sub_tracks.iter().map(track_label)).collect(),
            Menu::Chapters => state
                .chapters
                .iter()
                .map(|ch| {
                    format!("{}  {}", fmt::time(ch.start), if ch.title.is_empty() { "Chapter" } else { &ch.title })
                })
                .collect(),
        }
    }

    fn next_prompt(&mut self, ui: &mut Ui, c: &PlayCtx) -> Option<Action> {
        let deadline = self.next_deadline?;
        let next = c.next?;
        let left = deadline.saturating_duration_since(Instant::now());
        let mut action = None;
        let mut cancel = false;
        egui::Area::new(ui.scope_id().with("next"))
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(egui::RichText::new(format!("Next episode in {} s", left.as_secs() + 1)).heading());
                    ui.label(fmt::display_title(next));
                    ui.horizontal(|ui| {
                        if ui.button("Play now (N)").clicked() {
                            action = Some(Action::Play { path: next.to_path_buf(), series: None });
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                });
            });
        if cancel {
            self.next_deadline = None;
        } else {
            let to_next_second = Duration::from_millis(left.subsec_millis() as u64 + 20);
            ui.ctx().request_repaint_after(to_next_second.min(left.max(Duration::from_millis(20))));
        }
        action
    }

    fn stats(&mut self, ui: &Ui, c: &PlayCtx) {
        let draws = c.counters.video_draws.load(Ordering::Relaxed);
        let (t0, d0, fps) = self.stats_window;
        if t0.elapsed() >= Duration::from_secs(1) {
            let rate = (draws - d0) as f64 / t0.elapsed().as_secs_f64();
            self.stats_window = (Instant::now(), draws, rate);
        }
        let text = format!(
            "draw {:.1} fps | video {} fps | display {} Hz | hwdec {} | ui passes {}",
            fps,
            c.player.container_fps().map_or("?".into(), |v| format!("{v:.2}")),
            c.display_hz.map_or("?".into(), |v| format!("{v:.2}")),
            c.player.hwdec_current().unwrap_or_default(),
            c.counters.ui_passes.load(Ordering::Relaxed),
        );
        egui::Area::new(ui.scope_id().with("stats")).anchor(Align2::LEFT_TOP, [8.0, 8.0]).show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| ui.monospace(text));
        });
    }
}

struct Letters {
    space: bool,
    audio: bool,
    subs: bool,
    chapters: bool,
    skip: bool,
    next: bool,
    fullscreen: bool,
    stats: bool,
    quit: bool,
}

impl Letters {
    fn any(&self) -> bool {
        self.space
            || self.audio
            || self.subs
            || self.chapters
            || self.skip
            || self.next
            || self.fullscreen
            || self.stats
    }
}

fn loading_label(ui: &Ui) {
    egui::Area::new(ui.scope_id().with("loading")).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.label(egui::RichText::new("Loading...").heading().color(theme::TEXT));
        });
    });
}

fn ui_skip_button(ui: &mut Ui) -> bool {
    let mut clicked = false;
    egui::Area::new(ui.scope_id().with("skip"))
        .anchor(Align2::RIGHT_BOTTOM, [-24.0, -150.0])
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            clicked = ui.add(egui::Button::new("Skip opening (S)").min_size(egui::vec2(180.0, 48.0))).clicked();
        });
    clicked
}

fn index_of(tracks: &[Track], id: Option<i64>) -> Option<usize> {
    id.and_then(|id| tracks.iter().position(|t| t.id == id))
}

pub fn track_label(t: &Track) -> String {
    let mut parts = Vec::new();
    if let Some(title) = &t.title {
        parts.push(title.clone());
    }
    if let Some(lang) = &t.lang {
        parts.push(lang.clone());
    }
    if let Some(codec) = &t.codec {
        parts.push(codec.clone());
    }
    if parts.is_empty() { format!("Track {}", t.id) } else { parts.join("  ") }
}

pub fn next_in_cycle(tracks: &[Track], current: Option<i64>, allow_off: bool) -> Option<i64> {
    let pos = index_of(tracks, current);
    match (pos, allow_off) {
        (None, _) => tracks.first().map(|t| t.id),
        (Some(i), true) if i + 1 == tracks.len() => None,
        (Some(i), _) => tracks.get((i + 1) % tracks.len()).map(|t| t.id),
    }
}

fn cycle(tracks: &[Track], current: Option<i64>, allow_off: bool, set: impl FnOnce(Option<i64>)) {
    if tracks.is_empty() {
        return;
    }
    set(next_in_cycle(tracks, current, allow_off));
}

#[cfg(test)]
mod tests {
    use super::*;
    use animeos_player::TrackKind;

    fn track(id: i64) -> Track {
        Track { id, kind: TrackKind::Sub, title: None, lang: None, codec: None, default: false, external: false }
    }

    #[test]
    fn cycling_subtitles_passes_through_off() {
        let tracks = vec![track(1), track(2)];
        assert_eq!(next_in_cycle(&tracks, None, true), Some(1));
        assert_eq!(next_in_cycle(&tracks, Some(1), true), Some(2));
        assert_eq!(next_in_cycle(&tracks, Some(2), true), None);
    }

    #[test]
    fn cycling_audio_wraps() {
        let tracks = vec![track(1), track(2)];
        assert_eq!(next_in_cycle(&tracks, Some(2), false), Some(1));
        assert_eq!(next_in_cycle(&[], None, false), None);
    }

    #[test]
    fn labels_fall_back_to_the_id() {
        assert_eq!(track_label(&track(3)), "Track 3");
        let mut t = track(1);
        t.title = Some("Commentary".into());
        t.lang = Some("eng".into());
        assert_eq!(track_label(&t), "Commentary  eng");
    }
}

#[cfg(test)]
mod touch_tests {
    use super::*;
    use animeos_player::PlayerConfig;
    use egui::{Event, PointerButton, RawInput, TouchDeviceId, TouchId, TouchPhase, pos2, vec2};

    fn raw(events: Vec<Event>) -> RawInput {
        RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0))),
            events,
            ..Default::default()
        }
    }

    fn touch(phase: TouchPhase, pos: egui::Pos2) -> Event {
        Event::Touch { device_id: TouchDeviceId(0), id: TouchId(0), phase, pos, force: None }
    }

    fn frame(ctx: &egui::Context, view: &mut PlayerView, player: &Player, input: RawInput) {
        let state = State { loaded: true, duration: 90.0, ..State::default() };
        let counters = Arc::new(Counters::default());
        let pctx = PlayCtx { player, state: &state, counters: &counters, title: "t", next: None, display_hz: None };
        let mut output = ctx.run_ui(input, |ui| {
            let keys = Keys::read(&ui.input(|i| i.clone()));
            view.show(ui, &pctx, &keys);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn tapping_the_video_shows_the_hidden_overlay_and_keeps_it() {
        let Ok(player) = Player::new_headless(PlayerConfig::default(), || {}) else {
            eprintln!("skipped: libmpv is not available");
            return;
        };
        let ctx = egui::Context::default();
        let mut view = PlayerView::new(false);
        view.overlay_until = None;
        let at = pos2(640.0, 200.0);

        frame(&ctx, &mut view, &player, raw(vec![]));
        assert!(!view.overlay_visible(false));

        let press = vec![
            Event::PointerMoved(at),
            touch(TouchPhase::Start, at),
            Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
        ];
        frame(&ctx, &mut view, &player, raw(press));
        assert!(!view.overlay_visible(false), "pressing alone must not show the overlay");

        let release = vec![
            touch(TouchPhase::End, at),
            Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            },
            Event::PointerGone,
        ];
        frame(&ctx, &mut view, &player, raw(release));
        assert!(view.overlay_visible(false), "a tap must leave the overlay visible");

        frame(&ctx, &mut view, &player, raw(vec![]));
        assert!(view.overlay_visible(false), "the overlay must stay after the finger is lifted");
    }
}
