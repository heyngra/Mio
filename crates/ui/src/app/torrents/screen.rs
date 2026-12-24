use super::super::{App, with_app};
use crate::screen::Screen;
use crate::stream::{IdleStep, StreamUse};
use mio_torrent::{State, Stats};
use mio_util::fmt::human_rate;
use mio_util::fmt::human_size;
use slint::{Model, TimerMode, VecModel};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub(super) const STATS_EVERY: Duration = Duration::from_secs(1);
const ENGINE_IDLE: Duration = Duration::from_secs(90);

pub(super) const SAMPLES: usize = 120;

pub(super) fn buffered_text(ahead: u64, file_size: u64, duration: f64) -> (String, String) {
    let size = human_size(ahead);
    if duration <= 0.0 || file_size == 0 {
        return (size, String::new());
    }
    let seconds = (ahead as f64 * duration / file_size as f64).min(duration) as u64;
    let time = if seconds < 60 {
        format!("{seconds} s")
    } else {
        format!("{} min", seconds / 60)
    };
    (time, size)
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
    let day = |t: i64| crate::calendar::day_of(t, offset);
    match day(now) - day(date) {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        n => format!("{n} days ago"),
    }
}

pub(super) fn chart_line(samples: &VecDeque<u64>) -> String {
    const W: f32 = 884.0;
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
    line
}

impl App {
    pub(crate) fn sync_rail_torrents(&self) {
        if let Some(ui) = self.ui() {
            ui.set_torrent_count(i32::from(self.torrents.is_open()));
        }
    }

    pub(super) fn torrent_data_visible(&self) -> bool {
        match self.screen {
            Screen::Player if !self.split() => {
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
            in_player: self.torrent_playing() && self.watching(),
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
            stats.down_bps = 0;
            stats.up_bps = 0;
            stats.peers = 0;
            stats.seeds = 0;
        }
        self.torrents.samples.push_back(stats.down_bps);
        while self.torrents.samples.len() > SAMPLES {
            self.torrents.samples.pop_front();
        }
        self.torrents.stats = stats;
        self.upnext_progress();
        if self.screen == Screen::Torrents {
            self.sync_torrent_stats();
        }
        if self.watching() {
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
