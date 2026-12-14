use super::*;

pub(super) fn exec(host: Option<String>, cmd: &str) -> Result<(), String> {
    if cmd.trim().is_empty() {
        return Err("exec needs a command".into());
    }
    let body = serde_json::json!({ "cmd": cmd, "timeout": 600 }).to_string();
    let v = session(host, 660)?.send_json("POST", "/exec", &body)?;
    print!("{}", v["stdout"].as_str().unwrap_or(""));
    eprint!("{}", v["stderr"].as_str().unwrap_or(""));
    if v["timed_out"] == true {
        return Err("timed out".into());
    }
    match v["code"].as_i64() {
        Some(0) => Ok(()),
        code => Err(format!(
            "exit code {}",
            code.map_or("none".into(), |c| c.to_string())
        )),
    }
}

pub(super) fn build_linux(package: &str, bin: &str) -> Result<PathBuf, String> {
    crate::linux(&format!(
        "export PATH=$HOME/.cargo/bin:$PATH CARGO_TARGET_DIR=/var/tmp/mio-build/target; \
         python3 image/cargo-build.py --release -p {package}; mkdir -p .local/dev; \
         cp /var/tmp/mio-build/target/release/{bin} .local/dev/{bin}"
    ))?;
    Ok(crate::root().join(".local").join("dev").join(bin))
}

pub(super) fn binary(opts: &[&str], package: &str, bin: &str) -> Result<Vec<u8>, String> {
    let path = match opts {
        ["--bin", file] => PathBuf::from(file),
        [] => build_linux(package, bin)?,
        _ => return Err("usage: [--bin FILE]".into()),
    };
    fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

pub(super) fn push_app(host: Option<String>, opts: &[&str]) -> Result<(), String> {
    let bytes = binary(opts, "mio-os", "mio")?;
    let s = session(host, 120)?;
    println!("dev: sending {} MiB", bytes.len() >> 20);
    let reply = s
        .client
        .send("PUT", "/app", &bytes)
        .map_err(|e| io_error(&s.host, e))?;
    let status = reply.response.status;
    let v = reply.json().map_err(|e| io_error(&s.host, e))?;
    if status == 200 {
        println!("dev: the new app is running");
        return Ok(());
    }
    if let Some(log) = v["log"].as_str() {
        eprintln!("{log}");
    }
    Err(v["error"].as_str().unwrap_or("the swap failed").to_owned())
}

pub(super) fn put_path(remote: &str, mode: Option<&str>) -> String {
    let mut path = format!("/file?path={}", mio_dev::http::encode(remote));
    if let Some(mode) = mode {
        path.push_str("&mode=");
        path.push_str(mode);
    }
    path
}

pub(super) fn put(
    host: Option<String>,
    local: &str,
    remote: &str,
    opts: &[&str],
) -> Result<(), String> {
    let mode = match opts {
        ["--mode", m] => Some(*m),
        [] => None,
        _ => return Err("usage: put LOCAL REMOTE [--mode 755]".into()),
    };
    let bytes = fs::read(local).map_err(|e| format!("cannot read {local}: {e}"))?;
    let s = session(host, 120)?;
    s.send("PUT", &put_path(remote, mode), &bytes)?;
    println!("dev: wrote {remote}");
    Ok(())
}

pub(super) fn push_devd(host: Option<String>, opts: &[&str]) -> Result<(), String> {
    let bytes = binary(opts, "mio-devd", "mio-devd")?;
    let s = session(host.clone(), 120)?;
    s.send("PUT", "/devd", &bytes)?;
    std::thread::sleep(Duration::from_secs(2));
    wait(host, &["--timeout", "60"])
}

pub(super) fn revert_devd(host: Option<String>) -> Result<(), String> {
    let v = session(host.clone(), 30)?.send_json("DELETE", "/devd", "")?;
    if v["reverted"] != true {
        println!("dev: mio-devd is already the image's");
        return Ok(());
    }
    std::thread::sleep(Duration::from_secs(2));
    wait(host, &["--timeout", "60"])
}

pub(super) fn restart(host: Option<String>) -> Result<(), String> {
    let s = session(host, 30)?;
    let before = json_of(&s, "/state").ok().map(|v| v["pid"].clone());
    s.send_json("POST", "/restart", "{}")?;
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_secs(90) {
        std::thread::sleep(Duration::from_millis(300));
        if let Ok(v) = json_of(&s, "/state")
            && before.as_ref() != Some(&v["pid"])
        {
            println!(
                "dev: the app is back after {:.1} s",
                started.elapsed().as_secs_f64()
            );
            return Ok(());
        }
    }
    Err("the app did not come back within 90 s (cargo x dev crashes)".into())
}

#[derive(Default)]
pub(crate) struct PushOpts {
    bundle: Option<PathBuf>,
    advertise: Option<String>,
}

impl PushOpts {
    pub(crate) fn set(&mut self, flag: &str, value: &str) {
        match flag {
            "--bundle" => self.bundle = Some(PathBuf::from(value)),
            _ => self.advertise = Some(value.to_owned()),
        }
    }

    pub(super) fn parse(opts: &[&str]) -> Result<Self, String> {
        let mut parsed = Self::default();
        let mut it = opts.iter();
        while let Some(o) = it.next() {
            match *o {
                "--bundle" => parsed.set(o, it.next().ok_or("--bundle needs a folder")?),
                "--advertise" => parsed.set(o, it.next().ok_or("--advertise needs a host")?),
                _ => return Err("usage: push [--bundle DIR] [--advertise HOST]".into()),
            }
        }
        Ok(parsed)
    }
}

pub(crate) fn push(host: Option<String>, opts: PushOpts) -> Result<(), String> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    let bundle = opts
        .bundle
        .unwrap_or_else(|| crate::root().join("dist").join("update"));
    let advertise = opts.advertise;
    for name in crate::push::FILES {
        if !bundle.join(name).is_file() {
            return Err(format!(
                "{} has no {name}: run `cargo x image` first",
                bundle.display()
            ));
        }
    }
    let manifest_sha256 = std::fs::read(bundle.join("manifest.json"))
        .map(|m| mio_dev::sha256_hex(&m))
        .map_err(|e| format!("cannot read the manifest: {e}"))?;
    let s = session(host.clone(), 30)?;
    let local = std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|u| u.connect(s.client.addr).and_then(|()| u.local_addr()))
        .map_err(|e| format!("no route to {}: {e}", s.host))?
        .ip();
    let served = Arc::new(AtomicU64::new(0));
    let port = crate::push::serve(&bundle, served.clone())?;
    let local = advertise.unwrap_or_else(|| local.to_string());
    let url = format!("http://{local}:{port}/");
    println!("dev: serving {} at {url}", bundle.display());
    let control = s
        .send_json("GET", "/control", "")
        .is_ok_and(|v| v["control"] == true);
    let code = mio_util::random::six_digit_code()?;
    s.send_json(
        "POST",
        "/update",
        &serde_json::json!({ "url": url, "code": code, "manifest_sha256": manifest_sha256 })
            .to_string(),
    )?;
    if !control {
        println!("dev: confirm on the machine, the code is {code}");
    }
    let mut shown = String::new();
    let mut misses = 0;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let v = match s.send_json("GET", "/update", "") {
            Ok(v) => {
                misses = 0;
                v
            }
            Err(e) => {
                misses += 1;
                if misses >= 10 {
                    return Err(format!("lost the machine during the update: {e}"));
                }
                continue;
            }
        };
        let line = match v["state"].as_str().unwrap_or("") {
            "installing" => format!(
                "installing {}% ({} MiB sent)",
                v["percent"].as_u64().unwrap_or(0) / 10 * 10,
                served.load(Ordering::Relaxed) >> 26 << 6
            ),
            "restarting" => break,
            "waiting" => "waiting for confirmation on the machine".into(),
            "declined" => return Err("cancelled on the machine".into()),
            "expired" => return Err("not confirmed on the machine within a minute".into()),
            "failed" => {
                let e = v["error"].as_str().unwrap_or("");
                let hint = if cfg!(windows) && e.contains(&url) {
                    format!(
                        "\nthe machine cannot connect back to this PC. Allow it once, in an administrator PowerShell:\n  New-NetFirewallRule -DisplayName \"Mio push (xtask)\" -Direction Inbound -Action Allow -Profile Private -Program \"{}\"",
                        std::env::current_exe()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default()
                    )
                } else {
                    String::new()
                };
                return Err(format!("the update failed: {e}{hint}"));
            }
            other => format!("state {other}"),
        };
        if line != shown {
            println!("dev: {line}");
            shown = line;
        }
    }
    println!("dev: installed, waiting for the machine to restart");
    std::thread::sleep(Duration::from_secs(15));
    wait(host.clone(), &["--timeout", "300"])?;
    await_kept(host)
}

pub(crate) fn await_kept(host: Option<String>) -> Result<(), String> {
    let s = session_after_restart(host, 30, Duration::from_secs(60))?;
    let started = std::time::Instant::now();
    let mut said = String::new();
    while started.elapsed() < Duration::from_secs(180) {
        let v = s.send_json("GET", "/update", "").unwrap_or_default();
        let slot = v["slot"].as_str().unwrap_or("?").to_owned();
        match v["state"].as_str().unwrap_or("") {
            "kept" => {
                println!("dev: slot {slot} is kept");
                return Ok(());
            }
            "failed" => {
                return Err(format!(
                    "the update is not kept: {}",
                    v["error"].as_str().unwrap_or("")
                ));
            }
            "trial" if said != "trial" => {
                println!("dev: trial boot on slot {slot}, kept after 30 s if the app is well");
                said = "trial".into();
            }
            "idle" if started.elapsed() > Duration::from_secs(60) => {
                return Err(format!(
                    "the machine runs slot {slot} but is not on a trial boot: did it fall back?"
                ));
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Err("the trial boot was not kept within 3 minutes".into())
}

pub(super) fn snapshot(host: Option<String>, args: &[&str]) -> Result<(), String> {
    let s = session(host, 180)?;
    let body = match args {
        ["list"] | [] => {
            let v = s.send_json("GET", "/snapshots", "")?;
            println!("{}", v["dir"].as_str().unwrap_or(""));
            for snap in v["snapshots"].as_array().into_iter().flatten() {
                println!(
                    "  {:<24} {:>8.1} MiB",
                    snap["name"].as_str().unwrap_or(""),
                    snap["bytes"].as_f64().unwrap_or(0.0) / 1048576.0
                );
            }
            return Ok(());
        }
        ["save", name] => serde_json::json!({ "action": "save", "name": name }),
        ["save", name, "--replace"] => {
            serde_json::json!({ "action": "save", "name": name, "replace": true })
        }
        [action @ ("restore" | "delete"), name] => {
            serde_json::json!({ "action": action, "name": name })
        }
        _ => {
            return Err(
                "usage: snapshot list | save NAME [--replace] | restore NAME | delete NAME".into(),
            );
        }
    };
    s.send_json("POST", "/snapshot", &body.to_string())?;
    println!("dev: {} {}", args[0], args[1]);
    Ok(())
}
