use mio_extensions::{HostState, SourceInfo, Status};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{App, with_app};
use crate::input::{Input, Key};
use crate::{HostLine, Overlay, OverlayKind};

const REMOVE: i32 = 1;
const ALLOW: i32 = 2;

pub(super) struct HostsAsk {
    pub link: String,
    pub name: String,
    pub ids: Vec<String>,
    pub focus: i32,
    pub scroll: i32,
}

pub(super) fn needs_asking(sources: &[SourceInfo]) -> Vec<String> {
    sources
        .iter()
        .filter(|s| s.status == Status::Ready && !s.hosts_confirmed)
        .map(|s| s.id.clone())
        .collect()
}

fn lines(sources: &[SourceInfo], ids: &[String]) -> Vec<HostLine> {
    let mut out = Vec::new();
    for source in ids
        .iter()
        .filter_map(|id| sources.iter().find(|s| s.id == *id))
    {
        out.push(HostLine {
            text: source.name.as_str().into(),
            heading: true,
            local: false,
        });
        let hosts: Vec<_> = source
            .hosts
            .iter()
            .filter(|h| matches!(h.state, HostState::Proposed | HostState::Blocked))
            .collect();
        if hosts.is_empty() {
            out.push(HostLine {
                text: "No hosts".into(),
                heading: false,
                local: false,
            });
        }
        for host in hosts {
            out.push(HostLine {
                text: host.host.as_str().into(),
                heading: false,
                local: host.local,
            });
        }
    }
    out
}

impl App {
    pub(super) fn ask_hosts(&mut self, link: String, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        let name = mio_extensions::repository::name(&link);
        self.ext.ask = Some(HostsAsk {
            link,
            name,
            ids,
            focus: ALLOW,
            scroll: 0,
        });
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::AllowHosts);
        }
        self.sync_hosts_ask();
    }

    pub(super) fn sync_hosts_ask(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(ask) = &self.ext.ask else { return };
        let g = ui.global::<Overlay>();
        g.set_hosts_title("Allow hosts".into());
        g.set_hosts_sub(ask.name.as_str().into());
        g.set_hosts_lines(ModelRc::new(VecModel::from(lines(
            &self.ext.sources,
            &ask.ids,
        ))));
        g.set_hosts_scroll(ask.scroll);
        g.set_focused(ask.focus);
    }

    pub(super) fn hosts_ask_focus(&self) -> i32 {
        self.ext.ask.as_ref().map_or(-1, |a| a.focus)
    }

    pub(super) fn input_hosts_ask(&mut self, input: Input) -> bool {
        let total = self
            .ext
            .ask
            .as_ref()
            .map_or(0, |a| lines(&self.ext.sources, &a.ids).len() as i32);
        let Some(ask) = self.ext.ask.as_mut() else {
            return false;
        };
        match input.key {
            Key::Escape | Key::Backspace => {
                self.close_sheet();
                return true;
            }
            Key::Left => ask.focus = REMOVE,
            Key::Right => ask.focus = ALLOW,
            Key::Tab => ask.focus = if ask.focus == ALLOW { REMOVE } else { ALLOW },
            Key::Up => ask.scroll = (ask.scroll - 3).max(0),
            Key::Down => ask.scroll = (ask.scroll + 3).min((total - 3).max(0)),
            Key::Enter | Key::Space => {
                if ask.focus == REMOVE {
                    self.hosts_remove();
                } else {
                    self.hosts_allow();
                }
                return true;
            }
            _ => {}
        }
        self.sync_hosts_ask();
        true
    }

    fn hosts_allow(&mut self) {
        let Some(ask) = self.ext.ask.take() else {
            return;
        };
        for id in &ask.ids {
            self.ext.engine.confirm_hosts(id);
        }
        self.close_sheet();
        self.refresh_extensions();
    }

    fn hosts_remove(&mut self) {
        let Some(ask) = self.ext.ask.take() else {
            return;
        };
        self.ext.engine.remove_repository(&ask.link);
        self.close_sheet();
        self.refresh_extensions();
    }

    fn hosts_cancel(&mut self) {
        self.close_sheet();
    }

    pub(super) fn hosts_ask_closed(&mut self) {
        self.ext.ask = None;
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Overlay>();
    g.on_hosts_cancel(|| {
        with_app(App::hosts_cancel);
    });
    g.on_hosts_remove(|| {
        with_app(App::hosts_remove);
    });
    g.on_hosts_allow(|| {
        with_app(App::hosts_allow);
    });
}
