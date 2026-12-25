use mio_system::partitions::{self, LABEL_MAX, Map, Role};
use mio_system::stick::Stick;
use mio_ui_state::partitions::{
    Change, Field, Look, PartAction, PartForm, PartitionsView, part_name, size_text, view,
};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{App, post, with_app};
use crate::input::{self, Input, Key, TextField};
use crate::overlays::{Kind, Modal, Toast};
use crate::screen::{Action, Screen};
use crate::{Overlay, OverlayKind, PartButtonData, PartLook, PartRowData, Settings};

#[derive(Default)]
pub(super) struct PartitionsUi {
    map: Option<Map>,
    used: Option<u64>,
    form: Option<PartForm>,
    busy: Option<String>,
    load: u64,
}

struct Done {
    result: Result<(), String>,
    detached: bool,
}

pub(super) fn allowed() -> bool {
    cfg!(target_os = "linux")
        && !mio_system::stick::is_ventoy()
        && !mio_system::stick::running_from_stick()
}

fn same_stick(stick: &Stick) -> bool {
    stick.is_present()
        && Stick::find(&stick.mount).is_some_and(|found| found.partition == stick.partition)
}

impl App {
    pub(super) fn partitions_busy(&self) -> bool {
        self.partitions.busy.is_some()
    }

    pub(super) fn partitions_view(&self) -> Option<PartitionsView> {
        self.settings.partitions.then(|| {
            self.partitions.map.as_ref().map_or(
                PartitionsView {
                    loading: true,
                    ..PartitionsView::default()
                },
                |map| view(map, self.partitions.used),
            )
        })
    }

    pub(super) fn sync_partitions(&self, page: &crate::settings::Page) {
        let Some(ui) = self.ui() else { return };
        let settings = ui.global::<Settings>();
        let view = self.partitions_view();
        settings.set_partitions(view.is_some());
        let Some(view) = view else { return };
        settings.set_partitions_loading(view.loading);
        settings.set_partitions_stick(view.stick.as_str().into());
        let rows: Vec<PartRowData> = view
            .rows
            .iter()
            .zip(&page.part_ids)
            .map(|(row, ids)| {
                let buttons: Vec<PartButtonData> = row
                    .buttons
                    .iter()
                    .zip(ids)
                    .map(|(button, id)| PartButtonData {
                        id: *id as i32,
                        text: button.text().into(),
                        danger: matches!(button, PartAction::Delete(_)),
                    })
                    .collect();
                PartRowData {
                    look: match row.look {
                        Look::System => PartLook::System,
                        Look::Data => PartLook::Data,
                        Look::Files => PartLook::Files,
                        Look::Anime => PartLook::Anime,
                        Look::Free => PartLook::Free,
                    },
                    title: row.title.as_str().into(),
                    sub: row.sub.as_str().into(),
                    size: row.size.as_str().into(),
                    weight: row.sectors as f32 / partitions::MIB as f32,
                    buttons: ModelRc::new(VecModel::from(buttons)),
                }
            })
            .collect();
        settings.set_partition_rows(ModelRc::new(VecModel::from(rows)));
    }

    pub(super) fn open_partitions(&mut self) {
        if !allowed() || !self.data.on_stick() || self.ejecting {
            return;
        }
        self.overlays.push_modal(
            Modal::new(
                Kind::Warn,
                "triangle-alert",
                "Change partitions on this stick?",
                "Continue",
                Some(Action::ShowPartitions),
            )
            .body(
                "Files on it can be lost if the power goes out or the stick is unplugged during a change.",
            )
            .secondary("Cancel", None)
            .danger()
            .key("partitions"),
        );
        self.sync_overlays();
    }

    pub(super) fn show_partitions(&mut self) {
        if self.screen != Screen::Settings || !self.data.on_stick() {
            return;
        }
        self.partitions.map = None;
        self.settings.open_partitions();
        self.settings.in_page = true;
        self.load_partitions();
        self.show_screen();
    }

    pub(super) fn close_partitions(&mut self) -> bool {
        let closed = self.settings.close_partitions();
        if closed {
            self.partitions.map = None;
        }
        closed
    }

    fn load_partitions(&mut self) {
        self.partitions.load += 1;
        let load = self.partitions.load;
        let mount = self.stick.as_ref().map(|s| s.mount.clone());
        std::thread::spawn(move || {
            let map = partitions::inspect();
            let used = mount
                .as_deref()
                .and_then(mio_system::machine::space)
                .map(|s| s.used);
            post(move |app| {
                if app.partitions.load != load || !app.settings.partitions {
                    return;
                }
                match map {
                    Ok(map) => {
                        app.partitions.map = Some(map);
                        app.partitions.used = used;
                    }
                    Err(e) => {
                        app.close_partitions();
                        app.partition_failed("Couldn't read the stick", &format!("{e:#}"));
                    }
                }
                app.show_screen();
            });
        });
    }

    fn partition_failed(&mut self, title: &str, why: &str) {
        eprintln!("mio: {title}: {why}");
        let mut body: String = why.to_owned();
        if let Some(first) = body.get(..1).map(str::to_uppercase) {
            body.replace_range(..1, &first);
        }
        self.push_toast(Toast::new(Kind::Danger, "triangle-alert", title).body(body));
    }

    pub(super) fn partition_action(&mut self, action: PartAction) {
        let Some(map) = &self.partitions.map else {
            return;
        };
        if self.partitions_busy() || !self.settings.partitions {
            return;
        }
        let part = |index: usize| map.parts.get(index);
        let form = match action {
            PartAction::Create(index) => map.free.get(index).map(PartForm::create),
            PartAction::Resize(index) => part(index).and_then(PartForm::resize_data),
            PartAction::Rename(index) => part(index).map(PartForm::rename),
            PartAction::Shrink(index) => {
                if let Some(part) = part(index).cloned() {
                    self.partition_limits(part);
                }
                return;
            }
            PartAction::Delete(index) => {
                let Some(part) = part(index).filter(|p| p.role == Role::MioMedia) else {
                    return;
                };
                let modal = Modal::new(
                    Kind::Danger,
                    "trash-2",
                    format!("Delete {}?", part_name(part)),
                    "Delete",
                    Some(Action::DeletePartition(part.partuuid.clone())),
                )
                .body("All files on it will be erased.")
                .secondary("Cancel", None)
                .danger()
                .key("partition-delete");
                self.overlays.push_modal(modal);
                self.sync_overlays();
                return;
            }
        };
        if let Some(form) = form {
            self.open_partition_form(form);
        }
    }

    fn open_partition_form(&mut self, form: PartForm) {
        self.partitions.form = Some(form);
        self.show_partition_sheet();
    }

    fn show_partition_sheet(&mut self) {
        if let Some(ui) = self.ui() {
            ui.global::<Overlay>().set_open(OverlayKind::Partition);
        }
        self.sync_partition_form();
    }

    fn partition_limits(&mut self, part: partitions::Part) {
        let uuid = part.partuuid.clone();
        self.partition_work(
            format!("Checking {}", part_name(&part)),
            false,
            move || partitions::shrink_limits(&uuid),
            move |app, limits| {
                if limits.max < limits.min + partitions::MIB {
                    app.partition_failed(
                        &format!("Couldn't shrink {}", part_name(&part)),
                        "It has no space that can be freed",
                    );
                } else {
                    app.open_partition_form(PartForm::shrink(&part, limits));
                }
            },
        );
    }

    pub(super) fn delete_partition(&mut self, partuuid: String) {
        let Some(part) = self
            .partitions
            .map
            .as_ref()
            .and_then(|map| map.parts.iter().find(|p| p.partuuid == partuuid))
        else {
            return;
        };
        self.partition_work(
            format!("Deleting {}", part_name(part)),
            false,
            move || partitions::delete_media(&partuuid),
            |_, ()| {},
        );
    }

    fn submit_partition(&mut self) {
        let Some(form) = self.partitions.form.clone().filter(PartForm::ready) else {
            return;
        };
        let sectors = form.sectors().unwrap_or(0);
        let label = form.label().unwrap_or_default();
        let what = form
            .title
            .split_once(' ')
            .map_or(form.title.as_str(), |(_, what)| what)
            .to_owned();
        match form.change {
            Change::Create { first } => self.partition_work(
                format!("Creating {label}"),
                false,
                move || partitions::create_media(first, sectors, &label),
                |_, ()| {},
            ),
            Change::Rename { partuuid, .. } => self.partition_work(
                format!("Renaming {what}"),
                false,
                move || partitions::rename_media(&partuuid, &label),
                |_, ()| {},
            ),
            Change::Shrink { partuuid, .. } => self.partition_work(
                format!("Shrinking {what}"),
                false,
                move || partitions::shrink_external(&partuuid, sectors),
                |_, ()| {},
            ),
            Change::ResizeData { now } => self.partition_work(
                "Resizing saved data".into(),
                sectors < now,
                move || partitions::resize_data(sectors).map(drop),
                |_, ()| {},
            ),
        }
    }

    fn partition_work<T: Send + 'static>(
        &mut self,
        title: String,
        detach: bool,
        work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
        done: impl FnOnce(&mut App, T) + Send + 'static,
    ) {
        let Some(stick) = self.stick.clone() else {
            return;
        };
        if self.partitions_busy() || self.ejecting || !self.data.on_stick() {
            return;
        }
        self.partitions.form = None;
        self.partitions.busy = Some(title);
        self.ejecting = true;
        self.show_partition_sheet();
        let store = self.store.clone();
        std::thread::spawn(move || {
            let ready = if detach {
                store.flush_and_detach()
            } else {
                Ok(())
            };
            let result = ready.and_then(|()| work());
            let mut lost = false;
            if detach {
                if same_stick(&stick) {
                    store.reattach();
                } else {
                    lost = true;
                }
            }
            post(move |app| {
                let (value, result) = match result {
                    Ok(value) => (Some(value), Ok(())),
                    Err(e) => (None, Err(format!("{e:#}"))),
                };
                app.partition_done(Done {
                    result,
                    detached: lost,
                });
                if let Some(value) = value {
                    done(app, value);
                }
            });
        });
    }

    fn partition_done(&mut self, done: Done) {
        let title = self.partitions.busy.take().unwrap_or_default();
        self.ejecting = false;
        self.close_sheet();
        if done.detached || self.stick.as_ref().is_some_and(|s| !s.is_present()) {
            self.stick_removed();
        }
        self.store_detached();
        if let Err(why) = done.result {
            let verb = [
                ("Checking", "check"),
                ("Creating", "create"),
                ("Renaming", "rename"),
                ("Shrinking", "shrink"),
                ("Deleting", "delete"),
                ("Resizing", "resize"),
            ];
            let (doing, what) = title.split_once(' ').unwrap_or((&title, ""));
            let verb = verb
                .iter()
                .find(|(ing, _)| *ing == doing)
                .map_or("change", |v| v.1);
            self.partition_failed(&format!("Couldn't {verb} {what}"), &why);
        }
        self.system_info.0 = None;
        if self.settings.partitions {
            self.load_partitions();
        }
        self.handle(Action::RefreshDrives);
        self.sync_status();
        self.show_screen();
    }

    pub(super) fn partition_form_closed(&mut self) {
        self.partitions.form = None;
    }

    pub(super) fn cancel_partition_form(&mut self) {
        if !self.partitions_busy() {
            self.close_sheet();
        }
    }

    pub(super) fn sync_partition_form(&self) {
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<Overlay>();
        g.set_part_busy(self.partitions.busy.is_some());
        if let Some(title) = &self.partitions.busy {
            g.set_part_title(title.as_str().into());
            g.set_part_osk(false);
            return;
        }
        let Some(form) = &self.partitions.form else {
            return;
        };
        g.set_part_title(form.title.as_str().into());
        g.set_part_has_name(form.name.is_some());
        let name = form.name.as_deref().unwrap_or("");
        g.set_part_name(name.into());
        g.set_part_name_count(format!("{}/{LABEL_MAX}", name.encode_utf16().count()).into());
        g.set_part_name_bad(form.name_bad());
        g.set_part_has_size(form.limits.is_some());
        g.set_part_size(form.size.as_str().into());
        g.set_part_size_bad(form.size_bad());
        let limits = form.limits;
        g.set_part_min(limits.map_or_else(Default::default, |l| size_text(l.min).into()));
        g.set_part_max(limits.map_or_else(Default::default, |l| size_text(l.max).into()));
        g.set_part_share(form.share());
        g.set_part_ready(form.ready());
        g.set_part_go_label(form.go_label().into());
        g.set_part_osk(form.osk);
        g.set_focused(form.focus.index() as i32);
    }

    pub(super) fn partition_focus(&self) -> i32 {
        self.partitions
            .form
            .as_ref()
            .map_or(-1, |f| f.focus.index() as i32)
    }

    pub(super) fn partition_field(&self) -> Option<TextField<'_>> {
        let form = self.partitions.form.as_ref()?;
        match form.focus {
            Field::Name => form.name.as_deref().map(TextField::plain),
            Field::Size => Some(TextField::plain(&form.size)),
            _ => None,
        }
    }

    pub(super) fn input_partition_form(&mut self, input: Input) -> bool {
        let Some(form) = &mut self.partitions.form else {
            return true;
        };
        match input.key {
            Key::Escape if form.osk => form.osk = false,
            Key::Escape => {
                self.cancel_partition_form();
                return true;
            }
            Key::Enter => {
                self.partition_enter();
                return true;
            }
            Key::Space if !form.focus.is_text() => {
                self.partition_enter();
                return true;
            }
            key @ (Key::Char(_) | Key::Space | Key::Backspace) => {
                form.type_key(key);
            }
            _ => form.move_focus(input),
        }
        self.sync_partition_form();
        true
    }

    fn partition_enter(&mut self) {
        let Some(form) = &mut self.partitions.form else {
            return;
        };
        match form.focus {
            Field::Cancel => self.cancel_partition_form(),
            Field::Go => self.submit_partition(),
            _ => {
                form.osk = false;
                form.move_focus(Input::plain(Key::Down));
                self.sync_partition_form();
            }
        }
    }

    pub(super) fn partition_pad_osk(&mut self) -> bool {
        let Some(form) = &mut self.partitions.form else {
            return false;
        };
        if form.osk || !form.focus.is_text() {
            return false;
        }
        form.osk = true;
        self.sync_partition_form();
        true
    }

    fn partition_tapped(&mut self, index: usize) {
        if let Some(form) = &mut self.partitions.form
            && let Some(field) = Field::ALL.get(index).copied().filter(|f| f.is_text())
        {
            form.focus(field);
            form.osk = true;
        }
        self.sync_partition_form();
    }

    pub(super) fn partition_osk_typed(&mut self, text: &str) {
        if self.ignore_input {
            return;
        }
        let Some(input) = input::parse(text, false) else {
            return;
        };
        match input.key {
            Key::Enter => self.partition_osk_close(),
            Key::Escape => {}
            key => {
                if let Some(form) = &mut self.partitions.form {
                    form.type_key(key);
                }
                self.sync_partition_form();
            }
        }
    }

    pub(super) fn partition_osk_close(&mut self) {
        if let Some(form) = &mut self.partitions.form {
            form.osk = false;
        }
        self.sync_partition_form();
    }

    fn partition_form_changed(&mut self, change: impl FnOnce(&mut PartForm)) {
        if let Some(form) = &mut self.partitions.form {
            change(form);
        }
        self.sync_partition_form();
    }
}

pub(super) fn wire(ui: &crate::AppWindow) {
    let g = ui.global::<Overlay>();
    g.on_part_tapped(|i| {
        with_app(move |a| a.partition_tapped(i as usize));
    });
    g.on_part_scrub(|share| {
        with_app(move |a| a.partition_form_changed(|f| f.scrub(share)));
    });
    g.on_part_step(|up| {
        with_app(move |a| a.partition_form_changed(|f| f.step(up)));
    });
    g.on_part_cancel(|| {
        with_app(App::cancel_partition_form);
    });
    g.on_part_go(|| {
        with_app(App::submit_partition);
    });
    ui.global::<Settings>().on_partitions_back(|| {
        with_app(|a| {
            a.close_partitions();
            a.show_screen();
        });
    });
}
