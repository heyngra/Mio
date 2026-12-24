use std::time::{Duration, Instant};

use crate::screen::Action;

const MAX_VISIBLE: usize = 3;
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Info,
    Ok,
    Warn,
    Danger,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Info => "info",
            Kind::Ok => "ok",
            Kind::Warn => "warn",
            Kind::Danger => "danger",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub kind: Kind,
    pub icon: &'static str,
    pub title: String,
    pub body: String,
    pub action: Option<(String, Action)>,
    pub dismiss: String,
    pub key: Option<&'static str>,
    pub timed: bool,
    pub lasting: Option<Duration>,
    pub logged: bool,
}

impl Toast {
    pub fn new(kind: Kind, icon: &'static str, title: impl Into<String>) -> Self {
        Self {
            kind,
            icon,
            title: title.into(),
            body: String::new(),
            action: None,
            dismiss: String::new(),
            key: None,
            timed: false,
            lasting: None,
            logged: false,
        }
    }

    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = body.into();
        self
    }

    pub fn logged(mut self) -> Self {
        self.logged = true;
        self
    }

    pub fn dismiss_label(mut self, label: impl Into<String>) -> Self {
        self.dismiss = label.into();
        self.timed = false;
        self
    }

    pub fn action(mut self, label: impl Into<String>, action: Action) -> Self {
        self.action = Some((label.into(), action));
        self.timed = true;
        self
    }

    pub fn key(mut self, key: &'static str) -> Self {
        self.key = Some(key);
        self
    }

    pub fn lasting(mut self, time: Duration) -> Self {
        self.lasting = Some(time);
        self.timed = true;
        self
    }
}

#[derive(Debug, Clone)]
pub struct Shown {
    pub id: u32,
    pub toast: Toast,
    visible_since: Option<Instant>,
}

impl Shown {
    fn timeout(&self) -> Option<Duration> {
        (self.toast.action.is_none() || self.toast.timed)
            .then_some(self.toast.lasting.unwrap_or(TIMEOUT))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Modal {
    pub kind: Kind,
    pub icon: &'static str,
    pub title: String,
    pub body: String,
    pub primary: (String, Option<Action>),
    pub secondary: Option<(String, Option<Action>)>,
    pub secondary_icon: &'static str,
    pub danger: bool,
    pub key: Option<&'static str>,
}

impl Modal {
    pub fn new(
        kind: Kind,
        icon: &'static str,
        title: impl Into<String>,
        primary: impl Into<String>,
        action: Option<Action>,
    ) -> Self {
        Self {
            kind,
            icon,
            title: title.into(),
            body: String::new(),
            primary: (primary.into(), action),
            secondary: None,
            secondary_icon: "",
            danger: false,
            key: None,
        }
    }

    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = body.into();
        self
    }

    pub fn secondary(mut self, label: impl Into<String>, action: Option<Action>) -> Self {
        self.secondary = Some((label.into(), action));
        self
    }

    pub fn secondary_icon(mut self, name: &'static str) -> Self {
        self.secondary_icon = name;
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub fn key(mut self, key: &'static str) -> Self {
        self.key = Some(key);
        self
    }
}

#[derive(Debug, Clone)]
pub struct Note {
    pub id: u32,
    pub toast: Toast,
    pub at: Instant,
}

pub fn note_age(seconds: u64) -> String {
    match seconds {
        0..=59 => "Just now".to_string(),
        60..=3599 => format!("{} min ago", seconds / 60),
        3600..=7199 => "1 hour ago".to_string(),
        _ => format!("{} hours ago", seconds / 3600),
    }
}

const MAX_NOTES: usize = 20;

#[derive(Debug, Default)]
pub struct Overlays {
    notes: Vec<Note>,
    toasts: Vec<Shown>,
    modals: Vec<Modal>,
    next_id: u32,
    pub modal_focus: usize,
}

impl Overlays {
    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    pub fn forget_note(&mut self, id: u32) {
        self.notes.retain(|n| n.id != id);
    }

    pub fn forget_notes(&mut self) {
        self.notes.clear();
    }

    fn remember(&mut self, toast: &Toast, now: Instant) {
        self.next_id += 1;
        self.notes.insert(
            0,
            Note {
                id: self.next_id,
                toast: toast.clone(),
                at: now,
            },
        );
        self.notes.truncate(MAX_NOTES);
    }

    pub fn toast(&mut self, toast: Toast, now: Instant, playing: bool) -> Option<u32> {
        if toast.logged {
            self.remember(&toast, now);
        }
        if playing && matches!(toast.kind, Kind::Info | Kind::Ok) {
            return None;
        }
        if let Some(key) = toast.key {
            self.toasts.retain(|s| s.toast.key != Some(key));
        }
        self.next_id += 1;
        let id = self.next_id;
        self.toasts.push(Shown {
            id,
            toast,
            visible_since: None,
        });
        self.stamp(now);
        Some(id)
    }

    fn stamp(&mut self, now: Instant) {
        for shown in self.toasts.iter_mut().take(MAX_VISIBLE) {
            shown.visible_since.get_or_insert(now);
        }
    }

    pub fn has_toast(&self, key: &str) -> bool {
        self.toasts.iter().any(|s| s.toast.key == Some(key))
    }

    pub fn remove_toast(&mut self, key: &str, now: Instant) -> bool {
        let before = self.toasts.len() + self.notes.len();
        self.toasts.retain(|s| s.toast.key != Some(key));
        self.notes.retain(|n| n.toast.key != Some(key));
        self.stamp(now);
        before != self.toasts.len() + self.notes.len()
    }

    pub fn visible(&self) -> impl Iterator<Item = &Shown> {
        self.toasts.iter().take(MAX_VISIBLE)
    }

    pub fn note_action(&mut self, id: u32) -> Option<Action> {
        let at = self.notes.iter().position(|n| n.id == id)?;
        self.notes.remove(at).toast.action.map(|(_, action)| action)
    }

    pub fn dismiss(&mut self, id: u32, now: Instant) -> Option<Toast> {
        let at = self.toasts.iter().position(|s| s.id == id)?;
        let shown = self.toasts.remove(at);
        self.stamp(now);
        Some(shown.toast)
    }

    pub fn expire(&mut self, now: Instant) -> bool {
        let before = self.toasts.len();
        self.toasts
            .retain(|s| match (s.visible_since, s.timeout()) {
                (Some(since), Some(timeout)) => now.duration_since(since) < timeout,
                _ => true,
            });
        self.stamp(now);
        self.toasts.len() != before
    }

    pub fn next_expiry(&self, now: Instant) -> Option<Duration> {
        self.visible()
            .filter_map(|s| {
                let (since, timeout) = (s.visible_since?, s.timeout()?);
                Some(timeout.saturating_sub(now.duration_since(since)))
            })
            .min()
    }

    pub fn push_modal(&mut self, modal: Modal) {
        if let Some(key) = modal.key
            && self.modals.iter().any(|m| m.key == Some(key))
        {
            return;
        }
        self.modals.push(modal);
        self.focus_top_modal();
    }

    pub fn replace_modal(&mut self, modal: Modal) {
        match self
            .modals
            .iter_mut()
            .find(|m| m.key.is_some() && m.key == modal.key)
        {
            Some(slot) => *slot = modal,
            None => self.push_modal(modal),
        }
    }

    fn focus_top_modal(&mut self) {
        self.modal_focus = self.safe_button();
    }

    pub fn safe_button(&self) -> usize {
        match self.modals.last() {
            Some(m) if m.danger && m.secondary.is_some() => 1,
            _ => 0,
        }
    }

    pub fn close_modal(&mut self, key: &'static str) -> bool {
        let before = self.modals.len();
        self.modals.retain(|m| m.key != Some(key));
        self.focus_top_modal();
        self.modals.len() != before
    }

    pub fn modal(&self) -> Option<&Modal> {
        self.modals.last()
    }

    pub fn has_modal(&self) -> bool {
        !self.modals.is_empty()
    }

    pub fn choose(&mut self, button: usize) -> Option<Action> {
        let modal = self.modals.pop()?;
        self.focus_top_modal();
        if button == 0 {
            modal.primary.1
        } else {
            modal.secondary.and_then(|(_, action)| action)
        }
    }

    pub fn move_focus(&mut self, delta: i32) {
        let buttons = self
            .modal()
            .map_or(0, |m| 1 + m.secondary.is_some() as usize);
        if buttons > 1 {
            self.modal_focus = if delta < 0 { 1 } else { 0 };
        }
    }

    pub fn take_action(&mut self, id: u32, now: Instant) -> Option<Action> {
        self.dismiss(id, now)?.action.map(|(_, action)| action)
    }

    pub fn action_toast(&self) -> Option<&Shown> {
        self.visible().filter(|s| s.toast.action.is_some()).last()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_modal_keeps_its_place_and_focus() {
        let mut o = Overlays::default();
        let code = |body: &str| {
            Modal::new(Kind::Info, "keyboard", "123 456", "Cancel", None)
                .body(body)
                .key("code")
        };
        o.push_modal(code("0 typed"));
        o.push_modal(Modal::new(Kind::Info, "x", "Other", "OK", None).key("other"));
        o.modal_focus = 1;
        o.replace_modal(code("3 typed"));
        assert_eq!(o.modals.len(), 2);
        assert_eq!(o.modals[0].body, "3 typed");
        assert_eq!(o.modal_focus, 1);
    }

    #[test]
    fn logged_toasts_stay_as_notes_even_during_playback() {
        let mut o = Overlays::default();
        let now = Instant::now();
        assert!(
            o.toast(
                Toast::new(Kind::Info, "tv", "Episode is out").logged(),
                now,
                true
            )
            .is_none()
        );
        o.toast(Toast::new(Kind::Info, "tag", "Passing"), now, false);
        assert_eq!(o.notes().len(), 1);
        let id = o.notes()[0].id;
        o.forget_note(id);
        assert!(o.notes().is_empty());
    }

    #[test]
    fn note_ages_read_naturally() {
        assert_eq!(note_age(5), "Just now");
        assert_eq!(note_age(180), "3 min ago");
        assert_eq!(note_age(3700), "1 hour ago");
        assert_eq!(note_age(7300), "2 hours ago");
    }

    fn info(title: &str) -> Toast {
        Toast::new(Kind::Info, "info", title)
    }

    #[test]
    fn a_question_waits_for_an_answer() {
        let t0 = Instant::now();
        let mut o = Overlays::default();
        o.toast(
            info("Move?")
                .action("Yes", Action::Back)
                .dismiss_label("No"),
            t0,
            false,
        );
        o.toast(info("Done").action("Undo", Action::Back), t0, false);
        o.expire(t0 + TIMEOUT * 4);
        assert_eq!(
            o.visible()
                .map(|s| s.toast.title.as_str())
                .collect::<Vec<_>>(),
            ["Move?"]
        );
    }

    #[test]
    fn the_newest_visible_toast_with_an_action_answers_the_shortcut() {
        let t0 = Instant::now();
        let mut o = Overlays::default();
        assert!(o.action_toast().is_none());
        o.toast(info("Saved"), t0, false);
        assert!(o.action_toast().is_none());
        let undo = o
            .toast(info("Removed").action("Undo", Action::Back), t0, false)
            .unwrap();
        o.toast(info("Passing"), t0, false);
        assert_eq!(o.action_toast().map(|s| s.id), Some(undo));
        let question = o
            .toast(
                info("Move?")
                    .action("Yes", Action::Quit)
                    .dismiss_label("No"),
                t0,
                false,
            )
            .unwrap();
        assert_eq!(o.visible().count(), 3);
        assert_eq!(o.action_toast().map(|s| s.id), Some(undo));
        assert_eq!(o.take_action(undo, t0), Some(Action::Back));
        o.expire(t0 + TIMEOUT);
        assert_eq!(o.action_toast().map(|s| s.id), Some(question));
    }

    #[test]
    fn only_three_are_visible_and_the_rest_wait() {
        let t0 = Instant::now();
        let mut o = Overlays::default();
        for i in 0..5 {
            o.toast(info(&i.to_string()), t0, false);
        }
        let titles: Vec<_> = o.visible().map(|s| s.toast.title.clone()).collect();
        assert_eq!(titles, ["0", "1", "2"]);
        assert!(o.expire(t0 + Duration::from_secs(6)));
        let titles: Vec<_> = o.visible().map(|s| s.toast.title.clone()).collect();
        assert_eq!(titles, ["3", "4"]);
        assert!(!o.expire(t0 + Duration::from_secs(7)));
        assert!(o.expire(t0 + Duration::from_secs(12)));
        assert_eq!(o.visible().count(), 0);
    }

    #[test]
    fn a_toast_with_an_action_stays_until_dismissed() {
        let t0 = Instant::now();
        let mut o = Overlays::default();
        let mut update = info("Update");
        update.action = Some(("Restart".into(), Action::Quit));
        let id = o.toast(update, t0, false).unwrap();
        assert!(!o.expire(t0 + Duration::from_secs(600)));
        assert_eq!(o.next_expiry(t0), None);
        assert_eq!(o.take_action(id, t0), Some(Action::Quit));
        assert_eq!(o.visible().count(), 0);
    }

    #[test]
    fn playback_only_lets_warnings_through() {
        let t0 = Instant::now();
        let mut o = Overlays::default();
        assert_eq!(o.toast(info("Saved"), t0, true), None);
        assert!(
            o.toast(Toast::new(Kind::Ok, "check", "Done"), t0, true)
                .is_none()
        );
        assert!(
            o.toast(Toast::new(Kind::Warn, "usb", "Not saving"), t0, true)
                .is_some()
        );
        assert!(
            o.toast(Toast::new(Kind::Danger, "x", "Failed"), t0, true)
                .is_some()
        );
    }

    #[test]
    fn a_keyed_toast_replaces_the_earlier_one() {
        let t0 = Instant::now();
        let mut o = Overlays::default();
        o.toast(info("Battery 15%").key("battery"), t0, false);
        o.toast(info("Battery 14%").key("battery"), t0, false);
        assert_eq!(o.visible().count(), 1);
        assert_eq!(o.visible().next().unwrap().toast.title, "Battery 14%");
    }

    #[test]
    fn removing_an_obsolete_action_also_removes_its_note() {
        let now = Instant::now();
        let mut o = Overlays::default();
        o.toast(info("Ready").key("update").logged(), now, false);
        o.toast(info("Battery").key("battery").logged(), now, false);
        assert!(o.remove_toast("update", now));
        assert!(!o.has_toast("update"));
        assert!(o.has_toast("battery"));
        assert_eq!(o.notes().len(), 1);
        assert_eq!(o.notes()[0].toast.title, "Battery");
    }

    #[test]
    fn next_expiry_counts_down() {
        let t0 = Instant::now();
        let mut o = Overlays::default();
        o.toast(info("a"), t0, false);
        assert_eq!(o.next_expiry(t0), Some(TIMEOUT));
        assert_eq!(
            o.next_expiry(t0 + Duration::from_secs(2)),
            Some(Duration::from_secs(3))
        );
    }

    #[test]
    fn a_destructive_dialog_starts_on_cancel_and_back_cancels() {
        let mut o = Overlays::default();
        o.push_modal(
            Modal::new(Kind::Warn, "trash-2", "Clear?", "Clear", Some(Action::Quit))
                .secondary("Cancel", None)
                .danger(),
        );
        assert_eq!(o.modal_focus, 1);
        assert_eq!(o.safe_button(), 1);
        assert_eq!(o.choose(o.safe_button()), None);
        o.push_modal(Modal::new(
            Kind::Info,
            "x",
            "Done",
            "Ok",
            Some(Action::Quit),
        ));
        assert_eq!((o.modal_focus, o.safe_button()), (0, 0));
    }

    #[test]
    fn modals_stack_and_run_the_chosen_action() {
        let mut o = Overlays::default();
        o.push_modal(
            Modal::new(
                Kind::Warn,
                "battery-low",
                "Battery low",
                "Sleep now",
                Some(Action::Quit),
            )
            .secondary("Keep watching", None)
            .key("battery"),
        );
        o.push_modal(Modal::new(Kind::Warn, "x", "again", "Ok", None).key("battery"));
        assert_eq!(o.modal().unwrap().title, "Battery low");
        o.move_focus(-1);
        assert_eq!(o.modal_focus, 1);
        assert_eq!(o.choose(1), None);
        assert!(!o.has_modal());
        o.push_modal(Modal::new(Kind::Info, "x", "t", "Ok", Some(Action::Back)));
        assert_eq!(o.choose(0), Some(Action::Back));
    }

    #[test]
    fn a_modal_can_be_closed_by_its_cause() {
        let mut o = Overlays::default();
        o.push_modal(Modal::new(Kind::Warn, "usb", "USB stick removed", "Ok", None).key("stick"));
        assert!(o.close_modal("stick"));
        assert!(!o.has_modal());
    }
}
