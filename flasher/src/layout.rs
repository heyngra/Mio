use mio_flash::gpt::{self, MediaSpec, Plan, SECTOR, Table};
use mio_flash::shrink::{self, Target};

use crate::sticks::{Layout, Part, StickInfo, display_name};
use crate::text;

const MIO: [&str; 4] = ["ESP", "root-a", "data", "root-b"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Kept = 0,
    Replaced = 1,
    New = 2,
    Shrunk = 3,
    Free = 4,
    Lost = 5,
}

impl Kind {
    fn action(self) -> &'static str {
        match self {
            Kind::Kept => "Kept",
            Kind::Replaced => "Replaced",
            Kind::New => "New",
            Kind::Shrunk => "Shrunk",
            Kind::Lost => "Erased",
            Kind::Free => "",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Seg {
    pub name: String,
    pub detail: String,
    pub action: &'static str,
    pub kind: Kind,
    pub sectors: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Fits,
    SingleSlot,
    TooSmall,
}

pub fn fit(image: &Table, sectors: u64) -> Fit {
    let (full, minimum) = gpt::needs(image, sectors);
    if sectors >= full {
        Fit::Fits
    } else if sectors >= minimum {
        Fit::SingleSlot
    } else {
        Fit::TooSmall
    }
}

#[derive(Clone, Debug)]
pub struct Choice {
    pub erase: bool,
    pub shrink: Option<(Target, u64)>,
    pub plan: Plan,
}

#[derive(Clone, Debug)]
pub struct Preview {
    pub before: Vec<Seg>,
    pub after: Vec<Seg>,
    pub choice: Result<Choice, String>,
    pub erase_shown: bool,
    pub media_max: u64,
}

impl Preview {
    pub fn erase(&self) -> bool {
        self.choice.as_ref().is_ok_and(|c| c.erase)
    }
}

pub fn plan(
    image: &Table,
    stick: &StickInfo,
    erase_wanted: bool,
    guid: [u8; 16],
    media: Option<&MediaSpec>,
) -> Result<Choice, String> {
    let mut choice = plan_mio(image, stick, erase_wanted, guid)?;
    if media.is_some() {
        let kept = match (&stick.layout, &choice.shrink) {
            _ if choice.erase => None,
            (Layout::Gpt(table, _), Some((target, last))) => {
                Some(gpt::with_last(table, target.index, *last))
            }
            (Layout::Gpt(table, _), None) => Some(table.clone()),
            _ => None,
        };
        choice.plan = gpt::plan_with_media(kept.as_ref(), image, stick.sectors, guid, media)?;
    }
    Ok(choice)
}

fn plan_mio(
    image: &Table,
    stick: &StickInfo,
    erase_wanted: bool,
    guid: [u8; 16],
) -> Result<Choice, String> {
    let (table, can_keep) = match &stick.layout {
        Layout::Gpt(table, _) => (Some(table), true),
        Layout::Blank => (None, true),
        Layout::Other(_) => (None, false),
    };
    let lossy = match &stick.layout {
        Layout::Gpt(..) => true,
        Layout::Blank => false,
        Layout::Other(_) => true,
    };
    if let (Some(table), true, false) = (table, can_keep, erase_wanted)
        && let Some(choice) = keep(image, stick, table, guid)
    {
        return Ok(choice);
    }
    if table.is_none() && can_keep && !erase_wanted {
        return fresh(image, stick, guid, false);
    }
    fresh(image, stick, guid, lossy)
}

fn fresh(image: &Table, stick: &StickInfo, guid: [u8; 16], erase: bool) -> Result<Choice, String> {
    let plan = gpt::plan(None, image, stick.sectors, guid)
        .map_err(|_| "The stick is too small".to_string())?;
    Ok(Choice {
        erase,
        shrink: None,
        plan,
    })
}

fn keep(image: &Table, stick: &StickInfo, table: &Table, guid: [u8; 16]) -> Option<Choice> {
    let plain = gpt::plan(Some(table), image, stick.sectors, guid);
    let short = plain.as_ref().map_or(usize::MAX, |p| p.notes.len());
    if short > 0
        && let Some(target) = &stick.shrink
    {
        let (full, minimum) = gpt::needs(image, stick.sectors);
        let shrunk = [full, minimum].into_iter().find_map(|need| {
            let last = shrink::propose(target, need, stick.sectors).ok()?;
            let table = gpt::with_last(table, target.index, last);
            let plan = gpt::plan(Some(&table), image, stick.sectors, guid).ok()?;
            (plan.notes.len() < short).then_some((last, plan))
        });
        if let Some((last, plan)) = shrunk {
            return Some(Choice {
                erase: false,
                shrink: Some((target.clone(), last)),
                plan,
            });
        }
    }
    plain.ok().map(|plan| Choice {
        erase: false,
        shrink: None,
        plan,
    })
}

pub fn preview(
    image: &Table,
    stick: &StickInfo,
    erase_wanted: bool,
    guid: [u8; 16],
    media: Option<&MediaSpec>,
) -> Preview {
    let media_max = plan(image, stick, erase_wanted, guid, None)
        .ok()
        .filter(|c| c.plan.notes.is_empty())
        .and_then(|c| gpt::media_room(&c.plan.table, stick.sectors))
        .map_or(0, |(_, room)| room);
    let choice = plan(
        image,
        stick,
        erase_wanted,
        guid,
        media.filter(|_| media_max > 0),
    );
    let erase_shown = match &stick.layout {
        Layout::Gpt(table, _) => keep(image, stick, table, guid).is_some(),
        _ => false,
    };
    let erase = choice.as_ref().is_ok_and(|c| c.erase);
    let parts: &[Part] = match &stick.layout {
        Layout::Blank => &[],
        Layout::Gpt(_, parts) | Layout::Other(parts) => parts,
    };
    let before = with_free(
        parts
            .iter()
            .map(|p| {
                let kind = if erase { Kind::Lost } else { Kind::Kept };
                Seg {
                    name: display_name(p),
                    detail: detail(p, p.last - p.first + 1),
                    action: if erase { kind.action() } else { "" },
                    kind,
                    sectors: p.last - p.first + 1,
                }
            })
            .zip(parts.iter().map(|p| (p.first, p.last)))
            .collect(),
        stick.sectors,
    );
    let after = match &choice {
        Ok(choice) => after(choice, parts, stick.sectors),
        Err(_) => Vec::new(),
    };
    Preview {
        before,
        after,
        choice,
        erase_shown,
        media_max,
    }
}

fn after(choice: &Choice, parts: &[Part], sectors: u64) -> Vec<Seg> {
    let mut entries: Vec<_> = choice.plan.table.used().collect();
    entries.sort_by_key(|e| e.first());
    let segs = entries
        .into_iter()
        .map(|e| {
            let name = e.name();
            let prior = parts.iter().find(|p| p.name == name && !choice.erase);
            let placed = choice.plan.placed.iter().find(|p| p.name == name);
            let kind = match (placed, prior) {
                _ if choice.erase => Kind::New,
                (Some(p), Some(_)) if p.from.is_some() => Kind::Replaced,
                (Some(p), Some(prior)) if p.to == prior.first => Kind::Kept,
                (Some(_), _) => Kind::New,
                (None, Some(prior)) if prior.last != e.last() => Kind::Shrunk,
                (None, _) => Kind::Kept,
            };
            let length = e.last() - e.first() + 1;
            let shown = match prior {
                Some(p) if !MIO.contains(&name.as_str()) => Part {
                    last: e.last(),
                    ..p.clone()
                },
                _ => {
                    let media = placed.and_then(|p| p.media.as_ref());
                    Part {
                        name: name.clone(),
                        first: e.first(),
                        last: e.last(),
                        fs: media.map(|_| "exFAT"),
                        label: media.map(|m| m.label.clone()),
                    }
                }
            };
            (
                Seg {
                    name: display_name(&shown),
                    detail: detail(&shown, length),
                    action: kind.action(),
                    kind,
                    sectors: length,
                },
                (e.first(), e.last()),
            )
        })
        .collect();
    with_free(segs, sectors)
}

fn detail(part: &Part, sectors: u64) -> String {
    let size = text::binary(sectors * SECTOR);
    match part.fs {
        Some(fs) if !MIO.contains(&part.name.as_str()) && display_name(part) != fs => {
            format!("{fs}, {size}")
        }
        _ => size,
    }
}

fn with_free(mut segs: Vec<(Seg, (u64, u64))>, sectors: u64) -> Vec<Seg> {
    segs.sort_by_key(|(_, (first, _))| *first);
    let threshold = (sectors / 50).max(64 * 2048);
    let end = gpt::last_usable(sectors);
    let mut out = Vec::new();
    let mut next = 0;
    for (seg, (first, last)) in segs {
        if first > next && first - next >= threshold {
            out.push(free(first - next));
        }
        next = next.max(last + 1);
        out.push(seg);
    }
    if end > next && end - next >= threshold {
        out.push(free(end - next));
    }
    if out.is_empty() {
        out.push(free(sectors));
    }
    out
}

fn free(sectors: u64) -> Seg {
    Seg {
        name: "Free".into(),
        detail: text::binary(sectors * SECTOR),
        action: "",
        kind: Kind::Free,
        sectors,
    }
}

pub enum Note {
    Kept(String),
    Erased(String),
    Shrinks(String),
}

pub fn note(choice: &Choice, stick: &StickInfo, model: &str) -> Option<Note> {
    if choice.erase {
        return Some(Note::Erased(format!(
            "Everything on {model} will be erased"
        )));
    }
    if let Some((target, last)) = &choice.shrink {
        let size = text::binary((last - target.first + 1) * SECTOR);
        return Some(Note::Shrinks(format!("{} shrinks to {size}", target.name)));
    }
    if stick.has_data() {
        return Some(Note::Kept("Saved data is kept".into()));
    }
    let others: Vec<String> = match &stick.layout {
        Layout::Gpt(_, parts) => parts
            .iter()
            .filter(|p| !MIO.contains(&p.name.as_str()))
            .map(display_name)
            .collect(),
        _ => Vec::new(),
    };
    match others.as_slice() {
        [] => None,
        [one] => Some(Note::Kept(format!("{one} is kept"))),
        _ => Some(Note::Kept("Other partitions are kept".into())),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Read, Seek, SeekFrom};

    use mio_flash::gpt::encode;

    use super::*;
    use crate::sticks::describe;

    const MIB: u64 = 2048;

    fn image() -> Table {
        build(&[
            ("ESP", MIB, 257 * MIB - 1),
            ("root-a", 257 * MIB, 857 * MIB - 1),
        ])
    }

    fn build(parts: &[(&str, u64, u64)]) -> Table {
        gpt::data_table(parts)
    }

    fn span<'a>(parts: &[(&'a str, u64, u64)]) -> Vec<(&'a str, u64, u64)> {
        parts
            .iter()
            .map(|&(n, first, sectors)| (n, first, first + sectors - 1))
            .collect()
    }

    struct TestDisk {
        len: u64,
        offset: u64,
        contents: Vec<(u64, Vec<u8>)>,
    }

    impl Read for TestDisk {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let len = self.len.saturating_sub(self.offset).min(buf.len() as u64) as usize;
            buf[..len].fill(0);
            let end = self.offset + len as u64;
            for &(offset, ref bytes) in &self.contents {
                let start = self.offset.max(offset);
                let stop = end.min(offset + bytes.len() as u64);
                if start < stop {
                    let dest = (start - self.offset) as usize..(stop - self.offset) as usize;
                    let source = (start - offset) as usize..(stop - offset) as usize;
                    buf[dest].copy_from_slice(&bytes[source]);
                }
            }
            self.offset = end;
            Ok(len)
        }
    }

    impl Seek for TestDisk {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.offset = match pos {
                SeekFrom::Start(offset) => Some(offset),
                SeekFrom::Current(delta) => self.offset.checked_add_signed(delta),
                SeekFrom::End(delta) => self.len.checked_add_signed(delta),
            }
            .ok_or(io::ErrorKind::InvalidInput)?;
            Ok(self.offset)
        }
    }

    fn stick(sectors: u64, parts: &[(&str, u64, u64)], fill: &[(u64, &[u8], usize)]) -> StickInfo {
        let mut disk = TestDisk {
            len: sectors * SECTOR,
            offset: 0,
            contents: Vec::new(),
        };
        if !parts.is_empty() {
            for (lba, bytes) in encode(&build(&span(parts)), sectors) {
                disk.contents.push((lba * SECTOR, bytes));
            }
        }
        for &(lba, bytes, at) in fill {
            disk.contents
                .push((lba * SECTOR + at as u64, bytes.to_vec()));
        }
        let (layout, shrink) = describe(&mut disk, sectors);
        StickInfo {
            id: "t".into(),
            model: "Test".into(),
            sectors,
            identity: "test".into(),
            layout,
            shrink,
        }
    }

    fn kinds(segs: &[Seg]) -> Vec<(String, Kind)> {
        segs.iter().map(|s| (s.name.clone(), s.kind)).collect()
    }

    #[test]
    fn a_blank_stick_gets_everything_new() {
        let s = stick(8 * 1024 * MIB, &[], &[]);
        let p = preview(&image(), &s, false, [1; 16], None);
        assert!(!p.erase_shown);
        assert!(!p.erase());
        assert_eq!(kinds(&p.before), [("Free".into(), Kind::Free)]);
        assert_eq!(
            kinds(&p.after),
            [
                ("ESP".into(), Kind::New),
                ("root-a".into(), Kind::New),
                ("root-b".into(), Kind::New),
                ("data".into(), Kind::New),
                ("Free".into(), Kind::Free),
            ]
        );
        assert_eq!(p.after[3].sectors, 163 * MIB);
    }

    #[test]
    fn a_mio_stick_keeps_its_data() {
        let s = stick(
            8 * 1024 * MIB,
            &[
                ("ESP", MIB, 256 * MIB),
                ("root-a", 257 * MIB, 600 * MIB),
                ("data", 857 * MIB, 80 * MIB),
                ("root-b", 937 * MIB, 600 * MIB),
            ],
            &[],
        );
        let p = preview(&image(), &s, false, [1; 16], None);
        assert!(p.erase_shown);
        assert_eq!(
            kinds(&p.after)[..4],
            [
                ("ESP".into(), Kind::Replaced),
                ("root-a".into(), Kind::Replaced),
                ("data".into(), Kind::Kept),
                ("root-b".into(), Kind::Kept),
            ]
        );
        let c = p.choice.as_ref().unwrap();
        assert!(matches!(note(c, &s, "Test"), Some(Note::Kept(t)) if t == "Saved data is kept"));

        let erased = preview(&image(), &s, true, [1; 16], None);
        assert!(erased.erase());
        assert!(erased.before[..4].iter().all(|s| s.kind == Kind::Lost));
        assert!(erased.after[..4].iter().all(|s| s.kind == Kind::New));
    }

    #[test]
    fn a_full_ntfs_stick_shrinks_its_last_partition() {
        let total = 8 * 1024 * MIB;
        let s = stick(
            total,
            &[("Files", MIB, total - 2 * MIB)],
            &[(MIB, b"NTFS    ", 3)],
        );
        assert!(s.shrink.is_some());
        let p = preview(&image(), &s, false, [1; 16], None);
        let c = p.choice.as_ref().unwrap();
        assert!(!c.erase);
        assert!(c.shrink.is_some());
        assert_eq!(p.after[0].kind, Kind::Shrunk);
        assert_eq!(p.after[0].detail.split(',').next(), Some("NTFS"));
        assert!(matches!(note(c, &s, "Test"), Some(Note::Shrinks(_))));
    }

    #[test]
    fn an_unreadable_stick_is_erased_without_a_toggle() {
        let total = 4 * 1024 * MIB;
        let mut mbr = vec![0u8; 512];
        mbr[446 + 4] = 0x07;
        mbr[446 + 8..446 + 12].copy_from_slice(&2048u32.to_le_bytes());
        mbr[446 + 12..446 + 16].copy_from_slice(&((total - 4096) as u32).to_le_bytes());
        mbr[510] = 0x55;
        mbr[511] = 0xAA;
        let s = stick(total, &[], &[(0, &mbr, 0), (2048, b"EXFAT   ", 3)]);
        assert!(matches!(&s.layout, Layout::Other(parts) if parts.len() == 1));
        let p = preview(&image(), &s, false, [1; 16], None);
        assert!(!p.erase_shown);
        assert!(p.erase());
        assert_eq!(kinds(&p.before)[0], ("exFAT".into(), Kind::Lost));
    }

    #[test]
    fn an_anime_partition_shows_before_the_free_space() {
        let s = stick(32 * 1024 * MIB, &[], &[]);
        let spec = MediaSpec {
            label: "Movies".into(),
            sectors: 20 * 1024 * MIB,
        };
        let p = preview(&image(), &s, false, [1; 16], Some(&spec));
        assert!(p.media_max > spec.sectors);
        assert_eq!(
            kinds(&p.after),
            [
                ("ESP".into(), Kind::New),
                ("root-a".into(), Kind::New),
                ("root-b".into(), Kind::New),
                ("Movies".into(), Kind::New),
                ("data".into(), Kind::New),
                ("Free".into(), Kind::Free),
            ]
        );
        assert_eq!(p.after[3].detail, "exFAT, 20.0 GB");
        let small = stick(2400 * MIB, &[], &[]);
        let p = preview(&image(), &small, false, [1; 16], Some(&spec));
        assert_eq!((p.media_max, p.choice.is_ok()), (0, true));
    }

    #[test]
    fn fit_follows_the_slots() {
        let img = image();
        assert_eq!(fit(&img, 8 * 1024 * MIB), Fit::Fits);
        assert_eq!(fit(&img, 1200 * MIB), Fit::SingleSlot);
        assert_eq!(fit(&img, 512 * MIB), Fit::TooSmall);
        let tiny = stick(512 * MIB, &[], &[]);
        assert!(preview(&img, &tiny, false, [1; 16], None).choice.is_err());
    }
}
