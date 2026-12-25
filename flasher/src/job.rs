use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mio_flash::gpt::{self, MediaSpec, SECTOR, Table};
use mio_flash::usb::{Resize, Stick};
use mio_flash::{TrackedWrite, WriteError, disarm, read_back, write_partitions, write_table};
use sha2::{Digest, Sha256};

use crate::layout::{self, Choice};
use crate::source::{self, Image, Origin};
use crate::sticks::{self, Layout, StickInfo};

const TICK: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Prepare,
    Check,
    Resize,
    Write,
    Table,
    ReadBack,
    Eject,
}

#[derive(Clone, Debug)]
pub enum Failure {
    Cancelled,
    Mismatch,
    Removed,
    Download(String),
    LocalImage(String),
    Other(String),
}

#[derive(Clone, Debug)]
pub enum Event {
    Stage(Stage),
    Progress {
        stage: Stage,
        done: u64,
        total: u64,
        bytes: u64,
    },
    Done {
        ejected: bool,
    },
    Failed(Failure),
}

pub struct Job {
    pub image: Image,
    pub table: Table,
    pub stick: StickInfo,
    pub erase: bool,
    pub guid: [u8; 16],
    pub accept_unsigned: bool,
    pub media: Option<MediaSpec>,
}

struct Tap<R> {
    inner: R,
    hash: Sha256,
    bytes: u64,
    limit: u64,
}

impl<R: Read> Read for Tap<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.bytes += n as u64;
        if self.bytes > self.limit {
            return Err(io::Error::other("the source is larger than expected"));
        }
        self.hash.update(&buf[..n]);
        Ok(n)
    }
}

pub fn run(job: Job, cancel: &AtomicBool, send: &mut dyn FnMut(Event)) {
    let event = match flash(&job, cancel, send) {
        Ok(ejected) => Event::Done { ejected },
        Err(failure) => Event::Failed(failure),
    };
    send(event);
}

fn other(e: impl ToString) -> Failure {
    Failure::Other(e.to_string())
}

struct Prepared {
    stick: Stick,
    choice: Choice,
    layout: Layout,
    resized: Option<Resize>,
}

fn prepare(
    job: &Job,
    cancel: &AtomicBool,
    send: &mut dyn FnMut(Event),
) -> Result<Prepared, Failure> {
    check_cancel(cancel)?;
    let mut stick = sticks::open(&job.stick.id).map_err(other)?;
    stick
        .check_identity(&job.stick.identity, job.stick.sectors)
        .map_err(other)?;
    let (layout, shrink) = sticks::describe(&mut stick.file, stick.sectors);
    if layout != job.stick.layout || shrink != job.stick.shrink {
        return Err(other(
            "The stick's partition layout changed. Select it again before flashing.",
        ));
    }
    let fresh = StickInfo {
        layout,
        shrink,
        sectors: stick.sectors,
        ..job.stick.clone()
    };
    let mut choice =
        layout::plan(&job.table, &fresh, job.erase, job.guid, job.media.as_ref()).map_err(other)?;
    if choice.erase != job.erase {
        return Err(other("The stick changed"));
    }
    let mut layout = fresh.layout;
    let mut resized = None;
    if let Some((target, last)) = &choice.shrink {
        send(Event::Stage(Stage::Resize));
        check_cancel(cancel)?;
        let outcome = stick.shrink(target, *last).map_err(other)?;
        resized = Some(outcome);
        if outcome.table_resized() {
            let report = |e: String| with_resize(other(e), resized);
            stick = sticks::open(&job.stick.id).map_err(report)?;
            stick
                .check_identity(&job.stick.identity, job.stick.sectors)
                .map_err(report)?;
            let next = sticks::describe(&mut stick.file, stick.sectors).0;
            match (&layout, &next) {
                (Layout::Gpt(old, _), Layout::Gpt(new, _))
                    if gpt::with_last(old, target.index, *last) == *new => {}
                _ => {
                    return Err(report(
                        "The partition table differs from the approved resize.".into(),
                    ));
                }
            }
            layout = next;
            choice.shrink = None;
        }
    }
    Ok(Prepared {
        stick,
        choice,
        layout,
        resized,
    })
}

fn failure_message(failure: &Failure) -> &str {
    match failure {
        Failure::Cancelled => "Flash cancelled.",
        Failure::Mismatch => "Image checksum mismatch.",
        Failure::Removed => "The stick was removed.",
        Failure::Download(error) | Failure::LocalImage(error) | Failure::Other(error) => error,
    }
}

fn with_resize(failure: Failure, resized: Option<Resize>) -> Failure {
    let detail = match resized {
        None => return failure,
        Some(Resize::FilesystemOnly) => {
            "The filesystem was resized. The partition size may still be unchanged."
        }
        Some(Resize::FilesystemAndTable) => "The filesystem and partition were resized.",
    };
    other(format!("{} {detail}", failure_message(&failure)))
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), Failure> {
    if cancel.load(Ordering::Relaxed) {
        Err(Failure::Cancelled)
    } else {
        Ok(())
    }
}

fn image_failure(image: &Image, e: impl ToString) -> Failure {
    match image.origin {
        Origin::File(_) => Failure::LocalImage(e.to_string()),
        Origin::Release(_) => Failure::Download(e.to_string()),
    }
}

fn stage_image(
    job: &Job,
    cancel: &AtomicBool,
    send: &mut dyn FnMut(Event),
) -> Result<File, Failure> {
    use crate::trust::Trust;
    check_cancel(cancel)?;
    if let Some(error) = job.image.trust.error() {
        return Err(other(error));
    }
    if matches!(job.image.origin, Origin::Release(_))
        && !matches!(job.image.trust, Trust::Verified(_))
        && !(matches!(job.image.trust, Trust::Legacy(_)) && job.accept_unsigned)
    {
        return Err(other(
            "This release requires a verified signature or explicit legacy confirmation.",
        ));
    }
    send(Event::Stage(Stage::Prepare));
    let failure = |e: io::Error| {
        if cancel.load(Ordering::Relaxed) {
            Failure::Cancelled
        } else {
            image_failure(&job.image, e)
        }
    };
    let raw = job.image.open_raw().map_err(failure)?;
    let mut tap = Tap {
        inner: raw,
        hash: Sha256::new(),
        bytes: 0,
        limit: job.image.bytes,
    };
    let mut tmp =
        tempfile::tempfile().map_err(|e| other(format!("Cannot create temporary image: {e}")))?;
    let mut buf = vec![0; 1 << 20];
    let mut last = Instant::now();
    {
        let mut decoded = source::decoded(&mut tap, job.image.xz);
        let head = &mut buf[..(64 * SECTOR) as usize];
        decoded.read_exact(head).map_err(failure)?;
        let (table, sectors) =
            gpt::read_image(&mut Cursor::new(&*head)).map_err(|e| image_failure(&job.image, e))?;
        if table != job.table {
            return Err(other(
                "The image partition table changed. Select the image again.",
            ));
        }
        let len = sectors * SECTOR;
        if len < head.len() as u64 {
            return Err(image_failure(
                &job.image,
                "The image GPT size is too small.",
            ));
        }
        tmp.write_all(head)
            .map_err(|e| other(format!("Cannot stage the image: {e}")))?;
        let mut done = head.len() as u64;
        while done < len {
            check_cancel(cancel)?;
            let n = (len - done).min(buf.len() as u64) as usize;
            decoded.read_exact(&mut buf[..n]).map_err(failure)?;
            tmp.write_all(&buf[..n])
                .map_err(|e| other(format!("Cannot stage the image: {e}")))?;
            done += n as u64;
            if last.elapsed() >= TICK || done == len {
                last = Instant::now();
                send(Event::Progress {
                    stage: Stage::Prepare,
                    done,
                    total: len,
                    bytes: done,
                });
            }
        }
        check_cancel(cancel)?;
        if decoded.read(&mut buf[..1]).map_err(failure)? != 0 {
            return Err(image_failure(
                &job.image,
                "The image is larger than its GPT size.",
            ));
        }
    }
    loop {
        check_cancel(cancel)?;
        if tap.read(&mut buf).map_err(failure)? == 0 {
            break;
        }
    }
    if tap.bytes != job.image.bytes {
        return Err(image_failure(
            &job.image,
            "The source is shorter than expected.",
        ));
    }
    if job.image.trust.expected().is_some() {
        send(Event::Stage(Stage::Check));
    }
    let digest: [u8; 32] = tap.hash.finalize().into();
    if job
        .image
        .trust
        .expected()
        .is_some_and(|want| want != digest)
    {
        return Err(Failure::Mismatch);
    }
    tmp.seek(SeekFrom::Start(0)).map_err(other)?;
    Ok(tmp)
}

fn flash(job: &Job, cancel: &AtomicBool, send: &mut dyn FnMut(Event)) -> Result<bool, Failure> {
    let mut staged = stage_image(job, cancel, send)?;
    let Prepared {
        mut stick,
        choice,
        layout,
        resized,
    } = prepare(job, cancel, send)?;
    let plan = &choice.plan;
    let writes = gpt::encode(&plan.table, stick.sectors);
    stick
        .lock_volumes()
        .map_err(|e| with_resize(other(e), resized))?;
    check_cancel(cancel).map_err(|failure| with_resize(failure, resized))?;
    if sticks::describe(&mut stick.file, stick.sectors).0 != layout {
        return Err(with_resize(
            other("The stick's partition layout changed before writing."),
            resized,
        ));
    }

    send(Event::Stage(Stage::Write));
    let mut last = Instant::now();
    let mut output = TrackedWrite::new(&mut stick.file);
    let written = write_partitions(
        &mut staged,
        &mut output,
        plan,
        &mut |p| {
            if last.elapsed() >= TICK || p.written == p.total {
                last = Instant::now();
                send(Event::Progress {
                    stage: Stage::Write,
                    done: p.written,
                    total: p.total,
                    bytes: p.written * SECTOR,
                });
            }
        },
        cancel,
    );
    let attempted = output.attempted();
    let result = written
        .map_err(|error| match error {
            WriteError::Cancelled => Failure::Cancelled,
            WriteError::Image(e) => other(format!("Cannot read the staged image: {e}")),
            WriteError::Disk(..) => removed_or(&job.stick.id, error.to_string()),
        })
        .and_then(|digests| {
            check_cancel(cancel)?;
            commit(job, &mut stick, plan, &writes, &digests, send)
        });
    if let Err(failure) = result {
        if attempted {
            let cleanup = disarm(&mut stick.file, plan);
            let synced = stick.sync();
            if let Err(e) = cleanup.and(synced) {
                return Err(with_resize(
                    other(format!(
                        "{} Could not safely disable the partial image: {e}",
                        failure_message(&failure)
                    )),
                    resized,
                ));
            }
        }
        return Err(with_resize(failure, resized));
    }
    send(Event::Stage(Stage::Eject));
    Ok(stick.refresh_partitions().is_ok() && stick.eject().is_ok())
}

fn commit(
    job: &Job,
    stick: &mut Stick,
    plan: &gpt::Plan,
    writes: &[(u64, Vec<u8>)],
    digests: &[mio_flash::Digest],
    send: &mut dyn FnMut(Event),
) -> Result<(), Failure> {
    send(Event::Stage(Stage::Table));
    if let Err(e) = write_table(&mut stick.file, writes).and_then(|()| stick.sync()) {
        return Err(removed_or(&job.stick.id, e));
    }

    send(Event::Stage(Stage::ReadBack));
    let mut last = Instant::now();
    let never = AtomicBool::new(false);
    read_back(
        &mut stick.file,
        plan,
        digests,
        writes,
        &mut |done, total| {
            if last.elapsed() >= TICK || done == total {
                last = Instant::now();
                send(Event::Progress {
                    stage: Stage::ReadBack,
                    done,
                    total,
                    bytes: 0,
                });
            }
        },
        &never,
    )
    .map_err(|e| removed_or(&job.stick.id, e))
}

fn removed_or(id: &str, message: String) -> Failure {
    if sticks::present(id) {
        Failure::Other(message)
    } else {
        Failure::Removed
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;

    use lzma_rust2::{XzOptions, XzWriter};
    use mio_flash::gpt::{encode, write_sectors};
    use mio_flash::usb;

    use super::*;
    use crate::trust::Trust;

    const MIB: u64 = 2048;

    fn image_bytes() -> Vec<u8> {
        let total = 64 * MIB;
        let table =
            gpt::data_table(&[("ESP", MIB, 9 * MIB - 1), ("root-a", 9 * MIB, 25 * MIB - 1)]);
        let mut bytes = vec![0u8; (total * SECTOR) as usize];
        for (i, b) in bytes.iter_mut().enumerate().skip((MIB * SECTOR) as usize) {
            *b = (i % 251) as u8;
        }
        let mut cursor = io::Cursor::new(bytes);
        for (lba, sectors) in encode(&table, total) {
            write_sectors(&mut cursor, lba, &sectors).unwrap();
        }
        cursor.into_inner()
    }

    fn xz(bytes: &[u8]) -> Vec<u8> {
        let mut w = XzWriter::new(Vec::new(), XzOptions::with_preset(1)).unwrap();
        w.write_all(bytes).unwrap();
        w.finish().unwrap()
    }

    fn compressed_image() -> &'static [u8] {
        use std::sync::OnceLock;
        static IMAGE: OnceLock<Vec<u8>> = OnceLock::new();
        IMAGE.get_or_init(|| xz(&image_bytes()))
    }

    fn setup(name: &str, trust: Trust, compressed: &[u8]) -> (tempdir::Dir, Job) {
        let dir = tempdir::Dir::new(name);
        let img = dir.path.join("mio-test.img.xz");
        fs::write(&img, compressed).unwrap();
        let stick_path = dir.path.join("stick.bin");
        File::create(&stick_path)
            .unwrap()
            .set_len(128 * MIB * SECTOR)
            .unwrap();
        let image = Image {
            origin: Origin::File(img.clone()),
            title: "mio-test.img.xz".into(),
            bytes: compressed.len() as u64,
            xz: true,
            trust,
        };
        let table = image.read_table().unwrap();
        let mut file = usb::open_file(&stick_path).unwrap();
        let (layout, shrink) = sticks::describe(&mut file.file, file.sectors);
        let stick = StickInfo {
            id: format!("file:{}", stick_path.display()),
            model: "stick".into(),
            sectors: file.sectors,
            identity: file.identity,
            layout,
            shrink,
        };
        (
            dir,
            Job {
                image,
                table,
                stick,
                erase: false,
                guid: [5; 16],
                accept_unsigned: false,
                media: None,
            },
        )
    }

    fn drive(job: Job) -> Vec<Event> {
        let mut events = Vec::new();
        run(job, &AtomicBool::new(false), &mut |e| events.push(e));
        events
    }

    #[test]
    fn a_compressed_image_lands_on_the_stick_and_reads_back() {
        let raw = image_bytes();
        let compressed = compressed_image();
        let hash: [u8; 32] = Sha256::digest(compressed).into();
        let (dir, job) = setup("ok", Trust::Verified(hash), compressed);
        let stick_path = dir.path.join("stick.bin");
        let planned = gpt::plan(None, &job.table, job.stick.sectors, job.guid).unwrap();
        let data = planned.placed.iter().find(|p| p.name == "data").unwrap();
        let data_middle = data.to + data.sectors / 2;
        let data_last = data.to + data.sectors - 1;
        let mut target = usb::open_file(&stick_path).unwrap();
        write_sectors(&mut target.file, data_middle, &[255; SECTOR as usize]).unwrap();
        write_sectors(&mut target.file, data_last, &[255; SECTOR as usize]).unwrap();
        let events = drive(job);
        assert!(
            matches!(events.last(), Some(Event::Done { ejected: true })),
            "{events:?}"
        );
        let stages: Vec<Stage> = events
            .iter()
            .filter_map(|e| match e {
                Event::Stage(s) => Some(*s),
                _ => None,
            })
            .collect();
        assert_eq!(
            stages,
            [
                Stage::Prepare,
                Stage::Check,
                Stage::Write,
                Stage::Table,
                Stage::ReadBack,
                Stage::Eject
            ]
        );
        let table = gpt::read_existing(&mut target.file, target.sectors)
            .unwrap()
            .unwrap();
        let names: Vec<String> = table.used().map(|e| e.name()).collect();
        assert_eq!(names, ["ESP", "root-a", "root-b", "data"]);
        let esp = table.used().find(|e| e.name() == "ESP").unwrap();
        let from = (MIB * SECTOR) as usize;
        assert_eq!(
            gpt::read_sectors(&mut target.file, esp.first(), 8).unwrap(),
            &raw[from..from + 4096]
        );
        assert_eq!(
            gpt::read_sectors(&mut target.file, data_last, 1).unwrap(),
            [0; SECTOR as usize]
        );
        assert_eq!(
            gpt::read_sectors(&mut target.file, data_middle, 1).unwrap(),
            [255; SECTOR as usize]
        );
    }

    #[test]
    fn an_anime_partition_is_written_with_the_image() {
        let (dir, mut job) = setup("media", Trust::Unknown, compressed_image());
        let path = dir.path.join("stick.bin");
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(1024 * MIB * SECTOR)
            .unwrap();
        let mut target = usb::open_file(&path).unwrap();
        job.stick.sectors = target.sectors;
        job.stick.identity = target.identity.clone();
        job.media = Some(MediaSpec {
            label: "Movies".into(),
            sectors: 300 * MIB,
        });
        let events = drive(job);
        assert!(
            matches!(events.last(), Some(Event::Done { .. })),
            "{events:?}"
        );
        let Layout::Gpt(_, parts) = sticks::describe(&mut target.file, target.sectors).0 else {
            panic!("no partition table");
        };
        let media = parts.iter().find(|p| p.name == "mio-media").unwrap();
        assert_eq!(media.label.as_deref(), Some("Movies"));
        assert_eq!(media.fs, Some("exFAT"));
        assert_eq!(media.last - media.first + 1, 300 * MIB);
    }

    #[test]
    fn a_wrong_checksum_leaves_no_table_and_a_cleared_esp() {
        let (dir, job) = setup("bad", Trust::Listed([9; 32]), compressed_image());
        let stick_path = dir.path.join("stick.bin");
        let events = drive(job);
        assert!(
            matches!(events.last(), Some(Event::Failed(Failure::Mismatch))),
            "{events:?}"
        );
        let mut target = usb::open_file(&stick_path).unwrap();
        assert!(
            gpt::read_sectors(&mut target.file, 0, 34)
                .unwrap()
                .iter()
                .all(|&b| b == 0)
        );
        assert!(
            gpt::read_sectors(&mut target.file, MIB, MIB)
                .unwrap()
                .iter()
                .all(|&b| b == 0)
        );
    }

    #[test]
    fn prewrite_cancellation_preserves_the_bootable_target() {
        let (dir, mut job) = setup("cancel", Trust::Unknown, compressed_image());
        let path = dir.path.join("stick.bin");
        let mut target = usb::open_file(&path).unwrap();
        for (lba, bytes) in encode(&job.table, target.sectors) {
            write_sectors(&mut target.file, lba, &bytes).unwrap();
        }
        let marker = [42; SECTOR as usize];
        write_sectors(&mut target.file, MIB, &marker).unwrap();
        job.stick.layout = sticks::describe(&mut target.file, target.sectors).0;
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        run(job, &cancel, &mut |e| {
            if matches!(e, Event::Stage(Stage::Write)) {
                cancel.store(true, Ordering::Relaxed);
            }
            events.push(e);
        });
        assert!(matches!(
            events.last(),
            Some(Event::Failed(Failure::Cancelled))
        ));
        assert_eq!(gpt::read_sectors(&mut target.file, MIB, 1).unwrap(), marker);
        assert!(
            gpt::read_existing(&mut target.file, target.sectors)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn an_image_cannot_claim_the_saved_data_partition() {
        let (dir, job) = setup("collision", Trust::Unknown, compressed_image());
        let mut target = usb::open_file(&dir.path.join("stick.bin")).unwrap();
        let existing = gpt::data_table(&[("data", 64 * MIB, 96 * MIB - 1)]);
        for (lba, bytes) in encode(&existing, target.sectors) {
            write_sectors(&mut target.file, lba, &bytes).unwrap();
        }
        let claimed = gpt::data_table(&[
            ("ESP", MIB, 9 * MIB - 1),
            ("root-a", 9 * MIB, 25 * MIB - 1),
            ("data", 64 * MIB, 96 * MIB - 1),
        ]);
        let existing = gpt::read_existing(&mut target.file, target.sectors)
            .unwrap()
            .unwrap();
        assert!(gpt::plan(Some(&existing), &claimed, target.sectors, job.guid).is_err());
        assert_eq!(
            gpt::read_existing(&mut target.file, target.sectors).unwrap(),
            Some(existing)
        );
    }

    #[test]
    fn a_replaced_target_is_rejected_even_with_the_same_geometry() {
        let (dir, job) = setup("replacement", Trust::Unknown, compressed_image());
        let path = dir.path.join("stick.bin");
        fs::rename(&path, dir.path.join("original.bin")).unwrap();
        File::create(&path)
            .unwrap()
            .set_len(job.stick.sectors * SECTOR)
            .unwrap();
        assert!(
            matches!(prepare(&job, &AtomicBool::new(false), &mut |_| {}), Err(Failure::Other(error)) if error.contains("changed"))
        );
    }

    #[test]
    fn an_unreadable_local_image_reports_a_file_failure() {
        let (dir, job) = setup("missing", Trust::Unknown, compressed_image());
        fs::remove_file(dir.path.join("mio-test.img.xz")).unwrap();
        assert!(matches!(
            drive(job).last(),
            Some(Event::Failed(Failure::LocalImage(_)))
        ));
    }

    #[test]
    fn a_readback_mismatch_durably_disables_the_partial_image() {
        let (dir, job) = setup("readback", Trust::Unknown, compressed_image());
        let mut target = usb::open_file(&dir.path.join("stick.bin")).unwrap();
        let mut result = None;
        run(job, &AtomicBool::new(false), &mut |event| match event {
            Event::Stage(Stage::ReadBack) => {
                write_sectors(&mut target.file, MIB, &[0xef; SECTOR as usize]).unwrap();
            }
            Event::Failed(error) => result = Some(error),
            _ => {}
        });
        assert!(matches!(result, Some(Failure::Other(error)) if error.contains("does not match")));
        assert_eq!(
            gpt::read_sectors(&mut target.file, MIB, 1).unwrap(),
            [0; SECTOR as usize]
        );
    }

    mod tempdir {
        use std::path::PathBuf;

        pub struct Dir {
            pub path: PathBuf,
        }

        impl Dir {
            pub fn new(name: &str) -> Self {
                let path = std::env::temp_dir()
                    .join(format!("mio-flasher-test-{name}-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&path);
                std::fs::create_dir_all(&path).unwrap();
                Self { path }
            }
        }

        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }
    }
}
