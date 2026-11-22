use std::fmt::Display;
use std::fs;
use std::path::{Path, PathBuf};

pub fn boot_partition() -> Option<PathBuf> {
    boot_partition_in(Path::new("/run/mio/root"), Path::new("/sys/class/block"))
}

fn boot_partition_in(record: &Path, sys: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(record).ok()?;
    let (name, seq) = text.trim().split_once(' ')?;
    if name.is_empty() || seq.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let uevent = fs::read_to_string(sys.join(name).join("uevent")).ok()?;
    uevent
        .lines()
        .any(|line| line.strip_prefix("DISKSEQ=") == Some(seq))
        .then(|| Path::new("/dev").join(name))
}

pub fn parent_disk(partition: &str) -> Option<String> {
    let real = fs::canonicalize(Path::new("/sys/class/block").join(partition)).ok()?;
    if !real.join("partition").exists() {
        return None;
    }
    real.parent()?.file_name()?.to_str().map(str::to_owned)
}

pub fn partition_path(disk: &str, number: impl Display) -> String {
    let separator = if disk.ends_with(|c: char| c.is_ascii_digit()) {
        "p"
    } else {
        ""
    };
    format!("{disk}{separator}{number}")
}

#[cfg(test)]
mod tests {
    use super::{boot_partition_in, partition_path};
    use std::fs;
    use std::path::Path;

    #[test]
    fn boot_partition_needs_the_same_disk_sequence() {
        let dir = std::env::temp_dir().join(format!("mio-boot-part-{}", std::process::id()));
        let sys = dir.join("sys");
        fs::create_dir_all(sys.join("sdb2")).unwrap();
        fs::write(
            sys.join("sdb2/uevent"),
            "DEVNAME=sdb2\nDISKSEQ=9\nPARTNAME=root-a\n",
        )
        .unwrap();
        let record = dir.join("root");
        fs::write(&record, "sdb2 9\n").unwrap();
        assert_eq!(
            boot_partition_in(&record, &sys).as_deref(),
            Some(Path::new("/dev/sdb2"))
        );
        fs::write(&record, "sdb2 4\n").unwrap();
        assert_eq!(boot_partition_in(&record, &sys), None);
        fs::write(&record, "../sdb2 9\n").unwrap();
        assert_eq!(boot_partition_in(&record, &sys), None);
        fs::write(&record, "sdc2 9\n").unwrap();
        assert_eq!(boot_partition_in(&record, &sys), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_partitions_like_the_kernel() {
        assert_eq!(partition_path("/dev/sda", 2), "/dev/sda2");
        assert_eq!(partition_path("/dev/nvme0n1", 3), "/dev/nvme0n1p3");
        assert_eq!(partition_path("/dev/mmcblk0", 2), "/dev/mmcblk0p2");
        assert_eq!(partition_path("/dev/loop7", 1), "/dev/loop7p1");
    }
}
