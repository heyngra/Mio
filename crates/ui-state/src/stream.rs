use std::time::{Duration, Instant};

pub use mio_core::upnext::{Step, next_step};

pub fn buffered_fraction(
    position: f64,
    duration: f64,
    file_len: u64,
    ahead_bytes: u64,
    mpv_until: Option<f64>,
) -> f32 {
    if duration <= 0.0 {
        return 0.0;
    }
    let held = if file_len > 0 {
        position + ahead_bytes as f64 / file_len as f64 * duration
    } else {
        position
    };
    let end = held
        .max(mpv_until.unwrap_or(0.0))
        .max(position)
        .min(duration);
    (end / duration).clamp(0.0, 1.0) as f32
}

pub fn release_label(
    group: Option<&str>,
    resolution: Option<u32>,
    size: u64,
    size_text: impl Fn(u64) -> String,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.extend(group.filter(|g| !g.is_empty()).map(str::to_owned));
    parts.extend(resolution.map(|r| {
        if r == 2160 {
            "4K".to_owned()
        } else {
            format!("{r}p")
        }
    }));
    if size > 0 {
        parts.push(size_text(size));
    }
    parts.join(" · ")
}

pub fn prebuffer_status(held: Option<(u64, u64)>) -> (String, f32) {
    match held {
        Some((held, target)) if target > 0 => {
            let part = (held as f64 / target as f64).clamp(0.0, 1.0);
            if held >= target {
                ("Ready".to_owned(), 1.0)
            } else {
                (format!("{}%", (part * 100.0) as u32), part as f32)
            }
        }
        _ => (String::new(), 0.0),
    }
}

pub fn stream_episode_count(aired: Option<u32>, total: Option<u32>, current: u32) -> u32 {
    aired.or(total).unwrap_or(0).max(current)
}

pub fn has_next_episode(aired: Option<u32>, episode: u32) -> bool {
    aired.is_some_and(|aired| episode < aired)
}

pub const IDLE_PAUSE: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamUse {
    pub open: bool,
    pub in_player: bool,
    pub prebuffering: bool,
    pub paused: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleStep {
    Nothing,
    Wait(Duration),
    Pause,
    Resume,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IdlePause {
    left_at: Option<Instant>,
    auto: bool,
}

impl IdlePause {
    pub fn step(&mut self, now: Instant, stream: StreamUse) -> IdleStep {
        if !stream.paused {
            self.auto = false;
        }
        if !stream.open || stream.in_player || stream.prebuffering {
            self.left_at = None;
            if stream.open && stream.in_player && self.auto {
                self.auto = false;
                return IdleStep::Resume;
            }
            return IdleStep::Nothing;
        }
        let left_at = *self.left_at.get_or_insert(now);
        if stream.paused {
            return IdleStep::Nothing;
        }
        match IDLE_PAUSE.saturating_sub(now.saturating_duration_since(left_at)) {
            Duration::ZERO => {
                self.auto = true;
                IdleStep::Pause
            }
            left => IdleStep::Wait(left),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: StreamUse = StreamUse {
        open: true,
        in_player: false,
        prebuffering: false,
        paused: false,
    };

    #[test]
    fn a_stream_left_alone_pauses_after_five_minutes() {
        let start = Instant::now();
        let mut idle = IdlePause::default();
        assert_eq!(idle.step(start, LEFT), IdleStep::Wait(IDLE_PAUSE));
        let later = start + Duration::from_secs(120);
        assert_eq!(
            idle.step(later, LEFT),
            IdleStep::Wait(Duration::from_secs(180))
        );
        assert_eq!(idle.step(start + IDLE_PAUSE, LEFT), IdleStep::Pause);
        let paused = StreamUse {
            paused: true,
            ..LEFT
        };
        assert_eq!(idle.step(start + IDLE_PAUSE * 2, paused), IdleStep::Nothing);
    }

    #[test]
    fn a_stream_in_the_player_or_prebuffering_never_pauses_and_restarts_the_clock() {
        let start = Instant::now();
        let mut idle = IdlePause::default();
        idle.step(start, LEFT);
        let in_player = StreamUse {
            in_player: true,
            ..LEFT
        };
        let paused_in_player = StreamUse {
            paused: true,
            ..in_player
        };
        let prebuffering = StreamUse {
            prebuffering: true,
            ..LEFT
        };
        for using in [in_player, paused_in_player, prebuffering] {
            assert_eq!(idle.step(start + IDLE_PAUSE * 2, using), IdleStep::Nothing);
        }
        let back = start + IDLE_PAUSE * 3;
        assert_eq!(idle.step(back, LEFT), IdleStep::Wait(IDLE_PAUSE));
    }

    #[test]
    fn playing_again_resumes_only_an_automatic_pause() {
        let start = Instant::now();
        let mut idle = IdlePause::default();
        idle.step(start, LEFT);
        assert_eq!(idle.step(start + IDLE_PAUSE, LEFT), IdleStep::Pause);
        let back = StreamUse {
            in_player: true,
            paused: true,
            ..LEFT
        };
        assert_eq!(idle.step(start + IDLE_PAUSE, back), IdleStep::Resume);
        let mut manual = IdlePause::default();
        assert_eq!(manual.step(start, back), IdleStep::Nothing);
        let left_paused = StreamUse {
            paused: true,
            ..LEFT
        };
        assert_eq!(manual.step(start, left_paused), IdleStep::Nothing);
        assert_eq!(manual.step(start + IDLE_PAUSE, back), IdleStep::Nothing);
    }

    #[test]
    fn a_closed_stream_forgets_the_clock() {
        let start = Instant::now();
        let mut idle = IdlePause::default();
        idle.step(start, LEFT);
        let closed = StreamUse {
            open: false,
            ..LEFT
        };
        assert_eq!(idle.step(start + IDLE_PAUSE, closed), IdleStep::Nothing);
        assert_eq!(
            idle.step(start + IDLE_PAUSE, LEFT),
            IdleStep::Wait(IDLE_PAUSE)
        );
    }

    #[test]
    fn the_bar_shows_what_the_torrent_holds_ahead_of_the_playhead() {
        let f = buffered_fraction(300.0, 1000.0, 1000 << 20, 100 << 20, None);
        assert!((f - 0.4).abs() < 1e-4, "{f}");
    }

    #[test]
    fn a_gap_right_after_the_playhead_leaves_nothing_buffered_even_when_later_pieces_are_held() {
        let f = buffered_fraction(300.0, 1000.0, 1000 << 20, 0, None);
        assert!((f - 0.3).abs() < 1e-4, "{f}");
    }

    #[test]
    fn a_full_file_fills_the_bar() {
        let f = buffered_fraction(10.0, 1000.0, 1000 << 20, 1000 << 20, None);
        assert_eq!(f, 1.0);
    }

    #[test]
    fn mpvs_own_cache_counts_when_it_is_further() {
        let f = buffered_fraction(300.0, 1000.0, 1000 << 20, 10 << 20, Some(500.0));
        assert!((f - 0.5).abs() < 1e-4, "{f}");
        let f = buffered_fraction(300.0, 1000.0, 1000 << 20, 100 << 20, Some(320.0));
        assert!((f - 0.4).abs() < 1e-4, "{f}");
    }

    #[test]
    fn an_unknown_length_or_size_gives_no_more_than_the_position() {
        assert_eq!(buffered_fraction(10.0, 0.0, 100, 50, None), 0.0);
        let f = buffered_fraction(250.0, 1000.0, 0, 50, None);
        assert!((f - 0.25).abs() < 1e-4);
    }

    #[test]
    fn the_card_names_the_release_and_how_ready_it_is() {
        let size = |b: u64| format!("{:.1} GB", b as f64 / (1u64 << 30) as f64);
        assert_eq!(
            release_label(Some("SubsPlease"), Some(1080), 1503238554, size),
            "SubsPlease · 1080p · 1.4 GB"
        );
        assert_eq!(release_label(None, Some(2160), 0, size), "4K");
        assert_eq!(release_label(Some(""), None, 0, size), "");
        assert_eq!(prebuffer_status(Some((20, 20))), ("Ready".to_owned(), 1.0));
        assert_eq!(prebuffer_status(Some((5, 20))), ("25%".to_owned(), 0.25));
        assert_eq!(prebuffer_status(None), (String::new(), 0.0));
    }

    #[test]
    fn the_episode_list_covers_what_aired_and_what_is_playing() {
        assert_eq!(stream_episode_count(Some(6), Some(12), 2), 6);
        assert_eq!(stream_episode_count(None, Some(12), 2), 12);
        assert_eq!(stream_episode_count(Some(0), None, 3), 3);
        assert_eq!(stream_episode_count(None, None, 1), 1);
    }

    #[test]
    fn a_next_episode_exists_only_when_it_has_aired() {
        assert!(has_next_episode(Some(12), 11));
        assert!(!has_next_episode(Some(12), 12));
        assert!(!has_next_episode(None, 1));
        assert!(!has_next_episode(Some(5), 5));
    }
}
