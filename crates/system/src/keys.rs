use crate::pad::PadEvent;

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
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::{KeySource, MediaKey, media_key, source_of};
    use crate::pad::reader::{
        ABS_BRAKE, ABS_GAS, ABS_RX, ABS_RZ, ABS_X, ABS_Y, ABS_Z, BTN_SOUTH, Range, Ranges, Reader,
    };
    use crate::pad::{Family, PadInfo};

    const EVENT: usize = 2 * std::mem::size_of::<libc::c_long>() + 8;
    const EV_KEY: u16 = 1;
    const EV_ABS: u16 = 3;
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

    fn id(file: &File) -> [u16; 4] {
        let mut id = [0u16; 4];
        let n = unsafe { libc::ioctl(file.as_raw_fd(), ioc_read(0x02, 8) as _, id.as_mut_ptr()) };
        if n < 0 { [0; 4] } else { id }
    }

    fn has_bit(file: &File, kind: u16, code: u16) -> bool {
        let mut bits = [0u8; 96];
        let n = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                ioc_read(0x20 + u64::from(kind), bits.len()) as _,
                bits.as_mut_ptr(),
            )
        };
        let at = usize::from(code / 8);
        n > 0 && at < bits.len() && bits[at] & (1 << (code % 8)) != 0
    }

    fn range(file: &File, code: u16) -> Option<Range> {
        if !has_bit(file, EV_ABS, code) {
            return None;
        }
        let mut info = [0i32; 6];
        let n = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                ioc_read(0x40 + u64::from(code), 24) as _,
                info.as_mut_ptr(),
            )
        };
        if n < 0 {
            return None;
        }
        Range::new(info[1], info[2])
    }

    pub(super) struct Pad {
        pub(super) info: PadInfo,
        pub(super) reader: Reader,
    }

    pub(super) struct Device {
        pub(super) file: File,
        pub(super) path: String,
        pub(super) source: KeySource,
        pub(super) pad: Option<Pad>,
    }

    fn pad(file: &File, name: &str, vendor: u16, source: &KeySource) -> Option<Pad> {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        if !has_bit(file, EV_KEY, BTN_SOUTH) {
            return None;
        }
        let analog_triggers = has_bit(file, EV_ABS, ABS_RX);
        let brake_gas =
            !analog_triggers && has_bit(file, EV_ABS, ABS_BRAKE) && has_bit(file, EV_ABS, ABS_GAS);
        let trigger = |code| range(file, code).filter(|_| analog_triggers || brake_gas);
        let (lt, rt) = if brake_gas {
            (ABS_BRAKE, ABS_GAS)
        } else {
            (ABS_Z, ABS_RZ)
        };
        let family = Family::of(vendor, name);
        Some(Pad {
            info: PadInfo {
                id: NEXT.fetch_add(1, Ordering::Relaxed),
                name: name.trim().to_owned(),
                family,
                address: source.address.clone().filter(|_| source.bluetooth),
            },
            reader: Reader::new(
                family,
                Ranges {
                    x: range(file, ABS_X),
                    y: range(file, ABS_Y),
                    lt: trigger(lt),
                    rt: trigger(rt),
                    brake_gas,
                },
            ),
        })
    }

    const MEDIA_CODES: [u16; 11] = [113, 114, 115, 163, 164, 165, 200, 201, 207, 224, 225];

    pub(super) fn open(path: &Path) -> Option<Device> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let name = string(&file, 0x06);
        let [bus, vendor, ..] = id(&file);
        let source = source_of(&name, &string(&file, 0x08), bus);
        let pad = pad(&file, &name, vendor, &source);
        if pad.is_none() && !MEDIA_CODES.iter().any(|&c| has_bit(&file, EV_KEY, c)) {
            return None;
        }
        Some(Device {
            file,
            path: path.to_string_lossy().into_owned(),
            source,
            pad,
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
        if unsafe {
            libc::inotify_add_watch(
                fd.as_raw_fd(),
                dir.as_ptr(),
                libc::IN_CREATE | libc::IN_ATTRIB,
            )
        } < 0
        {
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

    pub(super) fn read_events(file: &File, mut each: impl FnMut(u16, u16, i32)) -> bool {
        let mut buf = [0u8; EVENT * 32];
        let Ok(len) = (&*file).read(&mut buf) else {
            return false;
        };
        for event in buf[..len].as_chunks::<EVENT>().0 {
            let at = EVENT - 8;
            let kind = u16::from_ne_bytes([event[at], event[at + 1]]);
            let code = u16::from_ne_bytes([event[at + 2], event[at + 3]]);
            let value =
                i32::from_ne_bytes([event[at + 4], event[at + 5], event[at + 6], event[at + 7]]);
            each(kind, code, value);
        }
        true
    }

    pub(super) fn media(kind: u16, code: u16, value: i32) -> Option<MediaKey> {
        if kind != EV_KEY || value == 0 {
            return None;
        }
        media_key(code).filter(|key| value == 1 || key.repeats())
    }
}

#[cfg(target_os = "linux")]
pub fn watch(
    on_key: impl Fn(MediaKey, &KeySource) + Send + 'static,
    on_pad: impl Fn(PadEvent) + Send + 'static,
) -> anyhow::Result<()> {
    use std::os::fd::AsRawFd;
    use std::time::Instant;

    use crate::pad::reader::Repeat;

    let inotify = evdev::watch_dir()?;
    let mut devices = evdev::devices()?;
    std::thread::Builder::new()
        .name("mio-keys".into())
        .spawn(move || {
            let mut repeat = Repeat::default();
            for device in &devices {
                if let Some(pad) = &device.pad {
                    on_pad(PadEvent::Connected(pad.info.clone()));
                }
            }
            loop {
                let mut fds: Vec<libc::pollfd> = std::iter::once(inotify.as_raw_fd())
                    .chain(devices.iter().map(|d| d.file.as_raw_fd()))
                    .map(|fd| libc::pollfd {
                        fd,
                        events: libc::POLLIN,
                        revents: 0,
                    })
                    .collect();
                let wait = repeat
                    .wait(Instant::now())
                    .map_or(-1, |d| i32::try_from(d.as_millis()).unwrap_or(i32::MAX));
                let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait) };
                if n < 0 {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return;
                }
                let now = Instant::now();
                if let Some((pad, family, button)) = repeat.due(now) {
                    on_pad(PadEvent::Button {
                        pad,
                        family,
                        button,
                        pressed: true,
                        repeat: true,
                    });
                }
                let mut gone = Vec::new();
                for (i, device) in devices.iter_mut().enumerate() {
                    let revents = fds[i + 1].revents;
                    let broken = revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0;
                    if broken
                        || (revents & libc::POLLIN != 0
                            && !read_device(device, &mut repeat, now, &on_key, &on_pad))
                    {
                        gone.push(i);
                    }
                }
                for i in gone.into_iter().rev() {
                    if let Some(pad) = devices.swap_remove(i).pad {
                        repeat.forget(pad.info.id);
                        on_pad(PadEvent::Disconnected(pad.info.id));
                    }
                }
                if fds[0].revents & libc::POLLIN != 0 {
                    for path in evdev::created(&inotify) {
                        if !devices.iter().any(|d| d.path == path)
                            && let Some(device) = evdev::open(std::path::Path::new(&path))
                        {
                            if let Some(pad) = &device.pad {
                                on_pad(PadEvent::Connected(pad.info.clone()));
                            }
                            devices.push(device);
                        }
                    }
                }
            }
        })?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn read_device(
    device: &mut evdev::Device,
    repeat: &mut crate::pad::reader::Repeat,
    now: std::time::Instant,
    on_key: &impl Fn(MediaKey, &KeySource),
    on_pad: &impl Fn(PadEvent),
) -> bool {
    let source = &device.source;
    let pad = &mut device.pad;
    evdev::read_events(&device.file, |kind, code, value| {
        if let Some(key) = evdev::media(kind, code, value) {
            on_key(key, source);
        }
        let Some(pad) = pad.as_mut() else { return };
        let (id, family) = (pad.info.id, pad.info.family);
        pad.reader.feed(kind, code, value, |button, pressed| {
            repeat.press(id, family, button, pressed, now);
            on_pad(PadEvent::Button {
                pad: id,
                family,
                button,
                pressed,
                repeat: false,
            });
        });
    })
}

#[cfg(not(target_os = "linux"))]
pub fn watch(
    _on_key: impl Fn(MediaKey, &KeySource) + Send + 'static,
    _on_pad: impl Fn(PadEvent) + Send + 'static,
) -> anyhow::Result<()> {
    anyhow::bail!("input devices are only read on Linux")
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
