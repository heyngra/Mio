mod args;
mod selftest;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use animeos_player::PlayerConfig;
use animeos_store::machine_id::{machine_id, read_hardware_ids};
use animeos_store::{MemoryStore, SecureStore, SqliteStore, Store, derive, load_or_create_salt};
use animeos_system::stick::Stick;
use animeos_ui::{DataState, Deps};

const EXIT_RESTART: u8 = 10;

fn open_folder_store(dir: &Path) -> Arc<dyn Store> {
    match SqliteStore::open(&dir.join("animeos.db")) {
        Ok(store) => Arc::new(store),
        Err(e) => {
            eprintln!("animeos: cannot open the store in {}: {e:#}", dir.display());
            Arc::new(MemoryStore::new())
        }
    }
}

fn open_stick_store(mount: &Path) -> (Arc<dyn Store>, DataState, Option<Stick>) {
    let ram = |state| (Arc::new(MemoryStore::new()) as Arc<dyn Store>, state, None);
    let Some(stick) = Stick::find(mount) else {
        eprintln!("animeos: no data partition on the stick, so nothing is saved");
        return ram(DataState::NoRoom);
    };
    let root = mount.join("animeos");
    let opened = (|| -> anyhow::Result<SecureStore> {
        let salt = load_or_create_salt(&root.join("install-salt"))?;
        let machine = machine_id(&read_hardware_ids());
        if machine.is_none() {
            eprintln!(
                "animeos: this machine has no usable hardware ID, so its data is not bound to it"
            );
        }
        let keys = derive(machine.as_ref(), &salt);
        SecureStore::open(&root.join("machines").join(&keys.dir_name), &keys)
    })();
    match opened {
        Ok(store) => {
            store.set_on_detach(animeos_ui::refresh);
            (Arc::new(store), DataState::Stick, Some(stick))
        }
        Err(e) => {
            eprintln!("animeos: cannot open the saved data on the stick: {e:#}");
            ram(DataState::Failed)
        }
    }
}

fn open_store(args: &args::Args) -> (Arc<dyn Store>, DataState, Option<Stick>) {
    if args.data.is_none()
        && let Some(mount) = std::env::var_os("ANIMEOS_STICK").map(PathBuf::from)
    {
        return open_stick_store(&mount);
    }
    (
        open_folder_store(&args::data_dir(args.data.clone())),
        DataState::Desktop,
        None,
    )
}

fn main() -> anyhow::Result<ExitCode> {
    let args = args::parse(std::env::args().skip(1));
    let (store, data, stick) = open_store(&args);
    for folder in &args.add_folders {
        if let Err(e) = store.add_folder(folder.clone()) {
            eprintln!("animeos: cannot add {}: {e:#}", folder.display());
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
        snapshots: args.snapshots.clone(),
        snapshot_clip: args
            .snapshots
            .is_some()
            .then(|| args.input.clone())
            .flatten(),
    };
    let selftest_input = args.selftest.then(|| args.input.clone()).flatten();
    animeos_ui::run(deps, |remote| {
        if args.selftest {
            let args = args.clone();
            std::thread::spawn(move || selftest::run(args, remote, selftest_input));
        }
    })?;
    if animeos_ui::RESTART.load(Ordering::SeqCst) {
        return Ok(ExitCode::from(EXIT_RESTART));
    }
    Ok(ExitCode::from(
        selftest::EXIT_CODE.load(Ordering::SeqCst) as u8
    ))
}
