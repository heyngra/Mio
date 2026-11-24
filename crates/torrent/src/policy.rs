use std::ops::Range;

#[derive(Debug, Clone, Copy)]
pub struct WindowConfig {
    pub budget_bytes: u64,
    pub keep_behind_bytes: u64,
    pub piece_len: u64,
}

impl WindowConfig {
    pub fn lookahead_bytes(&self, streams: usize) -> u64 {
        let n = streams.max(1) as u64;
        let reserved = self.keep_behind_bytes + n * 2 * self.piece_len;
        (self.budget_bytes.saturating_sub(reserved) / n).max(2 * self.piece_len)
    }

    pub fn keep_behind_pieces(&self) -> u32 {
        (self.keep_behind_bytes / self.piece_len) as u32
    }

    pub fn ahead_pieces(&self, streams: usize) -> u32 {
        self.lookahead_bytes(streams).div_ceil(self.piece_len) as u32
    }
}

pub fn requested_pieces(windows: &[(u64, u64)], piece_len: u64) -> Vec<Range<u32>> {
    windows
        .iter()
        .map(|&(start, len)| {
            let first = (start / piece_len) as u32;
            let end = start.saturating_add(len).div_ceil(piece_len) as u32;
            first..end.max(first + 1)
        })
        .collect()
}

pub fn eviction_order(stored: &[u32], heads: &[u32], keep_behind: u32, ahead: u32) -> Vec<u32> {
    let rank_for = |p: u32, head: u32| -> (u8, i64) {
        if p < head {
            let behind = i64::from(head - p);
            if behind > i64::from(keep_behind) {
                (0, -behind)
            } else {
                (2, -behind)
            }
        } else {
            let distance = i64::from(p - head);
            if distance > i64::from(ahead) {
                (1, -distance)
            } else {
                (3, -distance)
            }
        }
    };
    let rank = |p: u32| {
        heads
            .iter()
            .map(|&head| rank_for(p, head))
            .max()
            .unwrap_or((0, 0))
    };
    let mut order = stored.to_vec();
    order.sort_by_key(|&p| rank(p));
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_far_behind_then_far_ahead_then_window() {
        let stored: Vec<u32> = vec![0, 1, 8, 9, 10, 11, 12, 30, 50];
        let order = eviction_order(&stored, &[10], 2, 3);
        assert_eq!(&order[..2], &[0, 1]);
        assert_eq!(&order[2..4], &[50, 30]);
        assert_eq!(&order[4..6], &[8, 9]);
        assert_eq!(&order[6..], &[12, 11, 10]);
    }

    #[test]
    fn requested_pieces_cover_every_piece_a_window_touches() {
        let ranges = requested_pieces(&[(10, 25), (100, 0), (40, 1)], 10);
        assert_eq!(ranges, vec![1..4, 10..11, 4..5]);
    }

    #[test]
    fn lookahead_never_collapses() {
        let cfg = WindowConfig {
            budget_bytes: 1,
            keep_behind_bytes: 10,
            piece_len: 4,
        };
        assert_eq!(cfg.lookahead_bytes(1), 8);
        assert_eq!(cfg.lookahead_bytes(3), 8);
    }

    #[test]
    fn lookahead_is_shared_between_streams() {
        let cfg = WindowConfig {
            budget_bytes: 1000,
            keep_behind_bytes: 100,
            piece_len: 10,
        };
        assert_eq!(cfg.lookahead_bytes(1), 1000 - 120);
        assert_eq!(cfg.lookahead_bytes(2), (1000 - 100 - 40) / 2);
        assert!(cfg.lookahead_bytes(2) < cfg.lookahead_bytes(1));
    }

    #[test]
    fn half_the_window_behind_still_leaves_every_reader_a_window_ahead() {
        let cfg = WindowConfig {
            budget_bytes: 1000 << 20,
            keep_behind_bytes: 500 << 20,
            piece_len: 1 << 20,
        };
        assert_eq!(cfg.lookahead_bytes(3), ((1000 - 500 - 6) << 20) / 3);
    }

    #[test]
    fn every_head_keeps_its_window() {
        let stored: Vec<u32> = vec![0, 1, 10, 11, 40, 89, 90, 91];
        let single = eviction_order(&stored, &[10], 2, 3);
        let at = |order: &[u32], piece: u32| order.iter().position(|&p| p == piece).unwrap();
        assert!(at(&single, 90) < at(&single, 11));

        let both = eviction_order(&stored, &[10, 90], 2, 3);
        assert_eq!(&both[..3], &[0, 1, 40]);
        let last_two: Vec<u32> = both[both.len() - 2..].to_vec();
        assert!(last_two.contains(&10) && last_two.contains(&90));
        let position = |piece: u32| both.iter().position(|&p| p == piece).unwrap();
        assert!(position(89) > position(40));
        assert!(position(91) > position(40));
    }
}
