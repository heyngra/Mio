use std::path::PathBuf;

use super::Place;

pub(super) fn drives() -> Vec<Place> {
    unsafe extern "system" {
        fn GetLogicalDrives() -> u32;
    }
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| {
            let letter = char::from(b'A' + i);
            Place::plain(format!("{letter}:"), PathBuf::from(format!("{letter}:\\")))
        })
        .collect()
}
