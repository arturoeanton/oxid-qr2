//! How large a program is for a device, counted without translating it.
//!
//! A program of a few lines can become millions of gates (`mod_mul` on 22
//! qubits, 44 times), and writing them all takes long before anybody can say
//! that the answer would be noise. Here every statement is lowered on its own
//! and only counted, and each `mod_mul` stands for all those of the same width:
//! they differ in a few trivial phases (the count is within some per cent).

use crate::ir::{Op, OpKind};
use crate::lower::{lower, ModMulMode};
use crate::math::{gate_x, gate_z, Mat2};
use crate::{CompileEnv, Diag};
use std::collections::HashMap;

/// The program in gates on one and two qubits, before it is placed on any chip.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    /// Qubits, with those that `mod_mul` adds.
    pub qubits: usize,
    /// Operations in all.
    pub ops: u64,
    /// `cx` and `cz`: one entangling gate on any device.
    pub flips: u64,
    /// The other controlled gates: one entangling gate of any angle, or two of a fixed one.
    pub turns: u64,
    /// Layers of two-qubit gates.
    pub depth: u64,
    pub measurements: u64,
}

impl Size {
    /// Two-qubit gates where the device has them of `any_angle`, or only `cz`.
    /// On a chip the swaps that bring qubits together come on top.
    pub fn two_qubit_gates(&self, any_angle: bool) -> u64 {
        self.flips + if any_angle { 1 } else { 2 } * self.turns
    }

    /// The chance that a run ends without any error, at the most: `two` is the
    /// error of a two-qubit gate and `readout` that of a measurement.
    pub fn survival(&self, any_angle: bool, two: f64, readout: f64) -> f64 {
        survival(self.two_qubit_gates(any_angle), self.measurements, two, readout)
    }
}

/// The chance that so many gates and readouts all go well.
pub fn survival(gates: u64, readouts: u64, two: f64, readout: f64) -> f64 {
    let well = |e: f64| (1.0 - e.clamp(0.0, 0.999)).ln();
    (gates as f64 * well(two) + readouts as f64 * well(readout)).exp()
}

/// Below this chance of a run without errors the answer is noise: fewer than
/// one run in a hundred is the program's, and the rest hide it.
pub const NOISE: f64 = 0.01;

/// The two-qubit gates with which a run still goes well once in a hundred times.
pub fn useful_limit(two: f64) -> Option<u64> {
    (two > 0.0).then(|| (NOISE.ln() / (1.0 - two.min(0.999)).ln()) as u64)
}

fn is_flip(m: &Mat2) -> bool {
    let close = |a: &Mat2, b: &Mat2| (0..2).all(|r| (0..2).all(|c| (a[r][c] - b[r][c]).abs() < 1e-9));
    close(m, &gate_x()) || close(m, &gate_z())
}

/// Counts of a list of lowered operations, with the layers of each qubit.
struct Tally {
    size: Size,
    layer: Vec<u64>,
}

impl Tally {
    fn add(&mut self, op: &Op) {
        self.size.ops += 1;
        match &op.kind {
            OpKind::Gate { m, target, controls, .. } if controls.len() == 1 => {
                if is_flip(m) { self.size.flips += 1 } else { self.size.turns += 1 }
                self.meet(&[controls[0], *target], 1);
            }
            OpKind::Measure { .. } => self.size.measurements += 1,
            _ => {}
        }
    }
    /// These qubits spend `layers` together.
    fn meet(&mut self, qubits: &[u32], layers: u64) {
        let after = qubits.iter().map(|q| self.layer[*q as usize]).max().unwrap_or(0) + layers;
        for q in qubits {
            self.layer[*q as usize] = after;
        }
    }
}

/// Size of the program with its parameters as given.
pub fn size_of(src: &str, env: CompileEnv) -> Result<Size, Diag> {
    Ok(size_with_params(src, env)?.0)
}

/// [`size_of`], and the program's `param`s.
pub fn size_with_params(src: &str, env: CompileEnv) -> Result<(Size, Vec<crate::ir::Param>), Diag> {
    let (el, hir) = crate::front(src, env)?;
    let n = el.nq;
    let extra = hir.iter().filter_map(|o| match &o.kind {
        OpKind::ModMul { targets, a, .. } if *a != 1 => Some(targets.len() + 2),
        _ => None,
    }).max().unwrap_or(0);
    let qubits = n as usize + extra;
    let mut tally = Tally { size: Size { qubits, ..Size::default() }, layer: vec![0; qubits] };
    let mut known: HashMap<(usize, usize, u64), Size> = HashMap::new();
    for op in hir {
        let simple = match &op.kind {
            OpKind::Gate { controls, .. } => controls.len() < 2,
            OpKind::Swap { controls, .. } => controls.is_empty(),
            OpKind::Qft { .. } | OpKind::ModMul { .. } => false,
            _ => true,
        };
        if simple {
            tally.add(&op);
            continue;
        }
        if let OpKind::ModMul { a, n: modulus, targets, controls } = &op.kind {
            if *a == 1 {
                continue;
            }
            let key = (targets.len(), controls.len(), *modulus);
            let one = match known.get(&key) {
                Some(one) => *one,
                None => {
                    let mut alone = Tally { size: Size::default(), layer: vec![0; qubits] };
                    lower(vec![op.clone()], ModMulMode::Gates, true, true, n)?.ops.iter().for_each(|o| alone.add(o));
                    alone.size.depth = alone.layer.iter().copied().max().unwrap_or(0);
                    known.insert(key, alone.size);
                    alone.size
                }
            };
            tally.size.ops += one.ops;
            tally.size.flips += one.flips;
            tally.size.turns += one.turns;
            let mut met = targets.clone();
            met.extend(controls);
            met.extend(n..n + targets.len() as u32 + 2);
            tally.meet(&met, one.depth);
            continue;
        }
        for o in &lower(vec![op], ModMulMode::Gates, true, true, n)?.ops {
            tally.add(o);
        }
    }
    tally.size.depth = tally.layer.iter().copied().max().unwrap_or(0);
    Ok((tally.size, el.params))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compile, CompileOptions, Fusion};

    const SHOR: &str = "let n = floor(log2(N)) + 1; let m = 2 * n; qreg work[n]; qreg ctrl[1]; creg bits[m]; x work[0];
        for k in 0..m { h ctrl[0]; ctrl(ctrl[0]) mod_mul(pow_mod(a, 2**(m-1-k), N), N) work;
        for j in 0..k { if (bits[j] == 1) phase(-pi / 2**(k-j)) ctrl[0]; } h ctrl[0]; measure_reset ctrl[0] -> bits[k]; }";

    fn counted(src: &str) -> Size {
        size_of(src, CompileEnv::default()).unwrap()
    }

    #[test]
    fn the_count_is_that_of_the_program_written_out() {
        let options = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 4096, ..CompileOptions::exact() };
        let shor = format!("param N = 3127; param a = 2; {SHOR}");
        for (src, within) in [
            ("qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;", 0.0),
            ("qreg q[5]; creg c[5]; qft q; ctrl(q[0], q[1], q[2]) x q[4]; swap q[0], q[3]; ctrl(q[1]) swap q[2], q[3]; measure q -> c;", 0.0),
            (shor.as_str(), 0.08),
        ] {
            let size = counted(src);
            let whole = compile(src, &options).unwrap();
            assert_eq!(size.qubits, whole.n_qubits, "{src}");
            let mut all = Tally { size: Size::default(), layer: vec![0; whole.n_qubits] };
            whole.ops.iter().for_each(|o| all.add(o));
            all.size.depth = all.layer.iter().copied().max().unwrap();
            for (what, got, want) in [("ops", size.ops, all.size.ops), ("cx", size.flips, all.size.flips), ("turns", size.turns, all.size.turns), ("depth", size.depth, all.size.depth), ("measurements", size.measurements, all.size.measurements)] {
                assert!((got as f64 - want as f64).abs() <= within * want as f64, "{what}: {got}, and written out {want}: {src}");
            }
        }
    }

    /// Shor for a 22-bit key: millions of gates, counted at once.
    #[test]
    fn a_huge_program_is_counted_without_writing_it() {
        let start = std::time::Instant::now();
        let size = counted(&format!("param N = 3127 * 1193; param a = 2; {SHOR}"));
        assert!(size.two_qubit_gates(false) > 4_000_000, "{size:?}");
        assert!(size.survival(false, 0.002, 0.01) < NOISE);
        // Without optimizations, as the tests run, it takes several times longer.
        assert!(start.elapsed().as_secs_f64() < if cfg!(debug_assertions) { 10.0 } else { 1.0 }, "it took {:?}", start.elapsed());
    }

    #[test]
    fn the_limit_is_where_one_run_in_a_hundred_goes_well() {
        let limit = useful_limit(0.002).unwrap();
        assert!((2200..2400).contains(&limit), "{limit}");
        assert!(survival(limit, 0, 0.002, 0.0) >= NOISE && survival(limit + 2, 0, 0.002, 0.0) < NOISE);
        assert_eq!(useful_limit(0.0), None);
    }
}
