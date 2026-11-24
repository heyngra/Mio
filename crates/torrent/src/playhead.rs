use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

const NO_PLAYER_POSITION: u64 = u64::MAX;

pub struct Playhead {
    file_abs_offset: u64,
    file_len: u64,
    next_reader: AtomicU64,
    readers: Mutex<HashMap<u64, u64>>,
    player: AtomicU64,
    protected: Mutex<Vec<(u64, u64)>>,
    next_pin: AtomicU64,
    pins: Mutex<HashMap<u64, (u64, u64)>>,
    changed: Notify,
}

pub struct ReaderGuard {
    playhead: Arc<Playhead>,
    id: u64,
}

pub struct PinGuard {
    playhead: Arc<Playhead>,
    id: u64,
}

impl Playhead {
    pub fn new(file_abs_offset: u64, file_len: u64) -> Arc<Self> {
        Arc::new(Self {
            file_abs_offset,
            file_len,
            next_reader: AtomicU64::new(0),
            readers: Mutex::new(HashMap::new()),
            player: AtomicU64::new(NO_PLAYER_POSITION),
            protected: Mutex::new(Vec::new()),
            next_pin: AtomicU64::new(0),
            pins: Mutex::new(HashMap::new()),
            changed: Notify::new(),
        })
    }

    pub fn set_protected(&self, windows: Vec<(u64, u64)>) {
        *self.protected.lock().unwrap() = windows;
        self.changed.notify_one();
    }

    pub fn pin(self: &Arc<Self>, abs_offset: u64, len: u64) -> PinGuard {
        let id = self.next_pin.fetch_add(1, Ordering::Relaxed);
        self.pins.lock().unwrap().insert(id, (abs_offset, len));
        self.changed.notify_one();
        PinGuard {
            playhead: self.clone(),
            id,
        }
    }

    pub async fn changed(&self) {
        self.changed.notified().await;
    }

    pub fn protected(&self) -> Vec<(u64, u64)> {
        let mut windows = self.protected.lock().unwrap().clone();
        windows.extend(self.pins.lock().unwrap().values().copied());
        windows
    }

    pub fn open_reader(self: &Arc<Self>, file_offset: u64) -> ReaderGuard {
        let id = self.next_reader.fetch_add(1, Ordering::Relaxed);
        self.readers
            .lock()
            .unwrap()
            .insert(id, file_offset.min(self.file_len));
        self.changed.notify_one();
        ReaderGuard {
            playhead: self.clone(),
            id,
        }
    }

    pub fn set_playback_offset(&self, file_offset: u64) {
        self.player
            .store(file_offset.min(self.file_len), Ordering::Relaxed);
    }

    pub fn set_playback_time(&self, time_pos_secs: f64, duration_secs: f64) {
        if duration_secs.is_nan() || duration_secs <= 0.0 || !time_pos_secs.is_finite() {
            return;
        }
        let fraction = (time_pos_secs / duration_secs).clamp(0.0, 1.0);
        self.set_playback_offset((self.file_len as f64 * fraction) as u64);
    }

    pub fn clear_playback(&self) {
        self.player.store(NO_PLAYER_POSITION, Ordering::Relaxed);
    }

    pub fn playback_offset(&self) -> Option<u64> {
        match self.player.load(Ordering::Relaxed) {
            NO_PLAYER_POSITION => None,
            offset => Some(offset),
        }
    }

    pub fn reader_count(&self) -> usize {
        self.readers.lock().unwrap().len()
    }

    pub fn reader_offsets(&self) -> Vec<u64> {
        let mut offsets: Vec<u64> = self.readers.lock().unwrap().values().copied().collect();
        offsets.sort_unstable();
        offsets
    }

    pub fn heads(&self) -> Vec<u64> {
        let mut heads: Vec<u64> = self.reader_offsets();
        heads.extend(self.playback_offset());
        if heads.is_empty() {
            heads.push(0);
        }
        heads.sort_unstable();
        heads.dedup();
        heads
            .into_iter()
            .map(|offset| self.file_abs_offset + offset)
            .collect()
    }

    pub fn request_heads(&self) -> Vec<u64> {
        let readers = self.reader_offsets();
        if readers.is_empty() {
            return self.heads();
        }
        readers
            .into_iter()
            .map(|offset| self.file_abs_offset + offset)
            .collect()
    }
}

impl ReaderGuard {
    pub fn set(&self, file_offset: u64) {
        if let Some(slot) = self.playhead.readers.lock().unwrap().get_mut(&self.id) {
            *slot = file_offset.min(self.playhead.file_len);
        }
    }
}

impl Drop for PinGuard {
    fn drop(&mut self) {
        self.playhead.pins.lock().unwrap().remove(&self.id);
        self.playhead.changed.notify_one();
    }
}

impl Drop for ReaderGuard {
    fn drop(&mut self) {
        self.playhead.readers.lock().unwrap().remove(&self.id);
        self.playhead.changed.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_every_open_reader_and_forgets_closed_ones() {
        let playhead = Playhead::new(1000, 5000);
        let a = playhead.open_reader(10);
        let b = playhead.open_reader(4000);
        assert_eq!(playhead.heads(), vec![1010, 5000]);
        a.set(20);
        assert_eq!(playhead.heads(), vec![1020, 5000]);
        drop(b);
        assert_eq!(playhead.reader_count(), 1);
        assert_eq!(playhead.heads(), vec![1020]);
        drop(a);
        assert_eq!(playhead.heads(), vec![1000]);
    }

    #[test]
    fn player_position_is_protected_alongside_readers() {
        let playhead = Playhead::new(0, 1000);
        let _reader = playhead.open_reader(900);
        playhead.set_playback_offset(100);
        assert_eq!(playhead.heads(), vec![100, 900]);
        playhead.clear_playback();
        assert_eq!(playhead.heads(), vec![900]);
    }

    #[test]
    fn requests_come_from_readers_not_from_the_player() {
        let playhead = Playhead::new(1000, 5000);
        playhead.set_playback_offset(100);
        assert_eq!(playhead.request_heads(), vec![1100]);
        let _reader = playhead.open_reader(900);
        assert_eq!(playhead.request_heads(), vec![1900]);
    }

    #[test]
    fn pins_are_protected_until_dropped() {
        let playhead = Playhead::new(0, 1000);
        playhead.set_protected(vec![(5000, 40)]);
        let pin = playhead.pin(7000, 300);
        assert_eq!(playhead.protected(), vec![(5000, 40), (7000, 300)]);
        drop(pin);
        assert_eq!(playhead.protected(), vec![(5000, 40)]);
    }

    #[test]
    fn playback_time_maps_to_a_byte_offset() {
        let playhead = Playhead::new(0, 2000);
        playhead.set_playback_time(30.0, 120.0);
        assert_eq!(playhead.playback_offset(), Some(500));
        playhead.set_playback_time(500.0, 120.0);
        assert_eq!(playhead.playback_offset(), Some(2000));
        playhead.set_playback_time(10.0, 0.0);
        assert_eq!(playhead.playback_offset(), Some(2000));
    }
}
