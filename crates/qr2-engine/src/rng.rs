//! Minimal, reproducible PRNG (xoshiro256** seeded with SplitMix64).
//!
//! The simulator's quantum randomness is pseudo-random; in Phase 2 this
//! generator is the point where entropy from the ESP32's physical TRNG is
//! injected. Keeping our own (≈30 lines) avoids tying ourselves to a crate's API.

#[derive(Clone, Debug)]
pub struct Rng64 {
    s: [u64; 4],
}

impl Rng64 {
    pub fn new(seed: u64) -> Self {
        let mut z = seed;
        let mut next = || {
            z = z.wrapping_add(0x9E3779B97F4A7C15);
            let mut x = z;
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D049BB133111EB);
            x ^ (x >> 31)
        };
        Rng64 { s: [next(), next(), next(), next()] }
    }

    /// Cheap non-deterministic seed: clock + stack address.
    pub fn from_entropy() -> Self {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
        let local = 0u8;
        Rng64::new(t ^ ((&local as *const u8 as u64).rotate_left(32)))
    }

    pub fn next_u64(&mut self) -> u64 {
        let r = self.s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        r
    }

    /// Uniform in `[0, 1)` with 53 bits of resolution.
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// `n` numbers uniform in `[0, 1)`, from the smallest to the largest.
    ///
    /// Without sorting: the gaps between sorted uniform numbers are those between
    /// the arrivals of a Poisson process, which are independent and exponential.
    pub fn sorted_f64(&mut self, n: usize) -> Vec<f64> {
        let mut sum = 0.0;
        let mut out: Vec<f64> = (0..n)
            .map(|_| {
                sum -= (1.0 - self.next_f64()).ln();
                sum
            })
            .collect();
        // One more gap: from the last one to the end of the interval.
        let whole = sum - (1.0 - self.next_f64()).ln();
        let last = 1.0 - f64::EPSILON / 2.0;
        out.iter_mut().for_each(|v| *v = (*v / whole.max(f64::MIN_POSITIVE)).min(last));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sorted, in range, and uniform: as many in each tenth, and the `k`-th smallest
    /// of `n` around `k / (n + 1)` with the spread it must have.
    #[test]
    fn sorted_numbers_are_uniform() {
        let mut rng = Rng64::new(8);
        let many = rng.sorted_f64(100_000);
        assert!(many.windows(2).all(|w| w[0] <= w[1]) && many[0] >= 0.0 && many[99_999] < 1.0);
        for tenth in 0..10 {
            let inside = many.iter().filter(|v| (**v * 10.0) as usize == tenth).count() as f64;
            assert!((inside - 10_000.0).abs() < 500.0, "{inside} in tenth {tenth}");
        }
        for k in 1..=4 {
            let seen: Vec<f64> = (0..40_000).map(|_| rng.sorted_f64(4)[k - 1]).collect();
            let mean = seen.iter().sum::<f64>() / 40_000.0;
            let spread = seen.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / 40_000.0;
            let k = k as f64;
            assert!((mean - k / 5.0).abs() < 0.006, "number {k} of 4: {mean}");
            assert!((spread / (k * (5.0 - k) / 150.0) - 1.0).abs() < 0.05, "number {k} of 4: variance {spread}");
        }
        assert!(rng.sorted_f64(0).is_empty());
    }
}
