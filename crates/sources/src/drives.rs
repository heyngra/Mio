use std::path::PathBuf;

use anyhow::Result;

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub name: String,
    pub path: PathBuf,
}

pub fn places() -> Vec<Place> {
    todo!()
}

pub fn mount_host_drives_readonly() -> Result<Vec<Place>> {
    todo!()
}
