pub fn local_hm() -> (u8, u8) {
    imp::local_hm()
}

pub fn millis_to_next_minute() -> u64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    60_000 - secs % 60_000
}

#[cfg(target_os = "linux")]
mod imp {
    pub fn local_hm() -> (u8, u8) {
        let now = unsafe { libc::time(std::ptr::null_mut()) };
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { libc::localtime_r(&now, &mut tm) }.is_null() {
            return super::utc_hm();
        }
        (tm.tm_hour as u8, tm.tm_min as u8)
    }
}

#[cfg(windows)]
mod imp {
    pub fn local_hm() -> (u8, u8) {
        let mut t = windows_sys::Win32::Foundation::SYSTEMTIME {
            wYear: 0,
            wMonth: 0,
            wDayOfWeek: 0,
            wDay: 0,
            wHour: 0,
            wMinute: 0,
            wSecond: 0,
            wMilliseconds: 0,
        };
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
        (t.wHour as u8, t.wMinute as u8)
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod imp {
    pub fn local_hm() -> (u8, u8) {
        super::utc_hm()
    }
}

#[allow(dead_code)]
fn utc_hm() -> (u8, u8) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    (((secs / 3600) % 24) as u8, ((secs / 60) % 60) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_is_a_valid_time_of_day() {
        let (h, m) = local_hm();
        assert!(h < 24 && m < 60);
    }

    #[test]
    fn the_next_minute_is_at_most_a_minute_away() {
        let ms = millis_to_next_minute();
        assert!((1..=60_000).contains(&ms));
    }
}
