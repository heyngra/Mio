use std::env;
use std::fs::File;
use std::io::{self, BufRead, IsTerminal, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::elevate;
use crate::gpt::{self, Plan, SECTOR, Table};
use crate::shrink;
use crate::usb::{self, Stick};
use crate::{VERSION, root};

const USAGE: &str = "usage: cargo x flash [--disk ID] [--image FILE] [--yes]\n  \
    --disk ID       the USB stick, as listed (a number on Windows, sdb on Linux, disk4 on macOS) (default: pick from the list)\n  \
    --image FILE    the image (default: dist/mio-<version>.img)\n  \
    --yes           write without asking\n  \
    --wipe          erase every partition on the stick instead of keeping them
  \n    --shrink        when the stick is full, shrink its last NTFS/ext4 partition to make room, without asking\n  \
    --target-file FILE  write into a plain file instead of a stick (for testing)";
const NO_STICK: &str =
    "no removable USB stick found (USB hard disks and internal drives are never offered)";
const CHUNK_SECTORS: u64 = 2048;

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

struct Image {
    file: File,
    table: Table,
    sectors: u64,
}

impl Image {
    fn open(path: &Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| {
            format!(
                "cannot open the image {}: {e}. Build it first with `cargo x image`",
                path.display()
            )
        })?;
        let len = file
            .metadata()
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?
            .len();
        if len == 0 || len % SECTOR != 0 {
            return Err(format!(
                "{} is not a disk image ({len} bytes)",
                path.display()
            ));
        }
        let sectors = len / SECTOR;
        let table = gpt::read_primary(&mut file)
            .map_err(|e| format!("{} has no usable partition table: {e}", path.display()))?;
        Ok(Self {
            file,
            table,
            sectors,
        })
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    let opts = Options::parse(args)?;
    let image = Image::open(&opts.image)?;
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

    let mut existing = if opts.wipe {
        println!("--wipe: every partition on the stick is erased");
        None
    } else {
        gpt::read_existing(&mut stick.file, stick.sectors)?
    };
    let guid = random_guid()?;
    let mut plan = gpt::plan(existing.as_ref(), &image.table, stick.sectors, guid);
    if let Some(table) = existing.clone() {
        let short = plan.as_ref().map_or(true, |p| !p.notes.is_empty());
        if short && let Some(shrunk) = offer_shrink(opts, &image, &mut stick, &table)? {
            existing = Some(shrunk);
            plan = gpt::plan(existing.as_ref(), &image.table, stick.sectors, guid);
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

    stick.lock_volumes()?;
    write_partitions(&mut image.file, &mut stick.file, &plan)?;
    write_table(&mut stick.file, &writes)?;
    stick.finish()?;

    println!("verifying");
    verify(&mut image.file, &mut stick.file, &plan, &writes)?;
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
) -> Result<Option<Table>, String> {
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
    let updated = stick.shrink(&target, new_last)?;
    if updated {
        let id = stick.id.clone().ok_or("only a real stick can be shrunk")?;
        *stick = usb::open(&id)?;
        gpt::read_existing(&mut stick.file, stick.sectors)
    } else {
        Ok(Some(gpt::with_last(table, target.index, new_last)))
    }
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
    if !sticks.iter().any(|s| s.id == answer) {
        return Err(format!("'{answer}' is not one of the sticks above"));
    }
    usb::open(&answer)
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

fn random_guid() -> Result<[u8; 16], String> {
    let bytes = mio_util::random::random_bytes(16)
        .map_err(|e| format!("cannot get random bytes for the disk GUID: {e}"))?;
    Ok(bytes.try_into().expect("sixteen bytes"))
}

fn write_partitions<I: Read + Seek, D: Write + Seek>(
    image: &mut I,
    disk: &mut D,
    plan: &Plan,
) -> Result<(), String> {
    for p in &plan.placed {
        let result = match p.from {
            Some(from) => {
                println!("writing {} ({})", p.name, gpt::size(p.sectors));
                transfer(image, from, disk, p.to, p.sectors)
            }
            None => {
                println!("reserving {} ({})", p.name, gpt::size(p.sectors));
                clear(disk, p.to, p.sectors.min(gpt::CLEAR_SECTORS))
            }
        };
        result.map_err(|e| {
            format!("writing {} failed ({e}); the stick is not bootable until the flash completes, so run the command again", p.name)
        })?;
    }
    Ok(())
}

fn write_table<D: Write + Seek>(disk: &mut D, writes: &[(u64, Vec<u8>)]) -> Result<(), String> {
    for (lba, bytes) in writes {
        gpt::write_sectors(disk, *lba, bytes)
            .map_err(|e| format!("writing the partition table failed: {e}"))?;
    }
    Ok(())
}

fn verify<I: Read + Seek, D: Read + Seek>(
    image: &mut I,
    disk: &mut D,
    plan: &Plan,
    writes: &[(u64, Vec<u8>)],
) -> Result<(), String> {
    for p in &plan.placed {
        let same = match p.from {
            Some(from) => matches_image(image, from, disk, p.to, p.sectors),
            None => is_clear(disk, p.to, p.sectors.min(gpt::CLEAR_SECTORS)),
        }
        .map_err(|e| format!("reading the stick back failed: {e}"))?;
        if !same {
            return Err(format!(
                "{} on the stick does not match the image; run the command again",
                p.name
            ));
        }
    }
    for (lba, bytes) in writes {
        let got = gpt::read_sectors(disk, *lba, bytes.len() as u64 / SECTOR)?;
        if got != *bytes {
            return Err(format!(
                "the partition table on the stick does not match at sector {lba}; run the command again"
            ));
        }
    }
    Ok(())
}

fn clear<D: Write + Seek>(dst: &mut D, to: u64, sectors: u64) -> io::Result<()> {
    dst.seek(SeekFrom::Start(to * SECTOR))?;
    dst.write_all(&vec![0u8; (sectors * SECTOR) as usize])
}

fn is_clear<D: Read + Seek>(disk: &mut D, to: u64, sectors: u64) -> io::Result<bool> {
    disk.seek(SeekFrom::Start(to * SECTOR))?;
    let mut buf = vec![0u8; (sectors * SECTOR) as usize];
    disk.read_exact(&mut buf)?;
    Ok(buf.iter().all(|&b| b == 0))
}

fn transfer<I: Read + Seek, D: Write + Seek>(
    src: &mut I,
    from: u64,
    dst: &mut D,
    to: u64,
    sectors: u64,
) -> io::Result<()> {
    src.seek(SeekFrom::Start(from * SECTOR))?;
    dst.seek(SeekFrom::Start(to * SECTOR))?;
    let mut buf = vec![0u8; (CHUNK_SECTORS * SECTOR) as usize];
    let mut left = sectors;
    while left > 0 {
        let n = left.min(CHUNK_SECTORS);
        let chunk = &mut buf[..(n * SECTOR) as usize];
        src.read_exact(chunk)?;
        dst.write_all(chunk)?;
        left -= n;
    }
    Ok(())
}

fn matches_image<I: Read + Seek, D: Read + Seek>(
    image: &mut I,
    from: u64,
    disk: &mut D,
    to: u64,
    sectors: u64,
) -> io::Result<bool> {
    image.seek(SeekFrom::Start(from * SECTOR))?;
    disk.seek(SeekFrom::Start(to * SECTOR))?;
    let mut a = vec![0u8; (CHUNK_SECTORS * SECTOR) as usize];
    let mut b = vec![0u8; a.len()];
    let mut left = sectors;
    while left > 0 {
        let n = left.min(CHUNK_SECTORS) as usize * SECTOR as usize;
        image.read_exact(&mut a[..n])?;
        disk.read_exact(&mut b[..n])?;
        if a[..n] != b[..n] {
            return Ok(false);
        }
        left -= n as u64 / SECTOR;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::gpt::{encode, read_existing, test_entry, test_table, write_sectors};

    const STICK_SECTORS: u64 = 16_384;
    const DATA_FILL: u8 = 0xD0;

    fn disk(total: u64, parts: &[(&str, u64, u64, u8)]) -> (Cursor<Vec<u8>>, Table) {
        let table = test_table(
            &parts
                .iter()
                .map(|&(name, first, sectors, _)| test_entry(name, first, first + sectors - 1))
                .collect::<Vec<_>>(),
        );
        let mut bytes = vec![0u8; (total * SECTOR) as usize];
        for &(_, first, sectors, fill) in parts {
            bytes[(first * SECTOR) as usize..((first + sectors) * SECTOR) as usize].fill(fill);
        }
        let mut cursor = Cursor::new(bytes);
        for (lba, sectors) in encode(&table, total) {
            write_sectors(&mut cursor, lba, &sectors).unwrap();
        }
        (cursor, table)
    }

    fn image() -> (Cursor<Vec<u8>>, Table) {
        disk(
            8192,
            &[("ESP", 2048, 1024, 0xE5), ("root-a", 4096, 512, 0xA7)],
        )
    }

    fn sectors(bytes: &[u8], first: u64, count: u64) -> &[u8] {
        &bytes[(first * SECTOR) as usize..((first + count) * SECTOR) as usize]
    }

    #[test]
    fn image_goes_in_and_the_data_partition_is_untouched() {
        let (mut image, image_table) = image();
        let (mut stick, existing) = disk(
            STICK_SECTORS,
            &[
                ("ESP", 2048, 2048, 0x11),
                ("root-a", 4096, 1024, 0x22),
                ("data", 8192, 4096, DATA_FILL),
            ],
        );
        let before = stick.get_ref().clone();
        let found = read_existing(&mut stick, STICK_SECTORS).unwrap();
        assert_eq!(found.as_ref(), Some(&existing));

        let planned = gpt::plan(found.as_ref(), &image_table, STICK_SECTORS, [9; 16]).unwrap();
        let writes = encode(&planned.table, STICK_SECTORS);
        write_partitions(&mut image, &mut stick, &planned).unwrap();
        write_table(&mut stick, &writes).unwrap();
        verify(&mut image, &mut stick, &planned, &writes).unwrap();

        let after = stick.get_ref();
        assert_eq!(
            sectors(after, 8192, 4096),
            sectors(&before, 8192, 4096),
            "data partition changed"
        );
        assert!(sectors(after, 8192, 4096).iter().all(|&b| b == DATA_FILL));
        assert_eq!(
            sectors(after, 2048, 1024),
            sectors(image.get_ref(), 2048, 1024),
            "ESP differs from the image"
        );
        assert_eq!(
            sectors(after, 4096, 512),
            sectors(image.get_ref(), 4096, 512),
            "root-a differs from the image"
        );

        let table_now = read_existing(&mut stick, STICK_SECTORS).unwrap().unwrap();
        assert!(table_now.entries.contains(&test_entry("data", 8192, 12287)));
        assert_eq!(table_now, planned.table);
    }

    #[test]
    fn blank_stick_gets_a_bootable_image_layout() {
        let (mut image, image_table) = image();
        let mut stick = Cursor::new(vec![0u8; (STICK_SECTORS * SECTOR) as usize]);
        assert!(read_existing(&mut stick, STICK_SECTORS).unwrap().is_none());

        let planned = gpt::plan(None, &image_table, STICK_SECTORS, [3; 16]).unwrap();
        let writes = encode(&planned.table, STICK_SECTORS);
        write_partitions(&mut image, &mut stick, &planned).unwrap();
        write_table(&mut stick, &writes).unwrap();
        verify(&mut image, &mut stick, &planned, &writes).unwrap();

        let table_now = read_existing(&mut stick, STICK_SECTORS).unwrap().unwrap();
        let names: Vec<String> = table_now.used().map(|e| e.name()).collect();
        assert_eq!(names, ["ESP", "root-a", "root-b"]);
    }

    #[test]
    fn a_stick_full_of_user_partitions_is_refused_before_any_write() {
        let (_, image_table) = image();
        let (mut stick, existing) = disk(
            STICK_SECTORS,
            &[("Basic data", 2048, STICK_SECTORS - 2048 - 34, 0x5A)],
        );
        let found = read_existing(&mut stick, STICK_SECTORS).unwrap();
        assert_eq!(found.as_ref(), Some(&existing));
        let err = gpt::plan(found.as_ref(), &image_table, STICK_SECTORS, [1; 16]).unwrap_err();
        assert!(err.contains("no room"), "{err}");
    }

    #[test]
    fn options_refuse_disk_and_file_together() {
        let args: Vec<String> = ["--disk", "2", "--target-file", "x.img"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(Options::parse(&args).is_err());
    }
}
