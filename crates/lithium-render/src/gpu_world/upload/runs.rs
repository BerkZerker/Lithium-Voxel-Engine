//! Dirty index runs: merging sorted index lists and writing them as runs
//! of adjacent pool entries within the upload budget.

use std::time::Instant;

use super::RUN_GAP;

/// What one frame's upload may still write: bytes, and optionally time (a
/// flight frame that uploads thousands of bricks spent 12 ms on the main
/// thread under the byte budget alone).
#[derive(Debug, Clone, Copy)]
pub(super) struct Budget {
    total: u64,
    left: u64,
    spent: u64,
    deadline: Option<Instant>,
    out_of_time: bool,
}

impl Budget {
    /// `bytes`, and no writes after `deadline` (at least one run is
    /// always written, so uploads progress however slow a frame is).
    pub(super) fn new(bytes: u64, deadline: Option<Instant>) -> Self {
        Self {
            total: bytes,
            left: bytes,
            spent: 0,
            deadline,
            out_of_time: false,
        }
    }

    /// Whole entries of `stride` bytes still allowed.
    fn entries(&self, stride: u64) -> u64 {
        if self.out_of_time {
            0
        } else {
            self.left / stride
        }
    }

    fn spend(&mut self, bytes: u64) {
        self.left = self.left.saturating_sub(bytes);
        self.spent += bytes;
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            self.out_of_time = true;
        }
    }

    /// Bytes written so far.
    pub(super) fn spent(&self) -> u64 {
        self.spent
    }

    /// Whether the time ran out (the rest waits for the next frame).
    pub(super) fn out_of_time(&self) -> bool {
        self.out_of_time
    }
}

/// Merge sorted `add` into sorted, deduplicated `into`.
pub(super) fn merge_sorted(into: &mut Vec<u32>, add: &[u32]) {
    if add.is_empty() {
        return;
    }
    into.extend_from_slice(add);
    into.sort_unstable();
    into.dedup();
}

/// Split sorted `indices` into runs (gaps up to [`RUN_GAP`] are filled) and
/// return them as `(first, last)` inclusive pairs, stopping when `budget`
/// (bytes, `stride` per entry, or time) is used up; a run is cut at the
/// byte budget. A budget smaller than one entry still writes one entry per
/// call, so every pending index lands eventually. Returns the number of
/// indices consumed.
pub(super) fn plan_runs(
    indices: &[u32],
    stride: u64,
    budget: &mut Budget,
    mut emit: impl FnMut(u32, u32),
) -> usize {
    let below_one_entry = budget.total < stride;
    let mut i = 0;
    while i < indices.len() {
        let mut allowed = budget.entries(stride);
        if allowed == 0 {
            if below_one_entry && i == 0 && !budget.out_of_time {
                allowed = 1;
            } else {
                break;
            }
        }
        let start = indices[i];
        let max_entries = allowed.min(u32::MAX as u64) as u32;
        let mut end = start;
        let mut j = i + 1;
        while j < indices.len() && indices[j] - end <= RUN_GAP && indices[j] - start < max_entries {
            end = indices[j];
            j += 1;
        }
        emit(start, end);
        budget.spend((end - start + 1) as u64 * stride);
        i = j;
    }
    i
}

/// Write the runs of `indices` from `pool` through `write`.
pub(super) fn upload_runs<T: bytemuck::Pod>(
    pool: &[T],
    indices: &[u32],
    budget: &mut Budget,
    writes: &mut u32,
    entries: &mut u32,
    mut write: impl FnMut(u32, &[T]),
) -> usize {
    let stride = size_of::<T>() as u64;
    let len = pool.len() as u32;
    plan_runs(indices, stride, budget, |start, end| {
        // Indices come from the pool, so they are below its length; clamp
        // defensively rather than panic on a stale index.
        if start >= len {
            return;
        }
        let end = end.min(len - 1);
        write(start, &pool[start as usize..=end as usize]);
        *writes += 1;
        *entries += end - start + 1;
    })
}
