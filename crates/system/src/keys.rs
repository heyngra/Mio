#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKey {
    BrightnessUp,
    BrightnessDown,
    VolumeUp,
    VolumeDown,
    Mute,
    PlayPause,
    Next,
    Previous,
}

#[cfg(any(target_os = "linux", test))]
impl MediaKey {
    fn repeats(self) -> bool {
        !matches!(
            self,
            MediaKey::PlayPause | MediaKey::Next | MediaKey::Previous
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeySource {
    pub name: String,
    pub address: Option<String>,
    pub bluetooth: bool,
}

#[cfg(any(target_os = "linux", test))]
fn media_key(code: u16) -> Option<MediaKey> {
    match code {
        224 => Some(MediaKey::BrightnessDown),
        225 => Some(MediaKey::BrightnessUp),
        113 => Some(MediaKey::Mute),
        114 => Some(MediaKey::VolumeDown),
        115 => Some(MediaKey::VolumeUp),
        164 | 200 | 201 | 207 => Some(MediaKey::PlayPause),
        163 => Some(MediaKey::Next),
        165 => Some(MediaKey::Previous),
        _ => None,
    }
}

#[cfg(any(target_os = "linux", test))]
fn source_of(name: &str, uniq: &str, bus: u16) -> KeySource {
    const BUS_BLUETOOTH: u16 = 0x05;
    let uniq = uniq.trim();
    let is_address = uniq.len() == 17
        && uniq
            .split(':')
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()));
    KeySource {
        name: name
            .trim()
            .trim_end_matches("(AVRCP)")
            .trim_end()
            .to_owned(),
        address: is_address.then(|| uniq.to_ascii_uppercase()),
        bluetooth: bus == BUS_BLUETOOTH,
    }
}

#[cfg(target_os = "linux")]
mod evdev {
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::path::Path;

    use super::{KeySource, MediaKey, media_key, source_of};

    const EVENT: usize = 2 * std::mem::size_of::<libc::c_long>() + 8;
    const EV_KEY: u16 = 1;
    const DIR: &str = "/dev/input";

    fn ioc_read(nr: u64, size: usize) -> u64 {
        (2 << 30) | ((size as u64) << 16) | (u64::from(b'E') << 8) | nr
    }

    fn string(file: &File, nr: u64) -> String {
        let mut buf = [0u8; 256];
        let n = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                ioc_read(nr, buf.len()) as _,
                buf.as_mut_ptr(),
            )
        };
        if n <= 0 {
            return String::new();
        }
        let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end]).into_owned()
    }

    fn bus(file: &File) -> u16 {
        let mut id = [0u16; 4];
        let n = unsafe { libc::ioctl(file.as_raw_fd(), ioc_read(0x02, 8) as _, id.as_mut_ptr()) };
        if n < 0 { 0 } else { id[0] }
    }

    pub(super) struct Device {
        pub(super) file: File,
        pub(super) path: String,
        pub(super) source: KeySource,
    }

    pub(super) fn open(path: &Path) -> Option<Device> {
        let file = File::open(path).ok()?;
        let source = source_of(&string(&file, 0x06), &string(&file, 0x08), bus(&file));
        Some(Device {
            file,
            path: path.to_string_lossy().into_owned(),
            source,
        })
    }

    pub(super) fn devices() -> std::io::Result<Vec<Device>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(DIR)?.flatten() {
            if entry.file_name().to_string_lossy().starts_with("event")
                && let Some(device) = open(&entry.path())
            {
                out.push(device);
            }
        }
        Ok(out)
    }

    pub(super) fn watch_dir() -> std::io::Result<OwnedFd> {
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let dir = std::ffi::CString::new(DIR).expect("no nul in the path");
        if unsafe { libc::inotify_add_watch(fd.as_raw_fd(), dir.as_ptr(), libc::IN_CREATE) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(fd)
    }

    pub(super) fn created(fd: &OwnedFd) -> Vec<String> {
        let mut buf = [0u8; 4096];
        let n = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        let mut names = Vec::new();
        let Ok(n) = usize::try_from(n) else {
            return names;
        };
        let head = std::mem::size_of::<libc::inotify_event>();
        let mut at = 0;
        while at + head <= n {
            let len = u32::from_ne_bytes([buf[at + 12], buf[at + 13], buf[at + 14], buf[at + 15]])
                as usize;
            let name = &buf[at + head..(at + head + len).min(n)];
            let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
            let name = String::from_utf8_lossy(&name[..end]);
            if name.starts_with("event") {
                names.push(format!("{DIR}/{name}"));
            }
            at += head + len;
        }
        names
    }

    pub(super) fn read_keys(device: &Device, mut on_key: impl FnMut(MediaKey)) -> bool {
        let mut buf = [0u8; EVENT * 32];
        let Ok(len) = (&device.file).read(&mut buf) else {
            return false;
        };
        for event in buf[..len].as_chunks::<EVENT>().0 {
            let at = EVENT - 8;
            let kind = u16::from_ne_bytes([event[at], event[at + 1]]);
            let code = u16::from_ne_bytes([event[at + 2], event[at + 3]]);
            let value =
                i32::from_ne_bytes([event[at + 4], event[at + 5], event[at + 6], event[at + 7]]);
            if kind != EV_KEY || value == 0 {
                continue;
            }
            if let Some(key) = media_key(code)
                && (value == 1 || key.repeats())
            {
                on_key(key);
            }
        }
        true
    }
}

#[cfg(target_os = "linux")]
pub fn watch(on_key: impl Fn(MediaKey, &KeySource) + Send + 'static) -> anyhow::Result<()> {
    use std::os::fd::AsRawFd;

    let inotify = evdev::watch_dir()?;
    let mut devices = evdev::devices()?;
    std::thread::Builder::new()
        .name("mio-keys".into())
        .spawn(move || {
            loop {
                let mut fds: Vec<libc::pollfd> = std::iter::once(inotify.as_raw_fd())
                    .chain(devices.iter().map(|d| d.file.as_raw_fd()))
                    .map(|fd| libc::pollfd {
                        fd,
                        events: libc::POLLIN,
                        revents: 0,
                    })
                    .collect();
                let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
                if n < 0 {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return;
                }
                let mut gone = Vec::new();
                for (i, device) in devices.iter().enumerate() {
                    let revents = fds[i + 1].revents;
                    let broken = revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0;
                    if broken
                        || (revents & libc::POLLIN != 0
                            && !evdev::read_keys(device, |key| on_key(key, &device.source)))
                    {
                        gone.push(i);
                    }
                }
                for i in gone.into_iter().rev() {
                    devices.swap_remove(i);
                }
                if fds[0].revents & libc::POLLIN != 0 {
                    for path in evdev::created(&inotify) {
                        if !devices.iter().any(|d| d.path == path)
                            && let Some(device) = evdev::open(std::path::Path::new(&path))
                        {
                            devices.push(device);
                        }
                    }
                }
            }
        })?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn watch(_on_key: impl Fn(MediaKey, &KeySource) + Send + 'static) -> anyhow::Result<()> {
    anyhow::bail!("media keys are only read on Linux")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_the_thinkpad_fn_keys() {
        assert_eq!(media_key(225), Some(MediaKey::BrightnessUp));
        assert_eq!(media_key(224), Some(MediaKey::BrightnessDown));
        assert_eq!(media_key(115), Some(MediaKey::VolumeUp));
        assert_eq!(media_key(30), None);
    }

    #[test]
    fn headset_and_keyboard_media_keys_share_three_buttons() {
        for code in [164, 200, 201, 207] {
            assert_eq!(media_key(code), Some(MediaKey::PlayPause));
        }
        assert_eq!(media_key(163), Some(MediaKey::Next));
        assert_eq!(media_key(165), Some(MediaKey::Previous));
        assert!(!MediaKey::PlayPause.repeats());
        assert!(MediaKey::VolumeUp.repeats());
    }

    #[test]
    fn avrcp_nodes_name_their_headset() {
        let s = source_of("Moondrop Space Travel (AVRCP)", "aa:bb:cc:dd:ee:ff", 0x05);
        assert_eq!(s.name, "Moondrop Space Travel");
        assert_eq!(s.address.as_deref(), Some("AA:BB:CC:DD:EE:FF"));
        assert!(s.bluetooth);
        let k = source_of("AT Translated Set 2 keyboard", "", 0x11);
        assert_eq!(k.address, None);
        assert!(!k.bluetooth);
        assert_eq!(source_of("x", "usb-0000:00:14.0-1", 3).address, None);
    }
}
