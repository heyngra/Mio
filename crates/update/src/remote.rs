use std::sync::{Arc, Mutex};

use crate::Manifest;

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Idle,
    Waiting,
    Declined,
    Expired,
    Installing(u8),
    Failed(String),
    Restarting,
    Trial,
    Kept,
}

impl State {
    pub fn busy(&self) -> bool {
        matches!(
            self,
            State::Waiting | State::Installing(_) | State::Restarting
        )
    }

    pub fn json(&self) -> String {
        let (name, percent, error) = match self {
            State::Idle => ("idle", 0, ""),
            State::Waiting => ("waiting", 0, ""),
            State::Declined => ("declined", 0, ""),
            State::Expired => ("expired", 0, ""),
            State::Installing(p) => ("installing", *p, ""),
            State::Failed(e) => ("failed", 0, e.as_str()),
            State::Restarting => ("restarting", 100, ""),
            State::Trial => ("trial", 0, ""),
            State::Kept => ("kept", 0, ""),
        };
        serde_json::json!({ "state": name, "percent": percent, "error": error }).to_string()
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub url: String,
    pub code: String,
    pub from: String,
    pub pin: String,
    pub manifest: Manifest,
}

#[derive(Clone)]
pub struct Status(Arc<Mutex<State>>);

impl Default for Status {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(State::Idle)))
    }
}

impl Status {
    pub fn set(&self, state: State) {
        *self.0.lock().unwrap() = state;
    }

    pub fn get(&self) -> State {
        self.0.lock().unwrap().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_report_as_json_and_know_when_busy() {
        assert_eq!(
            State::Installing(40).json(),
            r#"{"error":"","percent":40,"state":"installing"}"#
        );
        assert!(State::Failed("no room".into()).json().contains("no room"));
        assert!(State::Waiting.busy());
        assert!(!State::Declined.busy());
        let s = Status::default();
        s.set(State::Restarting);
        assert_eq!(s.get(), State::Restarting);
    }
}
