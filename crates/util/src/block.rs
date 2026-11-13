use std::fs;
use std::path::Path;

pub fn parent_disk(partition: &str) -> Option<String> {
    let real = fs::canonicalize(Path::new("/sys/class/block").join(partition)).ok()?;
    if !real.join("partition").exists() {
        return None;
    }
    real.parent()?.file_name()?.to_str().map(str::to_owned)
}
