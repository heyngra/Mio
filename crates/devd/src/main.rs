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
        "ask" => {
            match mio_devd::ask::ask(std::time::Duration::from_secs(60)) {
                Some(mio_devd::ask::Answer::Yes) => println!("y"),
                Some(mio_devd::ask::Answer::No) => println!("n"),
                None => {}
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
    use std::time::Duration;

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
