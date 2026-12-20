//! The random numbers the client's level generator draws: one `std::mt19937` per generation, seeded with the level's seed, read through MSVC's uniform integer and the client's weighted lists.

const N: usize = 624;
const M: usize = 397;

/// The generator's random source; in a hideout the client draws nothing and every roll is 0.
#[derive(Clone)]
pub struct Rng {
    state: [u32; N],
    index: usize,
    no_random: bool,
}

impl Rng {
    pub fn new(seed: u32, no_random: bool) -> Self {
        let mut state = [0u32; N];
        state[0] = seed;
        for i in 1..N {
            let prev = state[i - 1];
            state[i] = 1_812_433_253u32.wrapping_mul(prev ^ (prev >> 30)).wrapping_add(i as u32);
        }
        Rng { state, index: N, no_random }
    }

    #[cfg(test)]
    pub(crate) fn seeded_state(&self) -> &[u32; N] {
        &self.state
    }

    pub fn next_u32(&mut self) -> u32 {
        if self.index >= N {
            self.twist();
        }
        let mut y = self.state[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9D2C_5680;
        y ^= (y << 15) & 0xEFC6_0000;
        y ^ (y >> 18)
    }

    fn twist(&mut self) {
        for i in 0..N {
            let y = (self.state[i] & 0x8000_0000) | (self.state[(i + 1) % N] & 0x7FFF_FFFF);
            let mut next = self.state[(i + M) % N] ^ (y >> 1);
            if y & 1 != 0 {
                next ^= 0x9908_B0DF;
            }
            self.state[i] = next;
        }
        self.index = 0;
    }

    /// A number below `n`, as the client's `RandBelow` draws it; 0 asks for one below 1.
    pub fn below(&mut self, n: u32) -> u32 {
        if self.no_random {
            return 0;
        }
        self.uniform_below(n)
    }

    /// A number below `n` drawn straight from the engine, as `std::uniform_int_distribution` draws it, which a hideout's switch does not reach.
    pub fn uniform_below(&mut self, n: u32) -> u32 {
        let n = n.max(1);
        if n == 1 {
            return 0;
        }
        // MSVC's _Rng_from_urng: one 32-bit draw, retried while it falls in the last, partial run of n.
        loop {
            let value = self.next_u32();
            if value / n < u32::MAX / n || u32::MAX % n == n - 1 {
                return value % n;
            }
        }
    }

    /// A number from `lo` to `hi`, both included; `hi` below `lo` gives `lo`.
    pub fn range(&mut self, lo: u32, hi: u32) -> u32 {
        if self.no_random {
            return lo;
        }
        let hi = hi.max(lo);
        if hi - lo == u32::MAX {
            return self.next_u32();
        }
        lo + self.below(hi - lo + 1)
    }

    /// The index of the entry a weighted roll lands on: one draw below the total, then the first entry whose weight is more than what is left.
    pub fn weighted(&mut self, weights: &[u32]) -> Option<usize> {
        let total = weights.iter().fold(0u32, |sum, w| sum.wrapping_add(*w));
        if weights.is_empty() || total == 0 {
            return None;
        }
        let mut roll = self.below(total);
        for (i, weight) in weights.iter().enumerate() {
            if roll < *weight {
                return Some(i);
            }
            roll -= weight;
        }
        Some(weights.len() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ten_thousandth_draw_of_the_default_seed_is_the_standard_one() {
        let mut rng = Rng::new(5489, false);
        let last = (0..10_000).map(|_| rng.next_u32()).last();
        assert_eq!(last, Some(4_123_659_995));
    }

    #[test]
    fn a_roll_below_one_draws_nothing() {
        let mut rng = Rng::new(1, false);
        let mut fresh = Rng::new(1, false);
        assert_eq!(rng.below(1), 0);
        assert_eq!(rng.below(0), 0);
        assert_eq!(rng.next_u32(), fresh.next_u32());
    }

    #[test]
    fn without_randomness_every_roll_is_the_first() {
        let mut rng = Rng::new(1_307_683_605, true);
        assert_eq!(rng.below(1000), 0);
        assert_eq!(rng.range(3, 9), 3);
        assert_eq!(rng.weighted(&[0, 5, 7]), Some(1));
    }

    #[test]
    fn a_weighted_roll_walks_the_weights_in_order() {
        let mut rng = Rng::new(1, false);
        let mut same = Rng::new(1, false);
        let roll = same.below(10);
        let expected = if roll < 2 { 0 } else if roll < 5 { 1 } else { 2 };
        assert_eq!(rng.weighted(&[2, 3, 5]), Some(expected));
    }
}
