//! Pauli frames: millions of shots of a noisy Clifford circuit.
//!
//! ## The idea
//! With Pauli noise (X, Y, Z errors drawn at random), two runs of the same
//! Clifford circuit differ by a **Pauli**: the one obtained by pushing their
//! errors through to the end. If `|ψ_ref>` is a reference run, run `k` is
//! `F_k |ψ_ref>`, and `F_k` (the *frame*) needs only two bits per qubit, with
//! no sign. Each Clifford gate transforms it with XORs:
//!
//! ```text
//!   H(a):      x_a ↔ z_a
//!   S(a):      z_a ^= x_a
//!   CNOT(a,b): x_b ^= x_a ;  z_a ^= z_b
//! ```
//!
//! Measuring `Z_q` gives the reference outcome, flipped if the frame has an
//! X (or Y) on `q`. Since there are only bits, 64 runs are stored in each
//! 64-bit word and each gate costs one XOR per word: the tableau simulation
//! is done ONCE and the runs are almost free.
//!
//! ## Random measurements
//! If a measurement outcome is random, the reference picked one result and
//! all the runs would inherit it. The trick (Stim's, Gidney 2021): at the
//! start, and after each measurement, a random `Z` on the qubit is added to
//! each frame. It does not change the state (`Z|0> = |0>`, and after a
//! measurement the qubit is in `|0>` or `|1>`), but when a later measurement
//! is random, that `Z`, pushed up to that point, flips it with probability ½,
//! with the correct correlations between measurements.
//!
//! ## Which programs qualify
//! Clifford gates, measurements (`measure_reset` too) and Pauli gates
//! conditioned on measured bits (`if (c == 1) x q;`): these are applied only
//! to the runs where the condition holds, by comparison with what the
//! reference did. A `while`, a `switch` or a run-time assignment makes each
//! run follow its own path: in that case we fall back to the trajectories of
//! [`crate::shots`].

use crate::clifford::CliffordTableauBackend;
use crate::machine::NoiseModel;
use crate::pauli::{clifford_gates, single_pauli, CliffGate};
use crate::rng::Rng64;
use crate::shots::ShotsReport;
use crate::StateBackend;
use qr2_lang::{Cond, OpKind, Program};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// A program operation, already resolved by the reference run.
enum Step {
    Gate {
        gates: Vec<CliffGate>,
        /// Qubits that can receive an error, and the probability for each one.
        qubits: Vec<u32>,
        p: f64,
        /// Only for conditioned gates (which are always a Pauli): the condition,
        /// the Pauli, and whether the reference applied it.
        cond: Option<(Cond, (u32, bool, bool), bool)>,
    },
    Measure {
        q: u32,
        c: u32,
        reset: bool,
        /// What the reference measured.
        reference: bool,
    },
}

/// Runs the program `shots` times with Pauli frames. `None` if the program
/// is not Clifford or makes run-time decisions. With `stop` set it ends early,
/// with only part of the runs.
pub fn run_frames(program: &Program, noise: Option<NoiseModel>, seed: u64, shots: u64, max_threads: usize, stop: &AtomicBool) -> Option<ShotsReport> {
    let steps = plan(program, noise, seed)?;
    let n = program.n_qubits;
    let readout = noise.map_or(0.0, |m| m.readout);
    // Each chunk stores two bits per qubit and per run: make it fit in cache.
    let words = ((1usize << 16) / n.max(1)).clamp(1, 256);
    let per_chunk = 64 * words as u64;
    let chunks = shots.div_ceil(per_chunk) as usize;
    let cores = std::thread::available_parallelism().map(|c| c.get()).unwrap_or(1);
    let threads = (if max_threads == 0 { cores } else { max_threads.min(cores) }).min(chunks).max(1);
    let next = AtomicUsize::new(0);
    let work = || {
        let (mut counts, mut events) = (HashMap::<u64, u64>::new(), 0u64);
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= chunks || stop.load(Ordering::Relaxed) {
                break;
            }
            let count = per_chunk.min(shots - i as u64 * per_chunk) as usize;
            // The seed depends on the chunk, not on the thread: the result does not change with the thread count.
            let mut rng = Rng64::new(seed ^ (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
            events += run_chunk(&steps, n, program.n_clbits, count, readout, &mut rng, &mut counts);
        }
        (counts, events)
    };
    let parts: Vec<(HashMap<u64, u64>, u64)> = if threads == 1 {
        vec![work()]
    } else {
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
            handles.into_iter().map(|h| h.join().expect("a Pauli-frame thread panicked")).collect()
        })
    };
    let (mut counts, mut noise_events) = (BTreeMap::new(), 0);
    for (part, events) in parts {
        noise_events += events;
        for (k, v) in part {
            *counts.entry(k).or_default() += v;
        }
    }
    Some(ShotsReport { counts, strategy: "frames", threads, noise_events, fidelity: 1.0 })
}

/// The reference run, without noise, on the tableau.
fn plan(program: &Program, noise: Option<NoiseModel>, seed: u64) -> Option<Vec<Step>> {
    if program.n_clbits > 64 {
        return None;
    }
    let mut t = CliffordTableauBackend::new(program.n_qubits).ok()?;
    let mut rng = Rng64::new(seed ^ 0xF4A3_E5F4_A3E5_0001);
    let mut clbits = 0u64;
    let mut steps = Vec::with_capacity(program.ops.len());
    for op in &program.ops {
        match &op.kind {
            OpKind::Breakpoint { .. } => {}
            OpKind::Flow { .. } | OpKind::Assign { .. } => return None,
            &OpKind::Measure { q, c, reset } => {
                if op.cond.is_some() {
                    return None;
                }
                let p1 = t.prob_one(q as usize);
                let outcome = if p1 == 0.5 { (rng.next_u64() & 1) as u8 } else { (p1 > 0.5) as u8 };
                t.collapse(q as usize, outcome);
                if reset && outcome == 1 {
                    t.apply(&OpKind::Gate { name: "x", m: qr2_lang::math::gate_x(), target: q, controls: vec![] }).ok()?;
                }
                clbits = (clbits & !(1u64 << c)) | (outcome as u64) << c;
                steps.push(Step::Measure { q, c, reset, reference: outcome == 1 });
            }
            unitary => {
                let gates = clifford_gates(unitary)?;
                let cond = match &op.cond {
                    None => None,
                    // Conditioned: only a Pauli, which in the frame is one XOR per run.
                    Some(c) => Some((c.clone(), single_pauli(unitary)?, holds(c, clbits))),
                };
                if cond.as_ref().is_none_or(|&(_, _, ran)| ran) {
                    gates.iter().for_each(|&g| t.apply_clifford(g));
                }
                let qubits = op.noise_qubits();
                let p = noise.map_or(0.0, |m| if qubits.len() == 1 { m.p1 } else { m.p2 });
                steps.push(Step::Gate { gates, qubits, p, cond });
            }
        }
    }
    Some(steps)
}

/// The same rule as the machine: the bits of `c`, read LSB first, equal `c.value`.
fn holds(c: &Cond, clbits: u64) -> bool {
    c.bits.iter().enumerate().fold(0u64, |v, (i, &b)| v | ((clbits >> b) & 1) << i) == c.value
}

/// Same for 64 runs at once: bit `s` is set if the condition holds in run `s`.
fn holds_mask(c: &Cond, rec: &[u64], w: usize, k: usize) -> u64 {
    if c.value.checked_shr(c.bits.len() as u32).unwrap_or(0) != 0 {
        return 0;
    }
    c.bits.iter().enumerate().fold(!0u64, |m, (i, &b)| {
        let r = rec[b as usize * w + k];
        m & if (c.value >> i) & 1 == 1 { r } else { !r }
    })
}

/// Calls `f(i)` for each `i < len` that is hit with probability `p`, jumping
/// straight to the next one with a geometric distribution: for small `p` this
/// costs one draw per error, not one per run.
fn for_each_hit(p: f64, len: usize, rng: &mut Rng64, mut f: impl FnMut(usize, &mut Rng64)) {
    if p <= 0.0 || len == 0 {
        return;
    }
    if p >= 1.0 {
        (0..len).for_each(|i| f(i, rng));
        return;
    }
    let log_q = (-p).ln_1p();   // not `(1.0 - p).ln()`: that is 0 for a tiny `p`
    let mut i = 0usize;
    loop {
        let skip = ((1.0 - rng.next_f64()).ln() / log_q).floor();
        if skip >= (len - i) as f64 {
            return;
        }
        i += skip as usize;
        f(i, rng);
        i += 1;
        if i >= len {
            return;
        }
    }
}

/// Simulates `count` runs (64 per word) and adds them to `counts`.
/// Returns how many errors were injected.
fn run_chunk(steps: &[Step], n: usize, n_clbits: usize, count: usize, readout: f64, rng: &mut Rng64, counts: &mut HashMap<u64, u64>) -> u64 {
    let w = count.div_ceil(64);
    let mut x = vec![0u64; n * w];
    // A random Z on each qubit: it does not change |0…0>, and it randomizes the measurements whose outcome is random.
    let mut z: Vec<u64> = (0..n * w).map(|_| rng.next_u64()).collect();
    let mut rec = vec![0u64; n_clbits * w];
    let mut events = 0u64;
    let mut mask = vec![!0u64; w];
    for step in steps {
        match step {
            Step::Gate { gates, qubits, p, cond } => {
                match cond {
                    None => {
                        for &g in gates {
                            conjugate(&mut x, &mut z, w, g);
                        }
                        mask.fill(!0);
                    }
                    Some((c, (q, px, pz), ran)) => {
                        let base = *q as usize * w;
                        for k in 0..w {
                            mask[k] = holds_mask(c, &rec, w, k);
                            // Differs from the reference where one run applied it and the other did not.
                            let flip = if *ran { !mask[k] } else { mask[k] };
                            if *px {
                                x[base + k] ^= flip;
                            }
                            if *pz {
                                z[base + k] ^= flip;
                            }
                        }
                    }
                }
                // Depolarizing: a random X, Y or Z on each qubit, only where the gate ran.
                for &q in qubits {
                    let base = q as usize * w;
                    for_each_hit(*p, count, rng, |s, rng| {
                        let bit = 1u64 << (s % 64);
                        if mask[s / 64] & bit == 0 {
                            return;
                        }
                        match rng.next_u64() % 3 {
                            0 => x[base + s / 64] ^= bit,
                            1 => {
                                x[base + s / 64] ^= bit;
                                z[base + s / 64] ^= bit;
                            }
                            _ => z[base + s / 64] ^= bit,
                        }
                        events += 1;
                    });
                }
            }
            &Step::Measure { q, c, reset, reference } => {
                let (base, out) = (q as usize * w, c as usize * w);
                let reference = if reference { !0u64 } else { 0 };
                for k in 0..w {
                    rec[out + k] = x[base + k] ^ reference;
                    if reset {
                        x[base + k] = 0;
                    }
                    // After measuring, the qubit is in |0> or |1>: another random Z does not change it.
                    z[base + k] = rng.next_u64();
                }
                // Readout error: the state collapsed correctly, but the opposite bit is recorded.
                for_each_hit(readout, count, rng, |s, _| {
                    rec[out + s / 64] ^= 1u64 << (s % 64);
                    events += 1;
                });
            }
        }
    }
    for s in 0..count {
        let (k, bit) = (s / 64, s % 64);
        let bits = (0..n_clbits).fold(0u64, |acc, c| acc | ((rec[c * w + k] >> bit) & 1) << c);
        *counts.entry(bits).or_default() += 1;
    }
    events
}

/// Conjugates the frames of all the runs by a Clifford gate (without signs).
fn conjugate(x: &mut [u64], z: &mut [u64], w: usize, g: CliffGate) {
    match g {
        CliffGate::H(a) => {
            let a = a as usize * w;
            x[a..a + w].swap_with_slice(&mut z[a..a + w]);
        }
        CliffGate::S(a) => {
            let a = a as usize * w;
            for k in 0..w {
                z[a + k] ^= x[a + k];
            }
        }
        CliffGate::Cx(a, b) => {
            let (a, b) = (a as usize * w, b as usize * w);
            for k in 0..w {
                x[b + k] ^= x[a + k];
                z[a + k] ^= z[b + k];
            }
        }
    }
}
