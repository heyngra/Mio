use mio_accounts::ListStatus;
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{App, ListFacet, SearchStatus, with_app};
use crate::input::{Input, Key};
use crate::{FacetChip, StatusFacet};

const TOP: [ListStatus; 4] = [
    ListStatus::Watching,
    ListStatus::Planning,
    ListStatus::Completed,
    ListStatus::Rewatching,
];

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<StatusFacet>();
    g.on_tapped(|i| {
        with_app(move |app| app.status_facet_tapped(i as usize));
    });
    g.on_clear(|| {
        with_app(App::status_facet_clear);
    });
    g.on_done(|| {
        with_app(App::close_status_facet);
    });
    g.on_close(|| {
        with_app(App::close_status_facet);
    });
}

fn list_rows(account: bool) -> (Vec<ListFacet>, Vec<ListFacet>) {
    if account {
        (
            TOP.into_iter().map(ListFacet::Status).collect(),
            vec![
                ListFacet::Status(ListStatus::Paused),
                ListFacet::Status(ListStatus::Dropped),
                ListFacet::NotOnList,
            ],
        )
    } else {
        (
            vec![
                ListFacet::Status(ListStatus::Watching),
                ListFacet::Status(ListStatus::Completed),
            ],
            Vec::new(),
        )
    }
}

enum Target {
    Airing(SearchStatus),
    List(ListFacet),
    Clear,
    Done,
}

impl App {
    fn facet_account(&self) -> bool {
        self.primary_list().is_some()
    }

    fn facet_targets(&self) -> Vec<Vec<Target>> {
        let (top, bottom) = list_rows(self.facet_account());
        let mut rows = vec![
            SearchStatus::ALL.into_iter().map(Target::Airing).collect(),
            top.into_iter().map(Target::List).collect::<Vec<_>>(),
        ];
        if !bottom.is_empty() {
            rows.push(bottom.into_iter().map(Target::List).collect());
        }
        rows.push(vec![Target::Clear, Target::Done]);
        rows
    }

    pub(super) fn open_status_facet(&mut self) {
        let facets = &self.search.facets;
        let rows = self.facet_targets();
        let focus = rows
            .iter()
            .flatten()
            .position(|t| match t {
                Target::Airing(s) => facets.status == Some(*s),
                Target::List(l) => facets.list == Some(*l),
                _ => false,
            })
            .unwrap_or(0);
        self.modals.status_facet = Some(focus);
        self.sync_status_facet();
    }

    pub(super) fn close_status_facet(&mut self) {
        self.modals.status_facet = None;
        self.sync_status_facet();
    }

    fn status_facet_clear(&mut self) {
        self.search.facets.status = None;
        self.search.facets.list = None;
        self.refresh_search();
        self.show_screen();
        self.sync_status_facet();
    }

    fn status_facet_tapped(&mut self, index: usize) {
        if let Some(focus) = self.modals.status_facet.as_mut() {
            *focus = index;
        }
        let rows = self.facet_targets();
        let Some(target) = rows.iter().flatten().nth(index) else {
            return;
        };
        match target {
            Target::Airing(s) => {
                let facets = &mut self.search.facets;
                facets.status = if facets.status == Some(*s) {
                    None
                } else {
                    Some(*s)
                };
            }
            Target::List(l) => {
                let facets = &mut self.search.facets;
                facets.list = if facets.list == Some(*l) {
                    None
                } else {
                    Some(*l)
                };
            }
            Target::Clear => return self.status_facet_clear(),
            Target::Done => return self.close_status_facet(),
        }
        self.refresh_search();
        self.show_screen();
        self.sync_status_facet();
    }

    pub(super) fn sync_status_facet(&self) {
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<StatusFacet>();
        let Some(focus) = self.modals.status_facet else {
            g.set_open(false);
            return;
        };
        let facets = &self.search.facets;
        let account = self.facet_account();
        let airing: Vec<FacetChip> = SearchStatus::ALL
            .into_iter()
            .map(|s| FacetChip {
                label: s.label().into(),
                dot: 0,
                on: facets.status == Some(s),
            })
            .collect();
        let chip = |l: ListFacet| FacetChip {
            label: l.label().into(),
            dot: match l {
                ListFacet::Status(s) if account => super::accountsui::badge_status(s),
                _ => 0,
            },
            on: facets.list == Some(l),
        };
        let (top, bottom) = list_rows(account);
        g.set_airing(ModelRc::new(VecModel::from(airing)));
        g.set_list_top(ModelRc::new(VecModel::from(
            top.into_iter().map(chip).collect::<Vec<_>>(),
        )));
        g.set_list_bottom(ModelRc::new(VecModel::from(
            bottom.into_iter().map(chip).collect::<Vec<_>>(),
        )));
        g.set_list_title(if account { "MY LIST" } else { "HISTORY" }.into());
        g.set_show_label(match self.search_result_count() {
            Some(1) => "Show 1 result".into(),
            Some(n) => format!("Show {n} results").into(),
            None => "Show results".into(),
        });
        g.set_focused(focus as i32);
        g.set_open(true);
    }

    pub(super) fn input_status_facet(&mut self, input: Input) -> bool {
        let Some(focus) = self.modals.status_facet else {
            return false;
        };
        let rows = self.facet_targets();
        let mut at = (0, 0);
        let mut seen = 0;
        for (r, row) in rows.iter().enumerate() {
            if focus < seen + row.len() {
                at = (r, focus - seen);
                break;
            }
            seen += row.len();
        }
        let flat = |r: usize, c: usize| {
            rows[..r].iter().map(Vec::len).sum::<usize>() + c.min(rows[r].len() - 1)
        };
        let next = match input.key {
            Key::Left => flat(at.0, at.1.saturating_sub(1)),
            Key::Right => flat(at.0, at.1 + 1),
            Key::Up => flat(at.0.saturating_sub(1), at.1),
            Key::Down => flat((at.0 + 1).min(rows.len() - 1), at.1),
            Key::Enter | Key::Space => {
                self.status_facet_tapped(focus);
                return true;
            }
            Key::Escape | Key::Backspace => {
                self.close_status_facet();
                return true;
            }
            _ => return true,
        };
        self.modals.status_facet = Some(next);
        self.sync_status_facet();
        true
    }
}
