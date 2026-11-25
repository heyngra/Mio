use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::{Result, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Control, Manifest, Progress};

pub const CHECK_BOOT: &str = "update.check_boot";
pub const MARK_GOOD: &str = "update.mark_good";
pub const TRIAL_NOW: &str = "update.trial_now";
pub const REJECT_TRIAL: &str = "update.reject_trial";
pub const FORGET_FAILED: &str = "update.forget_failed_trial";
pub const SLOTS: &str = "update.slots";
pub const ROLL_BACK: &str = "update.roll_back";
pub const STAGE: &str = "update.stage";
pub const ARM: &str = "update.arm";
pub const INSTALL: &str = "update.install";
pub const BACKUP: &str = "update.backup";
pub const DROP_BACKUP: &str = "update.drop_backup";

const STICK: &str = "/run/mio/stick";
const REMEMBERED: &str = "mio-staged.json";

#[derive(Serialize, Deserialize)]
pub(crate) struct Source {
    pub base: String,
    pub pin: Option<String>,
    pub manifest: Manifest,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Stage {
    pub source: Source,
    pub from: u64,
}

#[derive(Serialize, Deserialize)]
enum Note {
    Progress(Progress),
    Saved(u64),
}

pub(crate) fn source(base: &str, pin: Option<&str>, manifest: &Manifest) -> Source {
    Source {
        base: base.to_owned(),
        pin: pin.map(str::to_owned),
        manifest: manifest.clone(),
    }
}

pub(crate) fn follow<A: Serialize, R: DeserializeOwned>(
    op: &str,
    args: &A,
    stop: Option<&AtomicBool>,
    progress: &mut dyn FnMut(Progress),
    saved: &mut dyn FnMut(u64),
) -> Result<R> {
    mio_helper::stream(
        op,
        args,
        stop,
        &mut |event| match serde_json::from_value(event) {
            Ok(Note::Progress(p)) => progress(p),
            Ok(Note::Saved(at)) => saved(at),
            Err(_) => {}
        },
    )
}

pub(crate) fn backup_remote(mount: &Path) -> Result<()> {
    match mio_helper::call::<_, Result<(), (bool, String)>>(BACKUP, &mount)? {
        Ok(()) => Ok(()),
        Err((true, why)) => Err(std::io::Error::new(std::io::ErrorKind::StorageFull, why).into()),
        Err((false, why)) => bail!("{why}"),
    }
}

fn the_stick(mount: &Path) -> Result<()> {
    if mount != Path::new(STICK) {
        bail!("{} is not the stick", mount.display());
    }
    Ok(())
}

fn remembered_path() -> PathBuf {
    let stick = Path::new(STICK);
    if stick.join("mio").is_dir() {
        stick.join(REMEMBERED)
    } else {
        Path::new("/run/mio").join(REMEMBERED)
    }
}

fn remember(manifest: &Manifest) {
    let path = remembered_path();
    let written = serde_json::to_vec(manifest)
        .map_err(std::io::Error::other)
        .and_then(|body| std::fs::write(&path, body));
    if let Err(e) = written {
        eprintln!("mio-helper: cannot remember the staged update: {e}");
    }
}

fn remembered() -> Option<Manifest> {
    serde_json::from_slice(&std::fs::read(remembered_path()).ok()?).ok()
}

fn developer_mode_on() -> bool {
    mio_store::devmode::mode_here() == mio_store::devmode::Mode::On
}

fn pin_allowed(pin: &str, peer: u32) -> bool {
    developer_mode_on()
        && (peer == 0
            || mio_store::devmode::pinned_by_devd(pin, mio_util::time::unix_now().max(0) as u64))
}

fn fetched(source: &Source, peer: u32) -> Result<Manifest> {
    match &source.pin {
        Some(pin) if pin_allowed(pin, peer) => crate::fetch_manifest(&source.base, Some(pin)),
        Some(_) => bail!("an update sent from a PC needs developer mode"),
        None => crate::fetch_signed_manifest(&source.base, developer_mode_on()),
    }
}

pub(crate) fn trusted(source: &Source, peer: u32) -> Result<()> {
    if fetched(source, peer)? != source.manifest {
        bail!("the update is not the one the release offers");
    }
    Ok(())
}

fn newer(source: &Source) -> Result<()> {
    let running = crate::feed::running_version();
    if source.pin.is_none() && !crate::feed::is_newer(&source.manifest.version, &running) {
        bail!(
            "Mio {} is not newer than the running {running}",
            source.manifest.version
        );
    }
    Ok(())
}

fn trusted_for_arming(source: &Source) -> Result<()> {
    if source.pin.is_some() {
        bail!("a staged update comes from a release");
    }
    if remembered().as_ref() == Some(&source.manifest) {
        return Ok(());
    }
    trusted(source, 0)
}

fn backup_here(mount: &Path) -> Result<(), (bool, String)> {
    let initial = crate::backup_data_here(mount);
    if let Err(e) = &initial
        && crate::is_out_of_space(e)
    {
        let grown =
            crate::backup_shortfall(mount).and_then(|more| crate::Stick::find()?.grow_data(more));
        match grown {
            Ok(()) => {
                return crate::backup_data_here(mount)
                    .map_err(|e| (crate::is_out_of_space(&e), format!("{e:#}")));
            }
            Err(why) => eprintln!("mio: cannot use unused USB space for the backup: {why:#}"),
        }
    }
    initial.map_err(|e| (crate::is_out_of_space(&e), format!("{e:#}")))
}

pub fn serve(op: &str, args: Value, ctx: &mut mio_helper::Ctx) -> Option<Result<Value>> {
    let peer = ctx.peer;
    let ctx = std::cell::RefCell::new(ctx);
    let stop = ctx.borrow().stop();
    let mut progress = |p: Progress| {
        ctx.borrow_mut().event(Note::Progress(p));
    };
    let mut saved = |at: u64| {
        ctx.borrow_mut().event(Note::Saved(at));
    };
    Some(match op {
        CHECK_BOOT => crate::check_boot_here().and_then(mio_helper::reply),
        MARK_GOOD => crate::mark_good_here().and_then(mio_helper::reply),
        TRIAL_NOW => crate::trial_now_here().and_then(mio_helper::reply),
        REJECT_TRIAL => crate::reject_trial_here().and_then(mio_helper::reply),
        FORGET_FAILED => crate::forget_failed_trial_here().and_then(mio_helper::reply),
        SLOTS => crate::slots_here().and_then(mio_helper::reply),
        ROLL_BACK => crate::roll_back_here().and_then(mio_helper::reply),
        STAGE => mio_helper::args::<Stage>(args).and_then(|s| {
            if s.source.pin.is_some() {
                bail!("a staged update comes from a release");
            }
            newer(&s.source)?;
            trusted(&s.source, peer)?;
            remember(&s.source.manifest);
            let mut ctl = Control {
                progress: &mut progress,
                saved: &mut saved,
                stop: &stop,
            };
            crate::stage_on_stick_here(&s.source.base, &s.source.manifest, s.from, &mut ctl)
                .and_then(mio_helper::reply)
        }),
        ARM => mio_helper::args::<Source>(args).and_then(|s| {
            newer(&s)?;
            trusted_for_arming(&s)?;
            crate::arm_on_stick_here(&s.manifest, &mut progress)?;
            let _ = std::fs::remove_file(remembered_path());
            mio_helper::reply(())
        }),
        INSTALL => mio_helper::args::<Source>(args).and_then(|s| {
            newer(&s)?;
            trusted(&s, peer)?;
            if s.pin.is_some() {
                let _ = std::fs::remove_file(mio_store::devmode::PIN);
            }
            crate::install_on_stick_here(&s.base, &s.manifest, &mut progress)
                .and_then(mio_helper::reply)
        }),
        BACKUP => mio_helper::args::<PathBuf>(args).and_then(|mount| {
            the_stick(&mount)?;
            mio_helper::reply(backup_here(&mount))
        }),
        DROP_BACKUP => mio_helper::args::<PathBuf>(args).and_then(|mount| {
            the_stick(&mount)?;
            if peer != 0 {
                bail!("removing recovery data requires system administrator access");
            }
            crate::drop_backup_here(&mount);
            mio_helper::reply(())
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backups_go_only_to_the_stick() {
        assert!(the_stick(Path::new(STICK)).is_ok());
        assert!(the_stick(Path::new("/")).is_err());
    }

    #[test]
    fn a_release_must_be_newer_unless_devd_sent_it() {
        let manifest: Manifest = serde_json::from_value(serde_json::json!({
            "version": crate::feed::DEV_VERSION,
            "kernel": "0123456789abcdef",
            "root": {"size": 1, "sha256": "a"},
            "vmlinuz": {"size": 1, "sha256": "a"},
            "initrd": {"size": 1, "sha256": "a"},
        }))
        .unwrap();
        let mut s = source("http://x/", None, &manifest);
        assert!(newer(&s).is_err());
        s.manifest.version = "999.0.0".into();
        assert!(newer(&s).is_ok());
        s.manifest.version = crate::feed::DEV_VERSION.into();
        s.pin = Some("p".into());
        assert!(newer(&s).is_ok());
    }

    #[test]
    fn a_request_without_a_source_is_refused() {
        assert!(mio_helper::args::<Source>(Value::Null).is_err());
    }
}
