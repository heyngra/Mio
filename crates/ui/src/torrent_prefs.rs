use mio_store::Store;
use mio_torrent::Budget;

use crate::browser::human_size;
use crate::status::format_speed;

const MEMORY: &str = "torrent_memory";
const KEEP_BACK: &str = "torrent_keep_back";
const UPLOAD: &str = "torrent_upload";
const UPLOAD_LIMIT: &str = "torrent_upload_limit";

pub const MEMORY_SIZES: [u64; 5] = [512 << 20, 1 << 30, 2 << 30, 4 << 30, 8 << 30];
pub const KEEP_BACK_CHOICES: [u32; 5] = [5, 10, 20, 30, 50];
pub const UPLOAD_LIMITS: [u32; 5] = [250_000, 500_000, 1_000_000, 2_000_000, 5_000_000];
pub const DEFAULT_KEEP_BACK: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TorrentPrefs {
    pub memory: Option<u64>,
    pub keep_back: u32,
    pub upload: bool,
    pub upload_limit: Option<u32>,
}

impl Default for TorrentPrefs {
    fn default() -> Self {
        Self {
            memory: None,
            keep_back: DEFAULT_KEEP_BACK,
            upload: true,
            upload_limit: None,
        }
    }
}

impl TorrentPrefs {
    pub fn load(store: &dyn Store) -> Self {
        let get = |name: &str| store.setting(name).ok().flatten();
        let defaults = Self::default();
        Self {
            memory: get(MEMORY)
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|&v| v > 0),
            keep_back: get(KEEP_BACK)
                .and_then(|v| v.parse::<u32>().ok())
                .map_or(defaults.keep_back, |v| v.min(50)),
            upload: get(UPLOAD).map_or(defaults.upload, |v| v != "off"),
            upload_limit: get(UPLOAD_LIMIT)
                .and_then(|v| v.parse::<u32>().ok())
                .filter(|&v| v > 0),
        }
    }

    pub fn save(&self, store: &dyn Store) -> bool {
        let mut ok = true;
        let mut put = |name: &str, value: String| ok &= store.set_setting(name, &value).is_ok();
        put(
            MEMORY,
            self.memory.map_or("auto".to_owned(), |v| v.to_string()),
        );
        put(KEEP_BACK, self.keep_back.to_string());
        put(UPLOAD, if self.upload { "on" } else { "off" }.to_owned());
        put(
            UPLOAD_LIMIT,
            self.upload_limit
                .map_or("none".to_owned(), |v| v.to_string()),
        );
        ok
    }

    pub fn budget(&self, automatic: Budget) -> Budget {
        match self.memory {
            None => automatic,
            Some(fixed) => Budget {
                torrent_bytes: fixed.min(automatic.torrent_bytes),
                mpv_bytes: automatic.mpv_bytes,
            },
        }
    }

    pub fn keep_behind_bytes(&self, budget: Budget) -> u64 {
        budget.torrent_bytes * u64::from(self.keep_back) / 100
    }

    pub fn upload_bps(&self) -> Option<u32> {
        self.upload_limit
    }

    pub fn memory_text(&self, automatic: Budget) -> String {
        match self.memory {
            None => format!("Automatic · {}", human_size(automatic.torrent_bytes)),
            Some(_) => human_size(self.budget(automatic).torrent_bytes),
        }
    }

    pub fn keep_back_text(&self) -> String {
        format!("{}%", self.keep_back)
    }

    pub fn upload_limit_text(&self) -> String {
        self.upload_limit
            .map_or("No limit".to_owned(), |v| format_speed(u64::from(v)))
    }
}

pub fn memory_choices(automatic: Budget) -> Vec<Option<u64>> {
    let most = automatic.torrent_bytes;
    std::iter::once(None)
        .chain(MEMORY_SIZES.into_iter().filter(|&s| s <= most).map(Some))
        .collect()
}

pub fn memory_choice_text(choice: Option<u64>, automatic: Budget) -> String {
    match choice {
        None => format!("Automatic · {}", human_size(automatic.torrent_bytes)),
        Some(size) => human_size(size),
    }
}

pub fn upload_limit_choices() -> Vec<Option<u32>> {
    std::iter::once(None)
        .chain(UPLOAD_LIMITS.into_iter().map(Some))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_store::MemoryStore;

    fn machine() -> Budget {
        Budget {
            torrent_bytes: 3 << 30,
            mpv_bytes: 150 << 20,
        }
    }

    #[test]
    fn the_defaults_are_automatic_ten_percent_and_uploading_without_a_limit() {
        let p = TorrentPrefs::default();
        assert_eq!(
            (p.memory, p.keep_back, p.upload, p.upload_limit),
            (None, 10, true, None)
        );
        assert_eq!(p.memory_text(machine()), "Automatic · 3.0 GB");
        assert_eq!(p.keep_back_text(), "10%");
        assert_eq!(p.upload_limit_text(), "No limit");
    }

    #[test]
    fn settings_round_trip_through_the_store_and_garbage_falls_back() {
        let store = MemoryStore::new();
        assert_eq!(TorrentPrefs::load(&store), TorrentPrefs::default());
        let p = TorrentPrefs {
            memory: Some(2 << 30),
            keep_back: 30,
            upload: false,
            upload_limit: Some(500_000),
        };
        assert!(p.save(&store));
        assert_eq!(TorrentPrefs::load(&store), p);
        store.set_setting(MEMORY, "lots").unwrap();
        store.set_setting(KEEP_BACK, "999").unwrap();
        store.set_setting(UPLOAD_LIMIT, "0").unwrap();
        let q = TorrentPrefs::load(&store);
        assert_eq!((q.memory, q.keep_back, q.upload_limit), (None, 50, None));
    }

    #[test]
    fn automatic_keeps_the_budget_and_a_fixed_size_replaces_the_window() {
        let auto = machine();
        assert_eq!(TorrentPrefs::default().budget(auto), auto);
        let two = TorrentPrefs {
            memory: Some(2 << 30),
            ..TorrentPrefs::default()
        }
        .budget(auto);
        assert_eq!(
            two,
            Budget {
                torrent_bytes: 2 << 30,
                mpv_bytes: auto.mpv_bytes
            }
        );
        assert_eq!(
            TorrentPrefs {
                memory: Some(2 << 30),
                ..TorrentPrefs::default()
            }
            .memory_text(auto),
            "2.0 GB"
        );
    }

    #[test]
    fn a_fixed_size_never_goes_past_what_the_machine_has() {
        let auto = machine();
        let big = TorrentPrefs {
            memory: Some(8 << 30),
            ..TorrentPrefs::default()
        }
        .budget(auto);
        assert_eq!(big.torrent_bytes, auto.torrent_bytes);
        assert!(big.torrent_bytes + big.mpv_bytes <= auto.torrent_bytes + auto.mpv_bytes);
    }

    #[test]
    fn the_seeking_back_share_is_a_share_of_the_window() {
        let auto = machine();
        let p = TorrentPrefs {
            keep_back: 20,
            ..TorrentPrefs::default()
        };
        assert_eq!(p.keep_behind_bytes(auto), auto.torrent_bytes * 20 / 100);
        assert_eq!(
            TorrentPrefs::default().keep_behind_bytes(auto),
            auto.torrent_bytes / 10
        );
        let fixed = TorrentPrefs {
            memory: Some(1 << 30),
            ..TorrentPrefs::default()
        };
        assert_eq!(fixed.keep_behind_bytes(fixed.budget(auto)), (1 << 30) / 10);
    }

    #[test]
    fn the_choices_list_only_what_fits() {
        let choices = memory_choices(machine());
        assert_eq!(
            choices,
            [None, Some(512 << 20), Some(1 << 30), Some(2 << 30)]
        );
        assert_eq!(memory_choice_text(None, machine()), "Automatic · 3.0 GB");
        assert_eq!(memory_choice_text(Some(512 << 20), machine()), "512.0 MB");
        assert_eq!(upload_limit_choices()[0], None);
        assert_eq!(
            TorrentPrefs {
                upload_limit: Some(1_000_000),
                ..TorrentPrefs::default()
            }
            .upload_limit_text(),
            "1.0 MB/s"
        );
    }
}
