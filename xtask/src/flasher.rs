use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{root, run, setup};

const USAGE: &str = "usage: cargo x flasher [--distro NAME] [--no-linux]\n  \
    --distro NAME   on Windows, the WSL distro that builds the Linux binary (default: Ubuntu-22.04, else the build distro)\n  \
    --no-linux      on Windows, build only the .exe";
const GLIBC_DISTRO: &str = "Ubuntu-22.04";

struct Options {
    distro: Option<String>,
    linux: bool,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut opts = Options {
        distro: None,
        linux: true,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--distro" => {
                opts.distro = Some(args.next().ok_or("--distro needs a value")?.clone());
            }
            "--no-linux" => opts.linux = false,
            other => return Err(format!("unknown argument '{other}'\n{USAGE}")),
        }
    }
    Ok(opts)
}

pub fn run_task(args: &[String]) -> Result<(), String> {
    let opts = parse(args)?;
    let dist = root().join("dist");
    fs::create_dir_all(&dist).map_err(|e| format!("cannot create {}: {e}", dist.display()))?;
    let mut built = Vec::new();
    if cfg!(windows) {
        built.push(native(&dist, None, "mio-flasher-windows-x86_64.exe")?);
        if opts.linux {
            built.push(wsl_linux(&dist, opts.distro)?);
        }
    } else if cfg!(target_os = "macos") {
        built.push(mac_universal(&dist)?);
    } else {
        let name = format!("mio-flasher-linux-{}", env::consts::ARCH);
        built.push(native(&dist, None, &name)?);
    }
    println!("\nDone:");
    for path in built {
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        println!("  {} ({:.1} MB)", path.display(), size as f64 / 1e6);
    }
    Ok(())
}

fn flasher_dir() -> PathBuf {
    root().join("flasher")
}

fn target_dir() -> PathBuf {
    env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| flasher_dir().join("target"))
}

fn build(target: Option<&str>) -> Result<PathBuf, String> {
    let mut cmd = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cmd.current_dir(flasher_dir())
        .args(["build", "--release", "--locked"]);
    if let Some(target) = target {
        cmd.args(["--target", target]);
    }
    run(&mut cmd)?;
    let mut out = target_dir();
    if let Some(target) = target {
        out.push(target);
    }
    out.push("release");
    out.push(format!("mio-flasher{}", env::consts::EXE_SUFFIX));
    Ok(out)
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| format!("cannot copy {} to {}: {e}", from.display(), to.display()))
}

fn native(dist: &Path, target: Option<&str>, name: &str) -> Result<PathBuf, String> {
    let binary = build(target)?;
    let out = dist.join(name);
    copy(&binary, &out)?;
    Ok(out)
}

fn mac_universal(dist: &Path) -> Result<PathBuf, String> {
    const TARGETS: [&str; 2] = ["aarch64-apple-darwin", "x86_64-apple-darwin"];
    run(Command::new("rustup").args(["target", "add"]).args(TARGETS))?;
    let slices = TARGETS
        .iter()
        .map(|t| build(Some(t)))
        .collect::<Result<Vec<_>, _>>()?;
    let out = dist.join("mio-flasher-macos-universal");
    run(Command::new("lipo")
        .arg("-create")
        .arg("-output")
        .arg(&out)
        .args(&slices))?;
    Ok(out)
}

fn wsl_distros() -> Vec<String> {
    let Ok(out) = Command::new("wsl").args(["-l", "-q"]).output() else {
        return Vec::new();
    };
    let units: Vec<u16> = out
        .stdout
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    String::from_utf16_lossy(&units)
        .lines()
        .map(|l| l.trim().trim_matches('\0').to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

fn wsl_path(distro: &str, path: &Path) -> Result<String, String> {
    let win = path.display().to_string().replace('\\', "/");
    let out = Command::new("wsl")
        .args(["-d", distro, "--", "wslpath", "-a", &win])
        .output()
        .map_err(|e| format!("cannot start wsl: {e}"))?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || path.is_empty() {
        return Err(format!("WSL distro '{distro}' is not usable"));
    }
    Ok(path)
}

fn wsl_linux(dist: &Path, wanted: Option<String>) -> Result<PathBuf, String> {
    let distro = match wanted {
        Some(name) => name,
        None if wsl_distros().iter().any(|d| d == GLIBC_DISTRO) => GLIBC_DISTRO.to_string(),
        None => {
            let fallback = setup::distro();
            println!(
                "note: WSL distro {GLIBC_DISTRO} is missing, so the Linux binary is built in {fallback} and needs that distro's glibc or newer; `wsl --install -d {GLIBC_DISTRO}` (with Rust inside) builds one that runs on glibc 2.35"
            );
            fallback
        }
    };
    let flasher = wsl_path(&distro, &flasher_dir())?;
    let dist_wsl = wsl_path(&distro, dist)?;
    let name = "mio-flasher-linux-x86_64";
    let script = format!(
        "set -e; [ -f \"$HOME/.cargo/env\" ] && . \"$HOME/.cargo/env\"; \
         command -v cargo > /dev/null || {{ echo 'Rust is not installed in this distro: curl https://sh.rustup.rs -sSf | sh' >&2; exit 1; }}; \
         export CARGO_TARGET_DIR=\"$HOME/.cache/mio-flasher-target\" CARGO_INCREMENTAL=0; \
         cd '{flasher}'; cargo build --release --locked; \
         cp \"$CARGO_TARGET_DIR/release/mio-flasher\" '{dist_wsl}/{name}'"
    );
    run(Command::new("wsl").args(["-d", &distro, "--exec", "bash", "-c", &script]))?;
    Ok(dist.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn options_parse() {
        let o = parse(&args(&["--distro", "Ubuntu", "--no-linux"])).unwrap();
        assert_eq!(o.distro.as_deref(), Some("Ubuntu"));
        assert!(!o.linux);
        assert!(parse(&args(&["--distro"])).is_err());
        assert!(parse(&args(&["--bogus"])).is_err());
    }
}
