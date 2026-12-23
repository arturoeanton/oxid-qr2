//! Resource estimator for a **fault-tolerant** quantum computer.
//!
//! Answers "what machine would it take to run this program for real?".
//! There are two steps, and it is best not to confuse them:
//!
//! 1. **Census** (exact): counts what the program contains, lowered to
//!    elementary gates. The expensive part on an error-corrected machine is
//!    not the Clifford gates (H, S, CNOT: almost free) but the
//!    **T** gates: each one consumes a distilled magic state. That is why
//!    everything is translated to "how many T".
//! 2. **Model** (approximate): from the census and a physical error rate it
//!    estimates the surface code distance, the physical qubits and the
//!    time. It is a textbook model, with explicit assumptions
//!    ([`Assumptions`]); good for orders of magnitude, not for buying
//!    hardware.

use crate::ir::{OpKind, Program};
use crate::isa::zyz;
use crate::math::{mat2_dagger, mat2_mul, Mat2};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

/// What the program contains, counted over elementary gates.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Census {
    /// Logical qubits, including the ancillas added by the compiler.
    pub logical_qubits: usize,
    /// Extra clean ancillas to decompose gates with 3+ controls.
    pub multi_control_ancillas: usize,
    pub clifford_1q: u64,
    pub clifford_2q: u64,
    /// T / T† gates written as such (or equivalent up to Clifford).
    pub t_gates: u64,
    /// Toffolis (includes those that come from decomposing multi-controls).
    pub toffolis: u64,
    /// Arbitrary-angle rotations: they have to be *synthesized* with T gates.
    pub rotations: u64,
    pub measurements: u64,
    pub depth: usize,
    /// The program has run-time `while` / `if`: each body was counted only
    /// once, so the census is that of ONE pass.
    pub dynamic: bool,
}

/// Assumptions of the physical model. The defaults are the usual ones in
/// the literature for superconducting qubits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Assumptions {
    /// Error probability per physical operation.
    pub physical_error_rate: f64,
    /// Total failure probability tolerated for the whole run.
    pub error_budget: f64,
    /// Duration of one surface code cycle, in seconds.
    pub cycle_seconds: f64,
}

impl Default for Assumptions {
    fn default() -> Self {
        Assumptions { physical_error_rate: 1e-3, error_budget: 1e-2, cycle_seconds: 1e-6 }
    }
}

/// Surface code threshold and prefactor of the logical error formula.
const THRESHOLD: f64 = 1e-2;
const PREFACTOR: f64 = 0.1;
/// A Toffoli costs 7 T in the standard decomposition.
const T_PER_TOFFOLI: u64 = 7;
/// Size of a distillation factory, in "tiles" of one logical qubit.
const FACTORY_TILES_1: f64 = 12.0;
const FACTORY_TILES_2: f64 = 150.0;
/// Cycles (in units of `d`) a factory takes to deliver one T state.
const FACTORY_ROUNDS: f64 = 10.0;
/// Routing space between logical qubits, as a fraction of the data qubits.
const ROUTING: f64 = 0.5;

#[derive(Clone, Debug, PartialEq)]
pub struct Estimate {
    pub census: Census,
    pub assumptions: Assumptions,
    /// T gates per synthesized rotation (≈ 3·log2(1/ε), Ross–Selinger).
    pub t_per_rotation: u64,
    /// Total T gates: written + 7 per Toffoli + those from synthesizing rotations.
    pub t_count: u64,
    /// Surface code distance (odd).
    pub code_distance: u32,
    /// Levels of 15-to-1 distillation needed (0 if the program uses no T).
    pub distillation_levels: u32,
    pub physical_qubits_data: f64,
    pub physical_qubits_factory: f64,
    pub physical_qubits: f64,
    pub runtime_seconds: f64,
    /// `false` if the physical error rate is not below the threshold:
    /// no distance is enough and the physical numbers are meaningless.
    pub feasible: bool,
}

// ── Cost of a gate ─────────────────────────────────────────────────────────

/// What a gate costs apart from its Clifford part.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Cost {
    /// Gates equivalent to a T up to Clifford gates.
    t: u64,
    /// Rotations by any other angle.
    rotations: u64,
}

impl Cost {
    /// Rotations (or phases) by each of these angles. A multiple of π/2 is
    /// Clifford, one of π/4 is a T, and any other has to be synthesized.
    fn of(angles: &[f64]) -> Cost {
        let mut cost = Cost::default();
        for a in angles {
            if is_multiple(*a, FRAC_PI_4) {
                cost.t += !is_multiple(*a, FRAC_PI_2) as u64;
            } else {
                cost.rotations += 1;
            }
        }
        cost
    }
}

const EPS: f64 = 1e-9;

fn is_multiple(angle: f64, unit: f64) -> bool {
    let k = angle / unit;
    (k - k.round()).abs() < 1e-7
}

/// Does `U` map Paulis to Paulis? (definition of the Clifford group).
fn is_clifford(m: &Mat2) -> bool {
    let dagger = mat2_dagger(m);
    let pauli = |p: &Mat2| {
        let image = mat2_mul(&mat2_mul(m, p), &dagger);
        [crate::math::gate_x(), crate::math::gate_y(), crate::math::gate_z()].iter().any(|q| {
            [1.0, -1.0].iter().any(|s| (0..2).all(|r| (0..2).all(|c| (image[r][c] - q[r][c].scale(*s)).norm_sqr() < EPS)))
        })
    };
    pauli(&crate::math::gate_x()) && pauli(&crate::math::gate_z())
}

fn is_diagonal(m: &Mat2) -> bool {
    m[0][1].norm_sqr() < EPS && m[1][0].norm_sqr() < EPS
}

/// A gate without controls: its Euler angles, `Rz(β)·Ry(γ)·Rz(δ)`. Rotations
/// about X, Y or Z have a single angle that is not a multiple of π/2.
fn cost_1q(m: &Mat2) -> Cost {
    if is_clifford(m) {
        return Cost::default();
    }
    if is_diagonal(m) {
        return Cost::of(&[m[1][1].arg() - m[0][0].arg()]);
    }
    let (_, beta, gamma, delta) = zyz(m);
    Cost::of(&[beta, gamma, delta])
}

/// A gate with one control, besides its two CNOTs.
fn cost_controlled(m: &Mat2) -> Cost {
    if is_diagonal(m) {
        // Rz(φ) = Rz(φ/2)·X·Rz(-φ/2)·X, and the common phase falls on the control.
        let (a, b) = (m[0][0].arg(), m[1][1].arg());
        return Cost::of(&[(b - a) / 2.0, (b - a) / 2.0, (a + b) / 2.0]);
    }
    // U = e^{iα}·A·X·B·X·C (Barenco et al., 1995), the one `isa` emits.
    let (alpha, beta, gamma, delta) = zyz(m);
    Cost::of(&[beta, gamma / 2.0, gamma / 2.0, (delta + beta) / 2.0, (delta - beta) / 2.0, alpha])
}

impl Census {
    fn add_cost(&mut self, cost: Cost) {
        self.t_gates += cost.t;
        self.rotations += cost.rotations;
    }

    fn add_1q(&mut self, m: &Mat2) {
        let cost = cost_1q(m);
        if cost == Cost::default() {
            self.clifford_1q += 1;
        }
        self.add_cost(cost);
    }

    /// Gate `m` with one control.
    fn add_controlled(&mut self, m: &Mat2) {
        if is_pauli(m) {
            self.clifford_2q += 1; // CNOT, CY, CZ
            return;
        }
        self.clifford_2q += 2;
        self.add_cost(cost_controlled(m));
    }

    /// `k` controls on a 1-qubit gate.
    fn add_gate(&mut self, m: &Mat2, k: usize) {
        match k {
            0 => self.add_1q(m),
            1 => self.add_controlled(m),
            _ => {
                // The k controls are condensed into one ancilla with a ladder of
                // Toffolis (which is then undone), and that ancilla controls the gate.
                // X, Y and Z only differ in Clifford gates on the target.
                if is_pauli(m) {
                    self.toffolis += 2 * k as u64 - 3;
                    self.multi_control_ancillas = self.multi_control_ancillas.max(k - 2);
                } else {
                    self.toffolis += 2 * (k as u64 - 1);
                    self.multi_control_ancillas = self.multi_control_ancillas.max(k - 1);
                    self.add_controlled(m);
                }
            }
        }
    }
}

fn is_pauli(m: &Mat2) -> bool {
    let same = |p: Mat2| (0..2).all(|r| (0..2).all(|c| (m[r][c] - p[r][c]).norm_sqr() < EPS));
    same(crate::math::gate_x()) || same(crate::math::gate_y()) || same(crate::math::gate_z())
}

/// Census of a program **already lowered to gates** (without fusion).
pub fn census(p: &Program) -> Result<Census, String> {
    let mut c = Census { logical_qubits: p.n_qubits, depth: p.stats.depth, ..Census::default() };
    for op in &p.ops {
        match &op.kind {
            OpKind::Gate { m, controls, .. } => c.add_gate(m, controls.len()),
            OpKind::Swap { controls, .. } => {
                // SWAP = 3 CNOTs; controlled (Fredkin) = 2 CNOTs + one Toffoli per level.
                match controls.len() {
                    0 => c.clifford_2q += 3,
                    k => {
                        c.clifford_2q += 2;
                        c.toffolis += 2 * k as u64 - 1;
                        c.multi_control_ancillas = c.multi_control_ancillas.max(k - 1);
                    }
                }
            }
            OpKind::Measure { .. } => c.measurements += 1,
            OpKind::Breakpoint { .. } => {}
            // With run-time control flow there is no telling how many iterations a
            // loop makes: the census counts each body ONCE.
            OpKind::Flow { .. } | OpKind::Assign { .. } => c.dynamic = true,
            OpKind::Gate2 { .. } | OpKind::GateK { .. } | OpKind::Qft { .. } | OpKind::ModMul { .. } => {
                return Err("the census needs the program lowered to elementary gates and without fusion".into());
            }
        }
    }
    Ok(c)
}

/// Applies the surface code model to the census.
pub fn estimate(census: Census, a: Assumptions) -> Estimate {
    // The error budget is split in three: logical errors, faulty T states
    // and rotation synthesis error.
    let share = a.error_budget / 3.0;
    let t_per_rotation = if census.rotations == 0 { 0 } else { (3.0 * (census.rotations as f64 / share).log2()).ceil().max(1.0) as u64 };
    let t_count = census.t_gates + T_PER_TOFFOLI * census.toffolis + t_per_rotation * census.rotations;
    let qubits = (census.logical_qubits + census.multi_control_ancillas) as f64;
    let mut feasible = a.physical_error_rate > 0.0 && a.physical_error_rate < THRESHOLD && a.error_budget > 0.0 && a.error_budget < 1.0;

    // Logical volume: each T occupies all the qubits for ~d cycles. A
    // program without T still takes its depth.
    let steps = (t_count.max(census.depth as u64).max(1)) as f64;
    let ratio = a.physical_error_rate / THRESHOLD;
    let mut d = 3u32;
    let fails = |d: u32| qubits * steps * d as f64 * PREFACTOR * ratio.powf((d as f64 + 1.0) / 2.0) > share;
    while feasible && d < 201 && fails(d) {
        d += 2;
    }
    // So close to the threshold that no reasonable code is enough.
    feasible &= !fails(d);
    let tile = 2.0 * (d as f64).powi(2);

    // 15-to-1 distillation: error p comes out as 35·p³. Levels are stacked until
    // all the T states together fail less than their share of the budget.
    let (mut levels, mut t_error) = (0u32, a.physical_error_rate);
    while feasible && t_count > 0 && t_count as f64 * t_error > share && levels < 3 {
        t_error = 35.0 * t_error.powi(3);
        levels += 1;
    }
    feasible &= t_count == 0 || t_count as f64 * t_error <= share;
    let factory_tiles = match (t_count, levels) {
        (0, _) => 0.0,
        (_, 0 | 1) => FACTORY_TILES_1,
        _ => FACTORY_TILES_2,
    };

    let physical_qubits_data = qubits * (1.0 + ROUTING) * tile;
    let physical_qubits_factory = factory_tiles * tile;
    // With a single factory the T states come out one at a time: that sets the pace.
    let cycles = if t_count > 0 { t_count as f64 * FACTORY_ROUNDS * d as f64 } else { census.depth.max(1) as f64 * d as f64 };
    Estimate {
        census,
        assumptions: a,
        t_per_rotation,
        t_count,
        code_distance: d,
        distillation_levels: if t_count > 0 { levels.max(1) } else { 0 },
        physical_qubits_data,
        physical_qubits_factory,
        physical_qubits: physical_qubits_data + physical_qubits_factory,
        runtime_seconds: cycles * a.cycle_seconds,
        feasible,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::*;

    #[test]
    fn counts_the_known_gates() {
        use std::f64::consts::PI;
        let (free, t, one) = (Cost::default(), Cost { t: 1, rotations: 0 }, Cost { t: 0, rotations: 1 });
        for m in [gate_h(), gate_x(), gate_y(), gate_z(), gate_phase(FRAC_PI_2), gate_sx(), gate_rx(PI), mat2_identity()] {
            assert_eq!(cost_1q(&m), free);
        }
        for m in [gate_phase(FRAC_PI_4), gate_phase(-FRAC_PI_4), gate_rz(FRAC_PI_4), gate_rx(FRAC_PI_4), gate_ry(3.0 * FRAC_PI_4), gate_u(FRAC_PI_2, 0.0, FRAC_PI_4)] {
            assert_eq!(cost_1q(&m), t);
        }
        // `U(θ, 0, π)` is a reflection (a rotation times Z): it has trace 0 but it is not a T.
        for m in [gate_phase(0.3), gate_rx(1.0), gate_ry(0.123), gate_rz(2.0), gate_u(0.3, 0.0, PI)] {
            assert_eq!(cost_1q(&m), one);
        }
        assert_eq!(cost_1q(&gate_u(0.3, 0.5, 0.9)), Cost { t: 0, rotations: 3 });
        // With one control: CH takes 2 T, CS takes 3, and a general gate six rotations.
        assert_eq!(cost_controlled(&gate_h()), Cost { t: 2, rotations: 0 });
        assert_eq!(cost_controlled(&gate_phase(FRAC_PI_2)), Cost { t: 3, rotations: 0 });
        assert_eq!(cost_controlled(&gate_phase(0.3)), Cost { t: 0, rotations: 3 });
        for m in [gate_rx(0.3), gate_ry(0.3), gate_rz(0.3)] {
            assert_eq!(cost_controlled(&m), Cost { t: 0, rotations: 2 });
        }
        let phase = C64::from_polar(1.0, 0.7);
        let general = gate_u(0.3, 0.5, 0.9).map(|row| row.map(|x| x * phase));
        assert_eq!(cost_controlled(&general), Cost { t: 0, rotations: 6 });
    }

    /// X, Y and Z with the same controls only differ in Clifford gates.
    #[test]
    fn controlled_paulis_cost_the_same() {
        for k in 2..6 {
            let count = |m: &Mat2| {
                let mut c = Census::default();
                c.add_gate(m, k);
                (c.toffolis, c.multi_control_ancillas, c.t_gates, c.rotations)
            };
            let x = count(&gate_x());
            assert_eq!(x, (2 * k as u64 - 3, k - 2, 0, 0));
            assert_eq!((count(&gate_y()), count(&gate_z())), (x, x));
        }
    }

    #[test]
    fn a_clifford_program_needs_no_factories() {
        let c = Census { logical_qubits: 5, clifford_1q: 10, clifford_2q: 4, depth: 6, ..Census::default() };
        let e = estimate(c, Assumptions::default());
        assert_eq!((e.t_count, e.distillation_levels, e.physical_qubits_factory), (0, 0, 0.0));
        assert!(e.feasible && e.code_distance >= 3 && e.code_distance % 2 == 1);
    }

    #[test]
    fn more_work_or_worse_hardware_needs_more_distance() {
        let c = |t| Census { logical_qubits: 100, t_gates: t, depth: 10, ..Census::default() };
        let small = estimate(c(1_000), Assumptions::default());
        let big = estimate(c(1_000_000_000), Assumptions::default());
        assert!(big.code_distance > small.code_distance && big.physical_qubits > small.physical_qubits && big.runtime_seconds > small.runtime_seconds);
        assert!(big.distillation_levels >= small.distillation_levels);
        let noisy = estimate(c(1_000), Assumptions { physical_error_rate: 5e-3, ..Assumptions::default() });
        assert!(noisy.code_distance > small.code_distance);
        // Above the threshold no code is enough.
        assert!(!estimate(c(1_000), Assumptions { physical_error_rate: 2e-2, ..Assumptions::default() }).feasible);
    }
}
