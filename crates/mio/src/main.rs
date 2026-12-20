mod args;
#[cfg(target_os = "linux")]
mod helper;
mod selftest;
mod update;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use mio_player::PlayerConfig;
use mio_store::machine_id::{legacy_machine_id, machine_id, read_hardware_ids};
use mio_store::{CommonCache, FileStore, MemoryStore, Store, derive, load_or_create_salt, rekey};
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

type Opened = (Arc<dyn Store>, DataState, Option<Stick>, bool);

const LEGACY_DATA: &str = "animeos";
const SHARED_DATA: &str = "shared";

fn drop_legacy_data(mount: &Path) {
    let legacy = mount.join(LEGACY_DATA);
    if !legacy.is_dir() {
        return;
    }
    std::thread::spawn(move || match std::fs::remove_dir_all(&legacy) {
        Ok(()) => eprintln!("mio: removed the old {LEGACY_DATA} data folder"),
        Err(e) => eprintln!("mio: cannot remove {}: {e}", legacy.display()),
    });
}

fn open_stick_store(mount: &Path) -> Opened {
    let ram = |state| {
        (
            Arc::new(MemoryStore::new()) as Arc<dyn Store>,
            state,
            None,
            false,
        )
    };
    if Path::new("/run/mio/data-failed").exists() {
        return ram(DataState::Failed);
    }
    if mio_system::stick::ventoy_needs_setup() {
        return ram(DataState::Ventoy);
    }
    let Some(mut stick) = Stick::find(mount) else {
        if Stick::boot().is_none() {
            eprintln!("mio: the stick is gone, so nothing is saved");
            return ram(DataState::Removed);
        }
        eprintln!("mio: no data partition on the stick, so nothing is saved");
        return ram(DataState::NoRoom);
    };
    let root = mount.join("mio");
    let ids = read_hardware_ids();
    let machine = machine_id(&ids);
    let mut common = None;
    let opened = (|| -> anyhow::Result<FileStore> {
        let salt = load_or_create_salt(&root.join("install-salt"))?;
        common = Some(CommonCache::new(&root.join(SHARED_DATA), &salt));
        stick.id = Some(salt.to_vec());
        if machine.is_none() {
            eprintln!(
                "mio: this machine has no usable hardware ID, so its data is not bound to it"
            );
        }
        let keys = derive(machine.as_ref(), &salt);
        let machines = root.join("machines");
        let dir = machines.join(&keys.dir_name);
        let credentials = root.join("credentials").join(&keys.dir_name);
        let legacy_profile = legacy_machine_id(&ids).and_then(|legacy| {
            let old = derive(Some(&legacy), &salt);
            let old_dir = machines.join(&old.dir_name);
            (old_dir != dir && old_dir.is_dir()).then_some((old_dir, old))
        });
        if let Some((old_dir, old)) = &legacy_profile
            && !dir.exists()
            && !credentials.exists()
        {
            match rekey(old_dir, old, &dir, &keys) {
                Ok(()) => eprintln!("mio: moved this machine's data to its new folder"),
                Err(e) => {
                    eprintln!("mio: cannot move this machine's data, so it stays as it was: {e:#}");
                    return FileStore::open(old_dir, old);
                }
            }
        }
        let store = FileStore::open_profile(&dir, &keys, credentials)?;
        if let Some((old_dir, old)) = legacy_profile
            && let Err(e) = FileStore::retire_legacy_credentials(&old_dir, &old)
        {
            eprintln!("mio: cannot retire the old profile's credentials: {e:#}");
        }
        Ok(store)
    })();
    match opened {
        Ok(store) => {
            drop_legacy_data(mount);
            if let Some(common) = common {
                store.share_with(common);
            }
            store.set_on_detach(mio_ui::refresh);
            (
                Arc::new(store),
                DataState::Stick,
                Some(stick),
                machine.is_none(),
            )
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
    (open_folder_store(&dir), DataState::Desktop, None, false)
}

#[cfg(unix)]
static STOP_PIPE: [std::sync::atomic::AtomicI32; 2] =
    [const { std::sync::atomic::AtomicI32::new(-1) }; 2];

#[cfg(unix)]
extern "C" fn stop_arrived(_: libc::c_int) {
    let fd = STOP_PIPE[1].load(Ordering::Relaxed);
    unsafe { libc::write(fd, b"t".as_ptr().cast(), 1) };
}

#[cfg(unix)]
fn catch_stop_signals() {
    let mut fds = [-1; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return;
    }
    // Only the write end is non-blocking (used inside the signal handler);
    // the read end must stay blocking so flush_on_stop() waits for a signal.
    unsafe {
        let flags = libc::fcntl(fds[1], libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fds[1], libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
    STOP_PIPE[0].store(fds[0], Ordering::Relaxed);
    STOP_PIPE[1].store(fds[1], Ordering::Relaxed);
    let handler: extern "C" fn(libc::c_int) = stop_arrived;
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        unsafe { libc::signal(signal, handler as libc::sighandler_t) };
    }
}

#[cfg(unix)]
fn flush_on_stop(store: Arc<dyn Store>) {
    let fd = STOP_PIPE[0].load(Ordering::Relaxed);
    if fd < 0 {
        return;
    }
    std::thread::spawn(move || {
        let mut byte = 0u8;
        while unsafe { libc::read(fd, (&raw mut byte).cast(), 1) } < 0
            && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
        {}
        let _ = store.flush();
        mio_sources::drives::close_all();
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

#[cfg(target_os = "linux")]
fn name_process(name: &std::ffi::CStr) {
    unsafe {
        libc::prctl(libc::PR_SET_NAME, name.as_ptr());
    }
}

#[cfg(target_os = "linux")]
fn disable_thp() {
    unsafe {
        libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
    }
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(target_os = "linux")]
    if raw.first().map(String::as_str) == Some("--helper") {
        name_process(c"mio-helper");
        return helper::run();
    }
    #[cfg(unix)]
    keep_inherited_fds_from_children();
    if raw.first().map(String::as_str) == Some(mio_sources::remote::mount::MODE) {
        #[cfg(target_os = "linux")]
        name_process(c"mio-share");
        return mio_sources::remote::mount::serve();
    }
    if raw.first().map(String::as_str) == Some("update") {
        return update::run(&raw[1..]);
    }
    #[cfg(unix)]
    catch_stop_signals();
    #[cfg(target_os = "linux")]
    disable_thp();
    let args = args::parse(raw);
    let (store, data, stick, unbound) = open_store(&args);
    #[cfg(unix)]
    flush_on_stop(store.clone());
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
        video_sync_fixed: args.video_sync.is_some(),
        stick,
        data,
        unbound,
    };
    let selftest_input = args.selftest.then(|| args.input.clone()).flatten();
    let ran = mio_ui::run(deps, |remote| {
        if args.selftest {
            let args = args.clone();
            std::thread::spawn(move || selftest::run(args, remote, selftest_input));
        }
    });
    let _ = exit_store.flush();
    mio_sources::drives::close_all();
    if let Err(e) = ran {
        eprintln!("mio: exiting: {e:#}");
        return ExitCode::FAILURE;
    }
    ExitCode::from(selftest::EXIT_CODE.load(Ordering::SeqCst) as u8)
}
