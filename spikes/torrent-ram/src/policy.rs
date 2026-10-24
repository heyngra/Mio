#[derive(Debug, Clone, Copy)]
pub struct WindowConfig {
    pub budget_bytes: u64,
    pub keep_behind_bytes: u64,
    pub piece_len: u64,
}

impl WindowConfig {
    pub fn lookahead_bytes(&self) -> u64 {
        let reserved = self.keep_behind_bytes + 2 * self.piece_len;
        self.budget_bytes.saturating_sub(reserved).max(2 * self.piece_len)
    }

    pub fn keep_behind_pieces(&self) -> u32 {
        (self.keep_behind_bytes / self.piece_len) as u32
    }

    pub fn ahead_pieces(&self) -> u32 {
        self.lookahead_bytes().div_ceil(self.piece_len) as u32
    }
}

pub fn eviction_order(stored: &[u32], head: u32, keep_behind: u32, ahead: u32) -> Vec<u32> {
    let rank = |p: u32| -> (u8, i64) {
        if p < head {
            let behind = i64::from(head - p);
            if behind > i64::from(keep_behind) { (0, -behind) } else { (2, -behind) }
        } else {
            let distance = i64::from(p - head);
            if distance > i64::from(ahead) { (1, -distance) } else { (3, -distance) }
        }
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
        let order = eviction_order(&stored, 10, 2, 3);
        assert_eq!(&order[..2], &[0, 1]);
        assert_eq!(&order[2..4], &[50, 30]);
        assert_eq!(&order[4..6], &[8, 9]);
        assert_eq!(&order[6..], &[12, 11, 10]);
    }

    #[test]
    fn head_piece_is_evicted_last() {
        let order = eviction_order(&[5, 6, 7], 6, 1, 1);
        assert_eq!(*order.last().unwrap(), 6);
    }

    #[test]
    fn lookahead_never_collapses() {
        let cfg = WindowConfig { budget_bytes: 1, keep_behind_bytes: 10, piece_len: 4 };
        assert_eq!(cfg.lookahead_bytes(), 8);
    }
}
