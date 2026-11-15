mod args;
mod selftest;
mod update;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use mio_player::PlayerConfig;
use mio_store::machine_id::{machine_id, read_hardware_ids};
use mio_store::{FileStore, MemoryStore, Store, derive, load_or_create_salt};
use mio_system::stick::Stick;
use mio_ui::{DataState, Deps};

fn open_folder_store(dir: &Path) -> Arc<dyn Store> {
    match FileStore::open_plain(dir) {
        Ok(store) => {
            store.set_on_detach(mio_ui::refresh);
            Arc::new(store)
        }
        Err(e) => {
            eprintln!("mio: cannot open the store in {}: {e:#}", dir.display());
            Arc::new(MemoryStore::new())
        }
    }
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
    let opened = (|| -> anyhow::Result<(FileStore, PathBuf)> {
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
        Ok((FileStore::open(&dir, &keys)?, dir))
    })();
    match opened {
        Ok((store, dir)) => {
            store.set_on_detach(mio_ui::refresh);
            (Arc::new(store), DataState::Stick, Some(stick), Some(dir))
        }
        Err(e) if !stick.is_present() => {
            eprintln!("mio: the stick is gone, so nothing is saved: {e:#}");
            stick.cleanup();
            ram(DataState::Removed)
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

#[cfg(unix)]
fn block_sigterm() {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

#[cfg(unix)]
fn flush_on_sigterm(store: Arc<dyn Store>) {
    std::thread::spawn(move || {
        let mut sig = 0;
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGTERM);
            libc::sigwait(&set, &mut sig);
        }
        let _ = store.flush();
        std::process::exit(128 + libc::SIGTERM);
    });
}

#[cfg(unix)]
fn keep_inherited_fds_from_children() {
    let Ok(entries) = std::fs::read_dir("/proc/self/fd") else {
        return;
    };
    let fds: Vec<i32> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .filter(|fd| *fd > 2)
        .collect();
    for fd in fds {
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
    }
}

fn main() -> ExitCode {
    #[cfg(unix)]
    keep_inherited_fds_from_children();
    #[cfg(unix)]
    block_sigterm();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.first().map(String::as_str) == Some("update") {
        return update::run(&raw[1..]);
    }
    let args = args::parse(raw);
    let (store, data, stick, profile) = open_store(&args);
    #[cfg(unix)]
    flush_on_sigterm(store.clone());
    let exit_store = store.clone();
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
        open: if args.selftest {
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
    };
    let selftest_input = args.selftest.then(|| args.input.clone()).flatten();
    let ran = mio_ui::run(deps, |remote| {
        if args.selftest {
            let args = args.clone();
            std::thread::spawn(move || selftest::run(args, remote, selftest_input));
        }
    });
    let _ = exit_store.flush();
    if let Err(e) = ran {
        eprintln!("mio: exiting: {e:#}");
        return ExitCode::FAILURE;
    }
    ExitCode::from(selftest::EXIT_CODE.load(Ordering::SeqCst) as u8)
}
