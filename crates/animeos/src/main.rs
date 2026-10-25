mod args;
mod selftest;

use std::process::ExitCode;
use std::sync::Arc;

use animeos_player::PlayerConfig;
use animeos_store::{MemoryStore, SqliteStore, Store};
use animeos_ui::Deps;

fn open_store(dir: &std::path::Path) -> Arc<dyn Store> {
    match SqliteStore::open(&dir.join("animeos.db")) {
        Ok(store) => Arc::new(store),
        Err(e) => {
            eprintln!("animeos: cannot open the store in {}: {e:#}", dir.display());
            Arc::new(MemoryStore::new())
        }
    }
}

fn main() -> anyhow::Result<ExitCode> {
    let args = args::parse(std::env::args().skip(1));
    let store = open_store(&args::data_dir(args.data.clone()));
    for folder in &args.add_folders {
        if let Err(e) = store.add_folder(folder.clone()) {
            eprintln!("animeos: cannot add {}: {e:#}", folder.display());
        }
    }
    let player_config = PlayerConfig {
        hwdec: args.hwdec.clone().unwrap_or_else(|| PlayerConfig::default().hwdec),
        mute: args.mute,
        loop_file: args.looping || args.selftest,
        video_sync: args.video_sync.clone().unwrap_or_else(|| PlayerConfig::default().video_sync),
    };
    let deps = Deps {
        store,
        player_config,
        video_sync_forced: args.video_sync.is_some(),
        open: if args.selftest || args.snapshots.is_some() { None } else { args.input.clone() },
        show_stats: args.stats,
        esc_quits: args.esc_quits,
        ignore_input: args.selftest,
        snapshots: args.snapshots.clone(),
        snapshot_clip: args.snapshots.is_some().then(|| args.input.clone()).flatten(),
    };
    let selftest_input = args.selftest.then(|| args.input.clone()).flatten();
    animeos_ui::run(deps, |remote| {
        if args.selftest {
            let args = args.clone();
            std::thread::spawn(move || selftest::run(args, remote, selftest_input));
        }
    })?;
    Ok(ExitCode::from(selftest::EXIT_CODE.load(std::sync::atomic::Ordering::SeqCst) as u8))
}
