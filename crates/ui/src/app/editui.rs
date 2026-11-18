use mio_accounts::{Change, Entry, ListStatus, Provider};
use mio_anilist::ArtKind;
use slint::{ComponentHandle, ModelRc, VecModel};

use super::listui::ListTarget;
use super::listwrite::today;
use super::{App, with_app};
use crate::input::{Input, Key, TextField};
use crate::{EditSheet, EditTab};

#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct Draft {
    status: Option<ListStatus>,
    progress: u32,
    score: f64,
    repeat: u32,
    started: Option<String>,
    finished: Option<String>,
    notes: String,
    private: bool,
}

impl Draft {
    fn from(entry: Option<&Entry>) -> Draft {
        entry.map_or_else(Draft::default, |e| Draft {
            status: Some(e.status),
            progress: e.progress,
            score: e.score_raw,
            repeat: e.repeat,
            started: e.started.clone(),
            finished: e.finished.clone(),
            notes: e.notes.clone(),
            private: e.private,
        })
    }

    fn mirror(&mut self, from: &Draft) {
        self.status = from.status;
        self.progress = from.progress;
        self.repeat = from.repeat;
        self.started.clone_from(&from.started);
        self.finished.clone_from(&from.finished);
    }
}

pub(super) fn diff(base: Option<&Entry>, draft: &Draft) -> Change {
    let Some(status) = draft.status else {
        return Change::default();
    };
    let old = Draft::from(base);
    let fresh = base.is_none();
    let mut change = Change::default();
    if fresh || old.status != Some(status) {
        change.status = Some(status);
    }
    if draft.progress != old.progress {
        change.progress = Some(draft.progress);
    }
    if draft.score != old.score {
        change.score = Some(draft.score);
    }
    if draft.repeat != old.repeat {
        change.repeat = Some(draft.repeat);
    }
    if draft.started != old.started {
        change.started = Some(draft.started.clone().unwrap_or_default());
    }
    if draft.finished != old.finished {
        change.finished = Some(draft.finished.clone().unwrap_or_default());
    }
    if draft.notes != old.notes {
        change.notes = Some(draft.notes.clone());
    }
    if draft.private != old.private {
        change.private = Some(draft.private);
    }
    change
}

pub(super) fn score_kind(provider: Provider, format: Option<&str>) -> i32 {
    if provider == Provider::Mal {
        return 2;
    }
    match format {
        Some("POINT_100") => 0,
        Some("POINT_10_DECIMAL") => 1,
        Some("POINT_5") => 3,
        Some("POINT_3") => 4,
        _ => 2,
    }
}

fn score_step(kind: i32, score: f64, delta: i32) -> f64 {
    let (step, max) = match kind {
        0 => (5.0, 100.0),
        1 => (0.5, 10.0),
        3 => (1.0, 5.0),
        4 => (1.0, 3.0),
        _ => (1.0, 10.0),
    };
    (score + step * f64::from(delta)).clamp(0.0, max)
}

fn score_text(kind: i32, score: f64) -> String {
    if score <= 0.0 {
        return "0".into();
    }
    match kind {
        1 => format!("{score:.1}"),
        _ => format!("{score:.0}"),
    }
}

pub(super) fn date_text(date: Option<&str>) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let Some(date) = date.filter(|d| !d.is_empty()) else {
        return String::new();
    };
    let mut parts = date.split('-').map(|p| p.parse::<usize>().ok());
    let (year, month, day) = (
        parts.next().flatten(),
        parts.next().flatten(),
        parts.next().flatten(),
    );
    let month = month.and_then(|m| MONTHS.get(m.wrapping_sub(1)));
    match (year, month, day) {
        (Some(y), Some(m), Some(d)) => format!("{m} {d}, {y}"),
        (Some(y), Some(m), None) => format!("{m} {y}"),
        (Some(y), _, _) => y.to_string(),
        _ => date.to_string(),
    }
}

const STATUS: usize = 0;
const PROGRESS: usize = 1;
const SCORE: usize = 2;
const REPEAT: usize = 3;
const STARTED: usize = 4;
const FINISHED: usize = 5;
const NOTES: usize = 6;
const PRIVATE: usize = 7;
const SAME: usize = 8;
const REMOVE: usize = 9;
const CANCEL: usize = 10;
const SAVE: usize = 11;

pub(super) struct EditState {
    target: ListTarget,
    tabs: Vec<Provider>,
    tab: usize,
    base: Vec<Option<Entry>>,
    drafts: Vec<Draft>,
    same: bool,
    focus: Option<usize>,
    osk: bool,
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<EditSheet>();
    g.on_tab_picked(|i| {
        with_app(move |a| a.edit_tab(i as usize));
    });
    g.on_status_clicked(|| {
        with_app(move |a| a.edit_activate(STATUS));
    });
    g.on_progress_step(|d| {
        with_app(move |a| a.edit_step(PROGRESS, d));
    });
    g.on_score_step(|d| {
        with_app(move |a| a.edit_step(SCORE, d));
    });
    g.on_repeat_step(|d| {
        with_app(move |a| a.edit_step(REPEAT, d));
    });
    g.on_score_set(|v| {
        with_app(move |a| a.edit_draft(|d, _| d.score = f64::from(v)));
    });
    g.on_started_clicked(|| {
        with_app(move |a| a.edit_activate(STARTED));
    });
    g.on_finished_clicked(|| {
        with_app(move |a| a.edit_activate(FINISHED));
    });
    g.on_notes_clicked(|| {
        with_app(move |a| a.edit_osk(true));
    });
    g.on_osk_typed(|text| {
        with_app(move |a| a.edit_osk_typed(text.as_str()));
    });
    g.on_osk_close(|| {
        with_app(move |a| a.edit_osk(false));
    });
    g.on_private_toggled(|| {
        with_app(move |a| a.edit_activate(PRIVATE));
    });
    g.on_same_toggled(|| {
        with_app(move |a| a.edit_activate(SAME));
    });
    g.on_remove(|| {
        with_app(move |a| a.edit_activate(REMOVE));
    });
    g.on_cancel(|| {
        with_app(App::close_edit);
    });
    g.on_save(|| {
        with_app(App::edit_save);
    });
}

impl App {
    pub(super) fn open_edit(&mut self, target: ListTarget) {
        let tabs = self.accounts_for(target.show);
        if tabs.is_empty() {
            return;
        }
        let primary = self.accounts.list.primary;
        let tab = tabs.iter().position(|p| Some(*p) == primary).unwrap_or(0);
        let base: Vec<Option<Entry>> = tabs
            .iter()
            .map(|p| {
                self.accounts
                    .lists
                    .get(p)
                    .and_then(|l| l.get(target.show))
                    .cloned()
            })
            .collect();
        let drafts = base.iter().map(|e| Draft::from(e.as_ref())).collect();
        let same = tabs.len() > 1 && {
            let shared: Vec<Draft> = base
                .iter()
                .map(|e| {
                    let mut d = Draft::default();
                    d.mirror(&Draft::from(e.as_ref()));
                    d
                })
                .collect();
            shared.windows(2).all(|w| w[0] == w[1])
        };
        self.accounts.edit = Some(EditState {
            target,
            tabs,
            tab,
            base,
            drafts,
            same,
            focus: None,
            osk: false,
        });
        self.sync_edit();
    }

    pub(super) fn close_edit(&mut self) {
        self.accounts.edit = None;
        self.sync_edit();
    }

    fn edit_score_kind(&self, provider: Provider) -> i32 {
        let format = self
            .accounts
            .list
            .get(provider)
            .and_then(|a| a.profile.score_format.clone());
        score_kind(provider, format.as_deref())
    }

    fn edit_focusable(&self) -> Vec<usize> {
        let Some(edit) = &self.accounts.edit else {
            return Vec::new();
        };
        let provider = edit.tabs[edit.tab];
        let mut order = vec![STATUS, PROGRESS, SCORE, REPEAT, STARTED, FINISHED, NOTES];
        if provider == Provider::Anilist {
            order.push(PRIVATE);
        }
        if edit.tabs.len() > 1 {
            order.push(SAME);
        }
        if edit.base[edit.tab].is_some() {
            order.push(REMOVE);
        }
        order.extend([CANCEL, SAVE]);
        order
    }

    pub(super) fn sync_edit(&self) {
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<EditSheet>();
        let Some(edit) = &self.accounts.edit else {
            g.set_open(false);
            return;
        };
        let provider = edit.tabs[edit.tab];
        let draft = &edit.drafts[edit.tab];
        let show = self.meta.data.by_id(edit.target.show);
        let entry = edit.base.iter().flatten().next();
        let title = show
            .map(|s| s.title().to_string())
            .or_else(|| entry.map(super::listhome::list_title))
            .unwrap_or_default();
        let cover = show
            .map(|s| s.cover.clone())
            .filter(|c| !c.is_empty())
            .or_else(|| entry.map(|e| e.cover.clone()))
            .unwrap_or_default();
        let meta = entry
            .map(|e| super::accountsui::list_meta(e).replace(" eps", " episodes"))
            .unwrap_or_else(|| match edit.target.episodes {
                Some(n) => format!("{n} episodes"),
                None => String::new(),
            });
        let tabs: Vec<EditTab> = edit
            .tabs
            .iter()
            .map(|p| {
                let (logo, mark) = super::accountsui::tracker(*p);
                EditTab {
                    name: p.name().into(),
                    logo,
                    mark: mark.into(),
                }
            })
            .collect();
        let kind = self.edit_score_kind(provider);
        g.set_title(title.into());
        g.set_meta(meta.into());
        g.set_cover(if cover.is_empty() {
            slint::Image::default()
        } else {
            self.meta.data.image(&cover, ArtKind::Cover)
        });
        g.set_tabs(ModelRc::new(VecModel::from(tabs)));
        g.set_tab(edit.tab as i32);
        g.set_status(draft.status.map_or(0, super::accountsui::badge_status));
        g.set_status_label(draft.status.map_or("", ListStatus::label).into());
        let total = edit.target.episodes.or(entry.and_then(|e| e.episodes));
        g.set_progress(
            match total {
                Some(n) => format!("{} / {n}", draft.progress),
                None => draft.progress.to_string(),
            }
            .into(),
        );
        g.set_score_kind(kind);
        g.set_score(draft.score as f32);
        g.set_score_label(score_text(kind, draft.score).into());
        g.set_repeat(draft.repeat.to_string().into());
        g.set_started(date_text(draft.started.as_deref()).into());
        g.set_finished(date_text(draft.finished.as_deref()).into());
        g.set_notes(draft.notes.as_str().into());
        g.set_osk(edit.osk);
        g.set_private(draft.private);
        g.set_private_shown(provider == Provider::Anilist);
        g.set_same(edit.same);
        g.set_removable(edit.base[edit.tab].is_some());
        g.set_focused(edit.focus.map_or(-1, |f| f as i32));
        g.set_open(true);
    }

    fn edit_tab(&mut self, tab: usize) {
        if let Some(edit) = self.accounts.edit.as_mut()
            && tab < edit.tabs.len()
        {
            edit.tab = tab;
        }
        self.sync_edit();
    }

    fn edit_draft(&mut self, f: impl FnOnce(&mut Draft, Option<u32>)) {
        let Some(edit) = self.accounts.edit.as_mut() else {
            return;
        };
        let total = edit
            .target
            .episodes
            .or(edit.base.iter().flatten().find_map(|e| e.episodes));
        f(&mut edit.drafts[edit.tab], total);
        if edit.same {
            let current = edit.drafts[edit.tab].clone();
            for (i, d) in edit.drafts.iter_mut().enumerate() {
                if i != edit.tab {
                    d.mirror(&current);
                }
            }
        }
        self.sync_edit();
    }

    fn edit_osk(&mut self, on: bool) {
        if let Some(edit) = self.accounts.edit.as_mut() {
            edit.osk = on;
            if on {
                edit.focus = Some(NOTES);
            }
        }
        self.sync_edit();
    }

    fn edit_type(&mut self, key: Key) {
        let Some(edit) = self.accounts.edit.as_mut() else {
            return;
        };
        edit.focus = Some(NOTES);
        super::field::typed(&mut edit.drafts[edit.tab].notes, key);
        self.sync_edit();
    }

    fn edit_osk_typed(&mut self, text: &str) {
        if self.ignore_input || self.accounts.edit.is_none() {
            return;
        }
        let Some(input) = crate::input::parse(text, false) else {
            return;
        };
        match input.key {
            Key::Enter => self.edit_osk(false),
            Key::Escape => {}
            key => self.edit_type(key),
        }
    }

    fn edit_step(&mut self, field: usize, delta: i32) {
        let Some(edit) = &self.accounts.edit else {
            return;
        };
        let kind = self.edit_score_kind(edit.tabs[edit.tab]);
        self.edit_draft(|d, total| match field {
            PROGRESS => {
                let next = d.progress.saturating_add_signed(delta);
                d.progress = total.filter(|n| *n > 0).map_or(next, |n| next.min(n));
                if d.status.is_none() && d.progress > 0 {
                    d.status = Some(ListStatus::Watching);
                }
            }
            SCORE => d.score = score_step(kind, d.score, delta),
            REPEAT => d.repeat = d.repeat.saturating_add_signed(delta),
            _ => {}
        });
    }

    fn edit_activate(&mut self, field: usize) {
        let Some(edit) = &self.accounts.edit else {
            return;
        };
        let target = edit.target;
        match field {
            STATUS => self.open_status_picker(target),
            STARTED | FINISHED => {
                let day = today();
                self.edit_draft(|d, _| {
                    let slot = if field == STARTED {
                        &mut d.started
                    } else {
                        &mut d.finished
                    };
                    *slot = if slot.is_some() { None } else { Some(day) };
                });
            }
            PRIVATE => self.edit_draft(|d, _| d.private = !d.private),
            SAME => {
                if let Some(edit) = self.accounts.edit.as_mut() {
                    edit.same = !edit.same;
                }
                self.edit_draft(|_, _| {});
            }
            REMOVE => {
                let Some(edit) = self.accounts.edit.take() else {
                    return;
                };
                for (i, provider) in edit.tabs.iter().enumerate() {
                    if (edit.same || i == edit.tab) && edit.base[i].is_some() {
                        self.list_remove(*provider, target.show, target.mal);
                    }
                }
                self.sync_edit();
            }
            CANCEL => self.close_edit(),
            SAVE => self.edit_save(),
            _ => {}
        }
    }

    pub(super) fn edit_status(&self) -> Option<ListStatus> {
        self.accounts
            .edit
            .as_ref()
            .and_then(|e| e.drafts[e.tab].status)
    }

    pub(super) fn edit_status_picked(&mut self, status: ListStatus) {
        let day = today();
        self.edit_draft(|d, total| {
            d.status = Some(status);
            match status {
                ListStatus::Completed => {
                    if let Some(n) = total.filter(|n| *n > 0) {
                        d.progress = n;
                    }
                    d.finished.get_or_insert_with(|| day.clone());
                    d.started.get_or_insert(day);
                }
                ListStatus::Watching | ListStatus::Rewatching => {
                    if status == ListStatus::Rewatching {
                        d.progress = 0;
                    }
                    d.started.get_or_insert(day);
                }
                _ => {}
            }
        });
    }

    fn edit_save(&mut self) {
        let Some(edit) = self.accounts.edit.take() else {
            return;
        };
        self.sync_edit();
        for (i, provider) in edit.tabs.iter().enumerate() {
            let change = diff(edit.base[i].as_ref(), &edit.drafts[i]);
            if !change.is_empty() {
                self.list_edit(*provider, edit.target.show, edit.target.mal, change);
            }
        }
    }

    pub(super) fn input_edit(&mut self, input: Input) -> bool {
        let Some(edit) = &self.accounts.edit else {
            return false;
        };
        let order = self.edit_focusable();
        let at = edit.focus.and_then(|f| order.iter().position(|x| *x == f));
        let field = at.map(|i| order[i]);
        let tab = edit.tab;
        let tabs = edit.tabs.len();
        let osk = edit.osk;
        match input.key {
            Key::Escape | Key::Enter if osk => self.edit_osk(false),
            key @ (Key::Char(_) | Key::Space | Key::Backspace) if field == Some(NOTES) => {
                self.edit_type(key)
            }
            Key::Escape | Key::Backspace => self.close_edit(),
            Key::Down => self.edit_focus(order[at.map_or(0, |i| (i + 1) % order.len())]),
            Key::Up => self.edit_focus(
                order[at.map_or(order.len() - 1, |i| (i + order.len() - 1) % order.len())],
            ),
            Key::Left | Key::Right => {
                let delta = if input.key == Key::Left { -1 } else { 1 };
                match field {
                    Some(f @ (PROGRESS | SCORE | REPEAT)) => self.edit_step(f, delta),
                    _ if tabs > 1 => self.edit_tab(if delta < 0 {
                        (tab + tabs - 1) % tabs
                    } else {
                        (tab + 1) % tabs
                    }),
                    _ => {}
                }
            }
            Key::Enter | Key::Space => match field {
                Some(
                    f @ (STATUS | STARTED | FINISHED | PRIVATE | SAME | REMOVE | CANCEL | SAVE),
                ) => self.edit_activate(f),
                None => self.edit_focus(STATUS),
                _ => {}
            },
            _ => {}
        }
        true
    }

    pub(super) fn edit_field(&self) -> Option<TextField<'_>> {
        let edit = self.accounts.edit.as_ref()?;
        (edit.focus == Some(NOTES)).then(|| TextField::plain(&edit.drafts[edit.tab].notes))
    }

    fn edit_focus(&mut self, field: usize) {
        if let Some(edit) = self.accounts.edit.as_mut() {
            edit.focus = Some(field);
        }
        self.sync_edit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> Entry {
        Entry {
            media: 1,
            mal: None,
            status: ListStatus::Watching,
            progress: 4,
            episodes: Some(12),
            score_raw: 7.0,
            repeat: 0,
            started: Some("2026-10-01".into()),
            finished: None,
            notes: String::new(),
            private: false,
            hidden: false,
            adult: false,
            updated_at: 0,
            created_at: None,
            title: String::new(),
            title_english: String::new(),
            title_native: String::new(),
            cover: String::new(),
            format: None,
        }
    }

    #[test]
    fn diff_sends_only_what_changed_and_clears_dates() {
        let base = entry();
        let mut draft = Draft::from(Some(&base));
        assert!(diff(Some(&base), &draft).is_empty());
        draft.progress = 5;
        draft.started = None;
        let change = diff(Some(&base), &draft);
        assert_eq!(
            change,
            Change {
                progress: Some(5),
                started: Some(String::new()),
                ..Change::default()
            }
        );
        let mut fresh = Draft {
            status: Some(ListStatus::Planning),
            ..Draft::default()
        };
        assert_eq!(diff(None, &fresh).status, Some(ListStatus::Planning));
        fresh.status = None;
        assert!(diff(None, &fresh).is_empty());
    }

    #[test]
    fn scores_step_within_each_format() {
        assert_eq!(score_step(0, 98.0, 1), 100.0);
        assert_eq!(score_step(1, 7.5, 1), 8.0);
        assert_eq!(score_step(3, 0.0, -1), 0.0);
        assert_eq!(score_step(4, 3.0, 1), 3.0);
        assert_eq!(score_kind(Provider::Mal, Some("POINT_100")), 2);
        assert_eq!(date_text(Some("2026-11-08")), "Nov 8, 2026");
        assert_eq!(date_text(Some("2024-03")), "Mar 2024");
    }
}
