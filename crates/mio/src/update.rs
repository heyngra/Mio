use std::process::ExitCode;

use std::time::Duration;

use mio_update::{Progress, Step, Trial, fetch_manifest, install_on_stick};

const TRIAL_WAIT: u64 = 180;

fn watchdog() -> ExitCode {
    let secs = std::fs::read_to_string("/proc/cmdline")
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|a| a.strip_prefix("mio.trial_wait=")?.parse().ok())
        .next_back()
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

pub fn run(args: &[String]) -> ExitCode {
    if args.first().map(String::as_str) == Some("--watchdog") {
        return watchdog();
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
        eprintln!("usage: mio update <url> [--no-reboot] | mio update --watchdog");
        return ExitCode::from(2);
    };
    let mut last = (Step::Kernel, u64::MAX);
    let result = fetch_manifest(&url, None).and_then(|m| {
        install_on_stick(&url, &m, &mut |p: Progress| {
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
