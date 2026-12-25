use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, PoisonError, RwLock};

use anyhow::Result;
use serde_json::Value;

static DRIVES: RwLock<()> = RwLock::new(());

fn changes_partitions(op: &str) -> bool {
    op.starts_with("stick.partitions.") && op != mio_system::privileged::PARTITIONS_INSPECT
}

fn dispatch(op: &str, args: Value, ctx: &mut mio_helper::Ctx) -> Result<Value> {
    if op == mio_system::privileged::POWER && mio_update::writing_in_place() {
        anyhow::bail!("the update is being written to the stick");
    }
    if op == mio_system::privileged::POWER && mio_system::partitions::changing() {
        anyhow::bail!("the partitions of the stick are being changed");
    }
    let changes = changes_partitions(op);
    if changes && mio_update::writing_in_place() {
        anyhow::bail!("an update is running; try again when it is done");
    }
    let _alone = changes.then(|| DRIVES.write().unwrap_or_else(PoisonError::into_inner));
    let _drives = op
        .starts_with("drives.")
        .then(|| DRIVES.read().unwrap_or_else(PoisonError::into_inner));
    if let Some(done) = mio_sources::privileged::serve(op, args.clone()) {
        return done;
    }
    if let Some(done) = mio_system::privileged::serve(op, args.clone(), ctx) {
        return done;
    }
    if let Some(done) = mio_update::privileged::serve(op, args.clone(), ctx) {
        return done;
    }
    if let Some(done) = mio_vpn::serve(op, args) {
        return done;
    }
    if let Some(done) = mio_store::machine_id::serve(op) {
        return done;
    }
    mio_helper::unknown(op)
}

pub fn run() -> ExitCode {
    let Some((uid, gid)) = mio_util::session::owner() else {
        eprintln!("mio-helper: there is no {} user", mio_util::session::USER);
        return ExitCode::FAILURE;
    };
    mio_system::privileged::remember_stick_salt();
    let handler: Arc<mio_helper::Handler> = Arc::new(dispatch);
    match mio_helper::serve(Path::new(mio_helper::SOCKET), vec![uid], Some(gid), handler) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mio-helper: {e:#}");
            ExitCode::FAILURE
        }
    }
}
