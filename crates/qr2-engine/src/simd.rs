//! Eight `f32` at a time: the only vector type the kernels need.
//!
//! On ARM (every ARM 64-bit processor has NEON) it is a pair of registers and
//! uses fused multiply-add. Elsewhere it is an array of eight numbers that the
//! compiler turns into the vector instructions of the target.

#[cfg(target_arch = "aarch64")]
mod imp {
    use std::arch::aarch64::*;

    #[derive(Clone, Copy)]
    pub struct V(float32x4_t, float32x4_t);

    // SAFETY of every block: NEON is part of the aarch64 baseline, and the
    // pointers come from references to eight numbers.
    impl V {
        #[inline(always)]
        pub fn load(from: &[f32; 8]) -> V {
            unsafe { V(vld1q_f32(from.as_ptr()), vld1q_f32(from.as_ptr().add(4))) }
        }
        #[inline(always)]
        pub fn store(self, to: &mut [f32; 8]) {
            unsafe {
                vst1q_f32(to.as_mut_ptr(), self.0);
                vst1q_f32(to.as_mut_ptr().add(4), self.1);
            }
        }
        /// `self · k`
        #[inline(always)]
        pub fn times(self, k: f32) -> V {
            unsafe { V(vmulq_n_f32(self.0, k), vmulq_n_f32(self.1, k)) }
        }
        /// `self + x · k`
        #[inline(always)]
        pub fn plus(self, x: V, k: f32) -> V {
            unsafe { V(vfmaq_n_f32(self.0, x.0, k), vfmaq_n_f32(self.1, x.1, k)) }
        }
        /// `self − x · k`
        #[inline(always)]
        pub fn minus(self, x: V, k: f32) -> V {
            unsafe { V(vfmsq_n_f32(self.0, x.0, k), vfmsq_n_f32(self.1, x.1, k)) }
        }
        /// `self + x · y`, number by number.
        #[inline(always)]
        pub fn plus_product(self, x: V, y: V) -> V {
            unsafe { V(vfmaq_f32(self.0, x.0, y.0), vfmaq_f32(self.1, x.1, y.1)) }
        }
        /// `self − x · y`, number by number.
        #[inline(always)]
        pub fn minus_product(self, x: V, y: V) -> V {
            unsafe { V(vfmsq_f32(self.0, x.0, y.0), vfmsq_f32(self.1, x.1, y.1)) }
        }
        /// The sum of the eight numbers.
        #[inline(always)]
        pub fn sum(self) -> f64 {
            unsafe {
                let wide = |x| vaddq_f64(vcvt_f64_f32(vget_low_f32(x)), vcvt_high_f64_f32(x));
                vaddvq_f64(vaddq_f64(wide(self.0), wide(self.1)))
            }
        }
        /// Of 16 consecutive numbers, those whose index has bit `T` = 0 and those
        /// with bit `T` = 1.
        #[inline(always)]
        pub fn split<const T: usize>(a: V, b: V) -> (V, V) {
            unsafe {
                match T {
                    0 => (V(vuzp1q_f32(a.0, a.1), vuzp1q_f32(b.0, b.1)), V(vuzp2q_f32(a.0, a.1), vuzp2q_f32(b.0, b.1))),
                    1 => (V(low(a.0, a.1), low(b.0, b.1)), V(high(a.0, a.1), high(b.0, b.1))),
                    2 => (V(a.0, b.0), V(a.1, b.1)),
                    _ => (a, b),
                }
            }
        }
        /// The inverse of [`V::split`].
        #[inline(always)]
        pub fn join<const T: usize>(lo: V, hi: V) -> (V, V) {
            unsafe {
                match T {
                    0 => (V(vzip1q_f32(lo.0, hi.0), vzip2q_f32(lo.0, hi.0)), V(vzip1q_f32(lo.1, hi.1), vzip2q_f32(lo.1, hi.1))),
                    1 => (V(low(lo.0, hi.0), high(lo.0, hi.0)), V(low(lo.1, hi.1), high(lo.1, hi.1))),
                    2 => (V(lo.0, hi.0), V(lo.1, hi.1)),
                    _ => (lo, hi),
                }
            }
        }
    }

    #[inline(always)]
    unsafe fn low(a: float32x4_t, b: float32x4_t) -> float32x4_t {
        vreinterpretq_f32_f64(vuzp1q_f64(vreinterpretq_f64_f32(a), vreinterpretq_f64_f32(b)))
    }
    #[inline(always)]
    unsafe fn high(a: float32x4_t, b: float32x4_t) -> float32x4_t {
        vreinterpretq_f32_f64(vuzp2q_f64(vreinterpretq_f64_f32(a), vreinterpretq_f64_f32(b)))
    }
}

#[cfg(any(not(target_arch = "aarch64"), test))]
mod portable {
    #[derive(Clone, Copy)]
    pub struct V([f32; 8]);

    impl V {
        #[inline(always)]
        pub fn load(from: &[f32; 8]) -> V {
            V(*from)
        }
        #[inline(always)]
        pub fn store(self, to: &mut [f32; 8]) {
            *to = self.0;
        }
        #[inline(always)]
        pub fn times(self, k: f32) -> V {
            V(std::array::from_fn(|i| self.0[i] * k))
        }
        #[inline(always)]
        pub fn plus(self, x: V, k: f32) -> V {
            V(std::array::from_fn(|i| self.0[i] + x.0[i] * k))
        }
        #[inline(always)]
        pub fn minus(self, x: V, k: f32) -> V {
            V(std::array::from_fn(|i| self.0[i] - x.0[i] * k))
        }
        #[inline(always)]
        pub fn plus_product(self, x: V, y: V) -> V {
            V(std::array::from_fn(|i| self.0[i] + x.0[i] * y.0[i]))
        }
        #[inline(always)]
        pub fn minus_product(self, x: V, y: V) -> V {
            V(std::array::from_fn(|i| self.0[i] - x.0[i] * y.0[i]))
        }
        #[inline(always)]
        pub fn sum(self) -> f64 {
            self.0.iter().map(|x| *x as f64).sum()
        }
        #[inline(always)]
        pub fn split<const T: usize>(a: V, b: V) -> (V, V) {
            let at = |i: usize| if i < 8 { a.0[i] } else { b.0[i - 8] };
            let wide = |i: usize| (i >> T) << (T + 1) | (i & ((1 << T) - 1));
            (V(std::array::from_fn(|i| at(wide(i)))), V(std::array::from_fn(|i| at(wide(i) | 1 << T))))
        }
        #[inline(always)]
        pub fn join<const T: usize>(lo: V, hi: V) -> (V, V) {
            let at = |i: usize| {
                let j = (i >> (T + 1)) << T | (i & ((1 << T) - 1));
                if i >> T & 1 == 0 { lo.0[j] } else { hi.0[j] }
            };
            (V(std::array::from_fn(at)), V(std::array::from_fn(|i| at(i + 8))))
        }
    }
}

#[cfg(target_arch = "aarch64")]
pub use imp::V;
#[cfg(not(target_arch = "aarch64"))]
pub use portable::V;

#[cfg(test)]
mod tests {
    macro_rules! check {
        ($v:ty, $t:literal) => {{
            let x: [f32; 16] = std::array::from_fn(|i| i as f32);
            let (a, b) = (<$v>::load(x[..8].try_into().unwrap()), <$v>::load(x[8..].try_into().unwrap()));
            let (lo, hi) = <$v>::split::<$t>(a, b);
            let mut out = [[0f32; 8]; 4];
            lo.store(&mut out[0]);
            hi.store(&mut out[1]);
            let with = |bit: usize| (0..16).filter(|i| i >> $t & 1 == bit).map(|i| i as f32).collect::<Vec<_>>();
            assert_eq!((out[0].to_vec(), out[1].to_vec()), (with(0), with(1)), "split {}", $t);
            let (a, b) = <$v>::join::<$t>(lo, hi);
            a.store(&mut out[2]);
            b.store(&mut out[3]);
            assert_eq!([out[2], out[3]].concat(), x, "join {}", $t);
            a.plus(b, 2.0).minus(a, 3.0).times(0.5).store(&mut out[0]);
            assert_eq!(out[0], std::array::from_fn(|i| (x[i] + 2.0 * x[i + 8] - 3.0 * x[i]) * 0.5));
            a.plus_product(a, b).minus_product(b, b).store(&mut out[0]);
            assert_eq!(out[0], std::array::from_fn(|i| x[i] + x[i] * x[i + 8] - x[i + 8] * x[i + 8]));
            assert_eq!(a.sum(), 28.0);
        }};
    }

    /// Both versions, whatever the processor.
    #[test]
    fn eight_at_a_time() {
        check!(super::V, 0);
        check!(super::V, 1);
        check!(super::V, 2);
        check!(super::V, 3);
        check!(super::portable::V, 0);
        check!(super::portable::V, 1);
        check!(super::portable::V, 2);
        check!(super::portable::V, 3);
    }
}
