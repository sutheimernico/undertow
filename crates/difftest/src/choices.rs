//! A test case is generated from a sequence of choices. Shrinking edits the sequence and regenerates, so it needs no
//! knowledge of schemas or queries. Every generator must put its simplest option at 0.

pub struct Choices {
    data: Vec<u32>,
    at: usize,
    /// Random source for positions beyond `data`; None yields 0.
    seed: Option<u64>,
}

impl Choices {
    pub fn random(seed: u64) -> Self {
        Choices { data: vec![], at: 0, seed: Some(seed) }
    }

    pub fn replay(data: Vec<u32>) -> Self {
        Choices { data, at: 0, seed: None }
    }

    pub fn below(&mut self, n: usize) -> usize {
        if self.at == self.data.len() {
            let next = self.seed.as_mut().map_or(0, |s| {
                // splitmix64
                *s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut z = *s;
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                ((z ^ (z >> 31)) >> 40) as u32
            });
            // Store the reduced value: shrinking then works on small, meaningful numbers.
            self.data.push(next % n as u32);
        }
        self.at += 1;
        self.data[self.at - 1] as usize % n
    }

    /// True with probability `percent`; false is the simple option.
    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) >= 100 - percent
    }

    pub fn pick<'a, T>(&mut self, list: &'a [T]) -> &'a T {
        &list[self.below(list.len())]
    }

    pub fn used(&self) -> Vec<u32> {
        self.data[..self.at].to_vec()
    }
}

/// Greedy shrinking: remove blocks, then lower single choices, as long as `fails` stays true.
pub fn shrink(mut best: Vec<u32>, mut budget: usize, mut fails: impl FnMut(&[u32]) -> Option<Vec<u32>>) -> Vec<u32> {
    let mut progress = true;
    while progress && budget > 0 {
        progress = false;
        for size in [64, 32, 16, 8, 4, 2, 1] {
            let mut i = 0;
            while i + size <= best.len() && budget > 0 {
                let mut candidate = best.clone();
                candidate.drain(i..i + size);
                budget -= 1;
                match fails(&candidate) {
                    Some(used) if used.len() < best.len() => {
                        best = used;
                        progress = true;
                    }
                    _ => i += size,
                }
            }
        }
        let mut i = 0;
        while i < best.len() {
            for value in [0, best[i] / 2, best[i].saturating_sub(1)] {
                if i >= best.len() || value >= best[i] || budget == 0 {
                    continue;
                }
                let mut candidate = best.clone();
                candidate[i] = value;
                budget -= 1;
                if let Some(used) = fails(&candidate)
                    && used.len() <= best.len()
                {
                    best = used;
                    progress = true;
                }
            }
            i += 1;
        }
    }
    best
}
