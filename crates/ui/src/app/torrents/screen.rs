use super::super::{App, with_app};
use super::Current;
use super::stream::episode_number;
use crate::icons::icon;
use crate::input::{Input, Key};
use crate::screen::{Action, Screen};
use crate::stream::{IdleStep, StreamUse};
use crate::{Browse, HistoryData};
use mio_torrent::stats::{MAP_AHEAD, MAP_BEHIND, MAP_PLAYHEAD};
use mio_torrent::{State, Stats};
use mio_util::fmt::human_rate;
use mio_util::fmt::human_size;
use mio_util::time::unix_now;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, TimerMode, VecModel};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub(super) const STATS_EVERY: Duration = Duration::from_secs(1);
const ENGINE_IDLE: Duration = Duration::from_secs(90);

pub(super) const SAMPLES: usize = 120;

pub(super) fn ram_text(used: u64, budget: u64) -> String {
    const UNITS: [(&str, f64); 3] = [("GB", 1_073_741_824.0), ("MB", 1_048_576.0), ("KB", 1024.0)];
    let (unit, size) = UNITS
        .iter()
        .find(|(_, size)| budget as f64 >= *size)
        .copied()
        .unwrap_or(("B", 1.0));
    format!(
        "{:.1} / {:.1} {unit} RAM",
        used as f64 / size,
        budget as f64 / size
    )
}

pub(super) fn speed_text(bps: u64) -> String {
    if bps == 0 {
        "0 kB/s".into()
    } else {
        human_rate(bps)
    }
}

pub(super) fn ago(date: i64, now: i64) -> String {
    let offset = crate::calendar::local_offset();
    let day = |t: i64| mio_util::time::local_day(t, offset);
    match day(now) - day(date) {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        n => format!("{n} days ago"),
    }
}

pub(super) fn chart_paths(samples: &VecDeque<u64>) -> (String, String) {
    const W: f32 = 884.0;
    const H: f32 = 120.0;
    const THICK: f32 = 2.5;
    const TOP: f32 = 22.0;
    const BOTTOM: f32 = 118.0;
    let n = samples.len();
    let smooth: Vec<f32> = (0..n)
        .map(|i| {
            let from = i.saturating_sub(1);
            let to = (i + 1).min(n - 1);
            let window = &samples
                .iter()
                .copied()
                .skip(from)
                .take(to - from + 1)
                .collect::<Vec<_>>();
            window.iter().sum::<u64>() as f32 / window.len() as f32
        })
        .collect();
    let max = smooth.iter().copied().fold(1_000_000.0_f32, f32::max);
    let step = W / (SAMPLES - 1) as f32;
    let first_x = W - n.saturating_sub(1) as f32 * step;
    let mut points: Vec<(f32, f32)> = smooth
        .iter()
        .enumerate()
        .map(|(i, v)| (first_x + i as f32 * step, BOTTOM - (BOTTOM - TOP) * v / max))
        .collect();
    if points.len() < 2 {
        points = vec![(0.0, BOTTOM), (W, BOTTOM)];
    }
    let mut line = String::new();
    let _ = write!(line, "M {:.1} {:.1}", points[0].0, points[0].1);
    for (x, y) in &points[1..] {
        let _ = write!(line, " L {x:.1} {y:.1}");
    }
    for (x, y) in points.iter().rev() {
        let _ = write!(line, " L {x:.1} {:.1}", y + THICK);
    }
    line.push_str(" Z");
    let mut area = String::new();
    let _ = write!(area, "M {:.1} {H:.0}", points[0].0);
    for (x, y) in &points {
        let _ = write!(area, " L {x:.1} {y:.1}");
    }
    let _ = write!(area, " L {:.1} {H:.0} Z", points[points.len() - 1].0);
    (line, area)
}

impl App {
    pub(crate) fn sync_rail_torrents(&self) {
        if let Some(ui) = self.ui() {
            ui.set_torrent_count(i32::from(self.torrents.is_open()));
        }
    }

    pub(super) fn torrent_data_visible(&self) -> bool {
        match self.screen {
            Screen::Player => {
                self.view.overlay_shown
                    || self.live.state.buffering
                    || (self.upnext.wants_stats() && self.next_card().is_some())
            }
            _ => true,
        }
    }

    pub(crate) fn retime_torrents(&mut self) {
        let paused = self.torrents.paused && !self.upnext.holds();
        let want = (self.torrents.is_open() || self.upnext.holds())
            && self.torrent_data_visible()
            && !paused;
        let running = self.torrents.timer.running();
        if want && !running {
            self.torrents
                .timer
                .start(TimerMode::Repeated, STATS_EVERY, || {
                    with_app(App::torrent_tick);
                });
            self.torrent_tick();
        } else if !want && running {
            self.torrents.timer.stop();
        }
        self.arm_engine_release();
        self.arm_idle_pause();
    }

    fn arm_idle_pause(&mut self) {
        let stream = StreamUse {
            open: self.torrents.is_open(),
            in_player: self.torrent_playing() && self.screen == Screen::Player,
            prebuffering: self.upnext.holds(),
            paused: self.torrents.paused,
        };
        match self.torrents.idle.step(Instant::now(), stream) {
            IdleStep::Wait(left) => {
                if !self.torrents.pause_timer.running() {
                    self.torrents
                        .pause_timer
                        .start(TimerMode::SingleShot, left, || {
                            with_app(App::retime_torrents);
                        });
                }
            }
            IdleStep::Pause => self.set_torrent_paused(true),
            IdleStep::Resume => self.set_torrent_paused(false),
            IdleStep::Nothing => self.torrents.pause_timer.stop(),
        }
    }

    fn engine_idle(&self) -> bool {
        self.torrents.engine.is_some() && self.torrents.quiet() && !self.upnext.holds()
    }

    fn arm_engine_release(&mut self) {
        if self.engine_idle() {
            if !self.torrents.idle_timer.running() {
                self.torrents
                    .idle_timer
                    .start(TimerMode::SingleShot, ENGINE_IDLE, || {
                        with_app(App::release_engine);
                    });
            }
        } else if self.torrents.idle_timer.running() {
            self.torrents.idle_timer.stop();
        }
    }

    fn release_engine(&mut self) {
        if self.engine_idle() {
            self.torrents.engine = None;
            self.torrents.stats = Stats::default();
            self.torrents.samples.clear();
        }
    }

    pub(super) fn torrent_tick(&mut self) {
        self.feed_torrent_position();
        let Some(engine) = &self.torrents.engine else {
            return;
        };
        let mut stats = engine.stats();
        if self.torrents.paused {
            stats.state = State::Paused;
        }
        self.torrents.samples.push_back(stats.down_bps);
        while self.torrents.samples.len() > SAMPLES {
            self.torrents.samples.pop_front();
        }
        self.torrents.stats = stats;
        self.upnext_progress();
        if self.screen == Screen::Torrents {
            self.sync_torrents();
        } else if self.screen == Screen::Player {
            if self.upnext.wants_stats() {
                self.sync_player();
            } else {
                self.sync_player_fast();
            }
        }
        let speed = crate::status::torrent_speed_text(self.torrents.speed());
        if speed != self.torrents.pushed_speed {
            self.torrents.pushed_speed = speed;
            self.sync_status();
        }
    }

    pub(super) fn torrent_state_label(&self) -> (&'static str, &'static str) {
        let playing = self.torrent_playing();
        match self.torrents.stats.state {
            State::Paused => ("Paused", "pause"),
            State::Connecting => ("Connecting", "loader"),
            State::Buffering if playing => ("Buffering", "loader"),
            State::Downloading | State::Buffering if playing => ("Playing", "play"),
            _ => ("Ready", "circle-check"),
        }
    }

    pub(super) fn torrent_cover(&self, current: &Current) -> Image {
        let show = (current.show != 0)
            .then(|| self.meta.data.by_id(current.show))
            .flatten()
            .or_else(|| self.meta.data.file_show(&current.title))
            .or_else(|| self.meta.data.file_show(&current.file_name));
        show.map_or_else(Image::default, |s| {
            self.meta.data.image(&s.cover, mio_anilist::ArtKind::Cover)
        })
    }

    pub(crate) fn sync_torrents(&mut self) {
        self.torrent_history_load();
        let Some(ui) = self.ui() else { return };
        let b = ui.global::<Browse>();
        let now = unix_now();
        let open_hash = self.torrents.current.as_ref().map(|c| c.info_hash.clone());
        let history: Vec<(String, String)> = self
            .torrents
            .history
            .iter()
            .filter(|e| Some(&e.hash) != open_hash.as_ref())
            .map(|e| {
                (
                    e.title.clone(),
                    format!("{} · {}", ago(e.date, now), human_size(e.size)),
                )
            })
            .collect();
        if self.torrents.history_rows.as_ref() != Some(&history) {
            let rows: Vec<HistoryData> = history
                .iter()
                .map(|(title, meta)| HistoryData {
                    title: title.as_str().into(),
                    meta: meta.as_str().into(),
                })
                .collect();
            b.set_torrent_history(ModelRc::new(VecModel::from(rows)));
            self.torrents.history_rows = Some(history);
        }
        let (chip, chip_on) = mio_ui_state::vpn::torrent_chip(&self.vpn.profiles, self.vpn_route());
        b.set_torrent_vpn(chip.into());
        b.set_torrent_vpn_on(chip_on);
        let stop = self.torrents.stop;
        b.set_torrent_focused(stop);
        let t = &self.torrents;
        let Some(current) = &t.current else {
            b.set_torrent_active(false);
            b.set_torrent_title(SharedString::new());
            self.torrents.set_pieces(&b, &[]);
            let (line, area) = chart_paths(&VecDeque::new());
            b.set_torrent_chart_line(line.into());
            b.set_torrent_chart_area(area.into());
            b.set_torrent_session_down(human_size(t.stats.session_down).into());
            b.set_torrent_session_up(human_size(t.stats.session_up).into());
            b.set_torrent_link(self.torrent_link_text().into());
            return;
        };
        let s = &t.stats;
        let (label, glyph) = self.torrent_state_label();
        let episode = episode_number(&current.file_name);
        let (line, area) = chart_paths(&t.samples);
        let pieces: Vec<i32> = s
            .pieces
            .iter()
            .map(|p| match *p {
                MAP_BEHIND => 1,
                MAP_PLAYHEAD => 2,
                MAP_AHEAD => 3,
                _ => 0,
            })
            .collect();
        let duration = current.duration;
        let buffered = if duration > 0.0 && current.file_size > 0 {
            let seconds = s.buffered_ahead as f64 * duration / current.file_size as f64;
            Some((seconds / 60.0).floor() as u64)
        } else {
            None
        };
        let playhead = match (duration > 0.0, buffered) {
            (true, Some(min)) if s.buffered_ahead > 0 => {
                format!(
                    "{} playhead · {min} min buffered",
                    crate::fmt::time(current.position)
                )
            }
            (true, _) => format!("{} playhead", crate::fmt::time(current.position)),
            _ => String::new(),
        };
        b.set_torrent_active(true);
        b.set_torrent_title(current.title.clone().into());
        b.set_torrent_cover_art(self.torrent_cover(current));
        b.set_torrent_state(label.into());
        b.set_torrent_state_icon(icon(glyph));
        b.set_torrent_state_icon_spin(crate::icons::spins(glyph));
        b.set_torrent_batch(
            if current.videos > 1 {
                format!("Batch · {} files", current.videos)
            } else {
                String::new()
            }
            .into(),
        );
        b.set_torrent_indexer(
            current
                .target
                .as_ref()
                .map_or_else(String::new, |t| t.source.clone())
                .into(),
        );
        b.set_torrent_meta(
            match episode {
                Some(n) => format!("Episode {n} · {}", human_size(current.total_size)),
                None => human_size(current.total_size),
            }
            .into(),
        );
        b.set_torrent_down(speed_text(s.down_bps).into());
        b.set_torrent_up(speed_text(s.up_bps).into());
        let peers = crate::fmt::count(s.peers as usize, "peer");
        let seeds = crate::fmt::count(s.seeds as usize, "seed");
        b.set_torrent_peers(format!("{peers} · {seeds}").into());
        b.set_torrent_memory(ram_text(s.ram_used, s.ram_budget.max(1)).into());
        self.torrents.set_pieces(&b, &pieces);
        b.set_torrent_playhead(playhead.into());
        b.set_torrent_duration(
            if duration > 0.0 {
                crate::fmt::time(duration)
            } else {
                String::new()
            }
            .into(),
        );
        b.set_torrent_session_down(human_size(s.session_down).into());
        b.set_torrent_session_up(human_size(s.session_up).into());
        b.set_torrent_link(self.torrent_link_text().into());
        b.set_torrent_chart_line(line.into());
        b.set_torrent_chart_area(area.into());
        b.set_torrent_ram_label(
            episode
                .map_or_else(|| "In RAM".to_string(), |n| format!("Episode {n} in RAM"))
                .into(),
        );
        b.set_torrent_paused(s.state == State::Paused);
    }

    pub(super) fn torrent_link_text(&self) -> String {
        if self.net.wired {
            "Wired".into()
        } else if self.net.status.offline() {
            String::new()
        } else {
            format!("Wi-Fi · {}", self.net.status.label())
        }
    }

    pub(super) fn torrent_stops(&self) -> Vec<i32> {
        let open_hash = self.torrents.current.as_ref().map(|c| c.info_hash.as_str());
        let rows = self
            .torrents
            .history
            .iter()
            .filter(|e| Some(e.hash.as_str()) != open_hash)
            .count();
        let mut stops = vec![0];
        if self.torrents.is_open() {
            stops.extend([1, 2]);
        }
        stops.extend((0..rows).map(super::super::stops::row));
        stops
    }

    pub(crate) fn input_torrents(&mut self, input: Input) -> Option<Action> {
        let stops = self.torrent_stops();
        let at = stops
            .iter()
            .position(|s| *s == self.torrents.stop)
            .unwrap_or(0);
        match input.key {
            Key::Escape | Key::Backspace => return Some(Action::Back),
            Key::Up | Key::Left => {
                self.torrents.stop = stops[super::super::stops::step(at, stops.len(), false)]
            }
            Key::Down | Key::Right => {
                self.torrents.stop = stops[super::super::stops::step(at, stops.len(), true)]
            }
            Key::Enter | Key::Space => match self.torrents.stop {
                0 => self.open_add_sheet(),
                1 => self.torrent_toggle_pause(),
                2 => self.torrent_stop(),
                n => {
                    if let Some(row) = super::super::stops::row_of(n) {
                        self.torrent_resume(row);
                    }
                }
            },
            _ => return None,
        }
        self.sync_torrents();
        None
    }
}

impl super::Torrents {
    pub(super) fn set_pieces(&self, browse: &crate::Browse<'_>, pieces: &[i32]) {
        let model = self.pieces.get_or_init(|| {
            let model = Rc::new(VecModel::default());
            browse.set_torrent_pieces(slint::ModelRc::from(model.clone()));
            model
        });
        if model.row_count() != pieces.len() {
            model.set_vec(pieces.to_vec());
            return;
        }
        for (i, piece) in pieces.iter().enumerate() {
            if model.row_data(i) != Some(*piece) {
                model.set_row_data(i, *piece);
            }
        }
    }
}
