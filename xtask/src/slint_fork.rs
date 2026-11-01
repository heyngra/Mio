use std::fs;
use std::process::Command;

use crate::setup::{download, fresh_dir, sha256, system_tar};
use crate::{root, run};

const CRATE: &str = "i-slint-core";
const VERSION: &str = "1.18.1";
const SHA256: &str = "ed2ea15059d70bc31b1a8b1eb4c34f2c5df04cb7e53f36179b43c0261231d646";

pub fn run_task(_: &[String]) -> Result<(), String> {
    let root = root();
    let downloads = root.join(".local/downloads");
    fs::create_dir_all(&downloads).map_err(|e| e.to_string())?;
    let file = format!("{CRATE}-{VERSION}.crate");
    let archive = downloads.join(&file);
    if !archive.is_file() || sha256(&archive)? != SHA256 {
        println!("downloading {file}");
        download(
            &format!("https://static.crates.io/crates/{CRATE}/{file}"),
            &archive,
        )?;
        if sha256(&archive)? != SHA256 {
            let _ = fs::remove_file(&archive);
            return Err(format!(
                "{file} failed its SHA-256 check and was removed; run the command again"
            ));
        }
    }

    let vendor = root.join("vendor").join(CRATE);
    fresh_dir(&vendor)?;
    run(Command::new(system_tar())
        .arg("-xzf")
        .arg(&archive)
        .arg("--strip-components=1")
        .arg("-C")
        .arg(&vendor))?;

    let mut patches: Vec<_> = fs::read_dir(root.join("slint-fork/patches"))
        .map_err(|e| format!("cannot read slint-fork/patches: {e}"))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "patch"))
        .collect();
    patches.sort();
    for patch in &patches {
        run(Command::new("git")
            .current_dir(&root)
            .arg("apply")
            .arg(format!("--directory=vendor/{CRATE}"))
            .arg(patch))?;
    }
    println!(
        "vendor/{CRATE} = {CRATE} {VERSION} + {} patch(es)",
        patches.len()
    );
    Ok(())
}
