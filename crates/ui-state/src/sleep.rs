use std::time::{Duration, Instant};

use crate::input::Key;

pub const CARD: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    After(Duration),
    EndOfEpisode,
}

const fn minutes(m: u64) -> Mode {
    Mode::After(Duration::from_secs(m * 60))
}

pub const CHOICES: [(&str, Mode); 6] = [
    ("Off", Mode::Off),
    ("15 minutes", minutes(15)),
    ("30 minutes", minutes(30)),
    ("45 minutes", minutes(45)),
    ("1 hour", minutes(60)),
    ("End of this episode", Mode::EndOfEpisode),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuRow {
    pub label: &'static str,
    pub trailing: String,
    pub on: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardChoice {
    SleepNow,
    KeepWatching,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SleepTimer {
    choice: usize,
    deadline: Option<Instant>,
    card_until: Option<Instant>,
    card_focus: usize,
}

fn minutes_text(left: Duration) -> u64 {
    left.as_secs().div_ceil(60).max(1)
}

impl SleepTimer {
    pub fn pick(&mut self, choice: usize, now: Instant) {
        self.choice = choice.min(CHOICES.len() - 1);
        self.deadline = match CHOICES[self.choice].1 {
            Mode::After(span) => Some(now + span),
            Mode::Off | Mode::EndOfEpisode => None,
        };
    }

    pub fn choice(&self) -> usize {
        self.choice
    }

    pub fn active(&self) -> bool {
        self.choice != 0
    }

    pub fn ends_with_episode(&self) -> bool {
        CHOICES[self.choice].1 == Mode::EndOfEpisode
    }

    pub fn until_deadline(&self, now: Instant) -> Option<Duration> {
        self.deadline.map(|at| at.saturating_duration_since(now))
    }

    fn left(&self, now: Instant, episode_left: Option<Duration>) -> Option<Duration> {
        match CHOICES[self.choice].1 {
            Mode::Off => None,
            Mode::After(_) => self.until_deadline(now),
            Mode::EndOfEpisode => episode_left,
        }
    }

    pub fn minutes_left(&self, now: Instant, episode_left: Option<Duration>) -> Option<u64> {
        self.left(now, episode_left).map(minutes_text)
    }

    pub fn label_wait(&self, now: Instant) -> Option<Duration> {
        if !self.active() {
            return None;
        }
        let Some(left) = self.until_deadline(now) else {
            return Some(Duration::from_secs(60));
        };
        let shown = minutes_text(left);
        Some(left.saturating_sub(Duration::from_secs((shown - 1) * 60)))
    }

    pub fn rows(&self, now: Instant, episode_left: Option<Duration>) -> Vec<MenuRow> {
        CHOICES
            .iter()
            .enumerate()
            .map(|(i, (label, mode))| {
                let on = i == self.choice;
                let left = match mode {
                    Mode::Off => None,
                    Mode::After(_) if on => self.until_deadline(now),
                    Mode::After(_) => None,
                    Mode::EndOfEpisode => episode_left,
                };
                let trailing = match left.map(minutes_text) {
                    Some(m) if on => format!("{m} min left"),
                    Some(m) => format!("{m} min"),
                    None => String::new(),
                };
                MenuRow {
                    label,
                    trailing,
                    on,
                }
            })
            .collect()
    }

    pub fn start_card(&mut self, now: Instant) {
        *self = Self {
            card_until: Some(now + CARD),
            card_focus: 1,
            ..Self::default()
        };
    }

    pub fn card_open(&self) -> bool {
        self.card_until.is_some()
    }

    pub fn card_left(&self, now: Instant) -> Option<Duration> {
        self.card_until.map(|at| at.saturating_duration_since(now))
    }

    pub fn card_seconds(&self, now: Instant) -> Option<(u64, f32)> {
        let left = self.card_left(now)?;
        let seconds = left.as_secs_f64().ceil() as u64;
        Some((seconds, (left.as_secs_f64() / CARD.as_secs_f64()) as f32))
    }

    pub fn card_focus(&self) -> usize {
        self.card_focus
    }

    pub fn card_input(&mut self, key: Key) -> Option<CardChoice> {
        match key {
            Key::Left | Key::Up => self.card_focus = 0,
            Key::Right | Key::Down => self.card_focus = 1,
            Key::Enter | Key::Space if self.card_focus == 0 => return Some(CardChoice::SleepNow),
            Key::Enter | Key::Space | Key::Escape | Key::Backspace => {
                return Some(CardChoice::KeepWatching);
            }
            _ => {}
        }
        None
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn saved(&self, now: Instant, unix_now: u64) -> Option<String> {
        if self.card_open() {
            return None;
        }
        match CHOICES[self.choice].1 {
            Mode::Off => None,
            Mode::EndOfEpisode => Some("episode".into()),
            Mode::After(span) => {
                let left = self.until_deadline(now)?.as_secs();
                Some(format!("after {} {}", span.as_secs(), unix_now + left))
            }
        }
    }

    pub fn restore(saved: &str, now: Instant, unix_now: u64) -> Self {
        let mut words = saved.split_whitespace();
        let (mode, deadline) = match (words.next(), words.next(), words.next()) {
            (Some("episode"), None, None) => (Mode::EndOfEpisode, None),
            (Some("after"), Some(span), Some(end)) => {
                let (Ok(span), Ok(end)) = (span.parse(), end.parse::<u64>()) else {
                    return Self::default();
                };
                if end <= unix_now {
                    return Self::default();
                }
                (
                    Mode::After(Duration::from_secs(span)),
                    Some(now + Duration::from_secs(end - unix_now)),
                )
            }
            _ => return Self::default(),
        };
        let Some(choice) = CHOICES.iter().position(|(_, m)| *m == mode) else {
            return Self::default();
        };
        Self {
            choice,
            deadline,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn a_fixed_timer_counts_down_in_whole_minutes() {
        let t0 = Instant::now();
        let mut timer = SleepTimer::default();
        assert!(!timer.active());
        timer.pick(2, t0);
        assert!(timer.active());
        assert_eq!(timer.until_deadline(t0), Some(secs(30 * 60)));
        assert_eq!(timer.minutes_left(t0, None), Some(30));
        assert_eq!(timer.minutes_left(t0 + secs(121), None), Some(28));
        assert_eq!(timer.minutes_left(t0 + secs(30 * 60 - 1), None), Some(1));
        assert_eq!(
            timer.until_deadline(t0 + secs(31 * 60)),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn the_label_wakes_only_when_the_minute_changes() {
        let t0 = Instant::now();
        let mut timer = SleepTimer::default();
        assert_eq!(timer.label_wait(t0), None);
        timer.pick(1, t0);
        assert_eq!(timer.label_wait(t0), Some(secs(60)));
        let later = t0 + secs(100);
        let wait = timer.label_wait(later).unwrap();
        assert_eq!(wait, secs(20));
        assert_eq!(timer.minutes_left(later, None), Some(14));
        assert_eq!(timer.minutes_left(later + wait, None), Some(13));
        timer.pick(5, t0);
        assert_eq!(timer.label_wait(later), Some(secs(60)));
    }

    #[test]
    fn end_of_episode_follows_the_episode() {
        let t0 = Instant::now();
        let mut timer = SleepTimer::default();
        timer.pick(5, t0);
        assert!(timer.ends_with_episode());
        assert_eq!(timer.until_deadline(t0), None);
        assert_eq!(timer.minutes_left(t0, Some(secs(11 * 60 - 30))), Some(11));
        assert_eq!(timer.minutes_left(t0, None), None);
    }

    #[test]
    fn rows_mark_the_choice_and_show_time_left() {
        let t0 = Instant::now();
        let mut timer = SleepTimer::default();
        let rows = timer.rows(t0, Some(secs(600)));
        assert!(rows[0].on);
        assert_eq!(rows[5].trailing, "10 min");
        timer.pick(2, t0);
        let rows = timer.rows(t0 + secs(120), Some(secs(660)));
        assert!(!rows[0].on);
        assert_eq!(rows[2].label, "30 minutes");
        assert_eq!(rows[2].trailing, "28 min left");
        assert_eq!(rows[1].trailing, "");
        assert_eq!(rows[5].trailing, "11 min");
        timer.pick(5, t0);
        assert_eq!(timer.rows(t0, Some(secs(60)))[5].trailing, "1 min left");
    }

    #[test]
    fn the_card_counts_a_minute_and_clears_the_timer() {
        let t0 = Instant::now();
        let mut timer = SleepTimer::default();
        timer.pick(1, t0);
        timer.start_card(t0);
        assert!(!timer.active());
        assert!(timer.card_open());
        assert_eq!(timer.card_seconds(t0), Some((60, 1.0)));
        let (left, fraction) = timer
            .card_seconds(t0 + Duration::from_millis(17_500))
            .unwrap();
        assert_eq!(left, 43);
        assert!((fraction - 0.708).abs() < 0.01);
        assert_eq!(timer.card_left(t0 + secs(90)), Some(Duration::ZERO));
        timer.clear();
        assert!(!timer.card_open());
    }

    #[test]
    fn an_armed_timer_survives_a_restart_by_its_end_time() {
        let t0 = Instant::now();
        let unix = 1_794_000_000;
        let mut timer = SleepTimer::default();
        assert_eq!(timer.saved(t0, unix), None);
        timer.pick(2, t0);
        let saved = timer.saved(t0 + secs(600), unix + 600).unwrap();
        assert_eq!(saved, "after 1800 1794001800");

        let t1 = Instant::now();
        let restored = SleepTimer::restore(&saved, t1, unix + 1000);
        assert_eq!(restored.choice(), 2);
        assert_eq!(restored.until_deadline(t1), Some(secs(800)));
        assert_eq!(restored.minutes_left(t1, None), Some(14));
        assert!(!restored.card_open());
    }

    #[test]
    fn end_of_episode_survives_a_restart() {
        let t0 = Instant::now();
        let mut timer = SleepTimer::default();
        timer.pick(5, t0);
        let saved = timer.saved(t0, 1).unwrap();
        let restored = SleepTimer::restore(&saved, t0, 99);
        assert!(restored.ends_with_episode());
        assert_eq!(restored.until_deadline(t0), None);
    }

    #[test]
    fn a_passed_or_unknown_timer_is_not_restored() {
        let t0 = Instant::now();
        let off = SleepTimer::default();
        assert_eq!(SleepTimer::restore("after 900 1000", t0, 1000), off);
        assert_eq!(SleepTimer::restore("after 420 5000", t0, 1000), off);
        assert_eq!(SleepTimer::restore("after x 5000", t0, 1000), off);
        assert_eq!(SleepTimer::restore("", t0, 1000), off);
        let mut carded = SleepTimer::default();
        carded.start_card(t0);
        assert_eq!(carded.saved(t0, 1000), None);
    }

    #[test]
    fn the_card_defaults_to_keep_watching_and_back_keeps_watching() {
        let mut timer = SleepTimer::default();
        timer.start_card(Instant::now());
        assert_eq!(timer.card_focus(), 1);
        assert_eq!(timer.card_input(Key::Enter), Some(CardChoice::KeepWatching));
        assert_eq!(timer.card_input(Key::Left), None);
        assert_eq!(timer.card_input(Key::Space), Some(CardChoice::SleepNow));
        assert_eq!(
            timer.card_input(Key::Escape),
            Some(CardChoice::KeepWatching)
        );
        assert_eq!(
            timer.card_input(Key::Backspace),
            Some(CardChoice::KeepWatching)
        );
    }
}
