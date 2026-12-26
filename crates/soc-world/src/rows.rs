//! Row-parallel driver for grid-shaped buffers.

/// Buffers that hold one entry per grid cell and can be cut at the same cell together.
pub(crate) trait GridBuffers: Send + Sized {
    fn cut(self, cells: usize) -> (Self, Self);
}

impl<T: Send> GridBuffers for &mut [T] {
    #[inline]
    fn cut(self, cells: usize) -> (Self, Self) {
        self.split_at_mut(cells)
    }
}

impl<A: GridBuffers, B: GridBuffers> GridBuffers for (A, B) {
    #[inline]
    fn cut(self, cells: usize) -> (Self, Self) {
        let (a0, a1) = self.0.cut(cells);
        let (b0, b1) = self.1.cut(cells);
        ((a0, b0), (a1, b1))
    }
}

/// Call `f(row_index, row_buffers)` once for every row of a `size` x `size` grid, across the current
/// Rayon pool when `parallel`. Rows run in no particular order, so `f` may only write to its own row.
pub(crate) fn for_each_row<B: GridBuffers>(parallel: bool, size: usize, buffers: B, f: impl Fn(usize, B) + Sync) {
    let grain = if parallel {
        size.div_ceil(rayon::current_num_threads() * 2).max(1)
    } else {
        size
    };
    split_rows(0, size, size, grain, buffers, &f);
}

fn split_rows<B: GridBuffers>(first: usize, rows: usize, size: usize, grain: usize, buffers: B, f: &(impl Fn(usize, B) + Sync)) {
    if rows > grain {
        let half = rows / 2;
        let (lo, hi) = buffers.cut(half * size);
        rayon::join(
            || split_rows(first, half, size, grain, lo, f),
            || split_rows(first + half, rows - half, size, grain, hi, f),
        );
        return;
    }
    let mut rest = buffers;
    for row in first..first + rows {
        let (this, tail) = rest.cut(size);
        rest = tail;
        f(row, this);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_runs_once_with_its_own_buffers() {
        for size in [1usize, 2, 7, 64] {
            for parallel in [false, true] {
                let mut a = vec![0u32; size * size];
                let mut b = vec![0usize; size * size];
                for_each_row(parallel, size, (&mut a[..], &mut b[..]), |row, (a, b)| {
                    assert_eq!((a.len(), b.len()), (size, size));
                    for (x, (a, b)) in a.iter_mut().zip(b).enumerate() {
                        *a += 1;
                        *b = row * size + x;
                    }
                });
                assert!(a.iter().all(|&n| n == 1));
                assert!(b.iter().enumerate().all(|(i, &v)| i == v));
            }
        }
    }
}
