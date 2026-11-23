use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::source::is_image_name;

const MAX_FOUND: usize = 8;

fn home() -> Option<PathBuf> {
    let var = if cfg!(windows) {
        "USERPROFILE"
    } else {
        "MIO_FLASHER_HOME"
    };
    std::env::var_os(var)
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

pub fn found() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(home) = home() {
        dirs.push(home.join("Downloads"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.join("dist"));
        dirs.push(cwd);
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        dirs.push(dir);
    }
    let mut seen = HashSet::new();
    let mut files: Vec<(SystemTime, PathBuf)> = dirs
        .iter()
        .filter_map(|d| fs::read_dir(d).ok())
        .flatten()
        .flatten()
        .filter(|e| is_image_name(&e.file_name().to_string_lossy()))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            meta.is_file()
                .then(|| (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), e.path()))
        })
        .filter(|(_, p)| seen.insert(fs::canonicalize(p).unwrap_or_else(|_| p.clone())))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files.into_iter().take(MAX_FOUND).map(|(_, p)| p).collect()
}

#[cfg(windows)]
pub fn choose() -> Option<PathBuf> {
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStringExt;

    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
        OPENFILENAMEW,
    };

    let filter: Vec<u16> = "Mio images\0*.img;*.img.xz\0All files\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Choose a Mio image\0".encode_utf16().collect();
    let mut buf = vec![0u16; 32768];
    let mut ofn: OPENFILENAMEW = unsafe { zeroed() };
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..end])))
}

#[cfg(target_os = "macos")]
pub fn choose() -> Option<PathBuf> {
    let out = std::process::Command::new("osascript")
        .args([
            "-e",
            "POSIX path of (choose file with prompt \"Choose a Mio image\")",
        ])
        .output()
        .ok()?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !path.is_empty()).then(|| PathBuf::from(path))
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn choose() -> Option<PathBuf> {
    let start = home().unwrap_or_else(|| PathBuf::from("/"));
    let start = format!("{}/", start.display());
    let tries: [(&str, Vec<&str>); 2] = [
        (
            "zenity",
            vec![
                "--file-selection",
                "--title=Choose a Mio image",
                "--file-filter=Mio images | *.img *.img.xz",
                "--filename",
                &start,
            ],
        ),
        (
            "kdialog",
            vec!["--getopenfilename", &start, "*.img *.img.xz"],
        ),
    ];
    for (program, args) in tries {
        let Ok(out) = as_user(program).args(&args).output() else {
            continue;
        };
        let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return (out.status.success() && !path.is_empty()).then(|| PathBuf::from(path));
    }
    None
}

#[cfg(all(unix, not(target_os = "macos")))]
fn as_user(program: &str) -> std::process::Command {
    let user = std::env::var("PKEXEC_UID")
        .ok()
        .and_then(|uid| uid.parse::<libc::uid_t>().ok())
        .filter(|_| unsafe { libc::geteuid() } == 0)
        .and_then(|uid| {
            let pw = unsafe { libc::getpwuid(uid) };
            if pw.is_null() {
                return None;
            }
            let name = unsafe { std::ffi::CStr::from_ptr((*pw).pw_name) };
            Some(name.to_string_lossy().into_owned())
        });
    match user {
        Some(name) => {
            let mut cmd = std::process::Command::new("runuser");
            cmd.args(["-u", &name, "--", program]);
            if let Some(home) = home() {
                cmd.env("HOME", home);
            }
            cmd
        }
        None => std::process::Command::new(program),
    }
}

#[cfg(not(any(windows, unix)))]
pub fn choose() -> Option<PathBuf> {
    None
}
