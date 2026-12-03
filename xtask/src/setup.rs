use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

use crate::{root, run};

pub const BUILD_PACKAGES: &[&str] = &[
    "bubblewrap",
    "build-essential",
    "ca-certificates",
    "cmake",
    "cpio",
    "curl",
    "debootstrap",
    "dosfstools",
    "dpkg-dev",
    "fdisk",
    "ffmpeg",
    "file",
    "fonts-dejavu-core",
    "git",
    "grub-common",
    "grub-efi-amd64-signed",
    "kmod",
    "libegl-mesa0",
    "libegl1",
    "libfuse3-dev",
    "libgl1-mesa-dri",
    "libgles2",
    "libclang-dev",
    "libmbedtls-dev",
    "libmpv-dev",
    "libmpv2",
    "libpipewire-0.3-dev",
    "libva-dev",
    "libva-wayland2",
    "libwayland-dev",
    "libwayland-egl1",
    "libwlroots-0.18-dev",
    "libxkbcommon-dev",
    "libxkbcommon0",
    "meson",
    "mkosi",
    "mtools",
    "ntfs-3g",
    "ninja-build",
    "ovmf",
    "pkg-config",
    "pkgconf",
    "python3",
    "qemu-system-x86",
    "qemu-utils",
    "reprepro",
    "rsync",
    "scdoc",
    "shim-signed",
    "squashfs-tools",
    "systemd-container",
    "unzip",
    "wayland-protocols",
    "xz-utils",
    "zstd",
];
const INTER_VERSION: &str = "4.1";
const LUCIDE_UMD_VERSION: &str = "1.61.0";
const LIBMPV_URL: &str = "https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261021/mpv-dev-x86_64-20261021-git-e471496c56.7z";
const LIBMPV_FILE: &str = "mpv-dev-x86_64-20261021-git-e471496c56.7z";
const LIBMPV_SHA256: &str = "efc719eff3dc5954b4a5efc800632808bcec01cc9034940dd14e5eb7fe9ea633";
const TEST_CLIP: &str = ".local/media/bbb_1080_h264.mp4";

pub fn distro() -> String {
    env::var("MIO_DISTRO").unwrap_or_else(|_| "mio-build".into())
}

pub fn ensure_build_host() -> Result<(), String> {
    if cfg!(windows) {
        let name = distro();
        if !distro_exists(&name) {
            install_distro(&name)?;
        }
        distro_packages(&name)
    } else {
        host_packages(BUILD_PACKAGES)
    }
}

pub fn host_packages(packages: &[&str]) -> Result<(), String> {
    let missing: Vec<&str> = packages.iter().copied().filter(|p| !installed(p)).collect();
    if missing.is_empty() {
        return Ok(());
    }
    if !Path::new("/etc/debian_version").exists() {
        return Err(format!(
            "install these packages yourself (the automatic setup only knows Debian and Ubuntu): {}",
            missing.join(" ")
        ));
    }
    println!("installing system packages: {}", missing.join(" "));
    let script = format!(
        "apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y {}",
        missing.join(" ")
    );
    run(&mut elevated(&script))
}

pub fn elevated(script: &str) -> Command {
    if is_root() {
        let mut cmd = Command::new("bash");
        cmd.args(["-c", script]);
        cmd
    } else {
        let mut cmd = Command::new("sudo");
        cmd.args(["bash", "-c", script]);
        cmd
    }
}

fn installed(package: &str) -> bool {
    Command::new("dpkg")
        .args(["-s", package])
        .output()
        .is_ok_and(|out| out.status.success())
}

fn is_root() -> bool {
    Command::new("id")
        .arg("-u")
        .output()
        .is_ok_and(|out| out.stdout.starts_with(b"0"))
}

fn distro_exists(name: &str) -> bool {
    let Ok(out) = Command::new("wsl")
        .args(["--list", "--all", "--quiet"])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    // wsl.exe outputs UTF-16LE on Windows; decode UTF-16LE when NUL bytes are present.
    let text = if out.stdout.contains(&0) {
        let units: Vec<u16> = out
            .stdout
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    text.lines()
        .map(|l| l.trim().trim_start_matches('\u{feff}'))
        .any(|l| l.eq_ignore_ascii_case(name))
}

fn install_distro(name: &str) -> Result<(), String> {
    println!("installing the WSL distro '{name}' (Debian 13 from Microsoft's WSL catalogue)");
    let location = crate::root().join(".local").join("wsl");
    run(Command::new("wsl").args([
        "--install",
        "-d",
        "Debian",
        "--name",
        name,
        "--location",
        &location.display().to_string(),
        "--no-launch",
        "--web-download",
    ]))
}

fn distro_packages(name: &str) -> Result<(), String> {
    let script = format!(
        "set -e; export DEBIAN_FRONTEND=noninteractive; missing=''; \
         for p in {pkgs}; do dpkg -s \"$p\" >/dev/null 2>&1 || missing=\"$missing $p\"; done; \
         if [ -n \"$missing\" ]; then apt-get update; apt-get install -y $missing; fi; \
         if [ ! -x \"$HOME/.cargo/bin/cargo\" ] && ! command -v cargo >/dev/null 2>&1; then \
         curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal; fi",
        pkgs = BUILD_PACKAGES.join(" ")
    );
    run(Command::new("wsl").args(["-d", name, "-u", "root", "--exec", "bash", "-c", &script]))
}

pub fn ensure_libmpv() -> Result<PathBuf, String> {
    let dll = root().join(".local/mpv/libmpv-2.dll");
    if dll.is_file() {
        return Ok(dll);
    }
    let downloads = root().join(".local/downloads");
    fs::create_dir_all(&downloads).map_err(|e| e.to_string())?;
    let archive = downloads.join(LIBMPV_FILE);
    if !archive.is_file() || sha256(&archive)? != LIBMPV_SHA256 {
        println!("downloading libmpv ({LIBMPV_FILE})");
        download(LIBMPV_URL, &archive)?;
        if sha256(&archive)? != LIBMPV_SHA256 {
            let _ = fs::remove_file(&archive);
            return Err(format!(
                "{LIBMPV_FILE} failed its SHA-256 check and was removed; run the command again"
            ));
        }
    }
    let extract = downloads.join("mpv-dev");
    fresh_dir(&extract)?;
    run(Command::new(system_tar())
        .arg("-xf")
        .arg(&archive)
        .arg("-C")
        .arg(&extract))?;
    let found =
        find_file(&extract, "libmpv-2.dll").ok_or("the mpv-dev archive has no libmpv-2.dll")?;
    fs::create_dir_all(root().join(".local/mpv")).map_err(|e| e.to_string())?;
    fs::copy(&found, &dll).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&extract);
    println!("libmpv -> .local/mpv/libmpv-2.dll");
    Ok(dll)
}

pub fn ensure_test_clip() -> Result<PathBuf, String> {
    let clip = root().join(TEST_CLIP);
    if clip.is_file() {
        return Ok(clip);
    }
    println!("creating the test clip {TEST_CLIP} with ffmpeg");
    crate::linux(&format!(
        "mkdir -p .local/media && ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=1920x1080:rate=60 -t 10 -c:v libx264 -profile:v high -pix_fmt yuv420p -movflags +faststart -f mp4 {TEST_CLIP}.part && mv {TEST_CLIP}.part {TEST_CLIP}"
    ))?;
    Ok(clip)
}

pub(crate) fn sha256(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

pub fn mockup_assets(_: &[String]) -> Result<(), String> {
    let assets = root().join(".local/mockup-assets");
    let downloads = root().join(".local/downloads");
    fs::create_dir_all(&assets).map_err(|e| e.to_string())?;
    fs::create_dir_all(&downloads).map_err(|e| e.to_string())?;

    if !assets.join("inter/web/Inter-Regular.woff2").is_file() {
        let name = format!("Inter-{INTER_VERSION}.zip");
        let zip = downloads.join(&name);
        if !zip.is_file() {
            download(
                &format!("https://github.com/rsms/inter/releases/download/v{INTER_VERSION}/{name}"),
                &zip,
            )?;
        }
        let extract = downloads.join("inter");
        fresh_dir(&extract)?;
        extract_zip(&zip, &extract)?;
        copy_dir(&extract.join("web"), &assets.join("inter/web"))?;
    }

    if !assets.join("lucide.min.js").is_file() {
        let tgz = downloads.join(format!("lucide-{LUCIDE_UMD_VERSION}.tgz"));
        if !tgz.is_file() {
            download(
                &format!("https://registry.npmjs.org/lucide/-/lucide-{LUCIDE_UMD_VERSION}.tgz"),
                &tgz,
            )?;
        }
        let extract = downloads.join("lucide");
        fresh_dir(&extract)?;
        run(Command::new(system_tar())
            .arg("-xzf")
            .arg(&tgz)
            .arg("-C")
            .arg(&extract)
            .arg("package/dist/umd/lucide.min.js"))?;
        fs::copy(
            extract.join("package/dist/umd/lucide.min.js"),
            assets.join("lucide.min.js"),
        )
        .map_err(|e| e.to_string())?;
    }

    if !assets.join("data.js").is_file() {
        if Command::new("node").arg("--version").output().is_err() {
            return Err(
                "the mockup art is fetched by design/mockups/fetch-art.mjs: install Node.js first"
                    .into(),
            );
        }
        println!("fetching the mockup art and data from AniList");
        run(Command::new("node")
            .arg("design/mockups/fetch-art.mjs")
            .current_dir(root()))?;
    }
    println!("mockup assets -> .local/mockup-assets/");
    Ok(())
}

pub fn setup(_: &[String]) -> Result<(), String> {
    ensure_build_host()?;
    if cfg!(windows) {
        ensure_libmpv()?;
    }
    ensure_test_clip()?;
    println!("setup complete");
    Ok(())
}

pub(crate) fn download(url: &str, dest: &Path) -> Result<(), String> {
    run(Command::new("curl")
        .args(["-sSLf", "-o"])
        .arg(dest)
        .arg(url))
}

pub(crate) fn system_tar() -> PathBuf {
    if cfg!(windows) {
        Path::new(&env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()))
            .join("System32")
            .join("tar.exe")
    } else {
        PathBuf::from("tar")
    }
}

fn extract_zip(zip: &Path, dest: &Path) -> Result<(), String> {
    if cfg!(windows) {
        run(Command::new(system_tar())
            .arg("-xf")
            .arg(zip)
            .arg("-C")
            .arg(dest))
    } else {
        run(Command::new("unzip").arg("-q").arg(zip).arg("-d").arg(dest))
    }
}

pub(crate) fn fresh_dir(path: &Path) -> Result<(), String> {
    let _ = fs::remove_dir_all(path);
    fs::create_dir_all(path).map_err(|e| e.to_string())
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(from).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let source = entry.path();
        let target = to.join(entry.file_name());
        if source.is_dir() {
            copy_dir(&source, &target)?;
        } else {
            fs::copy(&source, &target).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, name) {
                return Some(found);
            }
        } else if path.file_name().and_then(|n| n.to_str()) == Some(name) {
            return Some(path);
        }
    }
    None
}
