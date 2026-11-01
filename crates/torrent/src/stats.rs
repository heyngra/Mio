#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    Connecting,
    Downloading,
    Buffering,
    Paused,
    #[default]
    Stopped,
}

pub const MAP_EMPTY: u8 = 0;
pub const MAP_BEHIND: u8 = 1;
pub const MAP_PLAYHEAD: u8 = 2;
pub const MAP_AHEAD: u8 = 3;

#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub state: State,
    pub down_bps: u64,
    pub up_bps: u64,
    pub peers: u32,
    pub seeds: u32,
    pub ram_used: u64,
    pub ram_budget: u64,
    pub pieces: Vec<u8>,
    pub buffered_ahead: u64,
    pub session_down: u64,
    pub session_up: u64,
}

pub fn piece_map(
    has: impl Fn(u32) -> bool,
    first_piece: u32,
    last_piece: u32,
    head_piece: u32,
    buckets: usize,
) -> Vec<u8> {
    if buckets == 0 || last_piece < first_piece {
        return Vec::new();
    }
    let count = u64::from(last_piece - first_piece) + 1;
    let head = u64::from(head_piece.clamp(first_piece, last_piece) - first_piece);
    (0..buckets as u64)
        .map(|i| {
            let from = i * count / buckets as u64;
            let to = ((i + 1) * count / buckets as u64).max(from + 1).min(count);
            if from <= head && head < to {
                return MAP_PLAYHEAD;
            }
            let held = (from..to).filter(|p| has(first_piece + *p as u32)).count() as u64;
            if held * 2 < to - from {
                MAP_EMPTY
            } else if to <= head {
                MAP_BEHIND
            } else {
                MAP_AHEAD
            }
        })
        .collect()
}

pub fn contiguous_ahead(
    has: impl Fn(u32) -> bool,
    head_piece: u32,
    last_piece: u32,
    piece_len: u64,
) -> u64 {
    let mut n = 0u64;
    let mut p = head_piece;
    while p <= last_piece && has(p) {
        n += 1;
        p += 1;
    }
    n * piece_len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_shrinks_pieces_into_buckets() {
        let has = |p: u32| (10..=70).contains(&p);
        let map = piece_map(has, 0, 99, 40, 10);
        assert_eq!(map.len(), 10);
        assert_eq!(map[0], MAP_EMPTY);
        assert_eq!(map[1], MAP_BEHIND);
        assert_eq!(map[3], MAP_BEHIND);
        assert_eq!(map[4], MAP_PLAYHEAD);
        assert_eq!(map[5], MAP_AHEAD);
        assert_eq!(map[6], MAP_AHEAD);
        assert_eq!(map[8], MAP_EMPTY);
    }

    #[test]
    fn a_mostly_empty_bucket_counts_as_empty() {
        let map = piece_map(|p| p == 1, 0, 9, 9, 2);
        assert_eq!(map, vec![MAP_EMPTY, MAP_PLAYHEAD]);
    }

    #[test]
    fn fewer_pieces_than_buckets_still_fill_every_bucket() {
        let map = piece_map(|_| true, 5, 7, 5, 6);
        assert_eq!(map.len(), 6);
        assert_eq!(map[0], MAP_PLAYHEAD);
        assert!(
            map[1..]
                .iter()
                .all(|&v| v == MAP_PLAYHEAD || v == MAP_AHEAD)
        );
        assert_eq!(map[5], MAP_AHEAD);
    }

    #[test]
    fn contiguous_ahead_stops_at_the_first_gap() {
        let has = |p: u32| p != 13;
        assert_eq!(contiguous_ahead(has, 10, 99, 100), 300);
        assert_eq!(contiguous_ahead(|_| false, 10, 99, 100), 0);
    }
}
