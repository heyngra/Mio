use mio_system::partitions::size::{self, GB};
use mio_system::partitions::{
    Free, LABEL_MAX, Limits, MEDIA_MIN, MIB, Map, Part, Role, allowed_in_label, clean_label,
};
use mio_util::fmt::human_size;

use crate::input::{Input, Key};

const SHOWN_GAP: u64 = 64 * MIB;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartAction {
    Resize(usize),
    Shrink(usize),
    Rename(usize),
    Delete(usize),
    Create(usize),
}

impl PartAction {
    pub fn text(self) -> &'static str {
        match self {
            PartAction::Resize(_) => "Resize",
            PartAction::Shrink(_) => "Shrink",
            PartAction::Rename(_) => "Rename",
            PartAction::Delete(_) => "Delete",
            PartAction::Create(_) => "Create anime partition",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    System,
    Data,
    Files,
    Anime,
    Free,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PartRow {
    pub look: Look,
    pub title: String,
    pub sub: String,
    pub size: String,
    pub sectors: u64,
    pub buttons: Vec<PartAction>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PartitionsView {
    pub loading: bool,
    pub stick: String,
    pub rows: Vec<PartRow>,
}

pub fn size_text(sectors: u64) -> String {
    human_size(sectors.saturating_mul(512)).replace(".0 ", " ")
}

pub fn part_name(part: &Part) -> String {
    match part.role {
        Role::System => "Mio system".into(),
        Role::Data => "Saved data".into(),
        Role::MioMedia => part.label.clone().unwrap_or_else(|| "Anime".into()),
        Role::External | Role::Other => {
            let name = part.name.trim();
            if name.is_empty() || name.eq_ignore_ascii_case("basic data partition") {
                "Files".into()
            } else {
                name.into()
            }
        }
    }
}

fn part_row(index: usize, part: &Part, used: Option<u64>) -> PartRow {
    let size = size_text(part.sectors);
    let with_fs = || match &part.fs {
        Some(fs) => format!("{fs}, {size}"),
        None => size.clone(),
    };
    let (look, sub, buttons) = match part.role {
        Role::System => (Look::System, size.clone(), Vec::new()),
        Role::Data => (
            Look::Data,
            match used {
                Some(used) => format!("{} of {size} used", human_size(used)),
                None => size.clone(),
            },
            part.limits
                .filter(|l| l.max >= l.min + MIB)
                .map(|_| PartAction::Resize(index))
                .into_iter()
                .collect(),
        ),
        Role::MioMedia => (
            Look::Anime,
            with_fs(),
            vec![PartAction::Rename(index), PartAction::Delete(index)],
        ),
        Role::External => (Look::Files, with_fs(), vec![PartAction::Shrink(index)]),
        Role::Other => (Look::Files, with_fs(), Vec::new()),
    };
    PartRow {
        look,
        title: part_name(part),
        size: if part.role == Role::Data {
            size
        } else {
            sub.clone()
        },
        sub,
        sectors: part.sectors,
        buttons,
    }
}

fn free_row(index: usize, free: &Free) -> PartRow {
    PartRow {
        look: Look::Free,
        title: "Free space".into(),
        sub: size_text(free.sectors),
        size: size_text(free.sectors),
        sectors: free.sectors,
        buttons: (free.room >= MEDIA_MIN)
            .then_some(PartAction::Create(index))
            .into_iter()
            .collect(),
    }
}

pub fn view(map: &Map, used: Option<u64>) -> PartitionsView {
    let mut placed: Vec<(u64, PartRow)> = Vec::new();
    let mut system: Option<usize> = None;
    for (index, part) in map.parts.iter().enumerate() {
        let row = part_row(index, part, used);
        if part.role != Role::System {
            placed.push((part.first, row));
        } else if let Some(at) = system {
            let shared = &mut placed[at].1;
            shared.sectors += row.sectors;
            shared.sub = size_text(shared.sectors);
            shared.size.clone_from(&shared.sub);
        } else {
            system = Some(placed.len());
            placed.push((part.first, row));
        }
    }
    for (index, free) in map.free.iter().enumerate() {
        if free.sectors >= SHOWN_GAP {
            placed.push((free.first, free_row(index, free)));
        }
    }
    placed.sort_by_key(|(first, _)| *first);
    let size = size_text(map.sectors);
    PartitionsView {
        loading: false,
        stick: if map.model.is_empty() {
            size
        } else {
            format!("{}, {size}", map.model)
        },
        rows: placed.into_iter().map(|(_, row)| row).collect(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Create { first: u64 },
    ResizeData { now: u64 },
    Shrink { partuuid: String, now: u64 },
    Rename { partuuid: String, now: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Size,
    Slider,
    Cancel,
    Go,
}

impl Field {
    pub const ALL: [Field; 5] = [
        Field::Name,
        Field::Size,
        Field::Slider,
        Field::Cancel,
        Field::Go,
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|f| *f == self).unwrap_or(0)
    }

    pub fn is_text(self) -> bool {
        matches!(self, Field::Name | Field::Size)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartForm {
    pub change: Change,
    pub title: String,
    pub name: Option<String>,
    pub size: String,
    pub limits: Option<Limits>,
    pub focus: Field,
    pub osk: bool,
    fresh: bool,
}

impl PartForm {
    fn new(change: Change, title: String, name: Option<String>, limits: Option<Limits>) -> Self {
        let now = match (&change, limits) {
            (Change::ResizeData { now }, _) => *now,
            (_, Some(limits)) => size::snap(limits.max, limits.max).max(limits.min),
            _ => 0,
        };
        Self {
            focus: if name.is_some() {
                Field::Name
            } else {
                Field::Size
            },
            change,
            title,
            name,
            size: size::gigabytes(now),
            limits,
            osk: false,
            fresh: true,
        }
    }

    pub fn create(free: &Free) -> Self {
        Self::new(
            Change::Create { first: free.first },
            "Create anime partition".into(),
            Some("Anime".into()),
            Some(Limits {
                min: MEDIA_MIN,
                max: free.room,
            }),
        )
    }

    pub fn resize_data(part: &Part) -> Option<Self> {
        Some(Self::new(
            Change::ResizeData { now: part.sectors },
            "Resize saved data".into(),
            None,
            Some(part.limits?),
        ))
    }

    pub fn shrink(part: &Part, limits: Limits) -> Self {
        Self::new(
            Change::Shrink {
                partuuid: part.partuuid.clone(),
                now: part.sectors,
            },
            format!("Shrink {}", part_name(part)),
            None,
            Some(limits),
        )
    }

    pub fn rename(part: &Part) -> Self {
        let now = part_name(part);
        Self::new(
            Change::Rename {
                partuuid: part.partuuid.clone(),
                now: now.clone(),
            },
            format!("Rename {now}"),
            Some(now),
            None,
        )
    }

    pub fn go_label(&self) -> &'static str {
        match self.change {
            Change::Create { .. } => "Create",
            Change::ResizeData { .. } => "Resize",
            Change::Shrink { .. } => "Shrink",
            Change::Rename { .. } => "Rename",
        }
    }

    pub fn sectors(&self) -> Option<u64> {
        let limits = self.limits?;
        size::fit(size::typed_sectors(&self.size)?, limits.min, limits.max)
    }

    pub fn label(&self) -> Option<String> {
        clean_label(self.name.as_deref()?).ok()
    }

    pub fn name_bad(&self) -> bool {
        self.name.is_some() && self.label().is_none()
    }

    pub fn size_bad(&self) -> bool {
        self.limits.is_some() && self.sectors().is_none()
    }

    pub fn ready(&self) -> bool {
        if self.name_bad() || self.size_bad() {
            return false;
        }
        match &self.change {
            Change::Create { .. } => true,
            Change::ResizeData { now } => self.sectors().is_some_and(|s| s / MIB != now / MIB),
            Change::Shrink { now, .. } => self.sectors().is_some_and(|s| s / MIB < now / MIB),
            Change::Rename { now, .. } => self.label().is_some_and(|label| label != *now),
        }
    }

    pub fn share(&self) -> f32 {
        let (Some(limits), Some(sectors)) = (self.limits, self.sectors()) else {
            return 0.0;
        };
        let room = limits.max.saturating_sub(limits.min).max(1);
        (sectors - limits.min) as f32 / room as f32
    }

    fn set_size(&mut self, sectors: u64) {
        self.size = size::gigabytes(sectors);
        self.fresh = true;
    }

    pub fn scrub(&mut self, share: f32) {
        let Some(limits) = self.limits else { return };
        let room = limits.max.saturating_sub(limits.min) as f64;
        let wanted = limits.min + (room * f64::from(share.clamp(0.0, 1.0))) as u64;
        let sectors = if share <= 0.0 {
            limits.min
        } else if share >= 1.0 {
            limits.max
        } else {
            size::snap(wanted, limits.max).clamp(limits.min, limits.max)
        };
        self.focus = Field::Slider;
        self.set_size(sectors);
    }

    pub fn step(&mut self, up: bool) {
        let Some(limits) = self.limits else { return };
        let step = size::step(limits.max).min(((limits.max - limits.min) / 8).max(MIB));
        let step = if step < GB / 4 {
            step.next_multiple_of(MIB)
        } else {
            step
        };
        let now = self.sectors().unwrap_or(limits.min);
        let next = if up {
            (now / step + 1) * step
        } else {
            now.saturating_sub(1) / step * step
        };
        self.focus = Field::Slider;
        self.set_size(next.clamp(limits.min, limits.max));
    }

    pub fn type_key(&mut self, key: Key) -> bool {
        let fresh = std::mem::take(&mut self.fresh);
        let (text, size) = match (self.focus, &mut self.name) {
            (Field::Name, Some(name)) => (name, false),
            (Field::Size, _) => (&mut self.size, true),
            _ => return false,
        };
        match key {
            Key::Backspace => {
                text.pop();
            }
            Key::Char(c) if size => {
                if !(c.is_ascii_digit() || c == '.' || c == ',') {
                    return false;
                }
                if fresh {
                    text.clear();
                }
                if text.len() < 8 && (c.is_ascii_digit() || !text.contains(['.', ','])) {
                    text.push(c);
                }
            }
            Key::Char(_) | Key::Space if !size => {
                let c = if let Key::Char(c) = key { c } else { ' ' };
                if !allowed_in_label(c) {
                    return false;
                }
                if fresh {
                    text.clear();
                }
                if text.encode_utf16().count() + c.len_utf16() <= LABEL_MAX {
                    text.push(c);
                }
            }
            _ => return false,
        }
        true
    }

    fn rows(&self) -> Vec<Vec<Field>> {
        let mut rows = Vec::new();
        if self.name.is_some() {
            rows.push(vec![Field::Name]);
        }
        if self.limits.is_some() {
            rows.push(vec![Field::Size]);
            rows.push(vec![Field::Slider]);
        }
        rows.push(vec![Field::Cancel, Field::Go]);
        rows
    }

    pub fn focus(&mut self, field: Field) {
        self.focus = field;
        self.fresh = true;
    }

    pub fn move_focus(&mut self, input: Input) {
        if self.focus == Field::Slider && matches!(input.key, Key::Left | Key::Right) {
            self.step(input.key == Key::Right);
            return;
        }
        let rows = self.rows();
        let flat: Vec<Field> = rows.iter().flatten().copied().collect();
        let at = flat.iter().position(|f| *f == self.focus).unwrap_or(0);
        let row = rows
            .iter()
            .position(|r| r.contains(&self.focus))
            .unwrap_or(0);
        let next = match input.key {
            Key::Tab if input.shift => flat[(at + flat.len() - 1) % flat.len()],
            Key::Tab => flat[(at + 1) % flat.len()],
            Key::Up if row > 0 => rows[row - 1][0],
            Key::Down if row + 1 < rows.len() => rows[row + 1][rows[row + 1].len() - 1],
            Key::Left if self.focus == Field::Go => Field::Cancel,
            Key::Right if self.focus == Field::Cancel => Field::Go,
            _ => return,
        };
        self.focus(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(role: Role, name: &str, first: u64, sectors: u64) -> Part {
        Part {
            partuuid: format!("uuid-{name}"),
            name: name.into(),
            label: (role == Role::MioMedia).then(|| "Movies".into()),
            role,
            fs: (role == Role::External).then(|| "NTFS".into()),
            first,
            sectors,
            limits: (role == Role::Data).then_some(Limits {
                min: GB / 2,
                max: 2 * GB,
            }),
        }
    }

    fn map() -> Map {
        Map {
            model: "SanDisk Ultra".into(),
            sectors: 58 * GB,
            parts: vec![
                part(Role::System, "ESP", MIB, GB / 4),
                part(Role::System, "root-a", GB, GB / 2),
                part(Role::Data, "data", 2 * GB, 2 * GB),
                part(Role::External, "Basic data partition", 4 * GB, 8 * GB),
                part(Role::MioMedia, "mio-media", 12 * GB, 20 * GB),
                part(Role::System, "root-b", 32 * GB, GB / 2),
            ],
            free: vec![
                Free {
                    first: GB + GB / 2,
                    sectors: MIB,
                    room: 0,
                },
                Free {
                    first: 33 * GB,
                    sectors: 25 * GB,
                    room: 22 * GB,
                },
            ],
        }
    }

    fn typed(form: &mut PartForm, text: &str) {
        for c in text.chars() {
            form.type_key(Key::Char(c));
        }
    }

    #[test]
    fn system_partitions_share_one_locked_row() {
        let view = view(&map(), Some(400 << 20));
        assert_eq!(view.stick, "SanDisk Ultra, 58 GB");
        assert_eq!(view.rows[1].size, "2 GB");
        let rows: Vec<_> = view
            .rows
            .iter()
            .map(|r| (r.title.as_str(), r.sub.as_str(), r.buttons.clone()))
            .collect();
        assert_eq!(
            rows,
            [
                ("Mio system", "1.2 GB", vec![]),
                (
                    "Saved data",
                    "400.0 MB of 2 GB used",
                    vec![PartAction::Resize(2)]
                ),
                ("Files", "NTFS, 8 GB", vec![PartAction::Shrink(3)]),
                (
                    "Movies",
                    "20 GB",
                    vec![PartAction::Rename(4), PartAction::Delete(4)]
                ),
                ("Free space", "25 GB", vec![PartAction::Create(1)]),
            ]
        );
    }

    #[test]
    fn a_size_is_typed_exactly_and_checked() {
        let mut form = PartForm::create(&map().free[1]);
        assert_eq!(form.size, "22");
        assert!(form.ready());
        form.focus(Field::Size);
        typed(&mut form, "12,5");
        assert_eq!(form.size, "12,5");
        assert_eq!(form.sectors(), Some(12 * GB + GB / 2));
        typed(&mut form, "x.");
        assert_eq!(form.size, "12,5");
        form.focus(Field::Size);
        typed(&mut form, "40");
        assert!(form.size_bad() && !form.ready());
    }

    #[test]
    fn the_slider_and_its_steps_stay_inside_the_limits() {
        let mut form = PartForm::create(&map().free[1]);
        form.scrub(0.5);
        assert_eq!(form.sectors(), Some(11 * GB));
        form.step(true);
        assert_eq!(form.size, "12");
        form.scrub(0.0);
        assert_eq!(form.sectors(), Some(MEDIA_MIN));
        form.step(false);
        assert_eq!(form.sectors(), Some(MEDIA_MIN));
        form.scrub(1.0);
        form.step(true);
        assert_eq!(form.sectors(), Some(22 * GB));
        assert!((form.share() - 1.0).abs() < 0.001);
    }

    #[test]
    fn an_unchanged_partition_cannot_be_submitted() {
        let map = map();
        let mut data = PartForm::resize_data(&map.parts[2]).unwrap();
        assert!(!data.ready());
        data.step(false);
        assert!(data.ready());
        let mut rename = PartForm::rename(&map.parts[4]);
        assert!(!rename.ready());
        typed(&mut rename, "Anime/2 and more");
        assert_eq!(rename.name.as_deref(), Some("Anime2 and "));
        assert!(rename.ready());
        assert_eq!(rename.label().as_deref(), Some("Anime2 and"));
        let files = &map.parts[3];
        let mut shrink = PartForm::shrink(
            files,
            Limits {
                min: GB,
                max: files.sectors,
            },
        );
        assert!(!shrink.ready());
        shrink.focus(Field::Size);
        typed(&mut shrink, "7.5");
        assert!(shrink.ready());
    }

    #[test]
    fn keys_walk_the_form() {
        let mut form = PartForm::create(&map().free[1]);
        assert_eq!(form.focus, Field::Name);
        form.move_focus(Input::plain(Key::Down));
        assert_eq!(form.focus, Field::Size);
        form.move_focus(Input::plain(Key::Down));
        form.move_focus(Input::plain(Key::Left));
        assert_eq!((form.focus, form.size.as_str()), (Field::Slider, "21"));
        form.move_focus(Input::plain(Key::Down));
        assert_eq!(form.focus, Field::Go);
        form.move_focus(Input::plain(Key::Left));
        assert_eq!(form.focus, Field::Cancel);
        form.move_focus(Input::plain(Key::Up));
        assert_eq!(form.focus, Field::Slider);
    }
}
