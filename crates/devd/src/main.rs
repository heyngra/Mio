#[cfg(unix)]
fn boot_step(step: &str) -> std::process::ExitCode {
    use mio_store::devmode::{self, Mode};
    use std::process::ExitCode;
    let done = match step {
        "mode" => {
            let mode = match devmode::mode_here() {
                Mode::Off => "off",
                Mode::Pending => "pending",
                Mode::On => "on",
            };
            println!("{mode}");
            return ExitCode::SUCCESS;
        }
        "code" => mio_util::random::random_hex(4)
            .map_err(anyhow::Error::msg)
            .and_then(|hex| {
                let n = u32::from_str_radix(&hex, 16).unwrap_or_default() % 1_000_000;
                let code = format!("{n:06}");
                devmode::write_root_file(std::path::Path::new(devmode::CODE), code.as_bytes())?;
                println!("{code}");
                Ok(())
            }),
        "key" => {
            if let Some(name) = mio_devd::ask::ask(std::time::Duration::from_secs(60)) {
                println!("{name}");
            }
            return ExitCode::SUCCESS;
        }
        "on" => devmode::set_mode_here(Mode::On).map(drop),
        "off" => {
            let _ = std::fs::remove_file(devmode::CODE);
            devmode::set_mode_here(Mode::Off).map(drop)
        }
        other => Err(anyhow::anyhow!("unknown step {other}")),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("devd: {e:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    if let Some(step) = std::env::args().nth(1) {
        return boot_step(&step);
    }
    let daemon = match mio_devd::Daemon::start(mio_devd::Config::default()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("devd: {e:#}");
            return std::process::ExitCode::FAILURE;
        }
    };
    eprintln!("devd: listening on {}", daemon.addr);
    announce();
    wait_network_changes();
    std::process::ExitCode::SUCCESS
}

#[cfg(target_os = "linux")]
fn wait_network_changes() {
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            libc::NETLINK_ROUTE,
        )
    };
    if fd < 0 {
        loop {
            std::thread::park();
        }
    }
    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    addr.nl_groups =
        (libc::RTMGRP_LINK | libc::RTMGRP_IPV4_IFADDR | libc::RTMGRP_IPV6_IFADDR) as u32;
    let bound = unsafe {
        libc::bind(
            fd,
            (&raw const addr).cast(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if bound < 0 {
        unsafe { libc::close(fd) };
        loop {
            std::thread::park();
        }
    }
    let mut buf = [0u8; 4096];
    loop {
        let n = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), 0) };
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            if err.raw_os_error() == Some(libc::ENOBUFS) {
                announce();
                continue;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
            continue;
        }
        announce();
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn wait_network_changes() {
    loop {
        std::thread::park();
    }
}

#[cfg(unix)]
fn announce() {
    let Ok(links) = std::fs::read_dir("/sys/class/net") else {
        return;
    };
    for link in links.flatten() {
        let path = link.path();
        if !path.join("wireless").is_dir() && !path.join("device").is_dir() {
            continue;
        }
        let _ = std::process::Command::new("resolvectl")
            .arg("mdns")
            .arg(link.file_name())
            .arg("yes")
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!("mio-devd runs on Linux only");
}
