use std::env;
use std::fs::File;
use std::io::{self, BufRead, IsTerminal, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use mio_flash::gpt::{self, Plan, Table};
use mio_flash::usb::{self, Stick};
use mio_flash::{
    TrackedWrite, disarm, elevate, random_guid, shrink, verify, write_partitions, write_table,
};

use crate::{VERSION, root};

type Image = mio_flash::Image<File>;

const USAGE: &str = "usage: cargo x flash [--disk ID] [--image FILE] [--yes]\n  \
    --disk ID       the USB stick, as listed (a number on Windows, sdb on Linux, disk4 on macOS) (default: pick from the list)\n  \
    --image FILE    the image (default: dist/mio-<version>.img)\n  \
    --yes           write without asking\n  \
    --wipe          erase every partition on the stick instead of keeping them
  \n    --shrink        when the stick is full, shrink its last NTFS/ext4 partition to make room, without asking\n  \
    --target-file FILE  write into a plain file instead of a stick (for testing)";
const NO_STICK: &str =
    "no removable USB stick found (USB hard disks and internal drives are never offered)";

struct Options {
    image: PathBuf,
    disk: Option<String>,
    file: Option<PathBuf>,
    yes: bool,
    shrink: bool,
    wipe: bool,
    relaunched: bool,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut opts = Self {
            image: root().join("dist").join(format!("mio-{VERSION}.img")),
            disk: None,
            file: None,
            yes: false,
            shrink: false,
            wipe: false,
            relaunched: false,
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                elevate::RELAUNCHED => opts.relaunched = true,
                "--image" => opts.image = PathBuf::from(value(&mut args, arg)?),
                "--disk" => opts.disk = Some(value(&mut args, arg)?),
                "--target-file" => opts.file = Some(PathBuf::from(value(&mut args, arg)?)),
                "--yes" => opts.yes = true,
                "--shrink" => opts.shrink = true,
                "--wipe" => opts.wipe = true,
                other => return Err(format!("unknown argument '{other}'\n{USAGE}")),
            }
        }
        if opts.disk.is_some() && opts.file.is_some() {
            return Err(format!(
                "--disk and --target-file cannot be used together\n{USAGE}"
            ));
        }
        Ok(opts)
    }
}

fn value<'a>(args: &mut impl Iterator<Item = &'a String>, flag: &str) -> Result<String, String> {
    args.next()
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value"))
}

fn open_image(path: &Path) -> Result<Image, String> {
    let file = File::open(path).map_err(|e| {
        format!(
            "cannot open the image {}: {e}. Build it first with `cargo x image`",
            path.display()
        )
    })?;
    let len = file
        .metadata()
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?
        .len();
    Image::new(file, len).map_err(|e| format!("{} {e}", path.display()))
}

pub fn run(args: &[String]) -> Result<(), String> {
    let opts = Options::parse(args)?;
    let image = open_image(&opts.image)?;
    if opts.relaunched || opts.file.is_some() || elevate::is_elevated() {
        return write_stick(&opts, image);
    }
    check_sticks(opts.disk.as_deref())?;
    relaunch(args)
}

fn check_sticks(disk: Option<&str>) -> Result<(), String> {
    let sticks = usb::candidates()?;
    match disk {
        Some(id) if !sticks.iter().any(|s| s.id == id) => {
            Err(format!("disk {id} is not a removable USB stick"))
        }
        None if sticks.is_empty() => Err(NO_STICK.into()),
        _ => Ok(()),
    }
}

fn relaunch(args: &[String]) -> Result<(), String> {
    let exe = env::current_exe()
        .map_err(|e| format!("cannot find xtask to start it as administrator: {e}"))?;
    let dir = env::current_dir().map_err(|e| format!("cannot read the current folder: {e}"))?;
    let mut child = vec!["flash".to_string()];
    child.extend(args.iter().cloned());
    child.push(elevate::RELAUNCHED.to_string());
    println!("{}", elevate::EXPLAIN);
    match elevate::run_elevated(&exe, &child, &dir)? {
        0 => Ok(()),
        code => Err(format!(
            "the write did not complete (the admin window exited with code {code}); its window shows why"
        )),
    }
}

fn write_stick(opts: &Options, mut image: Image) -> Result<(), String> {
    let mut stick = match (opts.disk.as_deref(), &opts.file) {
        (Some(id), _) => usb::open(id)?,
        (None, Some(path)) => usb::open_file(path)?,
        (None, None) => choose_stick()?,
    };

    let existing = if opts.wipe {
        println!("--wipe: every partition on the stick is erased");
        None
    } else {
        gpt::read_existing(&mut stick.file, stick.sectors)?
    };
    let guid = random_guid()?;
    let mut plan = gpt::plan(existing.as_ref(), &image.table, stick.sectors, guid);
    let mut resize = None;
    if let Some(table) = &existing {
        let short = plan.as_ref().map_or(true, |p| !p.notes.is_empty());
        if short
            && let Some((target, last, shrunk)) = offer_shrink(opts, &image, &mut stick, table)?
        {
            plan = gpt::plan(Some(&shrunk), &image.table, stick.sectors, guid);
            resize = Some((target, last, shrunk));
        }
    }
    let plan = plan?;
    let writes = gpt::encode(&plan.table, stick.sectors);
    show_plan(
        &opts.image,
        &image,
        &stick,
        existing.as_ref(),
        &plan,
        opts.wipe,
    );
    confirm(&stick, opts.yes)?;

    if !opts.wipe && gpt::read_existing(&mut stick.file, stick.sectors)? != existing {
        return Err("the stick's partition layout changed before writing".into());
    }
    let mut on_disk = existing;
    if let Some((target, last, shrunk)) = resize {
        image
            .source
            .seek(SeekFrom::Start(0))
            .map_err(|e| e.to_string())?;
        let mut readable = io::BufReader::new(&mut image.source);
        if io::copy(&mut readable, &mut io::sink())
            .map_err(|e| format!("cannot read the image before resizing: {e}"))?
            != image.sectors * gpt::SECTOR
        {
            return Err("the image size changed before resizing".into());
        }
        let verified = gpt::read_image(&mut image.source)?;
        if verified != (image.table.clone(), image.sectors) {
            return Err("the image partition table changed before resizing".into());
        }
        if stick.shrink(&target, last)?.table_resized() {
            let id = stick.id.clone().ok_or("only a real stick can be shrunk")?;
            let reopened = usb::open(&id)?;
            reopened.check_identity(&stick.identity, stick.sectors)?;
            stick = reopened;
            on_disk = Some(shrunk);
        } else {
            println!(
                "Filesystem resized. Its partition keeps its original size until the new table is written."
            );
        }
    }
    stick.lock_volumes()?;
    if !opts.wipe && gpt::read_existing(&mut stick.file, stick.sectors)? != on_disk {
        return Err("the stick's partition layout changed before writing".into());
    }
    image
        .source
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("cannot read {}: {e}", opts.image.display()))?;
    let mut output = TrackedWrite::new(&mut stick.file);
    let written = write_partitions(
        &mut io::BufReader::new(&mut image.source),
        &mut output,
        &plan,
        &mut announce,
        &AtomicBool::new(false),
    );
    let damaged = output.attempted();
    let result = written.map_err(String::from).and_then(|_| {
        write_table(&mut stick.file, &writes)?;
        stick.sync()?;
        println!("verifying");
        verify(&mut image.source, &mut stick.file, &plan, &writes)
    });
    if let Err(error) = result {
        if damaged {
            let disabled = disarm(&mut stick.file, &plan);
            let synced = stick.sync();
            if let Err(cleanup) = disabled.and(synced) {
                return Err(format!(
                    "{error}. Could not safely disable the partial image: {cleanup}"
                ));
            }
        }
        return Err(error);
    }
    if let Err(error) = stick.refresh_partitions() {
        eprintln!(
            "The image was verified. The system could not reread the partition table: {error}"
        );
    }
    let kept = plan.table.used().count() - plan.placed.len();
    println!(
        "done: {} is bootable; {kept} other partition(s) kept as they were",
        stick.label
    );
    println!("Eject the stick before unplugging it.");
    Ok(())
}

fn offer_shrink(
    opts: &Options,
    image: &Image,
    stick: &mut Stick,
    table: &Table,
) -> Result<Option<(shrink::Target, u64, Table)>, String> {
    let target = match shrink::find(table, &mut stick.file) {
        Ok(target) => target,
        Err(why) => {
            println!("note: the stick is short of room and nothing can be shrunk: {why}");
            return Ok(None);
        }
    };
    let (full, minimum) = gpt::needs(&image.table, stick.sectors);
    let Some((need, new_last)) = [full, minimum].into_iter().find_map(|need| {
        shrink::propose(&target, need, stick.sectors)
            .ok()
            .map(|last| (need, last))
    }) else {
        println!(
            "note: the stick is short of room and {} cannot be shrunk enough",
            target.name
        );
        return Ok(None);
    };
    println!(
        "making room: shrink {} ({}, {}) from {} to {}; its files stay, but back them up first if they matter",
        target.name,
        target.fs.name(),
        stick.label,
        gpt::size(target.last - target.first + 1),
        gpt::size(new_last - target.first + 1),
    );
    if need == minimum && minimum != full {
        println!(
            "  (this leaves no room for the second system slot, so updates will have no fallback)"
        );
    }
    if !opts.shrink {
        if !io::stdin().is_terminal() {
            println!(
                "note: not a terminal, pass --shrink to allow it; continuing without shrinking"
            );
            return Ok(None);
        }
        if ask("type shrink to do it, anything else to skip: ")? != "shrink" {
            return Ok(None);
        }
    }
    let shrunk = gpt::with_last(table, target.index, new_last);
    Ok(Some((target, new_last, shrunk)))
}

fn choose_stick() -> Result<Stick, String> {
    let sticks = usb::candidates()?;
    if sticks.is_empty() {
        return Err(NO_STICK.into());
    }
    println!("removable USB sticks:");
    for stick in &sticks {
        println!(
            "  {:<8} {:<32} {}",
            stick.id,
            stick.model,
            gpt::size(stick.sectors)
        );
    }
    if !io::stdin().is_terminal() {
        return Err("pass --disk ID to choose one of the sticks above".into());
    }
    let answer = ask("disk: ")?;
    let Some(selected) = sticks.iter().find(|s| s.id == answer) else {
        return Err(format!("'{answer}' is not one of the sticks above"));
    };
    let stick = usb::open(&answer)?;
    stick.check_identity(&selected.identity, selected.sectors)?;
    Ok(stick)
}

fn ask(prompt: &str) -> Result<String, String> {
    print!("{prompt}");
    io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("cannot read the answer: {e}"))?;
    Ok(line.trim().to_string())
}

fn show_plan(
    path: &Path,
    image: &Image,
    stick: &Stick,
    existing: Option<&Table>,
    plan: &Plan,
    wiped: bool,
) {
    println!("image   {} ({})", path.display(), gpt::size(image.sectors));
    println!("stick   {}", stick.label);
    match existing {
        None if wiped => println!("partitions on the stick now: all erased (--wipe)"),
        None => println!("partition table: none, the stick is blank"),
        Some(table) => {
            println!("partitions on the stick now:");
            for entry in table.used() {
                let replaced = image.table.used().any(|p| p.name() == entry.name());
                let fate = if replaced {
                    "replaced by the image"
                } else {
                    "kept, not written"
                };
                println!(
                    "  {:<12} {:>10}   {fate}",
                    entry.name(),
                    gpt::size(entry.sectors())
                );
            }
        }
    }
    println!("written to the stick:");
    for p in &plan.placed {
        let what = if p.from.is_some() {
            ""
        } else {
            "  (reserved, empty)"
        };
        println!(
            "  {:<12} {:>10}   at {}{what}",
            p.name,
            gpt::size(p.sectors),
            gpt::size(p.to)
        );
    }
    for note in &plan.notes {
        println!("note: {note}");
    }
}

fn confirm(stick: &Stick, yes: bool) -> Result<(), String> {
    if yes {
        return Ok(());
    }
    if !io::stdin().is_terminal() {
        return Err("not a terminal: pass --yes to write without asking".into());
    }
    let word = stick.id.clone().unwrap_or_else(|| "yes".to_string());
    let answer = ask(&format!(
        "type {word} to write the image to {}: ",
        stick.label
    ))?;
    if answer == word {
        Ok(())
    } else {
        Err("not confirmed, nothing was written".into())
    }
}

fn announce(progress: mio_flash::Progress) {
    if progress.sectors_done != 0 {
        return;
    }
    let p = progress.placed;
    let verb = if p.from.is_some() {
        "writing"
    } else {
        "reserving"
    };
    println!("{verb} {} ({})", p.name, gpt::size(p.sectors));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_refuse_disk_and_file_together() {
        let args: Vec<String> = ["--disk", "2", "--target-file", "x.img"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(Options::parse(&args).is_err());
    }
}
