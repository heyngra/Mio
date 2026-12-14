use super::{artifacts, github, version};
use std::io::IsTerminal;
use std::process::Command;
use std::time::{Duration, Instant};

fn device(host: &str, cmd: &[&str]) -> Result<String, String> {
    let out = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
        .args(["dev", "--host", host])
        .args(cmd)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "{}: {} {}",
            cmd.join(" "),
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn running(host: &str) -> Result<String, String> {
    let release = device(host, &["exec", "cat /etc/os-release"])?;
    mio_update::feed::version_in(&release).ok_or("cannot identify the running Mio version".into())
}

fn verify_boot(host: &str, expected: &str) -> Result<(), String> {
    device(
        host,
        &[
            "until",
            "up",
            "data=Stick",
            "!save_failed",
            "!modal",
            "--timeout",
            "90",
        ],
    )?;
    let actual = running(host)?;
    if actual != expected {
        return Err(format!("booted {actual}, expected {expected}"));
    }
    println!("Booted {actual} with the saved profile");
    Ok(())
}

fn exercise(host: &str, target: &str, bundle: &str) -> Result<(), String> {
    let before = running(host)?;
    if !mio_update::feed::is_newer(target, &before) {
        return Err(format!("choose a candidate newer than {before}"));
    }
    device(
        host,
        &["expect", "data=Stick", "!save_failed", "!playing", "!modal"],
    )?;
    if !std::io::stdin().is_terminal() {
        return Err("device testing requires interactive confirmation".into());
    }
    let confirm = format!("test {host} {target}");
    println!(
        "This replaces the previous rollback slot on {host}, installs {target}, reboots, then rolls back to {before} and reboots again. Keep power and USB connected. Type {confirm} to proceed."
    );
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    if line.trim() != confirm {
        return Err("device test cancelled".into());
    }
    let mut push = vec!["--host", host, "push", "--bundle", bundle];
    if host == "vm" {
        push.extend(["--advertise", "10.0.2.2"]);
    }
    crate::dev::run(&push.into_iter().map(String::from).collect::<Vec<_>>())?;
    verify_boot(host, target)?;
    let idle = device(host, &["idle", "--secs", "5"]);
    if let Ok(ref report) = idle {
        println!("{report}");
    }
    let boot = device(host, &["exec", "cat /proc/sys/kernel/random/boot_id"])?;
    device(host, &["tap", "Settings"])?;
    device(host, &["tap", "Updates"])?;
    device(host, &["until", "text:Previous version", "text:Roll back"])?;
    device(host, &["tap", "Roll back"])?;
    let state: serde_json::Value =
        serde_json::from_str(&device(host, &["state"])?).map_err(|e| e.to_string())?;
    let modal = &state["modal"];
    if modal["title"] != "Roll back?"
        || modal["body"].as_str().and_then(|b| b.split(',').next()) != Some(before.as_str())
    {
        return Err("rollback target changed; leaving the confirmation open".into());
    }
    let result = device(host, &["tap", "Roll back and restart"]);
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        if Instant::now() > deadline {
            return Err(format!("rollback did not reboot in time: {result:?}"));
        }
        if let Ok(id) = device(host, &["exec", "cat /proc/sys/kernel/random/boot_id"])
            && !id.is_empty()
            && id != boot
        {
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    verify_boot(host, &before)?;
    crate::dev::await_kept(Some(host.into()))?;
    println!("Rollback to {before} verified");
    idle?;
    Ok(())
}

enum Action<'a> {
    Build,
    Serve,
    Vm,
    Device(&'a str),
}

pub(super) fn run(args: &[String]) -> Result<(), String> {
    let Some((name, rest)) = args.split_first() else {
        return Err("candidate needs a version".into());
    };
    let v = version(name)?;
    let action = match rest {
        [] => Action::Build,
        [flag] if flag == "--vm" => Action::Vm,
        [flag] if flag == "--serve" => Action::Serve,
        [flag, host] if flag == "--device" && !host.starts_with('-') && !host.is_empty() => {
            Action::Device(host)
        }
        _ => {
            return Err(
                "usage: cargo x release candidate VERSION [--serve | --vm | --device HOST]".into(),
            );
        }
    };
    crate::setup::ensure_build_host()?;
    crate::host_app()?;
    let out = format!("/var/tmp/mio-build/candidate-{v}");
    let dest = format!("dist/candidates/{v}");
    let test = if matches!(action, Action::Vm) {
        " --with-test-image"
    } else {
        ""
    };
    crate::linux_root(&format!(
        "{} VERSION={v} OUT={out} bash image/build.sh{test} && xz -T0 -6 -c {out}/mio-{v}.img > {out}/mio-{v}.img.xz",
        crate::app_env()
    ))?;
    crate::linux(&format!(
        "mkdir -p {dest}/update && cp {out}/update/* {dest}/update/ && cp {out}/mio-{v}.img.xz {dest}/"
    ))?;
    let path = crate::root().join(&dest);
    let bundle = path.join("update");
    let m = artifacts::bundle(&bundle, &v.to_string(), true)?;
    let size = path
        .join(format!("mio-{v}.img.xz"))
        .metadata()
        .map_err(|e| e.to_string())?
        .len();
    println!(
        "Candidate in {dest} · root {} · compressed {}",
        artifacts::size(m.root.size),
        artifacts::size(size)
    );
    if let Err(e) = github::origin().and_then(|repo| artifacts::report(&repo, &bundle, &m, size)) {
        eprintln!("Size baseline unavailable: {e}");
    }
    let path = bundle.to_string_lossy();
    match action {
        Action::Build => Ok(()),
        Action::Serve => crate::feed::run(&["--bundle".into(), path.into_owned()]),
        Action::Vm => {
            crate::load_kvm()?;
            crate::linux_root(&format!(
                "python3 image/test-update.py {out}/mio-{v}-test.img --bundle {out}/update --only fallback"
            ))
        }
        Action::Device(host) => exercise(host, &v.to_string(), &path),
    }
}
