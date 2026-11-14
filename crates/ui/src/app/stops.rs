const ROW: i32 = 10;

pub(super) fn row(index: usize) -> i32 {
    ROW + index as i32
}

pub(super) fn row_of(stop: i32) -> Option<usize> {
    (stop >= ROW).then(|| (stop - ROW) as usize)
}

pub(super) fn step(at: usize, len: usize, forward: bool) -> usize {
    if forward {
        (at + 1).min(len.saturating_sub(1))
    } else {
        at.saturating_sub(1)
    }
}
