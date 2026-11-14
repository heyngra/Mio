use std::time::{Duration, Instant};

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
