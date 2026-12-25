//! A Z-set as a flat list of rows with weights: +1 inserts a row, -1 removes it.

use crate::error::{Error, Result};
use crate::store::{HashIndex, hash};

/// More copies of one row than this are refused. Keeps sums of weights far away from the limits of i64.
const MAX_WEIGHT: i64 = 1 << 40;
/// Longest row an operator may build. Keys can be a few times as long and must still fit into the arena.
const MAX_LENGTH: usize = 1 << 20;

#[derive(Clone, Default)]
pub struct Batch {
    data: Vec<u8>,
    ends: Vec<usize>,
    weights: Vec<i64>,
    longest: usize,
}

impl Batch {
    pub fn push(&mut self, row: &[u8], weight: i64) {
        self.data.extend_from_slice(row);
        self.finish(weight);
    }

    /// Buffer for building a row in place; complete it with `finish`.
    pub fn buffer(&mut self) -> &mut Vec<u8> {
        &mut self.data
    }

    pub fn finish(&mut self, weight: i64) {
        self.longest = self.longest.max(self.data.len() - self.ends.last().copied().unwrap_or(0));
        self.ends.push(self.data.len());
        self.weights.push(weight);
    }

    /// Has to run before the rows go into operator state, because a commit can no longer fail.
    pub fn check(&self) -> Result<()> {
        if self.longest > MAX_LENGTH {
            return Err(Error::runtime("A calculated row is longer than 1 MB"));
        }
        if self.weights.iter().any(|w| w.unsigned_abs() > MAX_WEIGHT as u64) {
            return Err(Error::runtime("The same row comes up more than a trillion times"));
        }
        Ok(())
    }

    fn cancel(&mut self) {
        self.data.truncate(self.ends.last().copied().unwrap_or(0));
    }

    pub fn row(&self, i: usize) -> &[u8] {
        let start = if i == 0 { 0 } else { self.ends[i - 1] };
        &self.data[start..self.ends[i]]
    }

    pub fn weight(&self, i: usize) -> i64 {
        self.weights[i]
    }

    pub fn iter(&self) -> impl Iterator<Item = (&[u8], i64)> {
        (0..self.len()).map(|i| (self.row(i), self.weights[i]))
    }

    /// Removes the rows from `start` on if they are one -old/+new pair with identical content.
    pub fn drop_equal_pair(&mut self, start: usize) {
        if self.len() == start + 2 && self.row(start) == self.row(start + 1) {
            self.ends.truncate(start);
            self.weights.truncate(start);
            self.cancel();
        }
    }

    pub fn len(&self) -> usize {
        self.weights.len()
    }

    pub fn is_empty(&self) -> bool {
        self.weights.is_empty()
    }

    pub fn clear(&mut self) {
        // One huge batch must not pin its memory forever.
        if self.data.capacity() > 1 << 24 {
            *self = Batch::default();
        }
        self.data.clear();
        self.ends.clear();
        self.weights.clear();
        self.longest = 0;
    }

    /// Merges equal rows and drops those that cancel out. Insert-only batches are left alone.
    pub fn consolidate(&mut self) {
        if self.len() < 2 || self.weights.iter().all(|w| *w > 0) {
            return;
        }
        let mut totals = vec![0i64; self.len()];
        let mut first = HashIndex::default();
        for i in 0..self.len() {
            let row = self.row(i);
            let h = hash(row);
            let target = first.find(h, |id| self.row(id as usize) == row).unwrap_or_else(|| {
                first.insert(h, i as u32);
                i as u32
            });
            totals[target as usize] = totals[target as usize].saturating_add(self.weights[i]);
        }
        let mut out = Batch::default();
        for (i, w) in totals.into_iter().enumerate() {
            if w != 0 {
                out.push(self.row(i), w);
            }
        }
        *self = out;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consolidation_cancels_opposites() {
        let mut b = Batch::default();
        for (row, w) in [("a", 1), ("b", -1), ("a", -1), ("b", -1), ("c", 1)] {
            b.push(row.as_bytes(), w);
        }
        b.consolidate();
        assert_eq!(b.iter().collect::<Vec<_>>(), vec![(&b"b"[..], -2), (&b"c"[..], 1)]);
    }
}
