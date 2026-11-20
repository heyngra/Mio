pub const USER: &str = "mio";

#[cfg(target_os = "linux")]
pub fn owner() -> Option<(u32, u32)> {
    let name = std::ffi::CString::new(USER).ok()?;
    let entry = unsafe { libc::getpwnam(name.as_ptr()) };
    if entry.is_null() {
        return None;
    }
    let entry = unsafe { &*entry };
    Some((entry.pw_uid, entry.pw_gid))
}

#[cfg(not(target_os = "linux"))]
pub fn owner() -> Option<(u32, u32)> {
    None
}

pub fn idmap(disk_id: u32, (uid, gid): (u32, u32)) -> String {
    format!("u:{disk_id}:{uid}:1 g:{disk_id}:{gid}:1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_linux_user_maps_onto_the_session() {
        assert_eq!(idmap(1000, (900, 901)), "u:1000:900:1 g:1000:901:1");
    }
}
