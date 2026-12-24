use std::env;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

mod assets;
mod dev;
mod feed;
mod flash;
mod flasher;
mod push;
mod release;
mod setup;
mod slint_fork;

const VERSION: &str = "0.0.0";
const BUILD_DIR: &str = "/var/tmp/mio-build/out";
const BBB_MAGNET: &str = "magnet:?xt=urn:btih:dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c&dn=Big+Buck+Bunny&tr=udp%3A%2F%2Ftracker.opentrackr.org%3A1337&tr=udp%3A%2F%2Fexplodie.org%3A6969";

struct Task {
    name: &'static str,
    help: &'static str,
    run: fn(&[String]) -> Result<(), String>,
}

const TASKS: &[Task] = &[
    Task {
        name: "release",
        help: "Prepare a stable, beta or RC release. Run cargo x release --help for version choices and dry runs.",
        run: release::run,
    },
    Task {
        name: "image",
        help: "Build the OS image -> dist/mio-<version>.img (flash this with Rufus). Reuses cage and the Debian tree when their inputs are unchanged; --full rebuilds them",
        run: image,
    },
    Task {
        name: "image-test",
        help: "Build the image (fast compression, about 11% larger) and boot it in QEMU with KVM: USB stick pulled, corrupt-image checks, A/B trial boot and fallback (Secure Boot up to the kernel), in parallel, and developer mode driven through cargo x dev",
        run: image_test,
    },
    Task {
        name: "push",
        help: "Update a paired machine from dist/update (built by `cargo x image`) over developer mode; it asks to confirm a code unless Remote control is on. Args: [host or IP[:port]] [--bundle DIR] [--advertise HOST the machine reaches this PC at]",
        run: push::run,
    },
    Task {
        name: "feed",
        help: "Serve dist/update as a GitHub-style release feed for Settings > Updates > Update feed (developer mode). Args: [--bundle DIR] [--version X, default the bundle's] [--port N, default 8090]",
        run: feed::run,
    },
    Task {
        name: "dev",
        help: "Developer mode on a paired machine over the network: pair, ping, logs [-f]. Args: [--host HOST] <command>, see `cargo x dev help`",
        run: dev::run,
    },
    Task {
        name: "flash",
        help: "Write dist/mio-<version>.img to a USB stick, keeping its other partitions (such as the saved data). Asks for administrator rights (UAC). Args: [--disk N] [--image FILE] [--yes]",
        run: flash::run,
    },
    Task {
        name: "flasher",
        help: "Build Mio Flasher into dist/: on Windows the .exe plus the Linux binary in WSL (Ubuntu-22.04 when present, for glibc 2.35), on Linux and macOS the native binary. Args: [--distro NAME] [--no-linux]",
        run: flasher::run_task,
    },
    Task {
        name: "vm",
        help: "Boot the test image in QEMU and run shell commands on it, with image/mkosi.extra changes applied without a rebuild. Args: see image/vm-shell.py --help",
        run: vm,
    },
    Task {
        name: "test-cage",
        help: "Run the app self-test on Wayland under the cage fork (headless, software GL, in Debian). Needs cargo x image first",
        run: test_cage,
    },
    Task {
        name: "cage",
        help: "Build and unit-test the cage fork (in Debian)",
        run: cage,
    },
    Task {
        name: "slint",
        help: "Rebuild vendor/i-slint-core from the pinned crate and slint-fork/patches",
        run: slint_fork::run_task,
    },
    Task {
        name: "app",
        help: "Run the app. Args are passed to mio, e.g. a FILE or --add-folder DIR (default: the Home screen)",
        run: app,
    },
    Task {
        name: "test-video",
        help: "App self-test: idle CPU, repaints and draw rate on a clip. Args: [FILE]",
        run: test_video,
    },
    Task {
        name: "torrent",
        help: "Stream a torrent into RAM and print a local URL. Args: [MAGNET|FILE.torrent] [options]",
        run: torrent,
    },
    Task {
        name: "test-torrent",
        help: "Torrent RAM-streaming end-to-end test",
        run: test_torrent,
    },
    Task {
        name: "ext-test",
        help: "Load a torrent-source repository and print the ranked releases for an episode. Args: <index.json link> <anilist id> <episode> [--resolution 1080] [--movie] [--batch]",
        run: ext_test,
    },
    Task {
        name: "test",
        help: "All Rust tests",
        run: test,
    },
    Task {
        name: "icons",
        help: "Copy the Lucide icons listed in crates/ui-view/icons.txt into the UI and generate icons.slint",
        run: assets::icons,
    },
    Task {
        name: "i18n",
        help: "Extract the UI strings into crates/ui-view/i18n/mio.pot",
        run: assets::i18n,
    },
    Task {
        name: "setup",
        help: "Install what the build needs: the WSL distro (Windows) or system packages (Linux/macOS), libmpv and the test clip",
        run: setup::setup,
    },
    Task {
        name: "clean",
        help: "Prune stale build artifacts, apt/journal/Docker caches, and reclaim WSL disk space (keeps warm caches; pass --all to wipe build caches too)",
        run: clean,
    },
    Task {
        name: "mockup-assets",
        help: "Fetch the mockup assets (Inter, Lucide, poster art) into .local/mockup-assets",
        run: setup::mockup_assets,
    },
    Task {
        name: "all",
        help: "test + test-video + image-test",
        run: all,
    },
];

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(name) = args.first() else {
        print_help();
        return ExitCode::SUCCESS;
    };
    let Some(task) = TASKS.iter().find(|t| t.name == name) else {
        eprintln!("unknown task '{name}'\n");
        print_help();
        return ExitCode::FAILURE;
    };
    let code = match (task.run)(&args[1..]) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("\nxtask {name} failed: {e}");
            ExitCode::FAILURE
        }
    };
    if args.iter().any(|a| a == mio_flash::elevate::RELAUNCHED) {
        mio_flash::elevate::wait_for_enter();
    }
    code
}

fn print_help() {
    println!("Usage: cargo x <task> [args]\n\nTasks:");
    for t in TASKS {
        println!("  {:<13} {}", t.name, t.help);
    }
}

fn image(args: &[String]) -> Result<(), String> {
    setup::ensure_build_host()?;
    host_app()?;
    linux_root(&format!(
        "{} VERSION={VERSION} bash image/build.sh {}",
        app_env(),
        args.join(" ")
    ))?;
    publish_image()
}

fn release_env_prefix() -> String {
    RELEASE_PROFILE_ENV
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) const RELEASE_PROFILE_ENV: &[(&str, &str)] = &[
    ("CARGO_INCREMENTAL", "0"),
    ("CARGO_PROFILE_RELEASE_STRIP", "symbols"),
    ("CARGO_PROFILE_RELEASE_PACKAGE_MIO_UI_VIEW_OPT_LEVEL", "s"),
    (
        "CARGO_PROFILE_RELEASE_PACKAGE_MIO_UI_VIEW_CODEGEN_UNITS",
        "1",
    ),
];

fn image_test(_: &[String]) -> Result<(), String> {
    setup::ensure_build_host()?;
    host_app()?;
    let env_prefix = release_env_prefix();
    linux_root(&format!(
        "{env_prefix} {} VERSION={VERSION} bash image/build.sh --fast --with-test-image",
        app_env()
    ))?;
    linux_root(&format!(
        "test -f {BUILD_DIR}/mio-{VERSION}.img && \
         for f in manifest.json vmlinuz initrd.img root.img root.chunks; do \
           test -f {BUILD_DIR}/update/$f || {{ echo \"missing release artifact: update/$f\" >&2; exit 1; }}; \
         done"
    ))?;
    load_kvm()?;
    linux_root(&format!(
        "python3 image/test-data.py {BUILD_DIR}/mio-{VERSION}-test.img > /tmp/mio-test-data.log 2>&1 & data_pid=$!; \
         rc=0; python3 image/test-boot.py {BUILD_DIR}/mio-{VERSION}-test.img --suite || rc=$?; \
         wait $data_pid || rc=$?; cat /tmp/mio-test-data.log; \
         python3 image/test-update.py {BUILD_DIR}/mio-{VERSION}-test.img --jobs 2 || rc=$?; \
         python3 image/test-dev.py {BUILD_DIR}/mio-{VERSION}-test.img || rc=$?; exit $rc"
    ))
}

pub(crate) fn linux_release_tests() -> Result<(), String> {
    setup::ensure_build_host()?;
    let env_prefix = release_env_prefix();
    linux_root(&format!(
        "PATH=\"$HOME/.cargo/bin:$PATH\" \
         CARGO_TARGET_DIR=\"${{MIO_TARGET_DIR:-/var/tmp/mio-build/target}}\" \
         {env_prefix} \
         cargo test --workspace --exclude mio-preview --lib --bins --tests --release --locked"
    ))
}

fn vm(args: &[String]) -> Result<(), String> {
    setup::ensure_build_host()?;
    if args.iter().any(|a| a == "--app") {
        host_app()?;
    }
    load_kvm()?;
    let seed = if args.iter().any(|a| a == "--dev") {
        format!("MIO_DEV_SEED={}", dev::vm_seed()?)
    } else {
        String::new()
    };
    linux_root(&format!(
        "{} {seed} python3 image/vm-shell.py {}",
        app_env(),
        sh_quote(args)
    ))
}

fn sh_quote(args: &[String]) -> String {
    args.iter()
        .map(|a| format!("'{}'", a.replace('\'', r"'\''")))
        .collect::<Vec<_>>()
        .join(" ")
}

fn load_kvm() -> Result<(), String> {
    linux_root("modprobe kvm_amd 2>/dev/null || modprobe kvm_intel 2>/dev/null || true")
}

fn test_cage(args: &[String]) -> Result<(), String> {
    linux_root(&format!(
        "{} bash image/test-cage.sh {}",
        app_env(),
        sh_quote(args)
    ))
}

fn cage(_: &[String]) -> Result<(), String> {
    linux("bash cage-fork/build.sh /tmp/mio-cage-out")
}

fn app(args: &[String]) -> Result<(), String> {
    let mut cmd = cargo(&["run", "--release", "-p", "mio-os", "--"]);
    cmd.args(args);
    with_libmpv(&mut cmd)?;
    run(&mut cmd)
}

fn test_video(args: &[String]) -> Result<(), String> {
    let input = if args.is_empty() {
        vec![setup::ensure_test_clip()?.display().to_string()]
    } else {
        args.to_vec()
    };
    let data = env::temp_dir().join("mio-selftest");
    let mut cmd = cargo(&[
        "run",
        "--release",
        "-p",
        "mio-os",
        "--",
        "--selftest",
        "--mute",
        "--data",
    ]);
    cmd.arg(data).args(input);
    with_libmpv(&mut cmd)?;
    run(&mut cmd)
}

fn torrent(args: &[String]) -> Result<(), String> {
    let mut cmd = cargo(&[
        "run",
        "--release",
        "-p",
        "mio-torrent",
        "--example",
        "stream",
        "--",
    ]);
    if args.is_empty() {
        cmd.args(["--budget-mb", "96", "--keep-behind-mb", "16", BBB_MAGNET]);
    } else {
        cmd.args(args);
    }
    println!("Play the printed URL with: cargo x app <url>");
    run(&mut cmd)
}

fn test_torrent(_: &[String]) -> Result<(), String> {
    run(&mut cargo(&[
        "test",
        "-p",
        "mio-torrent",
        "--",
        "--nocapture",
    ]))
}

fn ext_test(args: &[String]) -> Result<(), String> {
    let mut cmd = cargo(&["run", "-p", "mio-extensions", "--example", "ext_test", "--"]);
    cmd.args(args);
    run(&mut cmd)
}

fn test(_: &[String]) -> Result<(), String> {
    run(&mut cargo(&["test", "--workspace"]))
}

fn all(_: &[String]) -> Result<(), String> {
    test(&[])?;
    test_video(&[])?;
    image_test(&[])
}

fn clean(args: &[String]) -> Result<(), String> {
    let mut wipe_all = false;
    for arg in args {
        match arg.as_str() {
            "--all" => wipe_all = true,
            other => return Err(format!("unknown argument '{other}' (expected --all)")),
        }
    }
    setup::prune_docker_if_available();
    let should_clean_linux = !cfg!(windows) || setup::distro_exists(&setup::distro());
    if should_clean_linux {
        let extra = if wipe_all {
            "rm -rf -- /var/tmp/mio-build/target /var/tmp/mio-build/mkosi.cache /var/tmp/mio-build/mkosi.output /var/tmp/mio-build/out"
        } else {
            "CARGO_TARGET_DIR=/var/tmp/mio-build/target python3 image/cargo-build.py --prune-only"
        };
        linux_root(&format!(
            "{extra}\n{}",
            setup::LINUX_HOUSEKEEPING_SCRIPT.trim()
        ))?;
    }
    if wipe_all {
        if cfg!(windows) {
            println!(
                "note: run `cargo clean` separately to remove the Windows host target/ directory"
            );
        } else {
            run(&mut cargo(&["clean"]))?;
        }
    }
    println!("clean complete");
    Ok(())
}

fn host_app() -> Result<(), String> {
    if cfg!(windows) || setup::uses_container() {
        return Ok(());
    }
    run(&mut cargo(&[
        "build",
        "--release",
        "-p",
        "mio-os",
        "-p",
        "mio-devd",
        "-p",
        "mio-update",
    ]))
}

fn app_env() -> String {
    if cfg!(windows) || setup::uses_container() {
        String::new()
    } else {
        let bin = std::env::var_os("MIO_APP_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::var_os("CARGO_TARGET_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| root().join("target"))
                    .join("release/mio")
            });
        format!(
            "MIO_APP_BIN={}",
            sh_quote(&[bin.to_string_lossy().into_owned()])
        )
    }
}

pub(crate) fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in the repo")
        .to_path_buf()
}

fn cargo(args: &[&str]) -> Command {
    let mut c = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    c.args(args).current_dir(root());
    c
}

fn run(cmd: &mut Command) -> Result<(), String> {
    println!("$ {cmd:?}");
    let status = cmd
        .status()
        .map_err(|e| format!("cannot start {:?}: {e}", cmd.get_program()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("exit status {status}"))
    }
}

fn with_libmpv(cmd: &mut Command) -> Result<(), String> {
    if env::var_os("LIBMPV_PATH").is_some() {
        return Ok(());
    }
    if cfg!(windows) {
        cmd.env("LIBMPV_PATH", setup::ensure_libmpv()?);
    } else if let Some(path) = setup::ensure_host_libmpv()? {
        cmd.env("LIBMPV_PATH", path);
    }
    Ok(())
}

pub(crate) fn linux(script: &str) -> Result<(), String> {
    run_linux(script, false)
}

fn linux_root(script: &str) -> Result<(), String> {
    run_linux(script, true)
}

fn run_linux(script: &str, as_root: bool) -> Result<(), String> {
    if cfg!(windows) {
        setup::ensure_build_host()?;
        let distro = setup::distro();
        let win_root = root().display().to_string().replace('\\', "/");
        let out = Command::new("wsl")
            .args(["-d", &distro, "--", "wslpath", "-a", &win_root])
            .output()
            .map_err(|e| format!("cannot start wsl: {e}"))?;
        let wsl_root = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !out.status.success() || wsl_root.is_empty() {
            return Err(format!("WSL distro '{distro}' is not usable"));
        }
        run(Command::new("wsl").args([
            "-d",
            &distro,
            "--exec",
            "bash",
            "-c",
            &format!("set -e; cd '{wsl_root}'; {script}"),
        ]))
    } else if setup::uses_container() {
        let (rt, image) = setup::ensure_container_image()?;
        let mut cmd = Command::new(&rt);
        cmd.args(["run", "--rm", "--privileged", "--network=host"]);
        if std::io::stdin().is_terminal() {
            cmd.arg("-it");
        } else {
            cmd.arg("-i");
        }
        cmd.args(["-e", &format!("MIO_BUILDER_IMAGE={image}")])
            .arg("-v")
            .arg(format!("{}:/work", root().display()))
            .args(["-v", "mio-build-cache:/var/tmp/mio-build"])
            .args(["-v", "mio-cargo-cache:/usr/local/cargo/registry"])
            .args(["-w", "/work"])
            .arg(&image)
            .args(["bash", "-c", &format!("set -e; {script}")]);
        run(&mut cmd)
    } else {
        setup::ensure_build_host()?;
        let body = format!("set -e; cd '{}'; {script}", root().display());
        if as_root {
            run(&mut setup::elevated(&body))
        } else {
            run(Command::new("bash").args(["-c", &body]))
        }
    }
}

fn publish_image() -> Result<(), String> {
    linux(&format!(
        "mkdir -p dist && cp {BUILD_DIR}/mio-{VERSION}.img dist/ && rm -rf dist/update && cp -r {BUILD_DIR}/update dist/"
    ))?;
    print_published();
    Ok(())
}

fn print_published() {
    let img = root().join("dist").join(format!("mio-{VERSION}.img"));
    println!(
        "\nDone: {}\nFlash it with `cargo x flash`, which keeps the saved data on the stick. Rufus in 'DD Image' mode also works, \
         but it rewrites the whole stick and deletes saved data.",
        img.display()
    );
}
