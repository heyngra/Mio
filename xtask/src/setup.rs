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
    } else if uses_container() {
        ensure_container_image().map(|_| ())
    } else {
        PackageManager::Apt.ensure_packages(BUILD_PACKAGES)
    }
}

pub fn uses_container() -> bool {
    !cfg!(windows) && PackageManager::detect() != Some(PackageManager::Apt)
}

pub fn container_runtime() -> Option<String> {
    if let Ok(rt) = env::var("MIO_CONTAINER_ENGINE")
        && !rt.trim().is_empty()
    {
        return Some(rt);
    }
    if has_command("docker") {
        Some("docker".into())
    } else if has_command("podman") {
        Some("podman".into())
    } else {
        None
    }
}

pub fn ensure_container_image() -> Result<(String, String), String> {
    let Some(rt) = container_runtime() else {
        return Err(
            "building or testing the Debian OS image requires Debian/Ubuntu, or Docker/Podman \
             to run the build in a Debian 13 container.\n\
             Install `docker` or `podman` and re-run this command (xtask will build and run the \
             Debian 13 container automatically), or run directly once Docker is installed:\n\n  \
             docker run --rm -it --privileged --network=host -v \"$PWD:/work\" -w /work \
             -v mio-build-cache:/var/tmp/mio-build debian:trixie bash -c '\
             apt-get update && apt-get install -y curl git && \
             curl -sSf https://sh.rustup.rs | sh -s -- -y && \
             PATH=\"$HOME/.cargo/bin:$PATH\" cargo x image'"
                .into(),
        );
    };
    let tag = builder_image_tag()?;
    let exists = Command::new(&rt)
        .args(["image", "inspect", &tag])
        .output()
        .is_ok_and(|out| out.status.success());
    if exists {
        return Ok((rt, tag));
    }
    let ctx = root().join(".local/builder");
    fresh_dir(&ctx)?;
    fs::copy(
        root().join(".github/builder/Dockerfile"),
        ctx.join("Dockerfile"),
    )
    .map_err(|e| format!("cannot copy .github/builder/Dockerfile: {e}"))?;
    fs::write(
        ctx.join("packages.txt"),
        format!("{}\n", BUILD_PACKAGES.join("\n")),
    )
    .map_err(|e| format!("cannot write packages.txt: {e}"))?;
    println!("building Debian 13 builder container '{tag}' with {rt} (cached for future runs)");
    run(Command::new(&rt).args(["build", "-t", &tag]).arg(&ctx))?;
    Ok((rt, tag))
}

fn builder_image_tag() -> Result<String, String> {
    let dockerfile = fs::read(root().join(".github/builder/Dockerfile"))
        .map_err(|e| format!("cannot read .github/builder/Dockerfile: {e}"))?;
    let mut hasher = Sha256::new();
    hasher.update(&dockerfile);
    for pkg in BUILD_PACKAGES {
        hasher.update(pkg.as_bytes());
        hasher.update(b"\n");
    }
    let hex: String = hasher
        .finalize()
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(format!("mio-builder:{hex}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PackageManager {
    Apt,
    Dnf,
    Pacman,
    Zypper,
    Apk,
    Brew,
}

impl PackageManager {
    fn detect() -> Option<Self> {
        if cfg!(target_os = "macos") {
            return has_command("brew").then_some(Self::Brew);
        }
        if Path::new("/etc/debian_version").exists() && has_command("apt-get") {
            Some(Self::Apt)
        } else if has_command("dnf") {
            Some(Self::Dnf)
        } else if has_command("pacman") {
            Some(Self::Pacman)
        } else if has_command("zypper") {
            Some(Self::Zypper)
        } else if has_command("apk") {
            Some(Self::Apk)
        } else if has_command("apt-get") {
            Some(Self::Apt)
        } else {
            None
        }
    }

    fn libmpv_package(self) -> &'static str {
        match self {
            Self::Apt | Self::Zypper => "libmpv2",
            Self::Dnf | Self::Apk => "mpv-libs",
            Self::Pacman | Self::Brew => "mpv",
        }
    }

    fn ffmpeg_package(self) -> &'static str {
        "ffmpeg"
    }

    fn app_build_packages(self) -> &'static [&'static str] {
        match self {
            Self::Apt => &[
                "libfontconfig-dev",
                "libpipewire-0.3-dev",
                "libclang-dev",
                "pkg-config",
            ],
            Self::Dnf | Self::Zypper => &[
                "fontconfig-devel",
                "pipewire-devel",
                "clang-devel",
                "pkgconf-pkg-config",
            ],
            Self::Pacman => &["fontconfig", "pipewire", "clang", "pkgconf"],
            Self::Apk => &["fontconfig-dev", "pipewire-dev", "clang-dev", "pkgconf"],
            Self::Brew => &[],
        }
    }

    fn is_installed(self, package: &str) -> bool {
        let mut cmd = match self {
            Self::Apt => {
                let mut c = Command::new("dpkg");
                c.args(["-s", package]);
                c
            }
            Self::Dnf | Self::Zypper => {
                let mut c = Command::new("rpm");
                c.args(["-q", package]);
                c
            }
            Self::Pacman => {
                let mut c = Command::new("pacman");
                c.args(["-Q", package]);
                c
            }
            Self::Apk => {
                let mut c = Command::new("apk");
                c.args(["info", "-e", package]);
                c
            }
            Self::Brew => {
                let mut c = Command::new("brew");
                c.args(["list", "--formula", package]);
                c
            }
        };
        cmd.output().is_ok_and(|out| out.status.success())
    }

    fn install(self, packages: &[&str]) -> Result<(), String> {
        if packages.is_empty() {
            return Ok(());
        }
        println!("installing system packages: {}", packages.join(" "));
        match self {
            Self::Apt => {
                let script = format!(
                    "apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y {}",
                    packages.join(" ")
                );
                run(&mut elevated(&script))
            }
            Self::Dnf => run(&mut elevated(&format!(
                "dnf install -y {}",
                packages.join(" ")
            ))),
            Self::Pacman => run(&mut elevated(&format!(
                "pacman -S --needed --noconfirm {}",
                packages.join(" ")
            ))),
            Self::Zypper => run(&mut elevated(&format!(
                "zypper --non-interactive install {}",
                packages.join(" ")
            ))),
            Self::Apk => run(&mut elevated(&format!("apk add {}", packages.join(" ")))),
            Self::Brew => run(Command::new("brew").arg("install").args(packages)),
        }
    }

    fn ensure_packages(self, packages: &[&str]) -> Result<(), String> {
        let missing: Vec<&str> = packages
            .iter()
            .copied()
            .filter(|p| !self.is_installed(p))
            .collect();
        self.install(&missing)
    }
}

pub fn ensure_host_libmpv() -> Result<Option<PathBuf>, String> {
    if let Some(path) = find_host_libmpv() {
        return Ok(path);
    }
    let Some(pm) = PackageManager::detect() else {
        return Err(
            "libmpv was not found (tried libmpv.so.2, libmpv.so.1, libmpv.so); \
             install libmpv with your package manager (e.g. libmpv2 on Debian/Ubuntu/openSUSE, \
             mpv-libs on Fedora, mpv on Arch/macOS) or set LIBMPV_PATH"
                .into(),
        );
    };
    let pkg = pm.libmpv_package();
    if let Err(e) = pm.install(&[pkg]) {
        let hint = if pm == PackageManager::Dnf {
            " (on Fedora, `mpv-libs` is in RPM Fusion; or set LIBMPV_PATH)"
        } else {
            " (or install libmpv yourself / set LIBMPV_PATH)"
        };
        return Err(format!("could not install {pkg}: {e}{hint}"));
    }
    Ok(find_host_libmpv().flatten())
}

fn ensure_host_ffmpeg() -> Result<(), String> {
    if has_command("ffmpeg") {
        return Ok(());
    }
    let Some(pm) = PackageManager::detect() else {
        return Err(
            "ffmpeg was not found on PATH; install ffmpeg to generate the test clip".into(),
        );
    };
    let pkg = pm.ffmpeg_package();
    pm.install(&[pkg]).map_err(|e| {
        if pm == PackageManager::Dnf {
            format!("could not install {pkg}: {e} (on Fedora, `ffmpeg` is in RPM Fusion)")
        } else {
            format!("could not install {pkg}: {e}")
        }
    })
}

fn ensure_app_build_deps() -> Result<(), String> {
    let Some(pm) = PackageManager::detect() else {
        println!(
            "note: could not detect a supported package manager; make sure fontconfig, pipewire, \
             libclang, and pkg-config development headers are installed"
        );
        return Ok(());
    };
    pm.ensure_packages(pm.app_build_packages())
}

#[cfg(unix)]
fn find_host_libmpv() -> Option<Option<PathBuf>> {
    use std::ffi::CString;

    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &[
            "libmpv.2.dylib",
            "libmpv.dylib",
            "/opt/homebrew/lib/libmpv.2.dylib",
            "/usr/local/lib/libmpv.2.dylib",
        ]
    } else {
        &["libmpv.so.2", "libmpv.so.1", "libmpv.so"]
    };

    for &name in candidates {
        let Ok(c_name) = CString::new(name) else {
            continue;
        };
        // SAFETY: `c_name` is a valid NUL-terminated string; on success we immediately close
        // the handle so we only probe whether the dynamic linker can resolve libmpv.
        let handle = unsafe { libc::dlopen(c_name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
        if !handle.is_null() {
            unsafe {
                libc::dlclose(handle);
            }
            let explicit = Path::new(name).is_absolute().then(|| PathBuf::from(name));
            return Some(explicit);
        }
    }
    None
}

#[cfg(not(unix))]
fn find_host_libmpv() -> Option<Option<PathBuf>> {
    None
}

fn has_command(name: &str) -> bool {
    let Some(path) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path).any(|dir| is_executable(&dir.join(name)))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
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
    if cfg!(windows) {
        crate::linux(&format!(
            "mkdir -p .local/media && ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=1920x1080:rate=60 -t 10 -c:v libx264 -profile:v high -pix_fmt yuv420p -movflags +faststart -f mp4 {TEST_CLIP}.part && mv {TEST_CLIP}.part {TEST_CLIP}"
        ))?;
    } else {
        ensure_host_ffmpeg()?;
        let media_dir = root().join(".local/media");
        fs::create_dir_all(&media_dir).map_err(|e| e.to_string())?;
        let part = root().join(format!("{TEST_CLIP}.part"));
        run(Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1920x1080:rate=60",
                "-t",
                "10",
                "-c:v",
                "libx264",
                "-profile:v",
                "high",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
                "-f",
                "mp4",
            ])
            .arg(&part))?;
        fs::rename(&part, &clip).map_err(|e| e.to_string())?;
    }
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
    if cfg!(windows) {
        ensure_build_host()?;
        ensure_libmpv()?;
    } else if !uses_container() {
        ensure_build_host()?;
    } else {
        ensure_app_build_deps()?;
        ensure_host_libmpv()?;
        if let Some(rt) = container_runtime() {
            println!(
                "note: OS image tasks (`cargo x image`, `cargo x image-test`, `cargo x vm`, \
                 `cargo x cage`) will run automatically in a Debian 13 container via {rt}"
            );
        } else {
            println!(
                "note: install `docker` or `podman` to run OS image tasks (`cargo x image`, \
                 `cargo x image-test`, `cargo x vm`, `cargo x cage`) in a Debian 13 container"
            );
        }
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

#[cfg(test)]
mod tests {
    use super::{PackageManager, builder_image_tag, has_command};

    #[test]
    fn package_mappings_are_non_empty() {
        for pm in [
            PackageManager::Apt,
            PackageManager::Dnf,
            PackageManager::Pacman,
            PackageManager::Zypper,
            PackageManager::Apk,
            PackageManager::Brew,
        ] {
            assert!(!pm.libmpv_package().is_empty());
            assert_eq!(pm.ffmpeg_package(), "ffmpeg");
            if pm != PackageManager::Brew {
                assert!(!pm.app_build_packages().is_empty());
            }
        }
        assert_eq!(PackageManager::Apt.libmpv_package(), "libmpv2");
        assert_eq!(PackageManager::Dnf.libmpv_package(), "mpv-libs");
        assert_eq!(PackageManager::Pacman.libmpv_package(), "mpv");
        assert_eq!(PackageManager::Zypper.libmpv_package(), "libmpv2");
        assert_eq!(PackageManager::Apk.libmpv_package(), "mpv-libs");
        assert_eq!(PackageManager::Brew.libmpv_package(), "mpv");
    }

    #[test]
    fn has_command_rejects_missing_binary() {
        assert!(!has_command("mio-definitely-not-a-real-command-12345"));
    }

    #[cfg(unix)]
    #[test]
    fn has_command_finds_sh() {
        assert!(has_command("sh"));
    }

    #[test]
    fn builder_image_tag_is_deterministic_hex() {
        let tag = builder_image_tag().expect("Dockerfile should be readable");
        let suffix = tag.strip_prefix("mio-builder:").expect("prefix");
        assert_eq!(suffix.len(), 12);
        assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(tag, builder_image_tag().unwrap());
    }
}
