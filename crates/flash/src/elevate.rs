pub const EXPLAIN: &str = if cfg!(windows) {
    "writing to a disk needs administrator rights: approve the Windows prompt, the write continues in the window that opens"
} else {
    "writing to a disk needs root: sudo asks for your password, then the write continues here"
};

use std::io::{self, BufRead, IsTerminal, Write};

pub const RELAUNCHED: &str = "--relaunched";

pub fn wait_for_enter() {
    if cfg!(not(windows)) || !io::stdin().is_terminal() {
        return;
    }
    print!("\nPress Enter to close this window.");
    let _ = io::stdout().flush();
    let _ = io::stdin().lock().read_line(&mut String::new());
}

#[cfg(windows)]
mod imp {
    use std::ffi::OsStr;
    use std::iter::{once, repeat_n};
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    pub fn is_elevated() -> bool {
        let mut token: HANDLE = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut returned = 0u32;
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenElevation,
                (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut returned,
            )
        };
        unsafe { CloseHandle(token) };
        ok != 0 && elevation.TokenIsElevated != 0
    }

    pub fn run_elevated(exe: &Path, args: &[String], dir: &Path) -> Result<u32, String> {
        let params: Vec<String> = args.iter().map(|a| quote(a)).collect();
        let verb = wide(OsStr::new("runas"));
        let file = wide(exe.as_os_str());
        let params = wide(OsStr::new(&params.join(" ")));
        let dir = wide(dir.as_os_str());
        let mut info: SHELLEXECUTEINFOW = unsafe { zeroed() };
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.lpDirectory = dir.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            let code = unsafe { GetLastError() };
            return Err(if code == ERROR_CANCELLED {
                "administrator rights were refused, so nothing was written".into()
            } else {
                format!("cannot start the admin window (Windows error {code})")
            });
        }
        let process = info.hProcess;
        if process.is_null() {
            return Err("the admin window did not start a process".into());
        }
        unsafe { WaitForSingleObject(process, INFINITE) };
        let mut code = 0u32;
        let ok = unsafe { GetExitCodeProcess(process, &mut code) };
        unsafe { CloseHandle(process) };
        if ok == 0 {
            return Err("cannot read the exit code of the admin window".into());
        }
        Ok(code)
    }

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain(once(0)).collect()
    }

    fn quote(arg: &str) -> String {
        if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
            return arg.to_string();
        }
        let mut out = String::from("\"");
        let mut backslashes = 0;
        for c in arg.chars() {
            match c {
                '\\' => backslashes += 1,
                '"' => {
                    out.extend(repeat_n('\\', backslashes * 2 + 1));
                    out.push('"');
                    backslashes = 0;
                }
                _ => {
                    out.extend(repeat_n('\\', backslashes));
                    out.push(c);
                    backslashes = 0;
                }
            }
        }
        out.extend(repeat_n('\\', backslashes * 2));
        out.push('"');
        out
    }

    #[cfg(test)]
    mod tests {
        use super::quote;

        #[test]
        fn arguments_survive_the_command_line() {
            assert_eq!(quote("plain"), "plain");
            assert_eq!(quote(""), "\"\"");
            assert_eq!(quote("a b"), "\"a b\"");
            assert_eq!(quote(r#"x"y"#), r#""x\"y""#);
            assert_eq!(quote(r"C:\my dir\"), r#""C:\my dir\\""#);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::Path;
    use std::process::Command;

    pub fn is_elevated() -> bool {
        Command::new("id")
            .arg("-u")
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
    }

    pub fn run_elevated(exe: &Path, args: &[String], dir: &Path) -> Result<u32, String> {
        let status = Command::new("sudo")
            .arg(exe)
            .args(args)
            .current_dir(dir)
            .status()
            .map_err(|e| format!("cannot run sudo: {e}"))?;
        Ok(status.code().map_or(1, |c| c as u32))
    }
}

pub use imp::{is_elevated, run_elevated};
