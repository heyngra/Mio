use std::time::{Duration, Instant};

use mio_core::chapters::{Chapter, Skip, skip};

mod sheet;
mod sync;
mod touch;

const SLOW_SEEK: Duration = Duration::from_millis(400);
const HUD_TIME: Duration = Duration::from_millis(800);
const WATCH_EVERY: Duration = Duration::from_secs(1);
const STALL_AFTER: f64 = 2.0;
const STILLS_AROUND: u32 = 12;

#[derive(Default)]
pub(crate) struct Rearm {
    at: Option<Instant>,
    timer: slint::Timer,
}

impl Rearm {
    pub(crate) fn stop(&mut self) {
        self.timer.stop();
        self.at = None;
    }

    pub(crate) fn arm(
        &mut self,
        wait: Duration,
        slot: fn(&mut super::App) -> &mut Rearm,
        fire: fn(&mut super::App),
    ) {
        let at = Instant::now() + wait;
        let close = Duration::from_millis(500);
        if self.at.is_some_and(|old| {
            at.saturating_duration_since(old) < close && old.saturating_duration_since(at) < close
        }) {
            return;
        }
        self.at = Some(at);
        self.timer
            .start(slint::TimerMode::SingleShot, wait, move || {
                super::with_app(move |app| {
                    slot(app).at = None;
                    fire(app);
                });
            });
    }
}

pub fn chapter_at(chapters: &[Chapter], position: f64) -> Option<&Chapter> {
    chapters
        .iter()
        .find(|c| position >= c.start && position < c.end)
        .or_else(|| chapters.last().filter(|c| position >= c.start))
}

pub fn segments(chapters: &[Chapter], duration: f64) -> Vec<(f32, f32)> {
    if duration <= 0.0 || chapters.is_empty() {
        return vec![(0.0, 1.0)];
    }
    let mut out: Vec<(f32, f32)> = chapters
        .iter()
        .map(|c| {
            (
                (c.start / duration).clamp(0.0, 1.0) as f32,
                (c.end / duration).clamp(0.0, 1.0) as f32,
            )
        })
        .filter(|(a, b)| b > a)
        .collect();
    if let Some(first) = out.first_mut() {
        first.0 = 0.0;
    }
    if let Some(last) = out.last_mut() {
        last.1 = 1.0;
    }
    if out.is_empty() {
        out.push((0.0, 1.0));
    }
    out
}

fn skip_label(chapters: &[Chapter], position: f64) -> &'static str {
    match skip(chapters, position) {
        Some((_, Skip::Ending)) => "Skip ending",
        _ => "Skip opening",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(title: &str, start: f64, end: f64) -> Chapter {
        Chapter {
            title: title.into(),
            start,
            end,
        }
    }

    #[test]
    fn segments_cover_the_whole_bar() {
        let chapters = vec![ch("Opening", 10.0, 100.0), ch("Part A", 100.0, 900.0)];
        let segs = segments(&chapters, 1000.0);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].0, 0.0);
        assert_eq!(segs[1].1, 1.0);
    }

    #[test]
    fn no_chapters_is_one_segment() {
        assert_eq!(segments(&[], 1000.0), vec![(0.0, 1.0)]);
        assert_eq!(segments(&[ch("a", 0.0, 1.0)], 0.0), vec![(0.0, 1.0)]);
    }

    #[test]
    fn the_chapter_at_a_position() {
        let chapters = vec![ch("A", 0.0, 10.0), ch("B", 10.0, 20.0)];
        assert_eq!(chapter_at(&chapters, 5.0).unwrap().title, "A");
        assert_eq!(chapter_at(&chapters, 10.0).unwrap().title, "B");
        assert_eq!(chapter_at(&chapters, 25.0).unwrap().title, "B");
        assert!(chapter_at(&[], 1.0).is_none());
    }

    #[test]
    fn endings_get_their_own_skip_label() {
        let chapters = vec![ch("Opening", 0.0, 90.0), ch("Ending", 1300.0, 1390.0)];
        assert_eq!(skip_label(&chapters, 10.0), "Skip opening");
        assert_eq!(skip_label(&chapters, 1310.0), "Skip ending");
    }
}
