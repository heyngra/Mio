#[cfg(unix)]
fn main() -> std::process::ExitCode {
    use std::time::Duration;

    let daemon = match mio_devd::Daemon::start(mio_devd::Config::default()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("devd: {e:#}");
            return std::process::ExitCode::FAILURE;
        }
    };
    eprintln!("devd: listening on {}", daemon.addr);
    loop {
        announce();
        std::thread::sleep(Duration::from_secs(15));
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
