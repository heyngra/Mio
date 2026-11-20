use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::net::{Failure, Share};

pub const MODE: &str = "share-fs";
const START_TIMEOUT: Duration = Duration::from_secs(120);
#[cfg(target_os = "linux")]
const PARENT_CHECK: Duration = Duration::from_secs(2);

#[derive(Serialize, Deserialize)]
struct Ask {
    share: Share,
    dir: PathBuf,
}

pub fn spawn(share: &Share, dir: &Path) -> Result<(), Failure> {
    let exe = std::env::current_exe().map_err(|_| Failure::Unknown)?;
    let mut child = Command::new(exe)
        .arg(MODE)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|_| Failure::Unknown)?;
    let ask = Ask {
        share: share.clone(),
        dir: dir.to_path_buf(),
    };
    let sent = child.stdin.take().is_some_and(|mut pipe| {
        serde_json::to_writer(&mut pipe, &ask).is_ok() && pipe.write_all(b"\n").is_ok()
    });
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        return Err(Failure::Unknown);
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(stdout).read_line(&mut line);
        let _ = tx.send(line);
    });
    let outcome = if sent {
        match rx.recv_timeout(START_TIMEOUT) {
            Ok(line) => serde_json::from_str::<Result<(), Failure>>(line.trim())
                .unwrap_or(Err(Failure::Unknown)),
            Err(_) => Err(Failure::NoAnswer),
        }
    } else {
        Err(Failure::Unknown)
    };
    if outcome.is_err() {
        let _ = child.kill();
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    outcome
}

fn answer(result: &Result<(), Failure>) {
    let mut out = std::io::stdout().lock();
    let _ = serde_json::to_writer(&mut out, result);
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

pub fn serve() -> ExitCode {
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return ExitCode::FAILURE;
    }
    let Ok(ask) = serde_json::from_str::<Ask>(&line) else {
        answer(&Err(Failure::Unknown));
        return ExitCode::FAILURE;
    };
    drop(line);
    let remote = match super::connect(&ask.share) {
        Ok(remote) => remote,
        Err(failure) => {
            answer(&Err(failure));
            return ExitCode::FAILURE;
        }
    };
    run(remote, &ask)
}

#[cfg(target_os = "linux")]
fn run(remote: Box<dyn super::Remote>, ask: &Ask) -> ExitCode {
    let name = format!("mio-{}", ask.share.protocol.label().to_lowercase());
    let session = match super::fs::mount(remote, &ask.dir, &name) {
        Ok(session) => session,
        Err(e) => {
            eprintln!("mio share-fs: cannot mount {}: {e}", ask.dir.display());
            answer(&Err(Failure::Unknown));
            return ExitCode::FAILURE;
        }
    };
    unmount_on_stop(ask.dir.clone());
    stop_when_orphaned();
    answer(&Ok(()));
    match session.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mio share-fs: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "linux")]
static STOP: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

#[cfg(target_os = "linux")]
extern "C" fn stop_arrived(_: libc::c_int) {
    let fd = STOP.load(std::sync::atomic::Ordering::Relaxed);
    if fd >= 0 {
        let byte = 1u8;
        unsafe { libc::write(fd, (&raw const byte).cast(), 1) };
    }
}

#[cfg(target_os = "linux")]
fn stop_when_orphaned() {
    let parent = unsafe { libc::getppid() };
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(PARENT_CHECK);
            if unsafe { libc::getppid() } != parent {
                stop_arrived(libc::SIGTERM);
                return;
            }
        }
    });
}

#[cfg(target_os = "linux")]
fn unmount_on_stop(dir: PathBuf) {
    let mut fds = [-1; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return;
    }
    STOP.store(fds[1], std::sync::atomic::Ordering::Relaxed);
    let handler: extern "C" fn(libc::c_int) = stop_arrived;
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
        unsafe { libc::signal(signal, handler as libc::sighandler_t) };
    }
    let fd = fds[0];
    std::thread::spawn(move || {
        let mut byte = 0u8;
        while unsafe { libc::read(fd, (&raw mut byte).cast(), 1) } < 0
            && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
        {}
        let detached = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes())
            .is_ok_and(|path| unsafe { libc::umount2(path.as_ptr(), libc::MNT_DETACH) } == 0);
        let unmounted = detached
            || ["fusermount3", "fusermount"].iter().any(|bin| {
                Command::new(bin)
                    .args(["-u", "-z"])
                    .arg(&dir)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            });
        if !unmounted {
            eprintln!("mio share-fs: cannot unmount {}", dir.display());
            std::process::exit(1);
        }
    });
}

#[cfg(not(target_os = "linux"))]
fn run(_: Box<dyn super::Remote>, _: &Ask) -> ExitCode {
    answer(&Err(Failure::Unsupported));
    ExitCode::FAILURE
}
