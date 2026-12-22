use std::time::Duration;

use mio_ui_state::screens::{self, Area, Direction, Role};
use mio_ui_state::second::{
    CompanionNav, CompanionSizes, Outcome, RemoteNav, RemoteSizes, Stop, TAB_EPISODES, TAB_SETTINGS,
};
use slint::{ComponentHandle, ModelRc, SharedString, TimerMode, VecModel};

use super::picker::Pick;
use super::{App, BUTTON_SEEK, SEEK_STEP, SEEK_STEP_LONG, with_app};
use crate::art;
use crate::buttons::ButtonAction;
use crate::home::Cell;
use crate::input::{Input, Key};
use crate::rows::{Marker, Row};
use crate::screen::{Action, Screen};
use crate::tracks::Menu;
use crate::{ChoiceRow, Focus, OverlayKind, RailItem, ScreenRect, Second, ShowInfo, SlideData};

const FLASH: Duration = Duration::from_millis(1500);
const AWAKE: Duration = Duration::from_secs(60);
const SLIDE: Duration = Duration::from_secs(30);
const BACKDROPS: usize = 16;
const SLIDES_PER_KIND: usize = 3;
const AIRING_WITHIN: i64 = 7 * 86_400;
const BRIGHTNESS_STEP: f32 = 0.05;
pub(super) const SHEET_PLAYER: u8 = 0;
pub(super) const SHEET_REMOTE: u8 = 1;
pub(super) const SHEET_COMPANION: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Setting {
    Subtitles,
    Audio,
    Video,
    Speed,
    Sleep,
    Skipping,
    Volume,
    Brightness,
    AllSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Speed,
    Sleep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chip {
    Subtitles,
    Audio,
    Video,
    Speed,
    Sleep,
    Volume,
    Stop,
}

const REMOTE_CHIPS: [Chip; 7] = [
    Chip::Subtitles,
    Chip::Audio,
    Chip::Video,
    Chip::Speed,
    Chip::Sleep,
    Chip::Volume,
    Chip::Stop,
];
const COMPANION_CHIPS: [Chip; 5] = [
    Chip::Subtitles,
    Chip::Audio,
    Chip::Video,
    Chip::Speed,
    Chip::Sleep,
];

#[derive(Default)]
struct SlideActions {
    play: Option<Action>,
    open: Option<Action>,
}

struct Menus {
    choice: Choice,
    items: Vec<String>,
    current: Option<usize>,
    focus: usize,
}

#[derive(Default)]
pub(super) struct SecondState {
    remote: RemoteNav,
    companion: CompanionNav,
    menu: Option<Menus>,
    focus: Option<String>,
    flash: slint::Timer,
    awake: slint::Timer,
    awoken: bool,
    slides: slint::Timer,
    slide: usize,
    slide_actions: Vec<SlideActions>,
    slide_on_details: bool,
    pub(super) sheet_on: u8,
    pub(super) stay: bool,
    boost: Option<mio_system::GpuBoost>,
    backdrops: std::cell::RefCell<std::collections::HashMap<String, slint::Image>>,
}

impl App {
    fn areas_of(&self, role: Role) -> impl Iterator<Item = &Area> {
        self.screens
            .areas
            .others
            .iter()
            .filter(move |a| a.role == role)
    }

    pub(super) fn split(&self) -> bool {
        self.areas_of(Role::VideoOnly).next().is_some()
    }

    pub(super) fn companion_shown(&self) -> bool {
        self.areas_of(Role::Companion).next().is_some()
    }

    pub(super) fn watching(&self) -> bool {
        self.screen == Screen::Player || (self.split() && self.live.playing.is_some())
    }

    pub(super) fn video_on_main(&self) -> bool {
        self.screen == Screen::Player && !self.split()
    }

    pub(super) fn follows_playback(&self) -> bool {
        self.watching() || (self.companion_shown() && self.live.playing.is_some())
    }

    fn remote_shown(&self) -> bool {
        self.screen == Screen::Player && self.split() && self.live.playing.is_some()
    }

    fn bar_shown(&self) -> bool {
        self.split() && self.live.playing.is_some() && self.screen != Screen::Player
    }

    fn focused_area(&self) -> Option<Area> {
        let connector = self.second.focus.as_ref()?;
        self.screens
            .areas
            .others
            .iter()
            .find(|a| {
                self.screens
                    .heads
                    .get(a.head)
                    .is_some_and(|h| &h.connector == connector)
            })
            .copied()
    }

    fn focused_role(&self) -> Option<Role> {
        self.focused_area().map(|a| a.role)
    }

    pub(super) fn player_input(&self) -> bool {
        match self.focused_role() {
            Some(Role::VideoOnly) => self.live.playing.is_some(),
            Some(_) => false,
            None => self.video_on_main(),
        }
    }

    fn companion_idle(&self) -> bool {
        self.companion_shown()
            && self.live.playing.is_none()
            && !self.second.awoken
            && self.focused_role() != Some(Role::Companion)
    }

    fn carousel_shown(&self) -> bool {
        (self.split() && self.live.playing.is_none()) || self.companion_idle()
    }

    pub(super) fn sync_surfaces(&mut self) {
        let Some(ui) = self.ui() else { return };
        let split = self.split();
        let playing = self.live.playing.is_some();
        let on_player = self.screen == Screen::Player;
        ui.set_player_screen(on_player && !split);
        ui.set_remote_screen(self.remote_shown());
        ui.set_video_elsewhere(split);
        ui.set_video_playing(split && playing);
        ui.set_video_on(if split { playing } else { on_player });
        let video = self.areas_of(Role::VideoOnly).next().map(|a| a.part);
        let [_, _, w, h] = video.unwrap_or(self.screens.areas.main);
        ui.set_video_w(w);
        ui.set_video_h(h);
        if self.remote_shown() {
            ui.set_rail_visible(true);
            ui.set_rail_active(RailItem::Home);
        }
        if !playing {
            self.second.remote = RemoteNav::default();
            self.second.menu = None;
        }
        let hidden = match self.second.sheet_on {
            SHEET_REMOTE => !self.remote_shown(),
            SHEET_COMPANION => !self.companion_shown(),
            _ => false,
        };
        if hidden && self.view.menu.is_some() {
            self.close_menu();
        }
        self.sync_boost();
        self.sync_second();
    }

    fn sync_boost(&mut self) {
        let shared = self
            .screens
            .setup
            .main(&self.screens.heads, &self.screens.failed)
            .is_some_and(|main| screens::composited(&self.screens.heads, main));
        if !shared || self.live.playing.is_none() {
            self.second.boost = None;
        } else if self.second.boost.is_none() {
            self.second.boost = mio_system::boost_gpu()
                .map_err(|e| eprintln!("mio: cannot raise the graphics clock: {e:#}"))
                .ok();
        }
    }

    pub(super) fn screens_moved(&mut self, had_split: bool) {
        if self.focused_area().is_none() {
            self.second.focus = None;
        }
        if had_split && !self.split() && self.live.playing.is_some() {
            self.player.set_pause(true);
            if !matches!(self.screen, Screen::Player | Screen::Settings) {
                self.unpark();
            }
        }
        let main = self
            .screens
            .setup
            .main(&self.screens.heads, &self.screens.failed)
            .and_then(|i| self.screens.heads.get(i));
        let zoom = |area: &Area| match (self.screens.heads.get(area.head), main) {
            (Some(screen), Some(main)) => screens::zoom(screen, main),
            _ => 1.0,
        };
        let rects = |role| {
            self.areas_of(role)
                .map(|a| rect(a.part, zoom(a)))
                .collect::<Vec<_>>()
        };
        let (video, companion) = (rects(Role::VideoOnly), rects(Role::Companion));
        if let Some(ui) = self.ui() {
            crate::models::sync(ui.get_video_screens(), video, |m| ui.set_video_screens(m));
            crate::models::sync(ui.get_companion_screens(), companion, |m| {
                ui.set_companion_screens(m)
            });
        }
        self.sync_surfaces();
        self.sync_focus(false);
        self.retime();
        if self.split() || self.companion_shown() {
            self.sync_player();
        }
    }

    pub(super) fn sync_second(&mut self) {
        let Some(ui) = self.ui() else { return };
        let split = self.split();
        let companion = self.companion_shown();
        ui.set_companion_idle(self.companion_idle());
        if !split && !companion {
            self.second.slides.stop();
            return;
        }
        let g = ui.global::<Second>();
        let playing = self.live.playing.is_some();
        g.set_playing(playing);
        let rows = self.episode_rows();
        let current = rows.iter().position(|r| r.marker == Marker::Accent);
        let episodes: Vec<_> = slint::Model::iter(&self.rows_with_stills(&rows)).collect();
        crate::models::sync(g.get_episodes(), episodes, |m| g.set_episodes(m));
        g.set_current_episode(current.map_or(-1, |i| i as i32));
        g.set_episode_note(
            if !playing {
                "Nothing is playing"
            } else if rows.is_empty() {
                "This file is not part of a series"
            } else {
                ""
            }
            .into(),
        );
        g.set_playing_on(
            self.areas_of(Role::VideoOnly)
                .next()
                .and_then(|a| self.screens.heads.get(a.head))
                .map_or_else(String::new, |h| format!("Playing on {}", screens::name(h)))
                .into(),
        );
        let chips = |list: &[Chip]| list.iter().map(|c| self.chip_row(*c)).collect::<Vec<_>>();
        crate::models::sync(g.get_chips(), chips(&REMOTE_CHIPS), |m| g.set_chips(m));
        crate::models::sync(g.get_companion_chips(), chips(&COMPANION_CHIPS), |m| {
            g.set_companion_chips(m)
        });
        self.sync_second_focus(&ui);
        if companion {
            g.set_info(self.show_info());
            let settings = self.companion_settings();
            let rows: Vec<_> = settings.iter().map(|s| self.setting_row(*s)).collect();
            crate::models::sync(g.get_settings(), rows, |m| g.set_settings(m));
        }
        match &self.second.menu {
            Some(menu) => {
                g.set_menu_title(
                    match menu.choice {
                        Choice::Speed => "Speed",
                        Choice::Sleep => "Sleep timer",
                    }
                    .into(),
                );
                let items: Vec<_> = menu
                    .items
                    .iter()
                    .map(|s| SharedString::from(s.as_str()))
                    .collect();
                crate::models::sync(g.get_menu(), items, |m| g.set_menu(m));
                g.set_menu_current(menu.current.map_or(-1, |i| i as i32));
                g.set_menu_focus(menu.focus as i32);
            }
            None => {
                crate::models::sync(g.get_menu(), Vec::<SharedString>::new(), |m| g.set_menu(m))
            }
        }
        self.sync_second_clock();
        self.sync_slides();
    }

    fn sync_second_focus(&self, ui: &crate::AppWindow) {
        let g = ui.global::<Second>();
        let visible = ui.global::<Focus>().get_visible();
        let remote = (visible && self.focused_role().is_none()).then_some(self.second.remote.stop);
        g.set_remote_zone(remote.map_or(-1, Stop::zone));
        g.set_remote_index(remote.map_or(0, Stop::index));
        let nav = self.second.companion;
        g.set_tab(nav.tab as i32);
        let companion =
            (visible && self.focused_role() == Some(Role::Companion)).then_some(nav.stop);
        let (zone, index) = match companion {
            None => (-1, 0),
            Some(Stop::Tab) => (0, 0),
            Some(Stop::Item(i)) => (1, i as i32),
            Some(Stop::Seek) => (2, 0),
            Some(Stop::Transport(i)) => (3, i as i32),
            Some(Stop::Chip(i)) => (4, i as i32),
        };
        g.set_focus_zone(zone);
        g.set_focus_index(index);
        self.sync_slide_focus();
    }

    pub(super) fn refocus_second(&self) {
        if let Some(ui) = self.ui() {
            self.sync_second_focus(&ui);
        }
    }

    pub(super) fn sync_second_clock(&self) {
        if !self.split() && !self.companion_shown() {
            return;
        }
        let Some(ui) = self.ui() else { return };
        let offset = crate::calendar::local_offset();
        let today = crate::calendar::day_of(mio_util::time::unix_now(), offset);
        let g = ui.global::<Second>();
        g.set_clock(self.status_info().time_text().into());
        g.set_date(crate::calendar::date_label(today).into());
    }

    fn sync_slides(&mut self) {
        if !self.carousel_shown() {
            self.second.slides.stop();
            return;
        }
        let Some(ui) = self.ui() else { return };
        let (slides, actions): (Vec<_>, Vec<_>) = self.slides().into_iter().unzip();
        let count = slides.len();
        self.second.slide_actions = actions;
        self.second.slide %= count.max(1);
        let g = ui.global::<Second>();
        g.set_slides(crate::models::reuse(&g.get_slides(), slides));
        g.set_slide(self.second.slide as i32);
        self.sync_slide_focus();
        if count > 1 && !self.second.slides.running() {
            self.run_slides();
        } else if count <= 1 {
            self.second.slides.stop();
        }
    }

    fn run_slides(&mut self) {
        self.second.slides.start(TimerMode::Repeated, SLIDE, || {
            with_app(|a| a.turn_slide(1));
        });
    }

    fn turn_slide(&mut self, step: i32) {
        let count = self.second.slide_actions.len() as i32;
        if count == 0 {
            return;
        }
        let next = (self.second.slide as i32 + step).rem_euclid(count) as usize;
        self.show_slide(next);
    }

    fn show_slide(&mut self, index: usize) {
        let Some(ui) = self.ui() else { return };
        self.second.slide = index;
        ui.global::<Second>().set_slide(index as i32);
        self.sync_slides();
    }

    pub(super) fn slide_picked(&mut self, index: usize) {
        self.stay_awake();
        if index < self.second.slide_actions.len() {
            self.show_slide(index);
            self.run_slides();
        }
    }

    fn sync_slide_focus(&self) {
        let Some(ui) = self.ui() else { return };
        let focused = ui.global::<Focus>().get_visible()
            && self.focused_role() == Some(Role::VideoOnly)
            && self.live.playing.is_none();
        let button = i32::from(self.second.slide_on_details || !self.slide_playable());
        ui.global::<Second>()
            .set_slide_focus(if focused { button } else { -1 });
    }

    fn slide_playable(&self) -> bool {
        self.second
            .slide_actions
            .get(self.second.slide)
            .is_some_and(|a| a.play.is_some())
    }

    pub(super) fn slide_play(&mut self, index: usize) {
        let Some(action) = self
            .second
            .slide_actions
            .get(index)
            .and_then(|a| a.play.clone())
        else {
            return;
        };
        if self.overlays.has_modal() || self.onboarding.is_some() {
            return;
        }
        if self.split() {
            self.keep_screen();
        }
        self.handle(action);
    }

    pub(super) fn slide_open(&mut self, index: usize) {
        let Some(action) = self
            .second
            .slide_actions
            .get(index)
            .and_then(|a| a.open.clone())
        else {
            return;
        };
        if self.overlays.has_modal() || self.onboarding.is_some() {
            return;
        }
        self.focus_main();
        self.handle(action);
    }

    fn input_carousel(&mut self, input: Input) {
        match input.key {
            Key::Left => self.turn_slide(-1),
            Key::Right => self.turn_slide(1),
            Key::Up => self.second.slide_on_details = false,
            Key::Down => self.second.slide_on_details = true,
            Key::Enter | Key::Space => {
                if self.second.slide_on_details || !self.slide_playable() {
                    self.slide_open(self.second.slide);
                } else {
                    self.slide_play(self.second.slide);
                }
            }
            _ => {}
        }
        self.sync_slide_focus();
    }

    fn slides(&self) -> Vec<(SlideData, SlideActions)> {
        let continued: Vec<_> = self
            .home
            .shelves
            .iter()
            .filter(|s| s.kind == crate::home::ShelfKind::Continue)
            .flat_map(|shelf| {
                let shown = shelf.cards.len().min(SLIDES_PER_KIND);
                self.cards_data(&shelf.cards[..shown], &shelf.cells, true)
                    .into_iter()
                    .zip(&shelf.cells)
                    .zip(&shelf.cards)
            })
            .take(SLIDES_PER_KIND)
            .collect();
        let airing = self.airing_shows();
        let count = continued.len() + airing.len();
        let near = |i: usize| {
            let apart = i.abs_diff(self.second.slide % count.max(1));
            apart.min(count - apart) <= 1
        };
        let first_airing = continued.len();
        let continued = continued
            .into_iter()
            .enumerate()
            .map(|(i, ((card, cell), source))| {
                let show = self.card_art(source, Some(cell), true).0;
                let actions = continue_actions(cell);
                let (art, poster) = self.slide_art(show, near(i));
                let slide = SlideData {
                    kicker: "Continue watching".into(),
                    title: card.title,
                    detail: crate::fmt::dots([card.meta.to_string(), card.sub.to_string()]).into(),
                    art,
                    poster,
                    c1: card.c1,
                    c2: card.c2,
                    playable: actions.play.is_some(),
                    openable: actions.open.is_some(),
                };
                (slide, actions)
            });
        let now = mio_util::time::unix_now();
        let offset = crate::calendar::local_offset();
        let airing = airing
            .into_iter()
            .enumerate()
            .map(|(i, (at, episode, show))| {
                let (c1, c2) = art::colors(show.title());
                let (art, poster) = self.slide_art(Some(show), near(first_airing + i));
                let slide = SlideData {
                    kicker: "Airing soon".into(),
                    title: show.title().into(),
                    detail: format!(
                        "E{episode} {}",
                        crate::calendar::airs_label(at, now, offset)
                    )
                    .into(),
                    art,
                    poster,
                    c1: art::color(c1),
                    c2: art::color(c2),
                    playable: false,
                    openable: true,
                };
                let actions = SlideActions {
                    play: None,
                    open: Some(Action::OpenShow(show.id)),
                };
                (slide, actions)
            });
        continued.chain(airing).collect()
    }

    fn slide_art(
        &self,
        show: Option<&mio_anilist::Show>,
        wanted: bool,
    ) -> (slint::Image, slint::Image) {
        let Some(show) = show.filter(|_| wanted) else {
            return Default::default();
        };
        if show.fanart.is_empty() {
            let large = show.cover.replace("/cover/medium/", "/cover/large/");
            let mut used = large.as_str();
            let mut poster = self.meta.data.image(&large, mio_anilist::ArtKind::Slide);
            if poster.size().width == 0 {
                used = show.cover.as_str();
                poster = self
                    .meta
                    .data
                    .image(&show.cover, mio_anilist::ArtKind::Cover);
            }
            (self.backdrop(used, &poster), poster)
        } else {
            let art = self
                .meta
                .data
                .image(&show.fanart, mio_anilist::ArtKind::Slide);
            (art, Default::default())
        }
    }

    fn backdrop(&self, url: &str, poster: &slint::Image) -> slint::Image {
        if poster.size().width == 0 {
            return Default::default();
        }
        let mut made = self.second.backdrops.borrow_mut();
        if let Some(image) = made.get(url) {
            return image.clone();
        }
        if made.len() >= BACKDROPS {
            made.clear();
        }
        let image = art::backdrop(poster);
        made.insert(url.to_owned(), image.clone());
        image
    }

    fn airing_shows(&self) -> Vec<(i64, u32, &mio_anilist::Show)> {
        let now = mio_util::time::unix_now();
        let local = self
            .library
            .series
            .iter()
            .filter_map(|s| self.meta.data.series(s));
        let listed = self.following().filter_map(|id| self.meta.data.by_id(id));
        let mut airing: Vec<(i64, u32, &mio_anilist::Show)> = local
            .chain(listed)
            .filter_map(|show| {
                let at = show
                    .next_airing
                    .filter(|at| *at > now && *at < now + AIRING_WITHIN)?;
                Some((at, show.next_episode?, show))
            })
            .collect();
        airing.sort_by_key(|(at, _, show)| (*at, show.id));
        airing.dedup_by_key(|(_, _, show)| show.id);
        airing.truncate(SLIDES_PER_KIND);
        airing
    }

    fn playing_show(&self) -> Option<&mio_anilist::Show> {
        let playing = self.live.playing.as_ref()?;
        if let Some((id, _)) = playing.key.parse_al() {
            return self.meta.data.by_id(id);
        }
        self.library
            .series
            .get(playing.series?)
            .and_then(|s| self.meta.data.series(s))
    }

    fn show_info(&self) -> ShowInfo {
        let Some(show) = self.playing_show() else {
            return ShowInfo::default();
        };
        ShowInfo {
            title: show.title().into(),
            score: show.score_label().into(),
            season: show.season_label().into(),
            studio: show.studio.as_str().into(),
            list: self
                .list_entry(show.id)
                .map(|e| e.status.label())
                .unwrap_or_default()
                .into(),
            genres: ModelRc::new(VecModel::from(
                show.genres
                    .iter()
                    .take(5)
                    .map(|g| SharedString::from(g.as_str()))
                    .collect::<Vec<_>>(),
            )),
            description: show.description.as_str().into(),
            cover: self
                .meta
                .data
                .image(&show.cover, mio_anilist::ArtKind::Cover),
        }
    }

    fn episode_rows(&self) -> Vec<Row> {
        if self.live.playing.is_none() || !self.has_episodes() {
            return Vec::new();
        }
        let mut rows = self.sheet_rows(Menu::Episodes).0;
        let series = self
            .live
            .playing
            .as_ref()
            .filter(|p| !p.stream)
            .and_then(|p| p.series)
            .and_then(|i| self.library.series.get(i));
        if let Some(series) = series {
            for (row, episode) in rows.iter_mut().zip(&series.episodes) {
                let info = self.meta.data.episode(series, episode).and_then(|(_, i)| i);
                let Some(info) = info else { continue };
                if !info.title.is_empty() {
                    row.subtitle = std::mem::replace(&mut row.title, info.title.clone());
                    row.kicker = episode
                        .parsed
                        .episode
                        .as_ref()
                        .map_or_else(|| row.subtitle.clone(), |n| n.number.to_string());
                }
                row.still.clone_from(&info.image);
            }
        }
        rows
    }

    fn choices(&self, choice: Choice) -> (Vec<String>, Option<usize>) {
        match choice {
            Choice::Speed => {
                let speeds = crate::speed::PRESETS;
                (
                    speeds.iter().map(|s| crate::tune::speed_text(*s)).collect(),
                    speeds
                        .iter()
                        .position(|s| (s - self.live.tune.speed).abs() < 0.001),
                )
            }
            Choice::Sleep => {
                let (items, current) = self.sleep_choices();
                (items, Some(current))
            }
        }
    }

    fn track_label(&self, menu: Menu) -> String {
        if self.live.playing.is_none() {
            return String::new();
        }
        menu.rows(&self.live.state)
            .into_iter()
            .find(|r| r.marker == Marker::Accent)
            .map_or_else(
                || match menu {
                    Menu::Subs => "Off".into(),
                    _ => "Audio".into(),
                },
                |r| r.title,
            )
    }

    fn chip_row(&self, chip: Chip) -> ChoiceRow {
        let (label, icon) = match chip {
            Chip::Subtitles => ("Subtitles".to_owned(), crate::icons::icon("captions")),
            Chip::Audio => ("Audio".to_owned(), crate::icons::icon("audio-lines")),
            Chip::Video => ("Video".to_owned(), crate::icons::icon("settings")),
            Chip::Speed => (
                crate::tune::speed_text(self.live.tune.speed),
                crate::icons::icon("gauge"),
            ),
            Chip::Sleep => {
                let left = self.sleep_label();
                let label = if left.is_empty() {
                    "Sleep".into()
                } else {
                    left
                };
                (label, crate::icons::icon("moon"))
            }
            Chip::Volume if self.prefs.muted => {
                ("Muted".to_owned(), crate::icons::icon("volume-x"))
            }
            Chip::Volume => (
                format!("{}%", self.prefs.volume),
                crate::icons::icon("volume-2"),
            ),
            Chip::Stop => ("Stop".to_owned(), crate::icons::icon("square")),
        };
        ChoiceRow {
            label: label.into(),
            value: Default::default(),
            icon,
            switch_state: 0,
            slider: -1.0,
        }
    }

    pub(super) fn player_sheet(&mut self, menu: Menu) {
        self.toggle_menu(menu);
        self.second.sheet_on = SHEET_PLAYER;
        self.sync_menu();
    }

    pub(super) fn control_sheet(&mut self, menu: Menu, on: u8) {
        if self.live.playing.is_none() {
            return;
        }
        self.wake_parked();
        self.second.menu = None;
        self.open_sheet(menu);
        self.second.sheet_on = on;
        self.sync_menu();
        self.sync_player();
        self.sync_second();
    }

    pub(super) fn sheet_tab(&mut self, menu: Menu) {
        let on = self.second.sheet_on;
        self.control_sheet(menu, on);
    }

    pub(super) fn sheet_home(&self) -> u8 {
        match self.focused_role() {
            Some(Role::Companion) => SHEET_COMPANION,
            None if self.remote_shown() => SHEET_REMOTE,
            _ => SHEET_PLAYER,
        }
    }

    fn choose(&mut self, choice: Choice, index: usize) {
        match choice {
            Choice::Speed => self.speed_pick(index),
            Choice::Sleep => self.sleep_pick(index),
        }
        self.sync_second();
    }

    fn companion_settings(&self) -> Vec<Setting> {
        let mut out = Vec::new();
        if self.live.playing.is_some() {
            out.extend([
                Setting::Subtitles,
                Setting::Audio,
                Setting::Video,
                Setting::Speed,
                Setting::Sleep,
            ]);
        }
        out.extend([Setting::Skipping, Setting::Volume]);
        if self.brightness().is_some() {
            out.push(Setting::Brightness);
        }
        out.push(Setting::AllSettings);
        out
    }

    fn brightness(&self) -> Option<f32> {
        let percent = self.energy.backlight.as_ref()?.percent()?;
        Some(f32::from(percent) / 100.0)
    }

    fn setting_row(&self, setting: Setting) -> ChoiceRow {
        let (label, icon, value, switch, slider) = match setting {
            Setting::Subtitles => (
                "Subtitles",
                "captions",
                self.track_label(Menu::Subs),
                0,
                -1.0,
            ),
            Setting::Audio => (
                "Audio",
                "audio-lines",
                self.track_label(Menu::Audio),
                0,
                -1.0,
            ),
            Setting::Video => ("Video", "settings", String::new(), 0, -1.0),
            Setting::Sleep => ("Sleep timer", "moon", self.sleep_label(), 0, -1.0),
            Setting::Speed => (
                "Speed",
                "gauge",
                crate::tune::speed_text(self.live.tune.speed),
                0,
                -1.0,
            ),
            Setting::Skipping => (
                "Skip openings and endings",
                "skip-forward",
                String::new(),
                1 + i32::from(self.prefs.auto_skip),
                -1.0,
            ),
            Setting::Volume => (
                "Volume",
                "volume-2",
                String::new(),
                0,
                f32::from(self.prefs.volume) / 100.0,
            ),
            Setting::Brightness => (
                "Brightness",
                "sun",
                String::new(),
                0,
                self.brightness().unwrap_or(0.0),
            ),
            Setting::AllSettings => ("All settings", "settings", String::new(), 0, -1.0),
        };
        ChoiceRow {
            label: label.into(),
            value: value.into(),
            icon: crate::icons::icon(icon),
            switch_state: switch,
            slider,
        }
    }

    fn set_skipping(&mut self, on: bool) {
        self.prefs.auto_skip = on;
        self.save_prefs_soon();
        self.sync_player();
        if self.screen == Screen::Settings {
            self.sync_settings();
        }
        self.sync_second();
    }

    fn open_menu_for(&mut self, choice: Choice) {
        let (items, current) = self.choices(choice);
        if items.is_empty() {
            return;
        }
        self.second.menu = Some(Menus {
            choice,
            focus: current.unwrap_or(0),
            items,
            current,
        });
        self.sync_second();
    }

    pub(super) fn companion_setting_picked(&mut self, index: usize) {
        self.stay_awake();
        let Some(&setting) = self.companion_settings().get(index) else {
            return;
        };
        match setting {
            Setting::Subtitles => self.control_sheet(Menu::Subs, SHEET_COMPANION),
            Setting::Audio => self.control_sheet(Menu::Audio, SHEET_COMPANION),
            Setting::Video => self.control_sheet(Menu::Video, SHEET_COMPANION),
            Setting::Speed => self.open_menu_for(Choice::Speed),
            Setting::Sleep => self.open_menu_for(Choice::Sleep),
            Setting::Skipping => self.set_skipping(!self.prefs.auto_skip),
            Setting::Volume | Setting::Brightness => {}
            Setting::AllSettings => {
                self.focus_main();
                self.handle(Action::OpenSettings);
            }
        }
    }

    pub(super) fn companion_setting_slid(&mut self, index: usize, value: f32) {
        self.stay_awake();
        match self.companion_settings().get(index) {
            Some(Setting::Volume) => self.set_volume_fraction(value),
            Some(Setting::Brightness) => self.set_brightness_fraction(value),
            _ => return,
        }
        self.sync_second();
    }

    fn adjust_setting(&mut self, index: usize, step: i32) {
        let Some(&setting) = self.companion_settings().get(index) else {
            return;
        };
        match setting {
            Setting::Subtitles | Setting::Audio => {
                if setting == Setting::Audio {
                    self.cycle_audio();
                } else {
                    self.cycle_subs();
                }
            }
            Setting::Speed => self.speed_step(step),
            Setting::Skipping => self.set_skipping(step > 0),
            Setting::Volume => self.step_volume(step * i32::from(self.prefs.volume_step)),
            Setting::Brightness => {
                if let Some(now) = self.brightness() {
                    self.set_brightness_fraction(now + step as f32 * BRIGHTNESS_STEP);
                }
            }
            Setting::Video | Setting::Sleep | Setting::AllSettings => {}
        }
        self.sync_second();
    }

    pub(super) fn companion_menu_picked(&mut self, index: usize) {
        self.stay_awake();
        if let Some(menu) = self.second.menu.take() {
            self.choose(menu.choice, index);
        }
    }

    pub(super) fn companion_menu_closed(&mut self) {
        self.stay_awake();
        self.second.menu = None;
        self.sync_second();
    }

    pub(super) fn companion_tab_picked(&mut self, tab: usize) {
        self.second.companion.pick_tab(tab);
        self.second.menu = None;
        self.stay_awake();
        self.sync_second();
    }

    pub(super) fn carousel_touched(&mut self) {
        if self.companion_shown() && self.live.playing.is_none() {
            self.second.awoken = true;
            self.stay_awake();
            self.sync_second();
        }
    }

    fn stay_awake(&mut self) {
        if self.live.playing.is_some() || !self.second.awoken {
            return;
        }
        self.second.awake.start(TimerMode::SingleShot, AWAKE, || {
            with_app(|a| {
                a.second.awoken = false;
                a.sync_second();
            });
        });
    }

    pub(super) fn second_episode_picked(&mut self, index: usize) {
        self.stay_awake();
        if !self.episode_rows().is_empty() {
            self.keep_screen();
            self.play_episode_at(index);
        }
    }

    pub(super) fn second_transport(&mut self, button: usize) {
        if self.live.playing.is_none() {
            return;
        }
        self.wake_parked();
        self.keep_screen();
        match button {
            0 => self.play_previous(),
            1 => self.player.seek_relative(-BUTTON_SEEK),
            2 => self.button_action(ButtonAction::PlayPause),
            3 => self.player.seek_relative(BUTTON_SEEK),
            _ => self.play_next(),
        }
    }

    fn keep_screen(&mut self) {
        self.second.stay = self.screen != Screen::Player;
    }

    fn wake_parked(&mut self) {
        if self.parked() {
            self.unpark();
        }
    }

    pub(super) fn second_chip(&mut self, index: usize, companion: bool) {
        self.stay_awake();
        if self.live.playing.is_none() {
            return;
        }
        let list: &[Chip] = if companion {
            &COMPANION_CHIPS
        } else {
            &REMOTE_CHIPS
        };
        let on = if companion {
            SHEET_COMPANION
        } else {
            SHEET_REMOTE
        };
        match list.get(index) {
            Some(Chip::Subtitles) => self.control_sheet(Menu::Subs, on),
            Some(Chip::Audio) => self.control_sheet(Menu::Audio, on),
            Some(Chip::Video) => self.control_sheet(Menu::Video, on),
            Some(Chip::Speed) if companion => self.open_menu_for(Choice::Speed),
            Some(Chip::Speed) => self.open_choice_picker(Choice::Speed),
            Some(Chip::Sleep) if companion => self.open_menu_for(Choice::Sleep),
            Some(Chip::Sleep) => self.open_choice_picker(Choice::Sleep),
            Some(Chip::Volume) => self.open_status_sheet(OverlayKind::Sound),
            Some(Chip::Stop) => self.stop(),
            None => self.skip(),
        }
    }

    fn open_choice_picker(&mut self, choice: Choice) {
        let (items, current) = self.choices(choice);
        let (pick, title) = match choice {
            Choice::Speed => (Pick::RemoteSpeed, "Speed"),
            Choice::Sleep => (Pick::RemoteSleep, "Sleep timer"),
        };
        self.open_picker_at(pick, title, items, current.unwrap_or(0));
    }

    pub(super) fn player_back(&mut self) {
        if self.split() {
            self.focus_main();
            self.stop();
        } else {
            self.handle(Action::Back);
        }
    }

    pub(super) fn open_remote(&mut self) {
        if !self.bar_shown() || self.onboarding.is_some() {
            return;
        }
        self.view.back_to = self.screen;
        self.screen = Screen::Player;
        self.search.typing = false;
        self.search.osk = false;
        self.show_screen();
        self.retime();
    }

    fn leave_remote(&mut self) {
        let back = self.view.back_to;
        if self.view.menu.is_some() {
            self.close_menu();
        }
        self.screen = if back == Screen::Player {
            Screen::Home
        } else {
            back
        };
        self.show_screen();
    }

    pub(super) fn pad_opens_remote(&mut self) -> bool {
        if self.bar_shown() && self.screen == Screen::Home && self.focused_role().is_none() {
            self.open_remote();
            return true;
        }
        false
    }

    pub(super) fn input_second(&mut self, input: Input) -> bool {
        match self.focused_role() {
            Some(Role::Companion) => {
                self.input_companion(input);
                return true;
            }
            Some(_) => {
                self.input_video(input);
                return true;
            }
            None => {}
        }
        if self.remote_shown() {
            if self.live.sleep.card_open() || self.view.menu.is_some() || self.view.popup.is_some()
            {
                self.input_video(input);
            } else {
                self.input_remote(input);
            }
            return true;
        }
        if input.key == Key::Tab && self.bar_shown() {
            self.open_remote();
            return true;
        }
        false
    }

    fn input_video(&mut self, input: Input) {
        let overlaid = self.live.sleep.card_open()
            || self.view.menu.is_some()
            || self.view.popup.is_some()
            || self.next_shown();
        if input.is_back() && !overlaid && self.focused_role().is_some() {
            self.focus_main();
            return;
        }
        if self.live.playing.is_none() {
            if self.focused_role() == Some(Role::VideoOnly) {
                self.input_carousel(input);
            }
            return;
        }
        self.wake_parked();
        match self.input_player(input) {
            Some(Action::Back) | None => {}
            Some(action) => self.handle(action),
        }
    }

    fn input_remote(&mut self, input: Input) {
        if matches!(input.key, Key::Space | Key::Char(_)) {
            if let Some(action) = self.input_player(input) {
                self.handle(action);
            }
            self.sync_second();
            return;
        }
        let rows = self.episode_rows();
        let sizes = RemoteSizes {
            chips: REMOTE_CHIPS.len() + usize::from(self.skip_offered()),
            episodes: rows.len(),
            current: rows
                .iter()
                .position(|r| r.marker == Marker::Accent)
                .unwrap_or(0),
        };
        match self.second.remote.apply(input.key, sizes) {
            Outcome::Seek(direction) => {
                let step = if input.shift {
                    SEEK_STEP_LONG
                } else {
                    SEEK_STEP
                };
                self.player.seek_relative(f64::from(direction) * step);
            }
            Outcome::Activate(Stop::Transport(i)) => self.second_transport(i),
            Outcome::Activate(Stop::Chip(i)) => self.second_chip(i, false),
            Outcome::Activate(Stop::Item(i)) => self.second_episode_picked(i),
            Outcome::Leave => self.leave_remote(),
            _ => {}
        }
        self.refocus_second();
    }

    fn skip_offered(&self) -> bool {
        self.ui()
            .is_some_and(|ui| ui.global::<crate::Player>().get_skip_visible())
    }

    fn companion_sizes(&self) -> CompanionSizes {
        let rows = self.episode_rows();
        let tab = self.second.companion.tab;
        let items = match tab {
            TAB_EPISODES => rows.len(),
            TAB_SETTINGS => self.companion_settings().len(),
            _ => 0,
        };
        let columns =
            self.areas_of(Role::Companion)
                .next()
                .zip(self.ui())
                .map_or(1, |(area, ui)| {
                    let size = ui.window().size().to_logical(ui.window().scale_factor());
                    let (w, h) = (size.width * area.part[2], size.height * area.part[3]);
                    let unit = (w / 1536.0).min(h / 864.0).clamp(0.6, 3.0);
                    if w - 64.0 * unit > 900.0 * unit { 2 } else { 1 }
                });
        CompanionSizes {
            items,
            columns: if tab == TAB_EPISODES { columns } else { 1 },
            current: rows
                .iter()
                .position(|r| r.marker == Marker::Accent)
                .unwrap_or(0),
            transport: tab == TAB_EPISODES && self.live.playing.is_some(),
            chips: COMPANION_CHIPS.len() + usize::from(self.skip_offered()),
        }
    }

    fn input_companion(&mut self, input: Input) {
        self.stay_awake();
        if self.view.menu.is_some() && self.second.sheet_on == SHEET_COMPANION {
            if let Some(action) = self.input_menu(input) {
                self.handle(action);
            }
            self.sync_second();
            return;
        }
        if let Some(menu) = &mut self.second.menu {
            match input.key {
                Key::Up => menu.focus = menu.focus.saturating_sub(1),
                Key::Down => menu.focus = (menu.focus + 1).min(menu.items.len() - 1),
                Key::Enter => {
                    let focus = menu.focus;
                    self.companion_menu_picked(focus);
                    return;
                }
                Key::Escape | Key::Backspace => self.second.menu = None,
                _ => {}
            }
            self.sync_second();
            return;
        }
        if input.key == Key::Space {
            self.second_transport(2);
            return;
        }
        let sizes = self.companion_sizes();
        match self.second.companion.apply(input.key, sizes) {
            Outcome::Seek(direction) => {
                self.wake_parked();
                self.player.seek_relative(f64::from(direction) * SEEK_STEP);
            }
            Outcome::Activate(Stop::Transport(i)) => self.second_transport(i),
            Outcome::Activate(Stop::Chip(i)) => self.second_chip(i, true),
            Outcome::Activate(Stop::Item(i)) if self.second.companion.tab == TAB_EPISODES => {
                self.second_episode_picked(i);
            }
            Outcome::Activate(Stop::Item(i)) => self.companion_setting_picked(i),
            Outcome::Adjust(i, step) => self.adjust_setting(i, step),
            Outcome::Tab(_) => self.sync_second(),
            Outcome::Leave => self.focus_main(),
            _ => {}
        }
        self.refocus_second();
    }

    pub(super) fn move_focus(&mut self, direction: Direction) {
        let Some(main) = self
            .screens
            .setup
            .main(&self.screens.heads, &self.screens.failed)
        else {
            return;
        };
        let mut among: Vec<usize> = self.screens.areas.others.iter().map(|a| a.head).collect();
        if among.is_empty() || self.overlays.has_modal() {
            return;
        }
        among.push(main);
        let from = self.focused_area().map_or(main, |a| a.head);
        let Some(target) =
            self.screens
                .setup
                .neighbour(&self.screens.heads, &among, from, direction)
        else {
            return;
        };
        self.second.focus = (target != main).then(|| self.screens.heads[target].connector.clone());
        self.show_focus(false);
        self.focus_changed();
    }

    pub(super) fn focus_main(&mut self) {
        if self.second.focus.take().is_some() {
            self.focus_changed();
        }
    }

    fn focus_changed(&mut self) {
        self.second.menu = None;
        if self.focused_role() == Some(Role::VideoOnly) && self.live.playing.is_some() {
            self.poke_overlay(true);
        }
        self.sync_focus(true);
        self.sync_second();
    }

    fn sync_focus(&mut self, flash: bool) {
        let Some(ui) = self.ui() else { return };
        self.second.flash.stop();
        ui.set_focus_away(self.focused_area().is_some());
        match self.focused_area() {
            Some(area) => {
                ui.set_focus_screen(rect(area.part, 1.0));
                ui.set_focus_shown(true);
            }
            None if flash => {
                ui.set_focus_screen(rect(self.screens.areas.main, 1.0));
                ui.set_focus_shown(true);
                let weak = ui.as_weak();
                self.second
                    .flash
                    .start(TimerMode::SingleShot, FLASH, move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_focus_shown(false);
                        }
                    });
            }
            None => ui.set_focus_shown(false),
        }
    }
}

fn continue_actions(cell: &Cell) -> SlideActions {
    let (play, open) = match cell {
        Cell::Continue { record, series } => (
            Some(Action::Play {
                path: record.key.to_path(),
                series: *series,
            }),
            series
                .map(Action::OpenSeries)
                .or_else(|| record.key.parse_al().map(|(id, _)| Action::OpenShow(id))),
        ),
        Cell::NextUp {
            file: Some((path, series)),
            ..
        } => (
            Some(Action::Play {
                path: path.clone(),
                series: Some(*series),
            }),
            Some(Action::OpenSeries(*series)),
        ),
        Cell::NextUp { show, episode, .. } => (
            Some(Action::Find {
                show: *show,
                episode: *episode,
                auto: true,
            }),
            Some(Action::OpenShow(*show)),
        ),
        Cell::Series(i) => (None, Some(Action::OpenSeries(*i))),
        Cell::Show(id) => (None, Some(Action::OpenShow(*id))),
        _ => (None, None),
    };
    SlideActions { play, open }
}

fn rect([x, y, w, h]: [f32; 4], zoom: f32) -> ScreenRect {
    ScreenRect { x, y, w, h, zoom }
}
