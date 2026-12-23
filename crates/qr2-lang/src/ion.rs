//! Translator to the **native gates of IonQ's trapped-ion computers**.
//!
//! Every ion can interact with every other one, so there is no placement and
//! there are no swaps to add: an explicit `swap` only renames qubits. What is
//! left is to write each gate with what the lasers do, with phases in *turns*
//! (1 turn = 2π), as IonQ documents them:
//!
//! | Gate | Matrix |
//! |------|--------|
//! | `gpi(φ)` | `X` turned by `φ` around Z |
//! | `gpi2(φ)` | `Rx(π/2)` turned by `φ` around Z |
//! | `zz(θ)` | `exp(-iπθ Z⊗Z)` (Forte) |
//! | `ms(φ0, φ1, θ)` | `exp(-iπθ A⊗B)`, each axis on the equator at `φ` (Aria) |
//!
//! There is no Z rotation: it is *virtual*, it moves into the phase of the
//! pulses that follow (and does not matter right before a measurement).
//!
//! Any controlled one-qubit gate is a rotation around some axis of its target,
//! so it costs exactly ONE two-qubit gate, with a partial angle if needed.
//!
//! ## Two ways out
//! [`IonCircuit::gates`] is what goes in IonQ's native circuit, which can only
//! measure at the end. A program that measures and goes on is written with
//! [`IonCircuit::qasm3`], in the standard gates that IonQ reads there.
//! [`IonCircuit::native_program`] is the same native circuit as a [`Program`],
//! to simulate exactly what is sent.

use crate::isa::{zyz, PULSE};
use crate::watch::{Stage, Watch};
use crate::math::*;
use crate::{Op, OpKind, Program};
use std::f64::consts::{FRAC_PI_2, PI};
use std::fmt::Write;

const TURN: f64 = 2.0 * PI;

/// The two-qubit gate of each generation of machines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entangler {
    /// Forte.
    Zz,
    /// Aria (Mølmer-Sørensen).
    Ms,
}

/// One step on the machine. Phases and angles in turns.
#[derive(Clone, Debug, PartialEq)]
pub enum Native {
    Gpi { q: u32, phase: f64 },
    Gpi2 { q: u32, phase: f64 },
    Zz { a: u32, b: u32, angle: f64 },
    Ms { a: u32, b: u32, phases: [f64; 2], angle: f64 },
    /// `reset`: the qubit goes back to |0> after the readout.
    Measure { q: u32, c: u32, reset: bool },
}

/// Before choosing native gates: one-qubit matrices and `exp(-iπθ ZZ)`.
#[derive(Clone, Debug)]
enum Step {
    One(u32, Mat2),
    Zz(u32, u32, f64),
    Measure { q: u32, c: u32, reset: bool },
}

/// A program written for an ion trap.
#[derive(Clone, Debug)]
pub struct IonCircuit {
    pub n_qubits: usize,
    pub entangler: Entangler,
    pub gates: Vec<Native>,
    steps: Vec<Step>,
    /// `(ion, classical bit)` of each measurement, in order.
    pub measured: Vec<(u32, u32)>,
    /// A qubit is reset, or something happens to it after it was measured.
    pub mid_measurements: bool,
    pub two_qubit_gates: usize,
    pub one_qubit_gates: usize,
    /// Layers of two-qubit gates.
    pub two_qubit_depth: usize,
}

/// To `(-0.5, 0.5]` turns.
fn wrap(turns: f64) -> f64 {
    let t = turns.rem_euclid(1.0);
    if t > 0.5 { t - 1.0 } else { t }
}

fn is_diagonal(m: &Mat2) -> bool {
    m[0][1].abs() < 1e-9 && m[1][0].abs() < 1e-9
}

/// `u = V · diag(e^{iλ0}, e^{iλ1}) · V†`, for a unitary `u`.
pub(crate) fn diagonalize(u: &Mat2) -> (Mat2, f64, f64) {
    if is_diagonal(u) {
        return (mat2_identity(), u[0][0].arg(), u[1][1].arg());
    }
    let half = (u[0][0] + u[1][1]).scale(0.5);
    let det = u[0][0] * u[1][1] - u[0][1] * u[1][0];
    let root = (half * half - det).sqrt();
    let (l0, l1) = (half + root, half - root);
    // An eigenvector of l0, from the row that gives the longer one.
    let (a, b) = ([u[0][1], l0 - u[0][0]], [l0 - u[1][1], u[1][0]]);
    let norm = |v: &[C64; 2]| v[0].norm_sqr() + v[1].norm_sqr();
    let v = if norm(&a) > norm(&b) { a } else { b };
    let k = 1.0 / norm(&v).sqrt();
    let (x, y) = (v[0].scale(k), v[1].scale(k));
    ([[x, C64::ZERO - y.conj()], [y, x.conj()]], l0.arg(), l1.arg())
}

/// Translates a program compiled WITHOUT fusion and with `arity2`.
pub fn to_ions(program: &Program, entangler: Entangler) -> Result<IonCircuit, String> {
    to_ions_watched(program, entangler, &Watch::default())
}

/// Like [`to_ions`], followed and stopped through `watch`.
pub fn to_ions_watched(program: &Program, entangler: Entangler, watch: &Watch) -> Result<IonCircuit, String> {
    // Three passes over the program: written, simplified and in native pulses.
    watch.begin(Stage::Writing, 1, 3 * program.ops.len() as u64);
    let n = program.n_qubits;
    let mut ion: Vec<u32> = (0..n as u32).collect();
    let mut steps = Vec::new();
    let mut measured = Vec::new();
    let mut read = vec![false; n];
    let mut mid_measurements = false;
    for (k, op) in program.ops.iter().enumerate() {
        if k % PULSE == PULSE - 1 {
            watch.advance(PULSE as u64)?;
        }
        if op.cond.is_some() || op.is_classical() {
            return Err(format!("Line {}: IonQ runs no program that decides while it runs (`if`, `while` or `int` variables on measured bits), on any device or simulator. Use a controlled gate instead, `cnot q[0], q[1];` for `if (c[0] == 1) x q[1];`, and measure at the end. Loops with a fixed count (`for`) are fine.", op.line));
        }
        if op.is_unitary() && !matches!(&op.kind, OpKind::Swap { controls, .. } if controls.is_empty()) {
            mid_measurements |= op.qubits().iter().any(|q| read[ion[*q as usize] as usize]);
        }
        match &op.kind {
            OpKind::Breakpoint { .. } => {}
            OpKind::Gate { m, target, controls, .. } => match controls.as_slice() {
                [] => steps.push(Step::One(ion[*target as usize], *m)),
                [c] => {
                    let (c, t) = (ion[*c as usize], ion[*target as usize]);
                    // In the basis where it is diagonal, U adds a phase that depends on
                    // both qubits (one ZZ) and one that depends on each of them.
                    let (v, l0, l1) = diagonalize(m);
                    let d = l1 - l0;
                    steps.push(Step::One(t, mat2_dagger(&v)));
                    steps.push(Step::Zz(c, t, -d / (4.0 * PI)));
                    steps.push(Step::One(t, mat2_mul(&v, &gate_rz(d / 2.0))));
                    steps.push(Step::One(c, gate_phase((l0 + l1) / 2.0)));
                }
                _ => return Err(format!("Line {}: internal error, a gate with {} controls reached the hardware translator.", op.line, controls.len())),
            },
            OpKind::Swap { a, b, controls } if controls.is_empty() => ion.swap(*a as usize, *b as usize),
            OpKind::Measure { q, c, reset } => {
                let q = ion[*q as usize];
                mid_measurements |= *reset;
                read[q as usize] = true;
                measured.push((q, *c));
                steps.push(Step::Measure { q, c: *c, reset: *reset });
            }
            _ => return Err(format!("Line {}: this operation cannot be translated to hardware gates.", op.line)),
        }
    }
    if measured.is_empty() {
        return Err("The program measures nothing. Add a `measure` so the device has something to return, for example `measure q -> c;`.".into());
    }
    let mut bits: Vec<u32> = measured.iter().map(|m| m.1).collect();
    bits.sort_unstable();
    if bits.windows(2).any(|w| w[0] == w[1]) {
        return Err("Two measurements write the same classical bit, and IonQ keeps only one result per bit. Give each measurement its own bit: `measure q[0] -> c[0]; measure q[1] -> c[1];`.".into());
    }
    let steps = simplify(steps, n);
    watch.advance(program.ops.len() as u64)?;
    let gates = emit(&steps, n, entangler);
    watch.advance(program.ops.len() as u64)?;
    let mut layer = vec![0usize; n];
    let mut two_qubit_gates = 0;
    for g in &gates {
        if let Native::Zz { a, b, .. } | Native::Ms { a, b, .. } = g {
            let depth = layer[*a as usize].max(layer[*b as usize]) + 1;
            layer[*a as usize] = depth;
            layer[*b as usize] = depth;
            two_qubit_gates += 1;
        }
    }
    let one_qubit_gates = gates.iter().filter(|g| matches!(g, Native::Gpi { .. } | Native::Gpi2 { .. })).count();
    Ok(IonCircuit { n_qubits: n, entangler, gates, steps, measured, mid_measurements, two_qubit_gates, one_qubit_gates, two_qubit_depth: layer.into_iter().max().unwrap_or(0) })
}

/// Joins the `zz` on the same pair that have only diagonal gates between them,
/// and leaves every angle in `(0, 0.25]` turns (the range of the hardware).
fn simplify(steps: Vec<Step>, n: usize) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::new();
    // The last `zz` of each qubit, if since then it only received diagonal gates.
    let mut last: Vec<Option<usize>> = vec![None; n];
    let mut since: Vec<Mat2> = vec![mat2_identity(); n];
    for step in steps {
        match &step {
            Step::One(q, m) => since[*q as usize] = mat2_mul(m, &since[*q as usize]),
            Step::Measure { q, .. } => last[*q as usize] = None,
            Step::Zz(a, b, angle) => {
                let (i, j) = (*a as usize, *b as usize);
                if let (Some(k), true) = (last[i].filter(|_| last[i] == last[j]), is_diagonal(&since[i]) && is_diagonal(&since[j])) {
                    if let Step::Zz(_, _, before) = &mut out[k] {
                        *before += angle;
                        continue;
                    }
                }
                last[i] = Some(out.len());
                last[j] = last[i];
                since[i] = mat2_identity();
                since[j] = mat2_identity();
            }
        }
        out.push(step);
    }
    let mut ranged = Vec::with_capacity(out.len());
    for step in out {
        let Step::Zz(a, b, angle) = step else {
            ranged.push(step);
            continue;
        };
        // Half a turn is Z on each qubit: exp(-iπ/2 ZZ) = -i ZZ.
        let halves = (angle * 2.0).round();
        let mut rest = angle - halves / 2.0;
        if halves.rem_euclid(2.0) == 1.0 {
            ranged.extend([Step::One(a, gate_z()), Step::One(b, gate_z())]);
        }
        if (rest + 0.25).abs() < 1e-9 {
            // -1/4 = 1/4 - 1/2.
            ranged.extend([Step::One(a, gate_z()), Step::One(b, gate_z())]);
            rest = 0.25;
        }
        if rest.abs() < 1e-10 {
            continue;
        }
        if rest < 0.0 {
            // X on one side changes the sign.
            ranged.extend([Step::One(a, gate_x()), Step::Zz(a, b, -rest), Step::One(a, gate_x())]);
        } else {
            ranged.push(Step::Zz(a, b, rest));
        }
    }
    ranged
}

/// Writes the pulses of `u` and returns the Z rotation left over (radians).
fn pulses(u: &Mat2, q: u32, out: &mut Vec<Native>) -> f64 {
    let (_, beta, gamma, delta) = zyz(u);
    const EPS: f64 = 1e-9;
    if gamma.abs() < EPS {
        return beta + delta;
    }
    if (gamma - PI).abs() < EPS {
        out.push(Native::Gpi { q, phase: wrap((FRAC_PI_2 - delta) / TURN) });
        return beta + delta;
    }
    if (gamma - FRAC_PI_2).abs() < EPS {
        out.push(Native::Gpi2 { q, phase: wrap((FRAC_PI_2 - delta) / TURN) });
        return beta + delta;
    }
    // Rz(β)·Ry(γ)·Rz(δ) = Rz(β+π)·√X·Rz(γ+π)·√X·Rz(δ), with every Rz moved to the end.
    out.push(Native::Gpi2 { q, phase: wrap(-delta / TURN) });
    out.push(Native::Gpi2 { q, phase: wrap(-(gamma + PI + delta) / TURN) });
    beta + gamma + delta
}

fn emit(steps: &[Step], n: usize, entangler: Entangler) -> Vec<Native> {
    let mut out = Vec::new();
    let mut pending = vec![mat2_identity(); n];
    for step in steps {
        match step {
            Step::One(q, m) => pending[*q as usize] = mat2_mul(m, &pending[*q as usize]),
            Step::Zz(a, b, angle) => {
                let mut phases = [0.0; 2];
                for (k, q) in [a, b].into_iter().enumerate() {
                    let p = &mut pending[*q as usize];
                    if entangler == Entangler::Ms {
                        // Z⊗Z = (H⊗H)·X⊗X·(H⊗H)
                        *p = mat2_mul(&gate_h(), p);
                    }
                    let left = pulses(p, *q, &mut out);
                    // A Z rotation crosses `zz` untouched, and turns the axis of `ms`.
                    *p = gate_rz(left);
                    if entangler == Entangler::Ms {
                        phases[k] = wrap(-left / TURN);
                        *p = mat2_mul(&gate_h(), p);
                    }
                }
                out.push(match entangler {
                    Entangler::Zz => Native::Zz { a: *a, b: *b, angle: *angle },
                    Entangler::Ms => Native::Ms { a: *a, b: *b, phases, angle: *angle },
                });
            }
            Step::Measure { q, c, reset } => {
                let left = pulses(&pending[*q as usize], *q, &mut out);
                // After a reset the phase means nothing.
                pending[*q as usize] = if *reset { mat2_identity() } else { gate_rz(left) };
                out.push(Native::Measure { q: *q, c: *c, reset: *reset });
            }
        }
    }
    out
}

fn gpi(phase: f64) -> Mat2 {
    [[C64::ZERO, C64::from_polar(1.0, -TURN * phase)], [C64::from_polar(1.0, TURN * phase), C64::ZERO]]
}

fn gpi2(phase: f64) -> Mat2 {
    let k = std::f64::consts::FRAC_1_SQRT_2;
    let off = |sign: f64| C64::from_polar(k, sign * TURN * phase - FRAC_PI_2);
    [[C64::new(k, 0.0), off(-1.0)], [off(1.0), C64::new(k, 0.0)]]
}

impl IonCircuit {
    /// OpenQASM 3 within the subset IonQ accepts, for programs that measure and
    /// go on. Bit `k` of the register `c` is measurement number `k`
    /// (see [`IonCircuit::measured`]).
    pub fn qasm3(&self) -> String {
        let mut text = format!("OPENQASM 3.0;\nqubit[{}] q;\nbit[{}] c;\n", self.n_qubits, self.measured.len());
        let mut pending = vec![mat2_identity(); self.n_qubits];
        let flush = |q: u32, pending: &mut Vec<Mat2>, text: &mut String| {
            let (_, beta, gamma, delta) = zyz(&std::mem::replace(&mut pending[q as usize], mat2_identity()));
            let mut turn = |gate: &str, angle: f64| {
                let angle = wrap(angle / TURN) * TURN;
                if angle.abs() > 1e-10 {
                    let _ = writeln!(text, "{gate}({angle:.12}) q[{q}];");
                }
            };
            if gamma.abs() < 1e-10 {
                turn("rz", beta + delta);
            } else {
                turn("rz", delta);
                turn("ry", gamma);
                turn("rz", beta);
            }
        };
        let mut bit = 0;
        for step in &self.steps {
            match step {
                Step::One(q, m) => pending[*q as usize] = mat2_mul(m, &pending[*q as usize]),
                Step::Zz(a, b, angle) => {
                    flush(*a, &mut pending, &mut text);
                    flush(*b, &mut pending, &mut text);
                    if (angle - 0.25).abs() < 1e-10 {
                        // zz(1/4) = cz · (S⊗S), up to a global phase.
                        let _ = writeln!(text, "cz q[{a}], q[{b}];");
                        pending[*a as usize] = gate_phase(FRAC_PI_2);
                        pending[*b as usize] = gate_phase(FRAC_PI_2);
                    } else {
                        let _ = writeln!(text, "cx q[{a}], q[{b}];\nrz({:.12}) q[{b}];\ncx q[{a}], q[{b}];", TURN * angle);
                    }
                }
                Step::Measure { q, reset, .. } => {
                    flush(*q, &mut pending, &mut text);
                    let _ = writeln!(text, "c[{bit}] = measure q[{q}];");
                    bit += 1;
                    if *reset {
                        let _ = writeln!(text, "reset q[{q}];");
                    }
                }
            }
        }
        text
    }

    /// The native gates as a program for the simulators, with the classical
    /// registers of `original`.
    pub fn native_program(&self, original: &Program) -> Program {
        let mut program = original.clone();
        program.ops = self.gates.iter().enumerate().map(|(i, g)| {
            let gate = |name, m, target| OpKind::Gate { name, m, target, controls: vec![] };
            let kind = match g {
                Native::Gpi { q, phase } => gate("gpi", gpi(*phase), *q),
                Native::Gpi2 { q, phase } => gate("gpi2", gpi2(*phase), *q),
                // exp(-iπθ A⊗B) = cos(πθ) - i·sin(πθ)·A⊗B
                Native::Zz { a, b, angle } => OpKind::Gate2 { a: *a, b: *b, m: Box::new(entangle(&gate_z(), &gate_z(), *angle)) },
                Native::Ms { a, b, phases, angle } => OpKind::Gate2 { a: *a, b: *b, m: Box::new(entangle(&gpi(phases[0]), &gpi(phases[1]), *angle)) },
                Native::Measure { q, c, reset } => OpKind::Measure { q: *q, c: *c, reset: *reset },
            };
            Op { kind, line: 1, group: i as u32, cond: None, conj: false, noise_on: None }
        }).collect();
        program
    }
}

fn entangle(on_a: &Mat2, on_b: &Mat2, angle: f64) -> Mat4 {
    let both = mat4_mul(&mat4_embed_1q(on_a, false), &mat4_embed_1q(on_b, true));
    let (s, c) = (PI * angle).sin_cos();
    let mut m = mat4_identity();
    for (r, row) in m.iter_mut().enumerate() {
        for (k, x) in row.iter_mut().enumerate() {
            *x = x.scale(c) + both[r][k] * C64::new(0.0, -s);
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compile, CompileOptions, Fusion};

    fn ions(source: &str, entangler: Entangler) -> Result<IonCircuit, String> {
        let options = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
        to_ions(&compile(source, &options).unwrap(), entangler)
    }

    #[test]
    fn any_unitary_is_diagonalized() {
        for u in [gate_h(), gate_x(), gate_y(), gate_z(), gate_sx(), gate_rx(0.37), gate_ry(-2.1), gate_phase(1.3), gate_u(0.4, 1.9, -0.8), mat2_identity()] {
            let (v, l0, l1) = diagonalize(&u);
            let d = [[C64::from_polar(1.0, l0), C64::ZERO], [C64::ZERO, C64::from_polar(1.0, l1)]];
            let back = mat2_mul(&v, &mat2_mul(&d, &mat2_dagger(&v)));
            for r in 0..2 {
                for c in 0..2 {
                    assert!((back[r][c] - u[r][c]).abs() < 1e-9, "{u:?}");
                }
            }
        }
    }

    /// IonQ's documentation gives these matrices.
    #[test]
    fn native_gates_have_the_documented_matrices() {
        let close = |a: &Mat2, b: &Mat2| (0..4).all(|k| (a[k / 2][k % 2] - b[k / 2][k % 2]).abs() < 1e-12);
        assert!(close(&gpi(0.0), &gate_x()) && close(&gpi(0.25), &gate_y()));
        assert!(close(&gpi2(0.0), &gate_rx(FRAC_PI_2)) && close(&gpi2(0.25), &gate_ry(FRAC_PI_2)));
        let ms = entangle(&gpi(0.1), &gpi(0.03), 0.25);
        // Row |00>, column |11>, and row |01>, column |10> (first qubit on the left there).
        let k = std::f64::consts::FRAC_1_SQRT_2;
        assert!((ms[0][3] - C64::from_polar(k, -TURN * 0.13 - FRAC_PI_2)).abs() < 1e-12);
        assert!((ms[2][1] - C64::from_polar(k, -TURN * 0.07 - FRAC_PI_2)).abs() < 1e-12);
    }

    #[test]
    fn one_two_qubit_gate_per_controlled_gate() {
        let bell = ions("qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;", Entangler::Zz).unwrap();
        assert_eq!((bell.two_qubit_gates, bell.two_qubit_depth, bell.mid_measurements), (1, 1, false));
        assert!(bell.gates.contains(&Native::Zz { a: 0, b: 1, angle: 0.25 }), "{:?}", bell.gates);
        // Any distance, any controlled gate, and a `swap` for free.
        let far = ions("qreg q[9]; creg c[9]; h q; ctrl(q[0]) rx(0.7) q[8]; swap q[0], q[5]; ctrl(q[5]) u(0.3, 0.2, 0.1) q[3]; measure q -> c;", Entangler::Zz).unwrap();
        assert_eq!(far.two_qubit_gates, 2);
        // A QFT is one gate per pair: its swaps cost nothing.
        let qft = ions("qreg q[6]; creg c[6]; x q[0]; qft q; measure q -> c;", Entangler::Ms).unwrap();
        assert_eq!(qft.two_qubit_gates, 15);
        for g in far.gates.iter().chain(&qft.gates) {
            if let Native::Zz { angle, .. } | Native::Ms { angle, .. } = g {
                assert!(*angle > 0.0 && *angle <= 0.25, "{g:?}");
            }
        }
        // Two in a row undo each other.
        assert_eq!(ions("qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; cnot q[0], q[1]; measure q -> c;", Entangler::Zz).unwrap().two_qubit_gates, 0);
    }

    #[test]
    fn what_ionq_does_not_run_is_refused() {
        for source in ["qreg q[2]; creg c[2]; h q[0]; measure q[0] -> c[0]; if (c[0] == 1) x q[1]; measure q[1] -> c[1];",
                       "qreg q[1]; creg c[1]; int i = 0; while (i < 3) { h q[0]; i = i + 1; } measure q -> c;"] {
            assert!(ions(source, Entangler::Zz).unwrap_err().contains("decides while it runs"));
        }
        assert!(ions("qreg q[1]; h q[0];", Entangler::Zz).unwrap_err().contains("measures nothing"));
        assert!(ions("qreg q[2]; creg c[1]; h q[0]; measure q[0] -> c[0]; measure q[1] -> c[0];", Entangler::Zz).unwrap_err().contains("same classical bit"));
    }

    #[test]
    fn measuring_and_going_on_is_written_in_openqasm() {
        let again = ions("qreg q[2]; creg c[3]; h q[0]; measure q[0] -> c[2]; cnot q[0], q[1]; measure q -> c[0..2];", Entangler::Zz).unwrap();
        assert!(again.mid_measurements);
        assert_eq!(again.measured, [(0, 2), (0, 0), (1, 1)]);
        let text = again.qasm3();
        assert!(text.contains("bit[3] c;") && text.contains("c[0] = measure q[0];") && text.contains("cz q[0], q[1];"), "{text}");
        assert!(ions("qreg q[1]; creg c[2]; h q[0]; measure_reset q[0] -> c[0]; measure q[0] -> c[1];", Entangler::Zz).unwrap().qasm3().contains("reset q[0];"));
    }
}
