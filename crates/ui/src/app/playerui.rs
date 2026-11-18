use std::time::Duration;

use mio_core::chapters::{Chapter, Skip, skip};

mod sheet;
mod sleep;
mod speed;
mod sync;
mod touch;

pub(super) use speed::speed_key;

pub(super) enum Popup {
    Speed(crate::speed::SpeedMenu),
    Sleep(crate::nav::ListNav),
}

const SLOW_SEEK: Duration = Duration::from_millis(400);
const HUD_TIME: Duration = Duration::from_millis(800);
const WATCH_EVERY: Duration = Duration::from_secs(1);
const STALL_AFTER: f64 = 2.0;
const STILLS_AROUND: u32 = 12;

fn skip_label(chapters: &[Chapter], position: f64) -> &'static str {
    match skip(chapters, position) {
        Some((_, Skip::Ending)) => "Skip ending",
        Some((_, Skip::Recap)) => "Skip recap",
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
    fn endings_get_their_own_skip_label() {
        let chapters = vec![ch("Opening", 0.0, 90.0), ch("Ending", 1300.0, 1390.0)];
        assert_eq!(skip_label(&chapters, 10.0), "Skip opening");
        assert_eq!(skip_label(&chapters, 1310.0), "Skip ending");
    }
}
