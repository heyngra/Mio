pub enum Elevation {
    Ready,
    Exited(i32),
    Denied,
}

const SKIP: &str = "MIO_FLASHER_NO_ELEVATE";

#[cfg(windows)]
pub fn ensure() -> Elevation {
    if std::env::var_os(SKIP).is_some() || mio_flash::elevate::is_elevated() {
        return Elevation::Ready;
    }
    let (Ok(exe), Ok(dir)) = (std::env::current_exe(), std::env::current_dir()) else {
        return Elevation::Denied;
    };
    match mio_flash::elevate::run_elevated(&exe, &[], &dir) {
        Ok(code) => Elevation::Exited(code as i32),
        Err(_) => Elevation::Denied,
    }
}

#[cfg(unix)]
const MARK: &str = "MIO_FLASHER_ELEVATED";

#[cfg(unix)]
pub fn ensure() -> Elevation {
    if std::env::var_os(SKIP).is_some() || unsafe { libc::geteuid() } == 0 {
        return Elevation::Ready;
    }
    if std::env::var_os(MARK).is_some() {
        return Elevation::Denied;
    }
    let Ok(exe) = std::env::current_exe() else {
        return Elevation::Denied;
    };
    relaunch(&exe)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn relaunch(exe: &std::path::Path) -> Elevation {
    const PASS: [&str; 9] = [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "XAUTHORITY",
        "XDG_SESSION_TYPE",
        "XDG_CURRENT_DESKTOP",
        "DBUS_SESSION_BUS_ADDRESS",
        "GH_TOKEN",
        "LANG",
    ];
    let mut cmd = std::process::Command::new("pkexec");
    cmd.arg("env");
    for key in PASS {
        if let Ok(value) = std::env::var(key) {
            cmd.arg(format!("{key}={value}"));
        }
    }
    if let Some(scheme) = color_scheme() {
        cmd.arg(format!("{THEME}={scheme}"));
    }
    if let Ok(home) = std::env::var("HOME") {
        cmd.arg(format!("MIO_FLASHER_HOME={home}"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        cmd.current_dir(cwd);
    }
    cmd.arg(format!("{MARK}=1")).arg(exe);
    match cmd.status() {
        Ok(status) => match status.code() {
            Some(126 | 127) | None => Elevation::Denied,
            Some(code) => Elevation::Exited(code),
        },
        Err(_) => Elevation::Denied,
    }
}

pub const THEME: &str = "MIO_FLASHER_THEME";

#[cfg(all(unix, not(target_os = "macos")))]
fn color_scheme() -> Option<&'static str> {
    use std::process::Command;
    let gdbus = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.freedesktop.portal.Desktop",
            "--object-path",
            "/org/freedesktop/portal/desktop",
            "--method",
            "org.freedesktop.portal.Settings.Read",
            "org.freedesktop.appearance",
            "color-scheme",
        ])
        .output();
    let busctl = || {
        Command::new("busctl")
            .args([
                "--user",
                "call",
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Settings",
                "Read",
                "ss",
                "org.freedesktop.appearance",
                "color-scheme",
            ])
            .output()
    };
    [gdbus.ok(), busctl().ok()]
        .into_iter()
        .flatten()
        .filter(|out| out.status.success())
        .find_map(|out| scheme_from(&String::from_utf8_lossy(&out.stdout)))
}

#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn scheme_from(reply: &str) -> Option<&'static str> {
    let value = reply
        .split(|c: char| !c.is_ascii_digit())
        .rfind(|t| !t.is_empty())?;
    match value {
        "1" => Some("dark"),
        "2" => Some("light"),
        _ => None,
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn pick_display() {
    let Some(name) = std::env::var_os("WAYLAND_DISPLAY").filter(|v| !v.is_empty()) else {
        return;
    };
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        return;
    }
    let name = std::path::PathBuf::from(name);
    let socket = if name.is_absolute() {
        name
    } else {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_default()
            .join(name)
    };
    if std::os::unix::net::UnixStream::connect(&socket).is_err() {
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
pub fn pick_display() {}

#[cfg(target_os = "macos")]
fn relaunch(exe: &std::path::Path) -> Elevation {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let mut line = format!("{MARK}=1");
    if let Ok(home) = std::env::var("HOME") {
        line.push_str(&format!(" MIO_FLASHER_HOME={}", quote(&home)));
    }
    if let Ok(token) = std::env::var("GH_TOKEN") {
        line.push_str(&format!(" GH_TOKEN={}", quote(&token)));
    }
    line.push_str(&format!(
        " {} > /dev/null 2>&1",
        quote(&exe.to_string_lossy())
    ));
    let script = format!(
        "do shell script \"{}\" with administrator privileges",
        line.replace('\\', "\\\\").replace('"', "\\\"")
    );
    match std::process::Command::new("osascript")
        .args(["-e", &script])
        .status()
    {
        Ok(status) if status.success() => Elevation::Exited(0),
        _ => Elevation::Denied,
    }
}

#[cfg(not(any(windows, unix)))]
pub fn ensure() -> Elevation {
    Elevation::Ready
}

#[cfg(test)]
mod tests {
    use super::scheme_from;

    #[test]
    fn portal_replies_name_the_scheme() {
        assert_eq!(scheme_from("(<<uint32 1>>,)\n"), Some("dark"));
        assert_eq!(scheme_from("(<<uint32 2>>,)"), Some("light"));
        assert_eq!(scheme_from("v v u 1\n"), Some("dark"));
        assert_eq!(scheme_from("v v u 0"), None);
        assert_eq!(scheme_from(""), None);
    }
}
