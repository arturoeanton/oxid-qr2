//! The **classical** half of Shor's algorithm: from a measurement to the factors.
//!
//! ## The problem
//! The quantum circuit estimates the phase of the unitary `U|x> = |a·x mod N>`.
//! Its eigenvalues are `e^{2πi·s/r}` where `r` is the **period** (order) of
//! `a` modulo `N`: the smallest `r > 0` with `a^r ≡ 1 (mod N)`. Measuring the
//! `m`-bit phase register gives an integer `y` such that
//!
//! ```text
//!        y / 2^m  ≈  s / r        (s random between 0 and r−1)
//! ```
//!
//! We do not see `r`: we see a binary fraction *close* to a multiple of `1/r`.
//!
//! ## Continued fractions to the rescue
//! Every rational can be written `a0 + 1/(a1 + 1/(a2 + …))`. Truncating that
//! tower gives the *convergents* `p_k/q_k`: the best rational approximations
//! with a small denominator. Theorem (Legendre): if `|y/2^m − s/r| < 1/(2r²)`,
//! then `s/r` **is** one of the convergents of `y/2^m`. With `m = 2·bits(N)`
//! the QFT guarantees that closeness with high probability, so it is enough to
//! go through the convergents with denominator `< N` and test which one
//! satisfies `a^q ≡ 1`.
//!
//! (If `s` and `r` share a factor, the convergent yields `r/gcd(s, r)`: that
//! is why small multiples of the denominator are also tried.)
//!
//! ## From the period to the factors
//! If `r` is even, `a^r − 1 = (a^{r/2} − 1)(a^{r/2} + 1) ≡ 0 (mod N)`. Except
//! in the trivial case `a^{r/2} ≡ −1`, neither factor is a multiple of `N` but
//! their product is: each one shares a prime with `N`, and
//! `gcd(a^{r/2} ± 1, N)` reveals them.

use qr2_lang::math::{gcd, pow_mod};

/// Partial quotients `[a0; a1, a2, …]` of `num/den` (Euclid's algorithm).
pub fn continued_fraction(mut num: u64, mut den: u64) -> Vec<u64> {
    let mut out = Vec::new();
    while den != 0 {
        out.push(num / den);
        (num, den) = (den, num % den);
    }
    out
}

/// Convergents `p_k/q_k` with `q_k <= max_den`, by the recurrence
/// `p_k = a_k·p_{k−1} + p_{k−2}`, `q_k = a_k·q_{k−1} + q_{k−2}`.
pub fn convergents(quotients: &[u64], max_den: u64) -> Vec<(u64, u64)> {
    let (mut p0, mut q0, mut p1, mut q1) = (1u128, 0u128, quotients.first().copied().unwrap_or(0) as u128, 1u128);
    let mut out = vec![];
    if !quotients.is_empty() {
        out.push((p1 as u64, q1 as u64));
    }
    for &a in quotients.iter().skip(1) {
        let (p2, q2) = (a as u128 * p1 + p0, a as u128 * q1 + q0);
        if q2 > max_den as u128 {
            break;
        }
        out.push((p2 as u64, q2 as u64));
        (p0, q0, p1, q1) = (p1, q1, p2, q2);
    }
    out
}

/// Multiplicative order by brute force: what Shor avoids. `O(r)` steps, and
/// `r` can be as large as `N` (exponential in the number of bits).
pub fn classical_order(a: u64, n: u64) -> Option<u64> {
    if gcd(a, n) != 1 {
        return None;
    }
    let (mut x, mut r) = (a % n, 1u64);
    while x != 1 {
        x = qr2_lang::math::mul_mod(x, a, n);
        r += 1;
    }
    Some(r)
}

/// Reduces an exponent `big` with `a^big ≡ 1` to the exact order, removing
/// prime factors as long as the congruence holds.
fn reduce_to_order(a: u64, mut big: u64, n: u64) -> u64 {
    let mut rest = big;
    let mut f = 2;
    while f * f <= rest {
        if rest % f == 0 {
            while rest % f == 0 {
                rest /= f;
            }
            while big % f == 0 && pow_mod(a, big / f, n) == 1 {
                big /= f;
            }
        }
        f += 1;
    }
    if rest > 1 && big % rest == 0 && pow_mod(a, big / rest, n) == 1 {
        big /= rest;
    }
    big
}

/// Full trace of the post-processing of **one** measurement (to show it step by step).
#[derive(Clone, Debug, PartialEq)]
pub struct PeriodAttempt {
    pub y: u64,
    pub m_bits: u32,
    /// Partial quotients of `y / 2^m`.
    pub quotients: Vec<u64>,
    /// Convergents `(s, r)` with `r < N`.
    pub convergents: Vec<(u64, u64)>,
    /// Convergent that worked and the multiplier applied to its denominator.
    pub hit: Option<((u64, u64), u64)>,
    /// Period found (`a^r ≡ 1 mod N`, already reduced to the exact order).
    pub period: Option<u64>,
}

///
/// Out of range (`m_bits > 63`, which does not fit in a `u64`, or `n < 2`)
/// there is nothing to compute: returns an empty attempt instead of overflowing.
pub fn period_from_measurement(y: u64, m_bits: u32, a: u64, n: u64) -> PeriodAttempt {
    if m_bits > 63 || n < 2 {
        return PeriodAttempt { y, m_bits, quotients: Vec::new(), convergents: Vec::new(), hit: None, period: None };
    }
    let quotients = continued_fraction(y, 1u64 << m_bits);
    let convs = convergents(&quotients, n - 1);
    let mut attempt = PeriodAttempt { y, m_bits, quotients, convergents: convs.clone(), hit: None, period: None };
    if y == 0 {
        return attempt; // s = 0: the measurement gives no information
    }
    for &(s, r) in &convs {
        if r < 2 {
            continue;
        }
        for k in 1..=32u64 {
            let cand = k * r;
            if cand >= n {
                break;
            }
            if pow_mod(a, cand, n) == 1 {
                attempt.hit = Some(((s, r), k));
                attempt.period = Some(reduce_to_order(a, cand, n));
                return attempt;
            }
        }
    }
    attempt
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactorOutcome {
    /// `p·q = N`, with `root = a^{r/2} mod N`.
    Factors { p: u64, q: u64, root: u64 },
    /// `r` odd: `a^{r/2}` does not exist; another base `a` must be chosen.
    OddPeriod,
    /// `a^{r/2} ≡ −1 (mod N)`: the gcds give trivial factors; try another base.
    TrivialRoot,
}

pub fn factors_from_period(a: u64, r: u64, n: u64) -> FactorOutcome {
    if r % 2 == 1 {
        return FactorOutcome::OddPeriod;
    }
    let root = pow_mod(a, r / 2, n);
    // 0 happens when `a` and `n` share a factor: `r` was not a period.
    if root == n - 1 || root <= 1 {
        return FactorOutcome::TrivialRoot;
    }
    let p = gcd(root - 1, n);
    let q = gcd(root + 1, n);
    if p > 1 && p < n {
        FactorOutcome::Factors { p: p.min(n / p), q: p.max(n / p), root }
    } else if q > 1 && q < n {
        FactorOutcome::Factors { p: q.min(n / q), q: q.max(n / q), root }
    } else {
        FactorOutcome::TrivialRoot
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn textbook_continued_fractions() {
        // 415/93 = [4; 2, 6, 7]
        assert_eq!(continued_fraction(415, 93), vec![4, 2, 6, 7]);
        assert_eq!(convergents(&[4, 2, 6, 7], 1000), vec![(4, 1), (9, 2), (58, 13), (415, 93)]);
        // Classic Shor example: y = 85, 2^m = 512, N = 21 → 85/512 ≈ 1/6
        let q = continued_fraction(85, 512);
        assert!(convergents(&q, 20).contains(&(1, 6)));
    }

    #[test]
    fn period_from_ideal_measurements() {
        // N = 15, a = 7, r = 4, m = 8: the peaks fall at 0, 64, 128, 192.
        assert_eq!(classical_order(7, 15), Some(4));
        assert_eq!(period_from_measurement(64, 8, 7, 15).period, Some(4));
        assert_eq!(period_from_measurement(192, 8, 7, 15).period, Some(4));
        // y = 128 → 1/2: the convergent gives r/2, but trying multiples rescues it.
        let at = period_from_measurement(128, 8, 7, 15);
        assert_eq!(at.period, Some(4));
        assert_eq!(at.hit, Some(((1, 2), 2)));
        assert_eq!(period_from_measurement(0, 8, 7, 15).period, None);
    }

    #[test]
    fn period_with_inexact_peaks() {
        // When r does not divide 2^m the peak is the integer closest to s·2^m/r.
        for (n, a) in [(2537u64, 2u64), (51887, 3), (64777, 5), (143, 5)] {
            let r = classical_order(a, n).unwrap();
            let m = 2 * (64 - n.leading_zeros());
            let mut ok = 0;
            for s in 1..r.min(40) {
                let y = ((s as u128 * (1u128 << m) + r as u128 / 2) / r as u128) as u64;
                if period_from_measurement(y, m, a, n).period == Some(r) {
                    ok += 1;
                }
            }
            assert!(ok * 2 >= r.min(40) - 1, "N={n}: only {ok} peaks recovered r={r}");
        }
    }

    #[test]
    fn factors_from_the_period() {
        assert_eq!(factors_from_period(7, 4, 15), FactorOutcome::Factors { p: 3, q: 5, root: 4 });
        assert_eq!(factors_from_period(14, 2, 15), FactorOutcome::TrivialRoot); // 14 ≡ −1
        assert_eq!(factors_from_period(4, 3, 21), FactorOutcome::OddPeriod); // the order of 4 mod 21 is 3
        let r = classical_order(2, 2537).unwrap();
        if let FactorOutcome::Factors { p, q, .. } = factors_from_period(2, r, 2537) {
            assert_eq!((p, q), (43, 59));
        }
    }

    #[test]
    fn out_of_range_inputs_do_not_overflow() {
        // 64 phase bits do not fit in a u64, and n = 0 has no `n - 1`.
        for (m_bits, n) in [(64, 15), (200, 15), (8, 0), (8, 1)] {
            let at = period_from_measurement(192, m_bits, 7, n);
            assert_eq!((at.period, at.convergents.len()), (None, 0), "m_bits = {m_bits}, n = {n}");
        }
        assert_eq!(period_from_measurement(192, 8, 7, 15).period, Some(4));
        // The largest representable value still works.
        assert_eq!(period_from_measurement(3 << 61, 63, 7, 15).period, Some(4));
    }
}
