#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKey {
    BrightnessUp,
    BrightnessDown,
    VolumeUp,
    VolumeDown,
    Mute,
}

#[cfg(any(target_os = "linux", test))]
fn media_key(code: u16) -> Option<MediaKey> {
    match code {
        224 => Some(MediaKey::BrightnessDown),
        225 => Some(MediaKey::BrightnessUp),
        113 => Some(MediaKey::Mute),
        114 => Some(MediaKey::VolumeDown),
        115 => Some(MediaKey::VolumeUp),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
pub fn watch(on_key: impl Fn(MediaKey) + Send + 'static) -> anyhow::Result<()> {
    use std::os::fd::AsRawFd;

    let mut devices = Vec::new();
    for entry in std::fs::read_dir("/dev/input")?.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with("event")
            && let Ok(file) = std::fs::File::open(entry.path())
        {
            devices.push(file);
        }
    }
    if devices.is_empty() {
        anyhow::bail!("no input devices");
    }
    std::thread::Builder::new()
        .name("animeos-keys".into())
        .spawn(move || {
            use std::io::Read;
            const EVENT: usize = 2 * std::mem::size_of::<libc::c_long>() + 8;
            const EV_KEY: u16 = 1;
            let mut fds: Vec<libc::pollfd> = devices
                .iter()
                .map(|d| libc::pollfd {
                    fd: d.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                })
                .collect();
            let mut buf = [0u8; EVENT * 32];
            loop {
                let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
                if n < 0 {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return;
                }
                for (i, fd) in fds.iter_mut().enumerate() {
                    if fd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                        fd.fd = -1;
                        continue;
                    }
                    if fd.revents & libc::POLLIN == 0 {
                        continue;
                    }
                    let Ok(len) = (&devices[i]).read(&mut buf) else {
                        fd.fd = -1;
                        continue;
                    };
                    for event in buf[..len].chunks_exact(EVENT) {
                        let at = EVENT - 8;
                        let kind = u16::from_ne_bytes([event[at], event[at + 1]]);
                        let code = u16::from_ne_bytes([event[at + 2], event[at + 3]]);
                        let value = i32::from_ne_bytes([
                            event[at + 4],
                            event[at + 5],
                            event[at + 6],
                            event[at + 7],
                        ]);
                        if kind == EV_KEY
                            && value != 0
                            && let Some(key) = media_key(code)
                        {
                            on_key(key);
                        }
                    }
                }
                if fds.iter().all(|f| f.fd < 0) {
                    return;
                }
            }
        })?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn watch(_on_key: impl Fn(MediaKey) + Send + 'static) -> anyhow::Result<()> {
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
}
