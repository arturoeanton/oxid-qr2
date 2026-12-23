//! Cache blocking over any qubits: many gates in one trip through memory.
//!
//! Above some 20 qubits the state no longer fits in the cache, and moving it
//! from and to memory takes longer than the arithmetic. A gate on low qubits
//! only mixes amplitudes that are close together, but one on a high qubit pairs
//! amplitudes that are gigabytes apart.
//!
//! A *sweep* takes gates on the low qubits plus a few high ones, whichever they
//! are. For those high qubits, the state splits into groups of pieces that do not
//! mix with other groups. Each group is copied into a small buffer, where the
//! high qubits become the ones right after the low ones; all the gates of the
//! sweep are applied there, in cache, and the group is copied back. The state
//! goes through memory once per sweep instead of once per gate.
//!
//! To make the sweeps long, a gate may overtake others when that changes
//! nothing: when they share no qubit, or both are *diagonal* on the ones they
//! share (controls, phases, `cz`…).

use crate::kernels::*;
use qr2_lang::math::*;
use qr2_lang::OpKind;
use rayon::prelude::*;
use std::cell::RefCell;

/// Qubits below this one are always in the buffer (pieces of 2^LOW amplitudes). With
/// smaller pieces a sweep has room for more high qubits, and there are fewer sweeps:
/// measured on an M4, 6 is the best from 16 to 24 qubits, up to 30 % better than 9.
const LOW: usize = 6;
/// Gates looked at when a sweep is being filled: keeps the planning linear.
const WINDOW: usize = 4096;

/// Default buffer size (log2 of its amplitudes; 2^16 are 512 KB). It adapts to the
/// state, see [`apply_all`]; any other value is taken as is.
pub const AUTO: usize = 16;

pub struct Sweep<'a> {
    pub ops: Vec<&'a OpKind>,
    /// Qubits ≥ `low` that the gates touch, in ascending order.
    pub high: Vec<usize>,
}

/// Qubits of the gate, and among them the ones on which it is diagonal: as
/// masks. A gate diagonal on `q` commutes with any other diagonal on `q`.
fn footprint(op: &OpKind) -> (u64, u64) {
    let bits = |qs: &[u32]| qs.iter().fold(0u64, |m, &q| m | 1 << q);
    let zero = |c: &C64| c.re == 0.0 && c.im == 0.0;
    match op {
        OpKind::Gate { m, target, controls, .. } => {
            let (c, t) = (bits(controls), 1u64 << target);
            (c | t, if zero(&m[0][1]) && zero(&m[1][0]) { c | t } else { c })
        }
        OpKind::Swap { a, b, controls } => (bits(controls) | bits(&[*a, *b]), bits(controls)),
        OpKind::Gate2 { a, b, m } => {
            let on = |bit: usize| (0..16).all(|i| (i >> 2 ^ i & 3) & bit == 0 || zero(&m[i >> 2][i & 3]));
            (bits(&[*a, *b]), if on(1) { 1 << a } else { 0 } | if on(2) { 1 << b } else { 0 })
        }
        OpKind::GateK { qubits, m } => {
            let k = qubits.len();
            let on = |bit: usize| m.iter().enumerate().all(|(i, c)| (i >> k ^ i & ((1 << k) - 1)) & bit == 0 || zero(c));
            (bits(qubits), qubits.iter().enumerate().filter(|(j, _)| on(1 << j)).fold(0, |d, (_, q)| d | 1 << q))
        }
        _ => (u64::MAX, 0),
    }
}

/// Splits the gates into sweeps with at most `room` high qubits each. A gate
/// that needs more than that gets a sweep of its own.
pub fn plan<'a>(ops: &[&'a OpKind], low: usize, room: usize) -> Vec<Sweep<'a>> {
    let above = !0u64 << low;
    let mut pending: Vec<(&OpKind, u64, u64)> = ops.iter().map(|op| { let (all, diagonal) = footprint(op); (*op, all, diagonal) }).collect();
    let mut out = Vec::new();
    while !pending.is_empty() {
        let mut sweep = Sweep { ops: vec![], high: vec![] };
        let mut high = 0u64;
        // Qubits of the gates left behind: with any action, and with a diagonal one.
        let (mut mixed, mut phased) = (0u64, 0u64);
        let mut later = Vec::new();
        let window = pending.len().min(WINDOW);
        let mut seen = 0;
        for &(op, all, diagonal) in &pending[..window] {
            seen += 1;
            let blocked = all & mixed != 0 || (all & !diagonal) & phased != 0;
            let wide = (all & above).count_ones() as usize > room;
            if !blocked && !wide && ((high | all) & above).count_ones() as usize <= room {
                high |= all & above;
                sweep.ops.push(op);
                continue;
            }
            if !blocked && wide && sweep.ops.is_empty() && later.is_empty() {
                sweep.ops.push(op);
                break;
            }
            mixed |= all & !diagonal;
            phased |= diagonal;
            later.push((op, all, diagonal));
        }
        later.extend_from_slice(&pending[seen..]);
        pending = later;
        sweep.high = (low..64).filter(|q| high >> q & 1 == 1).collect();
        out.push(sweep);
    }
    out
}

/// Rewrites the qubits of a gate with `f`.
pub fn remap(op: &OpKind, f: &dyn Fn(u32) -> u32) -> OpKind {
    match op {
        OpKind::Gate { name, m, target, controls } => OpKind::Gate { name, m: *m, target: f(*target), controls: controls.iter().map(|&c| f(c)).collect() },
        OpKind::Gate2 { a, b, m } => OpKind::Gate2 { a: f(*a), b: f(*b), m: m.clone() },
        OpKind::GateK { qubits, m } => OpKind::GateK { qubits: qubits.iter().map(|&q| f(q)).collect(), m: m.clone() },
        OpKind::Swap { a, b, controls } => OpKind::Swap { a: f(*a), b: f(*b), controls: controls.iter().map(|&c| f(c)).collect() },
        other => other.clone(),
    }
}

thread_local! {
    static BUFFER: RefCell<(Vec<f32>, Vec<f32>)> = const { RefCell::new((Vec::new(), Vec::new())) };
}

/// Size of the pieces for [`densities`] (log2), and of the ones its buffer is made of.
const VIEW: usize = 16;
const VIEW_LOW: usize = 9;

/// [`reduced_density`] of every qubit. The low ones are computed piece by piece,
/// each piece in cache, and the high ones several at a time with a buffer, like
/// the gates: the state is read a couple of times and not once per qubit.
pub fn densities(re: &[f32], im: &[f32]) -> Vec<Sum4> {
    let n = re.len().trailing_zeros() as usize;
    let below = n.min(VIEW);
    let add = |mut a: Vec<Sum4>, b: Vec<Sum4>| {
        a.iter_mut().zip(b).for_each(|(x, y)| *x = add4(*x, y));
        a
    };
    let piece = |(r, i): (&[f32], &[f32])| (0..below).map(|k| reduced_density(r, i, k, false)).collect::<Vec<_>>();
    if re.len() <= SEQ_MAX {
        return piece((re, im));
    }
    let mut out = re.par_chunks(1 << below).zip(im.par_chunks(1 << below)).map(piece).reduce(|| vec![[0.0; 4]; below], add);
    for high in (below..n).collect::<Vec<_>>().chunks(VIEW - VIEW_LOW) {
        let (h, len) = (high.len(), 1usize << VIEW_LOW);
        let offsets = offsets(high);
        out.extend((0..re.len() >> (VIEW_LOW + h)).into_par_iter().map(|g| {
            BUFFER.with_borrow_mut(|(br, bi)| {
                br.resize(len << h, 0.0);
                bi.resize(len << h, 0.0);
                let base = insert_zero_bits(g << VIEW_LOW, high);
                for (j, off) in offsets.iter().enumerate() {
                    br[j * len..][..len].copy_from_slice(&re[base | off..][..len]);
                    bi[j * len..][..len].copy_from_slice(&im[base | off..][..len]);
                }
                (0..h).map(|k| reduced_density(br, bi, VIEW_LOW + k, false)).collect::<Vec<_>>()
            })
        }).reduce(|| vec![[0.0; 4]; h], add));
    }
    out
}

/// Every combination of the high qubits, in the order of the buffer.
fn offsets(high: &[usize]) -> Vec<usize> {
    (0..1usize << high.len()).map(|j| high.iter().enumerate().fold(0, |o, (r, &q)| o | (j >> r & 1) << q)).collect()
}

/// Applies the gates of one sweep (more than one) group by group.
fn apply_sweep(re: &mut [f32], im: &mut [f32], sweep: &Sweep, low: usize) {
    let local: Vec<OpKind> = sweep.ops.iter().map(|op| remap(op, &|q| sweep.high.iter().position(|&x| x == q as usize).map_or(q, |r| (low + r) as u32))).collect();
    // High qubits right after the low ones are already in their place: larger pieces.
    let joined = sweep.high.iter().zip(low..).take_while(|(q, next)| *q == next).count();
    let (low, high) = (low + joined, &sweep.high[joined..]);
    let (piece, h) = (1usize << low, high.len());
    if h == 0 {
        // Each group is one piece: no copies.
        return re.par_chunks_mut(piece).zip(im.par_chunks_mut(piece)).for_each(|(r, i)| local.iter().for_each(|op| apply_unitary(r, i, op, false)));
    }
    let offsets = offsets(high);
    let groups = re.len() >> (low + h);
    let (pr, pi) = (DisjointPtr::new(re), DisjointPtr::new(im));
    (0..groups).into_par_iter().for_each(|g| {
        BUFFER.with_borrow_mut(|(br, bi)| {
            br.resize(piece << h, 0.0);
            bi.resize(piece << h, 0.0);
            let base = insert_zero_bits(g << low, high);
            // SAFETY: `base` has zeros in the high qubits of the sweep and in the
            // low ones, and `offsets` only sets those high qubits: the pieces of
            // different groups are disjoint, and all are below `2^n`.
            unsafe {
                for (j, off) in offsets.iter().enumerate() {
                    br[j * piece..][..piece].copy_from_slice(std::slice::from_raw_parts(pr.at(base | off), piece));
                    bi[j * piece..][..piece].copy_from_slice(std::slice::from_raw_parts(pi.at(base | off), piece));
                }
                for op in &local {
                    apply_unitary(br, bi, op, false);
                }
                for (j, off) in offsets.iter().enumerate() {
                    std::slice::from_raw_parts_mut(pr.at(base | off), piece).copy_from_slice(&br[j * piece..][..piece]);
                    std::slice::from_raw_parts_mut(pi.at(base | off), piece).copy_from_slice(&bi[j * piece..][..piece]);
                }
            }
        })
    });
}

/// Applies a batch of unitaries, in as few trips through memory as possible.
/// `tile_bits` is the size of the buffer in amplitudes (log2; 0 = one gate at a time).
///
/// A medium state gives few groups with a big buffer, and there would not be work
/// for all the threads. Measured on an M4 with a random circuit: up to 21 qubits
/// 2^14 is the best size, and at least four groups are needed.
pub fn apply_all(re: &mut [f32], im: &mut [f32], ops: &[&OpKind], tile_bits: usize) {
    let n = re.len().trailing_zeros() as usize;
    let tile_bits = if tile_bits == AUTO && n <= 21 { 14.min(n.saturating_sub(2)) } else { tile_bits };
    if tile_bits <= LOW || n <= tile_bits || ops.len() < 2 {
        ops.iter().for_each(|op| apply_unitary(re, im, op, true));
        return;
    }
    for sweep in plan(ops, LOW, tile_bits - LOW) {
        match &sweep.ops[..] {
            [one] => apply_unitary(re, im, one, true),
            _ => apply_sweep(re, im, &sweep, LOW),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate(m: Mat2, target: u32, controls: &[u32]) -> OpKind {
        OpKind::Gate { name: "g", m, target, controls: controls.to_vec() }
    }

    #[test]
    fn gates_overtake_only_when_it_changes_nothing() {
        let ops = [gate(gate_h(), 20, &[]), gate(gate_x(), 25, &[21]), gate(gate_z(), 20, &[21]), gate(gate_h(), 21, &[]), gate(gate_h(), 20, &[]), gate(gate_h(), 3, &[])];
        let refs: Vec<&OpKind> = ops.iter().collect();
        let order = |s: &Sweep| s.ops.iter().map(|op| ops.iter().position(|o| std::ptr::eq(o, *op)).unwrap()).collect::<Vec<_>>();
        // Two high qubits: 20 and 21. The CNOT towards 25 waits; the `cz` passes it
        // because both are diagonal on 21, but the `h` on 21 does not.
        let sweeps = plan(&refs, 10, 2);
        assert_eq!(order(&sweeps[0]), [0, 2, 4, 5]);
        assert_eq!(sweeps[0].high, [20, 21]);
        assert_eq!(order(&sweeps[1]), [1, 3]);
        // A gate wider than the buffer goes alone, in its place.
        let wide = [gate(gate_h(), 0, &[]), gate(gate_x(), 11, &[12, 13, 14]), gate(gate_h(), 0, &[])];
        let refs: Vec<&OpKind> = wide.iter().collect();
        let sweeps = plan(&refs, 10, 2);
        assert_eq!(sweeps.iter().map(|s| s.ops.len()).collect::<Vec<_>>(), [2, 1]);
    }
}
