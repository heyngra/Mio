use std::io;
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use super::Failure;

const REACH_TIMEOUT: Duration = Duration::from_secs(8);
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

pub trait Kernel {
    fn reach(&self, host: &str, port: u16) -> Result<IpAddr, Failure>;
    fn mount(&self, source: &str, target: &Path, fstype: &str, data: &str) -> io::Result<()>;
    fn detach(&self, target: &Path);
    fn abort(&self, target: &Path);
}

pub struct Linux;

impl Kernel for Linux {
    fn reach(&self, host: &str, port: u16) -> Result<IpAddr, Failure> {
        reach_within(host, port, REACH_TIMEOUT)
    }

    fn mount(&self, source: &str, target: &Path, fstype: &str, data: &str) -> io::Result<()> {
        if !mio_helper::remote() {
            return self.mount_here(source, target, fstype, data);
        }
        let asked = crate::privileged::NetMount {
            source: source.to_owned(),
            target: target.to_path_buf(),
            fstype: fstype.to_owned(),
            data: data.to_owned(),
        };
        match mio_helper::call::<_, Result<(), i32>>(crate::privileged::NET_MOUNT, &asked) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(errno)) => Err(io::Error::from_raw_os_error(errno)),
            Err(e) => Err(io::Error::other(format!("{e:#}"))),
        }
    }

    fn detach(&self, target: &Path) {
        if mio_helper::remote() {
            let _ = mio_helper::call::<_, ()>(crate::privileged::NET_DETACH, &target);
        } else {
            self.detach_here(target);
        }
    }

    fn abort(&self, target: &Path) {
        if mio_helper::remote() {
            let _ = mio_helper::call::<_, ()>(crate::privileged::NET_ABORT, &target);
        } else {
            self.abort_here(target);
        }
    }
}

impl Linux {
    #[cfg(target_os = "linux")]
    pub fn mount_here(
        &self,
        source: &str,
        target: &Path,
        fstype: &str,
        data: &str,
    ) -> io::Result<()> {
        use std::os::unix::ffi::OsStrExt;
        mount_at(source, target.as_os_str().as_bytes(), fstype, data)
    }

    #[cfg(target_os = "linux")]
    pub fn mount_in_here(
        &self,
        source: &str,
        root: &Path,
        name: &str,
        fstype: &str,
        data: &str,
    ) -> io::Result<()> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::fs::OpenOptionsExt;

        let dir = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(root)?;
        let c_name = std::ffi::CString::new(name).map_err(|_| io::ErrorKind::InvalidInput)?;
        unsafe { libc::mkdirat(dir.as_raw_fd(), c_name.as_ptr(), 0o755) };
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                c_name.as_ptr(),
                libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let point = unsafe { OwnedFd::from_raw_fd(fd) };
        mount_at(
            source,
            format!("/proc/self/fd/{}", point.as_raw_fd()).as_bytes(),
            fstype,
            data,
        )
    }

    #[cfg(not(target_os = "linux"))]
    pub fn mount_here(&self, _: &str, _: &Path, _: &str, _: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(not(target_os = "linux"))]
    pub fn mount_in_here(&self, _: &str, _: &Path, _: &str, _: &str, _: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(target_os = "linux")]
    pub fn detach_here(&self, target: &Path) {
        use std::os::unix::ffi::OsStrExt;

        if let Ok(target) = std::ffi::CString::new(target.as_os_str().as_bytes()) {
            unsafe {
                libc::umount2(
                    target.as_ptr(),
                    libc::MNT_FORCE | libc::MNT_DETACH | libc::UMOUNT_NOFOLLOW,
                );
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn detach_here(&self, _: &Path) {}

    #[cfg(target_os = "linux")]
    pub fn abort_here(&self, target: &Path) {
        use std::os::unix::ffi::OsStrExt;

        if let Ok(target) = std::ffi::CString::new(target.as_os_str().as_bytes()) {
            unsafe {
                libc::umount2(target.as_ptr(), libc::MNT_FORCE | libc::UMOUNT_NOFOLLOW);
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn abort_here(&self, _: &Path) {}
}

#[cfg(target_os = "linux")]
fn mount_at(source: &str, target: &[u8], fstype: &str, data: &str) -> io::Result<()> {
    use std::ffi::CString;

    let c = |text: &[u8]| CString::new(text).map_err(|_| io::ErrorKind::InvalidInput);
    let source = c(source.as_bytes())?;
    let target = c(target)?;
    let fstype = c(fstype.as_bytes())?;
    let data = c(data.as_bytes())?;
    let flags = libc::MS_RDONLY | libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
    let rc = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            flags,
            data.as_ptr().cast(),
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn reach_within(host: &str, port: u16, timeout: Duration) -> Result<IpAddr, Failure> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|_| Failure::NotFound)?
        .collect();
    if addrs.is_empty() {
        return Err(Failure::NotFound);
    }
    let mut ordered: Vec<&SocketAddr> = addrs.iter().filter(|a| a.is_ipv4()).collect();
    ordered.extend(addrs.iter().filter(|a| a.is_ipv6()));
    ordered
        .into_iter()
        .find(|addr| TcpStream::connect_timeout(addr, timeout).is_ok())
        .map(SocketAddr::ip)
        .ok_or(Failure::NoAnswer)
}

pub fn escape(value: &str) -> String {
    value.replace(',', ",,")
}

pub fn classify(error: &io::Error) -> Failure {
    match error.raw_os_error() {
        Some(libc_errno::EACCES | libc_errno::EPERM | libc_errno::EKEYREJECTED) => {
            Failure::WrongLogin
        }
        Some(libc_errno::ENOENT | libc_errno::ENOTDIR | libc_errno::ENXIO) => {
            Failure::FolderNotFound
        }
        Some(
            libc_errno::ETIMEDOUT
            | libc_errno::EHOSTDOWN
            | libc_errno::EHOSTUNREACH
            | libc_errno::ENETUNREACH
            | libc_errno::ENETDOWN
            | libc_errno::ECONNREFUSED
            | libc_errno::ECONNRESET
            | libc_errno::ECONNABORTED
            | libc_errno::EAGAIN
            | libc_errno::EINPROGRESS,
        ) => Failure::NoAnswer,
        Some(
            libc_errno::EPROTONOSUPPORT
            | libc_errno::EOPNOTSUPP
            | libc_errno::EPROTO
            | libc_errno::ENOTSUPP,
        ) => Failure::Unsupported,
        _ => Failure::Unknown,
    }
}

pub mod libc_errno {
    pub const EPERM: i32 = 1;
    pub const ENOENT: i32 = 2;
    pub const ENXIO: i32 = 6;
    pub const EAGAIN: i32 = 11;
    pub const EACCES: i32 = 13;
    pub const ENODEV: i32 = 19;
    pub const ENOTDIR: i32 = 20;
    pub const EINVAL: i32 = 22;
    pub const EPROTO: i32 = 71;
    pub const EPROTONOSUPPORT: i32 = 93;
    pub const EOPNOTSUPP: i32 = 95;
    pub const ENETDOWN: i32 = 100;
    pub const ENETUNREACH: i32 = 101;
    pub const ECONNABORTED: i32 = 103;
    pub const ECONNRESET: i32 = 104;
    pub const ETIMEDOUT: i32 = 110;
    pub const ECONNREFUSED: i32 = 111;
    pub const EHOSTDOWN: i32 = 112;
    pub const EHOSTUNREACH: i32 = 113;
    pub const EINPROGRESS: i32 = 115;
    pub const EKEYREJECTED: i32 = 129;
    pub const ENOTSUPP: i32 = 524;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_errors_map_to_one_short_line() {
        let cases = [
            (13, Failure::WrongLogin),
            (2, Failure::FolderNotFound),
            (110, Failure::NoAnswer),
            (112, Failure::NoAnswer),
            (93, Failure::Unsupported),
            (5, Failure::Unknown),
        ];
        for (code, failure) in cases {
            assert_eq!(
                classify(&io::Error::from_raw_os_error(code)),
                failure,
                "{code}"
            );
        }
    }

    #[test]
    fn commas_are_doubled() {
        assert_eq!(escape("a,b"), "a,,b");
    }
}
