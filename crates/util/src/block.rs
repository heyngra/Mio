use std::fmt::Display;
use std::fs;
use std::path::Path;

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
    use super::partition_path;

    #[test]
    fn names_partitions_like_the_kernel() {
        assert_eq!(partition_path("/dev/sda", 2), "/dev/sda2");
        assert_eq!(partition_path("/dev/nvme0n1", 3), "/dev/nvme0n1p3");
        assert_eq!(partition_path("/dev/mmcblk0", 2), "/dev/mmcblk0p2");
        assert_eq!(partition_path("/dev/loop7", 1), "/dev/loop7p1");
    }
}
