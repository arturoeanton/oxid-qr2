//! Lowering: HIR → elementary gates.
//!
//! * `qft` / `iqft` / `aqft` are always expanded to `H` + controlled phases + swaps.
//! * `mod_mul` has **two modes**:
//!   - `Oracle`: stays as a primitive; the hybrid backend runs it as an
//!     exact permutation of statevector indices.
//!   - `Gates`: fully decomposed with the construction of
//!     **Beauregard (2003)**, based on Draper's adder in Fourier
//!     space. No tricks: only `H`, `X`, `CNOT`, (multi-)controlled phases and swaps.
//! * With `arity2`, every multi-controlled gate is reduced to gates on
//!   ≤ 2 qubits (the only thing an MPS can apply locally).
//!
//! ## Draper's adder in one line
//! The QFT takes `|b>` to `Σ_k e^{2πi·b·k/M} |k>`. Multiplying the amplitude of
//! each `|k>` by `e^{2πi·a·k/M}` (only 1-qubit phases, one per bit of `k`!)
//! and transforming back leaves `|b + a mod M>`. Adding a classical constant costs
//! zero extra qubits and no 2-qubit gates.

use crate::elab::MAX_OPS;
use crate::ir::{Op, OpKind, Reg};
use crate::math::*;
use crate::Diag;
use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModMulMode {
    /// `mod_mul` stays as a reversible oracle (hybrid backend).
    Oracle,
    /// `mod_mul` is decomposed into elementary gates (Beauregard).
    Gates,
}

/// Emitter: inherits line / group / classical condition from the source op.
struct Emit<'a> {
    out: &'a mut Vec<Op>,
    src: &'a Op,
}

impl Emit<'_> {
    /// Past the limit nothing else is written: `lower` reports it.
    fn full(&self) -> bool {
        self.out.len() > MAX_OPS
    }
    fn op(&mut self, kind: OpKind) {
        if self.full() {
            return;
        }
        self.out.push(Op { kind, line: self.src.line, group: self.src.group, cond: self.src.cond.clone(), conj: false, noise_on: None });
    }
    fn gate(&mut self, name: &'static str, m: Mat2, target: u32, controls: &[u32]) {
        self.op(OpKind::Gate { name, m, target, controls: controls.to_vec() });
    }
    /// Phase `e^{iθ}` on `|1>` of `target`. Trivial phases are omitted.
    fn phase(&mut self, theta: f64, target: u32, controls: &[u32]) {
        let t = theta.rem_euclid(2.0 * PI);
        if t.abs() < 1e-14 || (t - 2.0 * PI).abs() < 1e-14 {
            return;
        }
        self.gate("phase", gate_phase(theta), target, controls);
    }
}

/// Inverts a sequence of purely unitary low-level ops.
fn invert_low(ops: Vec<Op>) -> Vec<Op> {
    ops.into_iter()
        .rev()
        .map(|mut op| {
            match &mut op.kind {
                OpKind::Gate { m, .. } => *m = mat2_dagger(m),
                OpKind::Gate2 { m, .. } => **m = mat4_dagger(m),
                OpKind::Swap { .. } => {}
                _ => unreachable!("invert_low only receives elementary gates"),
            }
            op
        })
        .collect()
}

/// QFT on `q` (q[0] = least significant bit):
/// `|x> → 2^{-m/2} Σ_k e^{2πi·x·k/2^m} |k>`.
///
/// Textbook circuit: from MSB to LSB, `H` and then controlled phases `π/2^d`
/// for each qubit at distance `d` below. After that, bit `j` of `k` ends up
/// in qubit `m-1-j` (reversed order); the final `swap`s put it in place.
/// With `swaps = false` they are omitted (Draper's adder compensates for the
/// reversed order for free, by choosing which qubit each phase is applied to).
///
/// `cutoff = Some(c)` is the **approximate QFT**: rotations with `d > c` are
/// dropped, since their angle `π/2^d` is negligible compared with the noise.
fn qft_forward(e: &mut Emit, q: &[u32], controls: &[u32], cutoff: Option<u32>, swaps: bool) {
    let m = q.len();
    for i in (0..m).rev() {
        e.gate("h", gate_h(), q[i], controls);
        for j in (0..i).rev() {
            let d = (i - j) as u32;
            if cutoff.is_some_and(|c| d > c) {
                continue;
            }
            let mut c = controls.to_vec();
            c.push(q[j]);
            e.phase(PI / (1u64 << d.min(62)) as f64, q[i], &c);
        }
    }
    if swaps {
        for i in 0..m / 2 {
            e.op(OpKind::Swap { a: q[i], b: q[m - 1 - i], controls: controls.to_vec() });
        }
    }
}

fn qft(e: &mut Emit, q: &[u32], controls: &[u32], cutoff: Option<u32>, swaps: bool, inverse: bool) {
    if !inverse {
        qft_forward(e, q, controls, cutoff, swaps);
    } else {
        let mut tmp = Vec::new();
        qft_forward(&mut Emit { out: &mut tmp, src: e.src }, q, controls, cutoff, swaps);
        e.out.extend(invert_low(tmp));
    }
}

/// `φADD(val)`: adds the constant `val` to register `b`, which is in
/// Fourier space *without swaps* (bit `j` of `k` lives in `b[m-1-j]`).
fn phi_add(e: &mut Emit, b: &[u32], val: u64, controls: &[u32], subtract: bool) {
    let m = b.len();
    let modulus = 1u128 << m;
    for j in 0..m {
        // θ_j = 2π · val · 2^j / 2^m, reduced modulo 2π with exact integer arithmetic.
        let k = ((val as u128) << j) % modulus;
        if k == 0 {
            continue;
        }
        let theta = 2.0 * PI * (k as f64) / (modulus as f64);
        e.phase(if subtract { -theta } else { theta }, b[m - 1 - j], controls);
    }
}

/// Beauregard's modular adder: `b → (b + val) mod N`, with `b` in Fourier space,
/// controlled by `controls`. Requires `b < N` and uses 1 ancilla `flag` that
/// returns to `|0>`.
///
/// Idea: add `val`, subtract `N`; if it went negative (MSB = 1), add `N`
/// back. The MSB is copied to `flag`, and steps 5–7 uncompute it by comparing
/// against `val` (if `b+val mod N >= val` there was no overflow).
fn phi_add_mod(e: &mut Emit, b: &[u32], flag: u32, val: u64, n: u64, controls: &[u32]) {
    let msb = *b.last().unwrap();
    phi_add(e, b, val, controls, false); // 1. b + val
    phi_add(e, b, n, &[], true); //          2. - N
    qft(e, b, &[], None, false, true); //    3. MSB → flag
    e.gate("x", gate_x(), flag, &[msb]);
    qft(e, b, &[], None, false, false);
    phi_add(e, b, n, &[flag], false); //     4. + N if it was negative
    phi_add(e, b, val, controls, true); //   5. - val
    qft(e, b, &[], None, false, true); //    6. uncompute flag
    e.gate("x", gate_x(), msb, &[]);
    e.gate("x", gate_x(), flag, &[msb]);
    e.gate("x", gate_x(), msb, &[]);
    qft(e, b, &[], None, false, false);
    phi_add(e, b, val, controls, false); //  7. + val
}

/// `CMULT(a) mod N`: `|x>|b> → |x>|b + a·x mod N>` (shift-and-add:
/// for each set bit `x_i`, `a·2^i mod N` is added).
fn cmult(e: &mut Emit, x: &[u32], b: &[u32], flag: u32, a: u64, n: u64, controls: &[u32]) {
    qft(e, b, &[], None, false, false);
    for (i, &xi) in x.iter().enumerate() {
        let val = mul_mod(a, pow_mod(2, i as u64, n), n);
        let mut c = controls.to_vec();
        c.push(xi);
        phi_add_mod(e, b, flag, val, n, &c);
    }
    qft(e, b, &[], None, false, true);
}

/// **Precondition: `x < N`.** Shor satisfies it (the register starts at
/// `|1>` and never leaves `[0, N)`). For a superposition that includes states
/// `x >= N` this circuit is NOT the identity on them: it leaves the ancillas
/// dirty. The hybrid backend does leave them fixed (its oracle is an
/// explicit permutation), so there the two backends diverge. Covering that
/// case with gates requires an extra comparator; it was left out on purpose.
///
/// In-place controlled modular multiplication `|x> → |a·x mod N>`:
/// 1. `|x>|0>      → |x>|a·x>`        (CMULT(a))
/// 2. `|x>|a·x>    → |a·x>|x>`        (controlled swap)
/// 3. `|a·x>|x>    → |a·x>|x - a⁻¹·a·x> = |a·x>|0>`   (CMULT(a⁻¹) inverted)
fn mod_mul_gates(e: &mut Emit, x: &[u32], anc: &[u32], a: u64, n: u64, controls: &[u32]) {
    if a == 1 {
        return; // multiplying by 1 is the identity
    }
    let nb = x.len();
    let b = &anc[..nb + 1];
    let flag = anc[nb + 1];
    let a_inv = mod_inv(a, n).expect("gcd(a, N) = 1 was already checked during elaboration");
    cmult(e, x, b, flag, a, n, controls);
    for i in 0..nb {
        e.op(OpKind::Swap { a: x[i], b: b[i], controls: controls.to_vec() });
    }
    let mut tmp = Vec::new();
    cmult(&mut Emit { out: &mut tmp, src: e.src }, x, b, flag, a_inv, n, controls);
    e.out.extend(invert_low(tmp));
}

/// Multi-controlled gate → gates on ≤ 2 qubits (Barenco et al., lemma 7.5):
/// `C^k(U) = C(V)[c_k→t] · C^{k-1}(X)[→c_k] · C(V†)[c_k→t] · C^{k-1}(X)[→c_k] · C^{k-1}(V)[→t]`, with `V² = U`.
/// Exponential in `k`, but exact and without ancillas: perfect for teaching circuits.
fn multi_controlled(e: &mut Emit, name: &'static str, m: &Mat2, target: u32, controls: &[u32]) {
    if controls.len() <= 1 {
        e.gate(name, *m, target, controls);
        return;
    }
    if e.full() {
        return;
    }
    let (rest, last) = controls.split_at(controls.len() - 1);
    let v = mat2_sqrt(m);
    e.gate("u", v, target, last);
    multi_controlled(e, "x", &gate_x(), last[0], rest);
    e.gate("u", mat2_dagger(&v), target, last);
    multi_controlled(e, "x", &gate_x(), last[0], rest);
    multi_controlled(e, "u", &v, target, rest);
}

pub struct LowerOutput {
    pub ops: Vec<Op>,
    /// Ancilla register created by the compiler (if one was needed).
    pub ancilla: Option<Reg>,
}

/// A short program may need more gates than fit in memory.
fn within_limit(out: &[Op], op: &Op) -> Result<(), Diag> {
    if out.len() <= MAX_OPS {
        return Ok(());
    }
    Err(Diag { line: op.line, col: 1, msg: format!("the program exceeds {MAX_OPS} operations once translated to the gates of this backend") })
}

pub fn lower(hir: Vec<Op>, mode: ModMulMode, arity2: bool, n_qubits: u32) -> Result<LowerOutput, Diag> {
    // Ancillas for Beauregard: accumulator register `b` of n+1 qubits + 1 flag.
    // They are shared among all the `mod_mul`s (each one returns them to |0>).
    let anc_size = if mode == ModMulMode::Gates {
        hir.iter()
            .filter_map(|op| match &op.kind {
                OpKind::ModMul { targets, a, .. } if *a != 1 => Some(targets.len() as u32 + 2),
                _ => None,
            })
            .max()
    } else {
        None
    };
    let ancilla = anc_size.map(|size| Reg { name: "anc".into(), start: n_qubits, size, ancilla: true });
    let anc: Vec<u32> = ancilla.iter().flat_map(|r| r.start..r.start + r.size).collect();

    // Pass 1: high-level primitives → gates (possibly multi-controlled).
    let mut pass1 = Vec::with_capacity(hir.len());
    for op in &hir {
        let mut e = Emit { out: &mut pass1, src: op };
        match &op.kind {
            OpKind::Qft { qubits, inverse, cutoff, controls } => qft(&mut e, qubits, controls, *cutoff, true, *inverse),
            OpKind::ModMul { a, n, targets, controls } if mode == ModMulMode::Gates => {
                mod_mul_gates(&mut e, targets, &anc, *a, *n, controls)
            }
            _ => pass1.push(op.clone()),
        }
        within_limit(&pass1, op)?;
    }
    if !arity2 {
        return Ok(LowerOutput { ops: pass1, ancilla });
    }

    // Pass 2 (MPS): everything to ≤ 2 qubits.
    let mut pass2 = Vec::with_capacity(pass1.len());
    for op in &pass1 {
        let start = pass2.len();
        let mut e = Emit { out: &mut pass2, src: op };
        match &op.kind {
            OpKind::Gate { name, m, target, controls } if controls.len() > 1 => {
                multi_controlled(&mut e, name, m, *target, controls)
            }
            OpKind::Swap { a, b, controls } if !controls.is_empty() => {
                // Fredkin: CSWAP(c; a, b) = CX(b→a) · C^{k+1}X(c, a → b) · CX(b→a)
                e.gate("x", gate_x(), *a, &[*b]);
                let mut c = controls.clone();
                c.push(*a);
                multi_controlled(&mut e, "x", &gate_x(), *b, &c);
                e.gate("x", gate_x(), *a, &[*b]);
            }
            OpKind::ModMul { .. } => {
                return Err(Diag { line: op.line, col: 1, msg: "this backend does not support `mod_mul` as an oracle".into() });
            }
            _ => pass2.push(op.clone()),
        }
        within_limit(&pass2, op)?;
        if let [pieces @ .., last] = &mut pass2[start..] {
            if !pieces.is_empty() {
                pieces.iter_mut().for_each(|p| p.noise_on = Some(Vec::new()));
                last.noise_on = Some(op.qubits());
            }
        }
    }
    Ok(LowerOutput { ops: pass2, ancilla })
}

/// Exact number of gates emitted by the `Gates` lowering for a generic
/// controlled `mod_mul` on `n` bits (upper bound: assumes that no
/// phase is trivial). Used to extrapolate the cost of Shor to RSA-2048.
pub fn beauregard_gate_count(n: u64) -> f64 {
    let n = n as f64;
    let m = n + 1.0; // accumulator size
    let qft = m + m * (m - 1.0) / 2.0;
    let add_mod = 5.0 * m + 4.0 * qft + 5.0;
    let cmult = n * add_mod + 2.0 * qft;
    2.0 * cmult + n
}
