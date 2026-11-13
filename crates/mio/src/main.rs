mod args;
mod selftest;
mod update;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use mio_player::PlayerConfig;
use mio_store::machine_id::{machine_id, read_hardware_ids};
use mio_store::{MemoryStore, SecureStore, Store, derive, load_or_create_salt};
use mio_system::stick::Stick;
use mio_ui::{DataState, Deps};

#[cfg(feature = "desktop")]
fn open_folder_store(dir: &Path) -> Arc<dyn Store> {
    match mio_store::SqliteStore::open(&dir.join("mio.db")) {
        Ok(store) => Arc::new(store),
        Err(e) => {
            eprintln!("mio: cannot open the store in {}: {e:#}", dir.display());
            Arc::new(MemoryStore::new())
        }
    }
}

#[cfg(not(feature = "desktop"))]
fn open_folder_store(dir: &Path) -> Arc<dyn Store> {
    eprintln!(
        "mio: this build has no desktop store, so nothing from {} is saved",
        dir.display()
    );
    Arc::new(MemoryStore::new())
}

type Opened = (Arc<dyn Store>, DataState, Option<Stick>, Option<PathBuf>);

fn open_stick_store(mount: &Path) -> Opened {
    let ram = |state| {
        (
            Arc::new(MemoryStore::new()) as Arc<dyn Store>,
            state,
            None,
            None,
        )
    };
    let Some(mut stick) = Stick::find(mount) else {
        eprintln!("mio: no data partition on the stick, so nothing is saved");
        return ram(DataState::NoRoom);
    };
    let root = mount.join("mio");
    let opened = (|| -> anyhow::Result<(SecureStore, PathBuf)> {
        let salt = load_or_create_salt(&root.join("install-salt"))?;
        stick.id = Some(salt.to_vec());
        let machine = machine_id(&read_hardware_ids());
        if machine.is_none() {
            eprintln!(
                "mio: this machine has no usable hardware ID, so its data is not bound to it"
            );
        }
        let keys = derive(machine.as_ref(), &salt);
        let dir = root.join("machines").join(&keys.dir_name);
        Ok((SecureStore::open(&dir, &keys)?, dir))
    })();
    match opened {
        Ok((store, dir)) => {
            store.set_on_detach(mio_ui::refresh);
            (Arc::new(store), DataState::Stick, Some(stick), Some(dir))
        }
        Err(e) => {
            eprintln!("mio: cannot open the saved data on the stick: {e:#}");
            ram(DataState::Failed)
        }
    }
}

fn open_store(args: &args::Args) -> Opened {
    if args.data.is_none()
        && let Some(mount) = std::env::var_os("MIO_STICK").map(PathBuf::from)
    {
        return open_stick_store(&mount);
    }
    let dir = args::data_dir(args.data.clone());
    (open_folder_store(&dir), DataState::Desktop, None, Some(dir))
}

fn main() -> anyhow::Result<ExitCode> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.first().map(String::as_str) == Some("update") {
        return Ok(update::run(&raw[1..]));
    }
    let args = args::parse(raw);
    let (store, data, stick, profile) = open_store(&args);
    for folder in &args.add_folders {
        if let Err(e) = store.add_folder(folder.clone()) {
            eprintln!("mio: cannot add {}: {e:#}", folder.display());
        }
    }
    let player_config = PlayerConfig {
        hwdec: args
            .hwdec
            .clone()
            .unwrap_or_else(|| PlayerConfig::default().hwdec),
        mute: args.mute,
        loop_file: args.looping || args.selftest,
        video_sync: args
            .video_sync
            .clone()
            .unwrap_or_else(|| PlayerConfig::default().video_sync),
    };
    let deps = Deps {
        store,
        player_config,
        open: if args.selftest || args.snapshots.is_some() {
            None
        } else {
            args.input.clone()
        },
        show_stats: args.stats,
        esc_quits: args.esc_quits,
        ignore_input: args.selftest,
        stick,
        data,
        profile,
        snapshots: args.snapshots.clone(),
        snapshot_repo: args.torrent_repo.clone(),
        snapshot_clip: args
            .snapshots
            .is_some()
            .then(|| args.input.clone())
            .flatten(),
    };
    let selftest_input = args.selftest.then(|| args.input.clone()).flatten();
    mio_ui::run(deps, |remote| {
        if args.selftest {
            let args = args.clone();
            std::thread::spawn(move || selftest::run(args, remote, selftest_input));
        }
    })?;
    Ok(ExitCode::from(
        selftest::EXIT_CODE.load(Ordering::SeqCst) as u8
    ))
}
