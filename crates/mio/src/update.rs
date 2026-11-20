use std::process::ExitCode;

use std::time::Duration;

use mio_update::{Progress, Step, Trial, fetch_manifest, install_on_stick};

const TRIAL_WAIT: u64 = 180;

fn watchdog() -> ExitCode {
    let secs = mio_util::cmdline::value("mio.trial_wait")
        .and_then(|v| v.parse().ok())
        .unwrap_or(TRIAL_WAIT);
    std::thread::sleep(Duration::from_secs(secs));
    match mio_update::trial_now() {
        Ok(Trial::Running) => {
            println!("MIO: TRIAL_WATCHDOG the update was not kept within {secs} s, restarting");
            let _ = std::process::Command::new("systemctl")
                .arg("reboot")
                .status();
        }
        Ok(_) => {}
        Err(e) => eprintln!("mio: cannot check the trial: {e:#}"),
    }
    ExitCode::SUCCESS
}

fn roll_back() -> ExitCode {
    match mio_update::roll_back() {
        Ok(()) => {
            println!("ROLL_BACK_ARMED");
            ExitCode::SUCCESS
        }
        Err(e) => {
            println!("ROLL_BACK_FAILED {e:#}");
            ExitCode::FAILURE
        }
    }
}

pub fn run(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("--watchdog") => return watchdog(),
        Some("--roll-back") => return roll_back(),
        _ => {}
    }
    let mut url = None;
    let mut reboot = true;
    for a in args {
        match a.as_str() {
            "--no-reboot" => reboot = false,
            _ => url = Some(a.clone()),
        }
    }
    let Some(url) = url else {
        eprintln!(
            "usage: mio update <url> [--no-reboot] | mio update --roll-back | mio update --watchdog"
        );
        return ExitCode::from(2);
    };
    let mut last = (Step::Kernel, u64::MAX);
    let result = fetch_manifest(&url, None).and_then(|m| {
        install_on_stick(&url, None, &m, &mut |p: Progress| {
            let pct = p.done * 100 / p.total.max(1);
            if (p.step, pct / 10) != last {
                last = (p.step, pct / 10);
                println!("UPDATE {:?} {pct}%", p.step);
            }
        })
        .map(|()| m)
    });
    match result {
        Ok(m) => {
            println!("UPDATE_READY {} kernel {}", m.version, m.kernel);
            if reboot {
                let _ = std::process::Command::new("systemctl")
                    .arg("reboot")
                    .status();
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            println!("UPDATE_FAILED {e:#}");
            ExitCode::FAILURE
        }
    }
}
