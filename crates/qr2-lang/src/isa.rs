//! Translation to the native gates of a real device ("ISA circuit").
//!
//! A superconducting quantum computer does not run `h` or `cnot`. It can
//! do very few things, and only between qubits that are physically connected:
//!
//! * `rz(θ)` — free and exact (it is a phase change of the control clock);
//! * `sx` and `x` — calibrated microwave pulses;
//! * `cz` — the only two-qubit gate, and only between neighbours on the chip.
//!
//! This module takes a [`Program`] to that vocabulary in three steps:
//!
//! 1. **Decompose.** Each controlled gate is rewritten with `cz` and
//!    one-qubit rotations (ABC decomposition of Barenco et al., 1995).
//! 2. **Place and route.** The logical qubits are laid out on a *row* of
//!    neighbouring physical qubits. If a `cz` falls between two that do not touch,
//!    they are brought together with `swap` (which in turn is three `cz`).
//! 3. **Synthesize.** All consecutive one-qubit gates are gathered into
//!    a single 2×2 matrix and emitted as `rz · sx · rz · sx · rz`.
//!
//! **Fractional gates.** When the device offers them ([`Target::fractional`]),
//! a controlled rotation costs one `rzz(θ)` instead of two `cz`: any
//! controlled `U` is `(I⊗V) · cp(λ) · (I⊗V†)` with `U = V·diag(e^{ia}, e^{ib})·V†`,
//! and `cp(λ)` is `rzz(-λ/2)` between two `rz`. A `cx · rz · cx` (how `rzz`
//! itself arrives) becomes that single `rzz`, and a general one-qubit gate is
//! `rz · rx · rz`, one pulse instead of two. IBM accepts `rzz` only with
//! `0 < θ ≤ π/2`: other angles are folded into that range with `x` and `z`.
//!
//! A `swap` next to another gate on the same pair shares its `cz`, and when two
//! distant qubits must meet, the gates that come next decide which one moves.
//!
//! **Decisions at run time** become OpenQASM 3 `if` / `else` blocks, written
//! the way Qiskit writes them (`if (c[0])`, `if (!c[1])`, `if (c == 3)`),
//! which is what IBM's dynamic circuits accept. Qubits are never moved inside
//! a block: the placement would then depend on what was measured. A simple
//! `if (creg == v) gate;` on qubits that are apart has them brought together
//! just before the `if`. IBM runs no loops and no nested `if`s on hardware,
//! so `while`, `int` variables and an `if` inside another are refused.
//!
//! It is a deliberately simple transpiler: correct and predictable, not
//! optimal. Routing on a row spends more `swap`s than routing that exploits the
//! chip's whole grid, and on hardware every extra `cz` is extra noise.

use crate::ir::{CExpr, Cond, Flow, OpKind, Program};
use crate::math::*;
use std::f64::consts::{FRAC_PI_2, PI};
use crate::route::{self, wires, Step};
use crate::watch::{Stage, Watch};
use std::fmt::Write;

/// What we need to know about the device: how many qubits and which ones touch.
#[derive(Clone, Debug)]
pub struct Target {
    pub n_qubits: usize,
    /// Pairs of connected physical qubits (in any order; `cz` is symmetric).
    pub edges: Vec<(u32, u32)>,
    /// The device also runs the fractional gates `rzz(θ)` (`0 < θ ≤ π/2`)
    /// and `rx(θ)`, as IBM's Heron devices do when they are asked for.
    pub fractional: bool,
}

impl Target {
    /// A row of `n` qubits: 0 — 1 — 2 — …
    pub fn line(n: usize) -> Self {
        Target { n_qubits: n, edges: (1..n as u32).map(|i| (i - 1, i)).collect(), fractional: false }
    }
}

/// How well each part of the chip works, according to its latest calibration.
/// With this the translation picks a row of good qubits instead of the
/// first one it finds.
#[derive(Clone, Debug, Default)]
pub struct Calibration {
    /// Error of the `cz` of each coupling (pair in any order).
    pub cz_error: std::collections::HashMap<(u32, u32), f64>,
    /// Readout error of each physical qubit.
    pub readout_error: Vec<f64>,
}

/// Above this a coupling or a qubit is considered broken and is not used.
pub(crate) const UNUSABLE: f64 = 0.1;

impl Calibration {
    pub fn cz(&self, a: u32, b: u32) -> Option<f64> {
        self.cz_error.get(&(a.min(b), a.max(b))).copied()
    }
    pub fn readout(&self, q: u32) -> Option<f64> {
        self.readout_error.get(q as usize).copied()
    }
    /// Cost of a row: the sum of the errors of its `cz` and of its readouts.
    /// Whatever has no data counts as a typical value, not as perfect.
    pub fn line_cost(&self, line: &[u32]) -> f64 {
        let edges: f64 = line.windows(2).map(|w| self.cz(w[0], w[1]).unwrap_or(0.01)).sum();
        let reads: f64 = line.iter().map(|q| self.readout(*q).unwrap_or(0.02)).sum();
        edges + reads
    }
}

/// The device without its broken couplings and qubits.
fn healthy(target: &Target, cal: &Calibration) -> Target {
    let alive = |q: u32| cal.readout(q).is_none_or(|e| e < UNUSABLE);
    let edges = target.edges.iter().copied().filter(|&(a, b)| alive(a) && alive(b) && cal.cz(a, b).is_none_or(|e| e < UNUSABLE)).collect();
    Target { n_qubits: target.n_qubits, edges, fractional: target.fractional }
}

/// The row of `n` neighbouring qubits with the lowest total error. Depth-first
/// search with pruning (a branch is abandoned once it already costs more than the
/// best known row), trying the healthiest neighbours first. On small chips
/// it is exact; on large chips a step limit cuts it short and it returns
/// the best one found. `None` if no row avoids the broken parts.
fn find_best_line(target: &Target, n: usize, cal: &Calibration) -> Option<Vec<u32>> {
    if n == 0 || n > target.n_qubits {
        return None;
    }
    let alive = |q: u32| cal.readout(q).is_none_or(|e| e < UNUSABLE);
    let mut adj = vec![Vec::new(); target.n_qubits];
    for &(a, b) in &target.edges {
        let (ua, ub) = (a as usize, b as usize);
        if ua < adj.len() && ub < adj.len() && a != b && alive(a) && alive(b) && cal.cz(a, b).is_none_or(|e| e < UNUSABLE) && !adj[ua].iter().any(|(q, _)| *q == b) {
            let step = cal.cz(a, b).unwrap_or(0.01);
            adj[ua].push((b, step + cal.readout(b).unwrap_or(0.02)));
            adj[ub].push((a, step + cal.readout(a).unwrap_or(0.02)));
        }
    }
    for list in adj.iter_mut() {
        list.sort_by(|x, y| x.1.total_cmp(&y.1));
    }
    struct Search<'a> {
        adj: &'a [Vec<(u32, f64)>],
        n: usize,
        used: Vec<bool>,
        path: Vec<u32>,
        best: Option<(f64, Vec<u32>)>,
        budget: usize,
    }
    impl Search<'_> {
        fn go(&mut self, cost: f64) {
            if self.best.as_ref().is_some_and(|(b, _)| cost >= *b) {
                return;
            }
            if self.path.len() == self.n {
                self.best = Some((cost, self.path.clone()));
                return;
            }
            if self.budget == 0 {
                return;
            }
            self.budget -= 1;
            let here = *self.path.last().expect("the row starts with one qubit") as usize;
            for k in 0..self.adj[here].len() {
                let (q, step) = self.adj[here][k];
                if !self.used[q as usize] {
                    self.used[q as usize] = true;
                    self.path.push(q);
                    self.go(cost + step);
                    self.path.pop();
                    self.used[q as usize] = false;
                }
            }
        }
    }
    let mut starts: Vec<u32> = (0..target.n_qubits as u32).filter(|q| alive(*q) && (n == 1 || !adj[*q as usize].is_empty())).collect();
    starts.sort_by(|a, b| cal.readout(*a).unwrap_or(0.02).total_cmp(&cal.readout(*b).unwrap_or(0.02)));
    let mut search = Search { adj: &adj, n, used: vec![false; target.n_qubits], path: Vec::new(), best: None, budget: 0 };
    let per_start = (400_000 / starts.len().max(1)).max(200);
    for start in starts {
        search.budget = per_start;
        search.used[start as usize] = true;
        search.path.push(start);
        search.go(cal.readout(start).unwrap_or(0.02));
        search.path.pop();
        search.used[start as usize] = false;
    }
    search.best.map(|(_, line)| line)
}

/// The circuit ready to be sent, with what it cost to translate it.
#[derive(Clone, Debug)]
pub struct IsaCircuit {
    /// OpenQASM 3 in native gates.
    pub qasm: String,
    /// Physical qubits used: `physical[i]` is `q[i]` of the circuit without physical names.
    /// They can be more than the program's: some only lend their place to a swap.
    pub physical: Vec<u32>,
    /// Physical qubits that are read.
    pub read: Vec<u32>,
    /// The couplings used, with how many two-qubit gates each runs.
    pub couplings: Vec<(u32, u32, usize)>,
    /// Two-qubit gates (`cz`, or `rzz`): the largest source of noise.
    pub two_qubit_gates: usize,
    /// How many of those are the fractional `rzz(θ)`.
    pub fractional_gates: usize,
    /// One-qubit `rx(θ)` pulses (fractional too: IBM does not twirl a circuit with any of them).
    pub fractional_pulses: usize,
    /// One-qubit pulses (`sx`, `x`); the `rz` do not count, they are virtual.
    pub one_qubit_pulses: usize,
    /// `swap`s added by routing (each one is 3 of the `cz` above).
    pub swaps: usize,
    /// Depth counting only the `cz`: how many two-qubit layers there are.
    pub two_qubit_depth: usize,
    pub measurements: usize,
    /// Some qubit is measured and then used again (or reset): IBM does not
    /// randomize those readouts (measurement twirling).
    pub mid_measurements: bool,
    /// `if` blocks: the circuit decides while it runs (a dynamic circuit).
    pub conditionals: usize,
    /// Final position in the row of each logical qubit (after placement and routing).
    pub final_positions: Vec<usize>,
}

/// ZYZ Euler angles: `u = e^{iα} · Rz(β) · Ry(γ) · Rz(δ)`,
/// with `Rz(θ) = diag(e^{-iθ/2}, e^{iθ/2})`.
pub(crate) fn zyz(u: &Mat2) -> (f64, f64, f64, f64) {
    let det = u[0][0] * u[1][1] - u[0][1] * u[1][0];
    let alpha = det.arg() / 2.0;
    let unphase = C64::from_polar(1.0, -alpha);
    let (v00, v10, v11) = (u[0][0] * unphase, u[1][0] * unphase, u[1][1] * unphase);
    let gamma = 2.0 * v10.abs().atan2(v00.abs());
    const EPS: f64 = 1e-12;
    let (beta, delta) = if v10.abs() < EPS {
        (2.0 * v11.arg(), 0.0)
    } else if v00.abs() < EPS {
        (2.0 * v10.arg(), 0.0)
    } else {
        (v11.arg() + v10.arg(), v11.arg() - v10.arg())
    };
    (alpha, beta, gamma, delta)
}

fn rz(theta: f64) -> Mat2 {
    [[C64::from_polar(1.0, -theta / 2.0), C64::ZERO], [C64::ZERO, C64::from_polar(1.0, theta / 2.0)]]
}

fn ry(theta: f64) -> Mat2 {
    let (s, c) = (theta / 2.0).sin_cos();
    [[C64::new(c, 0.0), C64::new(-s, 0.0)], [C64::new(s, 0.0), C64::new(c, 0.0)]]
}

/// Maps an angle to `(-π, π]`.
fn wrap(theta: f64) -> f64 {
    let t = theta.rem_euclid(2.0 * PI);
    if t > PI { t - 2.0 * PI } else { t }
}

fn same_up_to_phase(a: &Mat2, b: &Mat2) -> bool {
    // a = e^{iφ}·b  ⇔  a·b† is a multiple of the identity.
    let p = mat2_mul(a, &mat2_dagger(b));
    p[0][1].abs() < 1e-9 && p[1][0].abs() < 1e-9 && (p[0][0] - p[1][1]).abs() < 1e-9
}

/// A row of `n` neighbouring qubits within the chip (a simple path in the
/// coupling graph). Depth-first search that prefers the neighbour
/// with the fewest free exits (Warnsdorff's rule), with a step limit.
fn find_line(target: &Target, n: usize) -> Option<Vec<u32>> {
    let mut adj = vec![Vec::new(); target.n_qubits];
    for &(a, b) in &target.edges {
        let (a, b) = (a as usize, b as usize);
        if a < adj.len() && b < adj.len() && a != b && !adj[a].contains(&(b as u32)) {
            adj[a].push(b as u32);
            adj[b].push(a as u32);
        }
    }
    if n == 0 || n > target.n_qubits {
        return None;
    }
    fn dfs(adj: &[Vec<u32>], used: &mut [bool], path: &mut Vec<u32>, n: usize, budget: &mut usize) -> bool {
        if path.len() == n {
            return true;
        }
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        let here = *path.last().unwrap_or(&0) as usize;
        let free = |q: u32, used: &[bool]| adj[q as usize].iter().filter(|x| !used[**x as usize]).count();
        let mut next: Vec<u32> = adj[here].iter().copied().filter(|q| !used[*q as usize]).collect();
        next.sort_by_key(|q| free(*q, used));
        for q in next {
            used[q as usize] = true;
            path.push(q);
            if dfs(adj, used, path, n, budget) {
                return true;
            }
            path.pop();
            used[q as usize] = false;
        }
        false
    }
    // Starting from the ends (fewer neighbours) usually gives longer rows.
    let mut starts: Vec<u32> = (0..target.n_qubits as u32).collect();
    starts.sort_by_key(|q| adj[*q as usize].len());
    for start in starts {
        if adj[start as usize].is_empty() && n > 1 {
            continue;
        }
        let mut used = vec![false; target.n_qubits];
        used[start as usize] = true;
        let mut path = vec![start];
        let mut budget = 20_000;
        if dfs(&adj, &mut used, &mut path, n, &mut budget) {
            return Some(path);
        }
    }
    None
}

/// `rzz` as Qiskit's exporter defines it.
pub const RZZ_DEFINITION: &str = "gate rzz(p0) _gate_q_0, _gate_q_1 {\n  cx _gate_q_0, _gate_q_1;\n  rz(p0) _gate_q_1;\n  cx _gate_q_0, _gate_q_1;\n}\n";

/// Who walks when two distant wires must meet.
#[derive(Clone, Copy)]
enum Route {
    /// Always the first one of the pair.
    FirstWalks,
    /// The swaps are already decided ([`crate::route`]): whoever meets is already joined.
    Planned,
    /// Whatever leaves the next `window` pairs closest; each later pair counts `decay` times less.
    /// `swap` is what a future swap is expected to cost, in `cz`: 3 alone, 1 when it shares.
    LookAhead { window: usize, decay: f64, swap: f64 },
}

/// The translation is cheap, so every one of these is tried and the best result is kept.
const ROUTES: [Route; 7] = [
    Route::FirstWalks,
    Route::LookAhead { window: 4, decay: 0.6, swap: 3.0 },
    Route::LookAhead { window: 16, decay: 0.8, swap: 3.0 },
    Route::LookAhead { window: 48, decay: 0.95, swap: 3.0 },
    Route::LookAhead { window: 4, decay: 0.6, swap: 1.0 },
    Route::LookAhead { window: 16, decay: 0.8, swap: 1.0 },
    Route::LookAhead { window: 48, decay: 0.95, swap: 1.0 },
];

/// One native instruction, on positions of the row. The text is written at the
/// end, and only for the translation that is kept: writing it is most of the work.
#[derive(Clone, Debug)]
enum Line {
    /// A `cz` that cancelled with another one.
    Gone,
    Rz(f64, u32),
    Sx(u32),
    X(u32),
    Rx(f64, u32),
    Cz(u32, u32),
    Rzz(f64, u32, u32),
    /// Classical bit, position.
    Measure(u32, u32),
    Reset(u32),
    /// The lines of an `if`.
    Text(Box<str>),
}

/// A translation whose text is not written yet (`isa.qasm` is empty).
struct Draft {
    isa: IsaCircuit,
    lines: Vec<Line>,
    /// Stretches of `lines` inside an `if`, in order.
    inside: Vec<(usize, usize)>,
    physical_names: bool,
    n_clbits: usize,
}

impl Draft {
    /// The circuit with its OpenQASM.
    fn written(self) -> IsaCircuit {
        let Draft { mut isa, lines, inside, physical_names, n_clbits } = self;
        let mut qasm = String::with_capacity(200 + lines.len() * 20);
        qasm.push_str("OPENQASM 3.0;\ninclude \"stdgates.inc\";\n");
        // `rzz` is not in `stdgates.inc`: IBM reads the circuit with Qiskit, which
        // needs its definition (the way Qiskit itself writes it) and then runs the native gate.
        if isa.fractional_gates > 0 {
            qasm.push_str(RZZ_DEFINITION);
        }
        if !physical_names {
            let _ = writeln!(qasm, "qubit[{}] q;", isa.physical.len());
        }
        if n_clbits > 0 {
            let _ = writeln!(qasm, "bit[{n_clbits}] c;");
        }
        let names: Vec<String> = isa.physical.iter().enumerate().map(|(i, q)| if physical_names { format!("${q}") } else { format!("q[{i}]") }).collect();
        let name = |i: u32| names[i as usize].as_str();
        let mut inside = inside.into_iter().peekable();
        for (k, line) in lines.iter().enumerate() {
            if matches!(line, Line::Gone) {
                continue;
            }
            while inside.next_if(|(_, end)| *end <= k).is_some() {}
            if inside.peek().is_some_and(|(start, _)| *start <= k) {
                qasm.push_str("  ");
            }
            let _ = match line {
                Line::Gone => Ok(()),
                Line::Rz(t, q) => write!(qasm, "rz({t:.12}) {};", name(*q)),
                Line::Sx(q) => write!(qasm, "sx {};", name(*q)),
                Line::X(q) => write!(qasm, "x {};", name(*q)),
                Line::Rx(t, q) => write!(qasm, "rx({t:.12}) {};", name(*q)),
                Line::Cz(a, b) => write!(qasm, "cz {}, {};", name(*a), name(*b)),
                Line::Rzz(t, a, b) => write!(qasm, "rzz({t:.12}) {}, {};", name(*a), name(*b)),
                Line::Measure(c, q) => write!(qasm, "c[{c}] = measure {};", name(*q)),
                Line::Reset(q) => write!(qasm, "reset {};", name(*q)),
                Line::Text(text) => write!(qasm, "{text}"),
            };
            qasm.push('\n');
        }
        isa.qasm = qasm;
        isa
    }
}

/// Translation state: the row, where each logical qubit is and the
/// one-qubit gates that have not been emitted yet.
struct Builder {
    /// `line[i]` = physical qubit at position `i` of the row.
    line: Vec<u32>,
    /// `pos[w]` = position in the row of wire `w` (changes with swaps). A wire is
    /// a logical qubit at the start; an explicit `swap` only renames wires.
    pos: Vec<usize>,
    /// Every pair of wires that has to meet, in program order, and how many already did.
    meetings: Vec<(usize, usize)>,
    met: usize,
    route: Route,
    /// Pending accumulated matrix at each position of the row.
    pending: Vec<Mat2>,
    /// `rzz` and `rx` may be used.
    fractional: bool,
    fractional_gates: usize,
    fractional_pulses: usize,
    body: Vec<Line>,
    /// Stretches of `body` inside an `if`.
    inside: Vec<(usize, usize)>,
    /// Each `cz` emitted: (line in `body`, positions). Used to cancel pairs and measure the depth.
    czs: Vec<(usize, usize, usize)>,
    /// Index in `czs` of the last `cz` at each position, if nothing followed it.
    last_cz: Vec<Option<usize>>,
    two_qubit_gates: usize,
    one_qubit_pulses: usize,
    swaps: usize,
    measurements: usize,
    /// Inside an `if` block, from this line of `body` on.
    block: Option<usize>,
    conditionals: usize,
}

impl Builder {
    /// Everything pending is written out, and no `cz` cancels across this
    /// point: what follows may run or not, depending on a measurement.
    fn settle(&mut self) {
        for i in 0..self.pending.len() {
            self.flush(i);
        }
        self.last_cz.iter_mut().for_each(|c| *c = None);
    }

    /// What was written inside the current block goes indented, Qiskit's way.
    fn indent_block(&mut self) {
        if let Some(start) = self.block {
            self.inside.push((start, self.body.len()));
        }
    }

    fn open_if(&mut self, condition: &str) {
        self.settle();
        self.body.push(Line::Text(format!("if ({condition}) {{").into()));
        self.block = Some(self.body.len());
        self.conditionals += 1;
    }

    fn else_branch(&mut self) {
        self.settle();
        self.indent_block();
        self.body.push(Line::Text("} else {".into()));
        self.block = Some(self.body.len());
    }

    fn close_if(&mut self) {
        self.settle();
        self.indent_block();
        self.body.push(Line::Text("}".into()));
        self.block = None;
    }

    /// Accumulates a one-qubit gate at position `i` (applied after whatever is pending).
    fn push_1q(&mut self, i: usize, m: &Mat2) {
        self.pending[i] = mat2_mul(m, &self.pending[i]);
    }

    /// Emits what is pending at `i` as `rz · sx · rz · sx · rz` (or less, if that is enough).
    fn flush(&mut self, i: usize) {
        let u = std::mem::replace(&mut self.pending[i], mat2_identity());
        if mat2_is_identity(&u, 1e-12) || same_up_to_phase(&u, &mat2_identity()) {
            return;
        }
        let q = i as u32;
        self.last_cz[i] = None;
        let (_, beta, gamma, delta) = zyz(&u);
        let emit_rz = |body: &mut Vec<Line>, theta: f64| {
            let t = wrap(theta);
            if t.abs() > 1e-10 {
                body.push(Line::Rz(t, q));
            }
        };
        const EPS: f64 = 1e-9;
        if gamma.abs() < EPS {
            // Diagonal: a single `rz`, with no pulses.
            emit_rz(&mut self.body, beta + delta);
        } else if (gamma - FRAC_PI_2).abs() < EPS {
            // A quarter turn: a single `sx` is enough.
            emit_rz(&mut self.body, delta - FRAC_PI_2);
            self.body.push(Line::Sx(q));
            emit_rz(&mut self.body, beta + FRAC_PI_2);
            self.one_qubit_pulses += 1;
        } else if (gamma - PI).abs() < EPS && wrap(delta - beta + PI).abs() < EPS {
            // It is an X (up to phase): a single pulse.
            self.body.push(Line::X(q));
            self.one_qubit_pulses += 1;
        } else if self.fractional {
            // One pulse: Ry(γ) = Rz(π/2)·Rx(γ)·Rz(-π/2), with γ in (0, π).
            emit_rz(&mut self.body, delta - FRAC_PI_2);
            self.body.push(Line::Rx(gamma, q));
            emit_rz(&mut self.body, beta + FRAC_PI_2);
            self.one_qubit_pulses += 1;
            self.fractional_pulses += 1;
        } else {
            // General case: Rz(β)·Ry(γ)·Rz(δ) = Rz(β+π)·SX·Rz(γ+π)·SX·Rz(δ), up to a global phase.
            emit_rz(&mut self.body, delta);
            self.body.push(Line::Sx(q));
            emit_rz(&mut self.body, gamma + PI);
            self.body.push(Line::Sx(q));
            emit_rz(&mut self.body, beta + PI);
            self.one_qubit_pulses += 2;
        }
    }

    /// `cz` between two NEIGHBOURING positions of the row.
    fn cz_adjacent(&mut self, i: usize, j: usize) {
        // Two consecutive `cz` on the same pair, with nothing in between, cancel
        // out (cz · cz = I). It happens often: a `cnot` right next to a `swap`.
        let idle = |m: &Mat2| same_up_to_phase(m, &mat2_identity());
        if let (Some(a), Some(b)) = (self.last_cz[i], self.last_cz[j]) {
            if a == b && idle(&self.pending[i]) && idle(&self.pending[j]) {
                self.pending[i] = mat2_identity();
                self.pending[j] = mat2_identity();
                self.body[self.czs[a].0] = Line::Gone;
                self.czs[a].0 = usize::MAX;
                self.two_qubit_gates -= 1;
                self.last_cz[i] = None;
                self.last_cz[j] = None;
                return;
            }
        }
        self.flush(i);
        self.flush(j);
        self.body.push(Line::Cz(i as u32, j as u32));
        self.czs.push((self.body.len() - 1, i, j));
        self.last_cz[i] = Some(self.czs.len() - 1);
        self.last_cz[j] = Some(self.czs.len() - 1);
        self.two_qubit_gates += 1;
    }

    /// `exp(-iθ/2 · Z⊗Z)` between two NEIGHBOURING positions, as one `rzz` with
    /// its angle in `(0, π/2]`: `rzz(θ ± π)` is `rzz(θ)` times `Z⊗Z`, and an `x`
    /// on one side on both ends turns `rzz(θ)` into `rzz(-θ)`.
    fn rzz_adjacent(&mut self, i: usize, j: usize, theta: f64) {
        let mut t = wrap(theta);
        if t.abs() > FRAC_PI_2 + 1e-12 {
            // Z⊗Z commutes with it: it can wait among the pending gates.
            t -= PI.copysign(t);
            self.push_1q(i, &gate_z());
            self.push_1q(j, &gate_z());
        }
        // Below this the gate does nothing measurable (and would print as 0).
        if t.abs() < 1e-9 {
            return;
        }
        let flip = t < 0.0;
        if flip {
            self.push_1q(i, &gate_x());
        }
        self.flush(i);
        self.flush(j);
        // Rounding must not push π/2 past the limit.
        self.body.push(Line::Rzz(t.abs().min(1.570796326794), i as u32, j as u32));
        // For the depth; it never cancels against a `cz`.
        self.czs.push((self.body.len() - 1, i, j));
        self.last_cz[i] = None;
        self.last_cz[j] = None;
        self.two_qubit_gates += 1;
        self.fractional_gates += 1;
        if flip {
            self.push_1q(i, &gate_x());
        }
    }

    /// Controlled `U` with one `rzz`: `U = V·diag(e^{ia}, e^{ib})·V†`, so
    /// `CU = (I⊗V)·P_c(a)·cp(b−a)·(I⊗V†)` and `cp(λ) = Rz_c(λ/2)·Rz_t(λ/2)·rzz(−λ/2)`.
    fn controlled_rzz(&mut self, pc: usize, pt: usize, u: &Mat2) {
        let half = (u[0][0] + u[1][1]).scale(0.5);
        let det = u[0][0] * u[1][1] - u[0][1] * u[1][0];
        let root = (half * half - det).sqrt();
        let l1 = half + root;
        // Columns of V: an eigenvector of each eigenvalue (orthogonal, U is unitary).
        let v: Mat2 = if u[0][1].abs() < 1e-12 && u[1][0].abs() < 1e-12 {
            mat2_identity()
        } else {
            let (x, y) = if u[0][1].abs() > 1e-9 { (u[0][1], l1 - u[0][0]) } else { (l1 - u[1][1], u[1][0]) };
            let norm = (x.norm_sqr() + y.norm_sqr()).sqrt();
            let (x, y) = (x.scale(1.0 / norm), y.scale(1.0 / norm));
            [[x, -y.conj()], [y, x.conj()]]
        };
        // Which diagonal entry goes with which eigenvector.
        let d = mat2_mul(&mat2_dagger(&v), &mat2_mul(u, &v));
        let (a, b) = (d[0][0].arg(), d[1][1].arg());
        let lambda = b - a;
        self.push_1q(pt, &mat2_dagger(&v));
        self.push_1q(pc, &mat2_mul(&gate_phase(a), &rz(lambda / 2.0)));
        self.push_1q(pt, &rz(lambda / 2.0));
        self.rzz_adjacent(pc, pt, -lambda / 2.0);
        self.push_1q(pt, &v);
    }

    /// `cnot` with control at `c` and target at `t`, neighbours: H · CZ · H on the target.
    fn cx_adjacent(&mut self, c: usize, t: usize) {
        self.push_1q(t, &gate_h());
        self.cz_adjacent(c, t);
        self.push_1q(t, &gate_h());
    }

    /// Swaps the contents of two neighbouring positions:
    /// `swap = HH · cz · HH · cz · HH · cz` (`HH`: an H on each).
    ///
    /// The pending one-qubit gates do not need to be emitted first: they cross
    /// the swap and come out on the other side. So the first `cz` touches
    /// whatever was there before, and if that was a `cz` on this same pair both
    /// cancel: the swap then costs one more `cz` instead of three.
    fn swap_adjacent(&mut self, i: usize, j: usize) {
        let before_i = std::mem::replace(&mut self.pending[i], mat2_identity());
        let before_j = std::mem::replace(&mut self.pending[j], mat2_identity());
        for _ in 0..3 {
            self.cz_adjacent(i, j);
            self.push_1q(i, &gate_h());
            self.push_1q(j, &gate_h());
        }
        self.push_1q(i, &before_j);
        self.push_1q(j, &before_i);
        for p in self.pos.iter_mut() {
            if *p == i {
                *p = j;
            } else if *p == j {
                *p = i;
            }
        }
    }

    /// How many of the steps that separate `a` from `b` should `a` walk (`b`
    /// walks the rest). Every split needs the same number of swaps; what
    /// changes is how far apart it leaves the wires that meet next.
    fn steps_for_first(&self, a: usize, b: usize) -> usize {
        let (pa, pb) = (self.pos[a], self.pos[b]);
        let gap = pa.abs_diff(pb) - 1;
        let Route::LookAhead { window, decay, swap } = self.route else { return gap };
        let up = pa < pb;
        let toward = |p: usize, k: usize, up: bool| if up { p + k } else { p - k };
        // A first swap on the pair of the last `cz` is two `cz` cheaper.
        let shares = |p: usize, q: usize| self.last_cz[p].is_some() && self.last_cz[p] == self.last_cz[q];
        let next = &self.meetings[self.met..self.meetings.len().min(self.met + window)];
        let cost = |k: usize| -> f64 {
            let (end_a, end_b) = (toward(pa, k, up), toward(pb, gap - k, !up));
            // Where a wire ends up: the ones that were passed shift by one.
            let after = |w: usize| {
                let p = self.pos[w];
                if w == a {
                    end_a
                } else if w == b {
                    end_b
                } else if p.min(pa) < p && p <= end_a || end_a <= p && p < pa {
                    toward(p, 1, !up)
                } else if p.min(pb) < p && p <= end_b || end_b <= p && p < pb {
                    toward(p, 1, up)
                } else {
                    p
                }
            };
            let mut total = 0.0;
            if k > 0 && shares(pa, toward(pa, 1, up)) {
                total -= 2.0;
            }
            if k < gap && shares(pb, toward(pb, 1, !up)) {
                total -= 2.0;
            }
            let mut weight = swap;
            for &(x, y) in next {
                total += weight * (after(x).abs_diff(after(y)) - 1) as f64;
                weight *= decay;
            }
            total
        };
        // On a tie the first one walks, as without looking ahead.
        (0..=gap).rev().map(|k| (cost(k), k)).fold((f64::INFINITY, gap), |best, c| if c.0 < best.0 - 1e-9 { c } else { best }).1
    }

    /// Must something move before wires `a` and `b` can meet?
    fn apart(&self, a: usize, b: usize) -> bool {
        !matches!(self.route, Route::Planned) && self.pos[a].abs_diff(self.pos[b]) > 1
    }

    /// Brings wires `a` and `b` together until they are neighbours and
    /// returns their positions. It does not put them back: the rest of the
    /// circuit carries on with the new placement.
    fn bring_together(&mut self, a: usize, b: usize) -> (usize, usize) {
        self.met += 1;
        if self.apart(a, b) {
            let first = self.steps_for_first(a, b);
            let gap = self.pos[a].abs_diff(self.pos[b]) - 1;
            for (wire, other, steps) in [(a, b, first), (b, a, gap - first)] {
                for _ in 0..steps {
                    let p = self.pos[wire];
                    self.swap_adjacent(p, if p < self.pos[other] { p + 1 } else { p - 1 });
                    self.swaps += 1;
                }
            }
        }
        (self.pos[a], self.pos[b])
    }

    /// `U` controlled by `c` on `t` (wires).
    fn controlled(&mut self, c: usize, t: usize, u: &Mat2) {
        let (pc, pt) = self.bring_together(c, t);
        if same_up_to_phase(u, &gate_z()) && (u[0][0] - C64::ONE).abs() < 1e-9 {
            self.cz_adjacent(pc, pt);
            return;
        }
        if (u[0][1] - C64::ONE).abs() < 1e-9 && (u[1][0] - C64::ONE).abs() < 1e-9 && u[0][0].abs() < 1e-9 && u[1][1].abs() < 1e-9 {
            self.cx_adjacent(pc, pt);
            return;
        }
        if self.fractional {
            self.controlled_rzz(pc, pt, u);
            return;
        }
        // ABC decomposition:  U = e^{iα}·A·X·B·X·C  with  A·B·C = I.
        let (alpha, beta, gamma, delta) = zyz(u);
        let c_gate = rz((delta - beta) / 2.0);
        let b_gate = mat2_mul(&ry(-gamma / 2.0), &rz(-(delta + beta) / 2.0));
        let a_gate = mat2_mul(&rz(beta), &ry(gamma / 2.0));
        self.push_1q(pt, &c_gate);
        self.cx_adjacent(pc, pt);
        self.push_1q(pt, &b_gate);
        self.cx_adjacent(pc, pt);
        self.push_1q(pt, &a_gate);
        // The phase e^{iα} must only appear when the control is 1.
        self.push_1q(pc, &[[C64::ONE, C64::ZERO], [C64::ZERO, C64::from_polar(1.0, alpha)]]);
    }
}

/// A simple condition (`creg == v`, or one bit) in OpenQASM 3, as Qiskit
/// writes it. All the program's bits are the array `c`.
fn cond_qasm(cond: &Cond, n_clbits: usize) -> String {
    let whole = cond.bits.len() > 1 && cond.bits.len() == n_clbits && cond.bits.iter().enumerate().all(|(i, b)| *b as usize == i);
    if whole {
        return format!("c == {}", cond.value);
    }
    bit_tests(&cond.bits, cond.value)
}

/// `c[2] && !c[3]`: each bit compared with its bit of `value`.
fn bit_tests(bits: &[u32], value: u64) -> String {
    let tests: Vec<String> = bits.iter().enumerate().map(|(i, b)| if (value >> i) & 1 == 1 { format!("c[{b}]") } else { format!("!c[{b}]") }).collect();
    tests.join(" && ")
}

/// The condition of an `if { } else { }` in OpenQASM 3: measured bits,
/// constants, comparisons and `!`, `&&`, `||`. Anything with `int` variables
/// or arithmetic cannot run on the device.
fn cexpr_qasm(e: &CExpr, n_clbits: usize) -> Result<String, String> {
    let refused = || "this condition uses `int` variables or arithmetic; IBM's hardware can only decide on measured bits and constants.".to_string();
    // Parentheses only around what is not a single term.
    let term = |e: &CExpr| -> Result<String, String> {
        let text = cexpr_qasm(e, n_clbits)?;
        Ok(if matches!(e, CExpr::Bits { .. } | CExpr::Const(_) | CExpr::Not(_)) { text } else { format!("({text})") })
    };
    let whole = |start: u32, size: u32| start == 0 && size as usize == n_clbits;
    match e {
        CExpr::Const(v) => Ok(v.to_string()),
        CExpr::Bits { start, size: 1 } => Ok(format!("c[{start}]")),
        CExpr::Bits { start, size } if whole(*start, *size) => Ok("c".into()),
        CExpr::Bits { .. } => Err("this condition reads part of the classical bits as a number; compare it with a value (`creg == 3`), which the device can check bit by bit.".into()),
        CExpr::Not(a) => Ok(format!("!{}", term(a)?)),
        CExpr::Bin(op @ ("&&" | "||"), a, b) => Ok(format!("{} {op} {}", term(a)?, term(b)?)),
        CExpr::Bin(op @ ("==" | "!="), a, b) => {
            // Part of the bits against a constant: one test per bit.
            let split = match (&**a, &**b) {
                (CExpr::Bits { start, size }, CExpr::Const(v)) | (CExpr::Const(v), CExpr::Bits { start, size }) if !whole(*start, *size) && *size > 1 => Some((*start, *size, *v)),
                _ => None,
            };
            match split {
                Some((start, size, v)) => {
                    if v < 0 || (size < 64 && v >> size != 0) {
                        return Ok(if *op == "==" { "false".into() } else { "true".into() });
                    }
                    let tests = bit_tests(&(start..start + size).collect::<Vec<_>>(), v as u64);
                    Ok(if *op == "==" { tests } else { format!("!({tests})") })
                }
                None => Ok(format!("{} {op} {}", term(a)?, term(b)?)),
            }
        }
        CExpr::Bin(op @ ("<" | "<=" | ">" | ">="), a, b) => Ok(format!("{} {op} {}", term(a)?, term(b)?)),
        _ => Err(refused()),
    }
}

/// Translates `program` to native gates on `target`.
///
/// The program must be compiled WITHOUT fusion and with `arity2` (everything in
/// gates on at most two qubits). With `physical_names` the qubits are
/// written `$7` (physical, what the device expects); without it, `q[i]`
/// over the row, which is what the tests use to simulate it again.
pub fn to_isa(program: &Program, target: &Target, physical_names: bool, require_measure: bool) -> Result<IsaCircuit, String> {
    to_isa_with(program, target, None, physical_names, require_measure)
}

/// Operations from which a program is long to translate: fewer ways are tried.
const LONG: usize = 50_000;
/// And from here on, only one: along a row of neighbours, which needs no search.
const VERY_LONG: usize = 200_000;
/// How often a translation says how far it is, and looks at whether to stop.
pub(crate) const PULSE: usize = 4096;

/// One way to write the program: which qubits, who sits where, and how they move.
struct Way {
    line: Vec<u32>,
    seats: Vec<usize>,
    route: Route,
    steps: Option<Vec<Step>>,
    fractional: bool,
}

/// Like [`to_isa`], but if there is a calibration it picks the row with the lowest error
/// (avoiding broken couplings and qubits) instead of the first one that turns up.
pub fn to_isa_with(program: &Program, target: &Target, calibration: Option<&Calibration>, physical_names: bool, require_measure: bool) -> Result<IsaCircuit, String> {
    to_isa_watched(program, target, calibration, physical_names, require_measure, &Watch::default())
}

/// Like [`to_isa_with`], followed and stopped through `watch`.
pub fn to_isa_watched(program: &Program, target: &Target, calibration: Option<&Calibration>, physical_names: bool, require_measure: bool, watch: &Watch) -> Result<IsaCircuit, String> {
    let n = program.n_qubits;
    if n > target.n_qubits {
        return Err(format!("The program needs {n} qubits and this device has {}. Make its registers smaller, for example `qreg q[{}];`, or choose a larger device.", target.n_qubits, target.n_qubits));
    }
    let chip = route::Chip::new(target, calibration);
    // With fractional gates, the plain translation is tried too: on a row a
    // `cz` can be shared with the swap next to it, and an `rzz` cannot.
    let kinds: &[bool] = if target.fractional { &[true, false] } else { &[false] };
    // What is kept is what fails least: the errors of its gates and readouts and
    // the time its qubits wait. Without calibration every gate is the same.
    // Fractional gates only where they save two-qubit gates or layers: a circuit
    // with any of them cannot be twirled on the device.
    let mut best: Option<((f64, bool, usize), Draft)> = None;
    let mut failed = None;
    let mut consider = |draft: Result<Draft, String>| match draft {
        Ok(draft) => {
            let isa = &draft.isa;
            let fails = route::failure(&chip, isa.couplings.iter().copied(), isa.read.iter().copied(), n, isa.two_qubit_depth);
            let cost = ((fails * 1e6).round(), isa.fractional_gates + isa.fractional_pulses > 0, isa.one_qubit_pulses);
            if best.as_ref().is_none_or(|(b, _)| cost < *b) {
                best = Some((cost, draft));
            }
        }
        Err(e) => failed = Some(e),
    };
    // Ways to write it, from which the best is kept. A long program takes long to
    // write (and a lot of memory): fewer are tried.
    let long = program.ops.len() > LONG;
    // Along a row of neighbours, swaps and gates share more `cz`.
    let line = match calibration {
        Some(cal) => find_best_line(target, n, cal).or_else(|| find_line(&healthy(target, cal), n)),
        None => find_line(target, n),
    };
    let only_one = program.ops.len() > VERY_LONG;
    let kinds = if only_one { &kinds[..1] } else { kinds };
    let mut ways: Vec<Way> = Vec::new();
    // First, anywhere on the chip.
    let plans = if only_one && line.is_some() { Vec::new() } else {
        let circuit = route::Circuit::new(program);
        route::plans(program, &circuit, &chip, if long { 1 } else { 4 }, watch)
    };
    watch.check()?;
    for plan in plans {
        let mut used = plan.layout.clone();
        used.extend(plan.steps.iter().flat_map(|s| match *s {
            Step::Swap(p, q) => vec![p, q],
            Step::Op(_) => Vec::new(),
        }));
        let mut seen = std::collections::HashSet::new();
        used.retain(|q| seen.insert(*q));
        let at = |q: u32| used.iter().position(|x| *x == q).expect("it is in the list");
        let steps: Vec<Step> = plan.steps.iter().map(|s| match *s {
            Step::Swap(p, q) => Step::Swap(at(p) as u32, at(q) as u32),
            op => op,
        }).collect();
        for &fractional in kinds {
            ways.push(Way { line: used.clone(), seats: (0..n).collect(), route: Route::Planned, steps: Some(steps.clone()), fractional });
        }
    }
    // Then along the row.
    if let Some(line) = line {
        // Where to seat each logical qubit in the row: the order in which they
        // were declared and one that brings together those that interact most,
        // each with several ways of routing.
        let mut seatings = vec![(0..n).collect::<Vec<usize>>()];
        let seated = seat_by_interaction(program);
        if seated != seatings[0] {
            seatings.push(seated);
        }
        if only_one {
            seatings.drain(..seatings.len() - 1);
        }
        for &fractional in kinds {
            for seats in &seatings {
                for route in ROUTES.into_iter().skip(if long { ROUTES.len() - 1 } else { 0 }) {
                    ways.push(Way { line: line.clone(), seats: seats.clone(), route, steps: None, fractional });
                }
            }
        }
    }
    // A few at a time, and fewer the longer they are: all of them written at
    // once would not fit in memory.
    let together = (8 * LONG / program.ops.len().max(1)).clamp(1, 8);
    let work: usize = ways.iter().map(|w| w.steps.as_ref().map_or(program.ops.len(), |s| s.len())).sum();
    watch.begin(Stage::Writing, ways.len() as u64, work as u64);
    for some in ways.chunks(together) {
        for draft in route::side_by_side(some.len(), |k| {
            let w = &some[k];
            translate(program, &w.line, w.seats.clone(), w.route, w.steps.as_deref(), w.fractional, physical_names, require_measure, watch).inspect(|_| watch.finish_one())
        }) {
            consider(draft);
        }
        watch.check()?;
    }
    match best {
        Some((_, draft)) => Ok(draft.written()),
        None => Err(failed.unwrap_or_else(|| format!("The program needs {n} qubits joined to each other, and the part of this device that works has {}. Use fewer qubits, or try another device.", chip.size()))),
    }
}

/// Orders the logical qubits on the row so that those that share
/// gates end up close. Greedy: starts from the pair that interacts most and
/// keeps adding, at the end that adds the least distance, the qubit with the most
/// gates to those already placed. Returns `pos[logical] = position`.
fn seat_by_interaction(program: &Program) -> Vec<usize> {
    let n = program.n_qubits;
    let mut w = vec![vec![0u32; n]; n];
    // A `swap` only relabels: `wire[l]` says which initial seat logical
    // qubit `l` occupies now. What gets seated are those initial seats.
    let mut wire: Vec<usize> = (0..n).collect();
    for op in &program.ops {
        match &op.kind {
            OpKind::Gate { target, controls, .. } => {
                if let [c] = controls.as_slice() {
                    let (a, b) = (wire[*c as usize], wire[*target as usize]);
                    w[a][b] += 1;
                    w[b][a] += 1;
                }
            }
            OpKind::Swap { a, b, controls } if controls.is_empty() => wire.swap(*a as usize, *b as usize),
            _ => {}
        }
    }
    let mut order: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    let mut placed = vec![false; n];
    let first = (0..n).max_by_key(|a| (w[*a].iter().sum::<u32>(), std::cmp::Reverse(*a))).unwrap_or(0);
    if n > 0 {
        order.push_back(first);
        placed[first] = true;
    }
    while order.len() < n {
        // The one most tied to those already placed (on a tie, the lowest index).
        let next = (0..n).filter(|q| !placed[*q]).max_by_key(|q| (order.iter().map(|o| w[*q][*o]).sum::<u32>(), std::cmp::Reverse(*q))).expect("at least one is left");
        // Cost of seating it at each end: weight × distance to each placed qubit.
        let cost = |front: bool| -> u64 { order.iter().enumerate().map(|(i, o)| w[next][*o] as u64 * if front { i as u64 + 1 } else { (order.len() - i) as u64 }).sum() };
        if cost(true) < cost(false) {
            order.push_front(next);
        } else {
            order.push_back(next);
        }
        placed[next] = true;
    }
    let mut pos = vec![0; n];
    for (i, l) in order.iter().enumerate() {
        pos[*l] = i;
    }
    pos
}

/// Writes the program in native gates over the qubits `line`, with wire `w`
/// starting at `line[seats[w]]`: as a row, moving things together as `route`
/// says, or doing exactly the steps of `plan` (swaps by position in `line`).
#[allow(clippy::too_many_arguments)]
fn translate(program: &Program, line: &[u32], seats: Vec<usize>, route: Route, plan: Option<&[Step]>, fractional: bool, physical_names: bool, require_measure: bool, watch: &Watch) -> Result<Draft, String> {
    let n = program.n_qubits;
    // `of[k]` = wires of operation `k`; `wire[l]` = the one that holds logical qubit `l` at the end.
    let (of, wire) = wires(program);
    let paired = |k: usize| of[k].1 != u32::MAX;
    let meetings = (0..of.len()).filter(|k| paired(*k)).map(|k| (of[k].1 as usize, of[k].0 as usize)).collect();
    let in_order: Vec<Step>;
    let steps = match plan {
        Some(steps) => steps,
        None => {
            in_order = (0..program.ops.len() as u32).map(Step::Op).collect();
            &in_order
        }
    };
    // Wires already measured: touching one again makes that a mid-circuit measurement.
    let mut measured = vec![false; n];
    let mut mid_measurements = false;
    let mut read = Vec::new();
    let mut b = Builder {
        line: line.to_vec(),
        pos: seats,
        meetings,
        met: 0,
        route,
        pending: vec![mat2_identity(); line.len()],
        fractional,
        fractional_gates: 0,
        fractional_pulses: 0,
        body: Vec::new(),
        inside: Vec::new(),
        czs: Vec::new(),
        last_cz: vec![None; line.len()],
        two_qubit_gates: 0,
        one_qubit_pulses: 0,
        swaps: 0,
        measurements: 0,
        block: None,
        conditionals: 0,
    };
    let n_clbits = program.n_clbits;
    // The condition of the `if` block that is open, when it is a simple one
    // (attached to each operation): consecutive operations share the block.
    let mut open: Option<&Cond> = None;
    // Inside an `if { } else { }` written with jumps.
    let mut in_flow = false;
    // With fractional gates, `cx · rz · cx` on one pair (how `rzz` arrives) is a single `rzz`.
    let op_at = |s: usize| match steps.get(s) {
        Some(Step::Op(k)) => program.ops.get(*k as usize),
        _ => None,
    };
    let is_cx = |s: usize| match op_at(s) {
        Some(o) if o.cond.is_none() => match &o.kind {
            OpKind::Gate { m, target, controls, .. } if controls.len() == 1 && same_up_to_phase(m, &gate_x()) && (m[0][1] - C64::ONE).abs() < 1e-9 => Some((controls[0], *target)),
            _ => None,
        },
        _ => None,
    };
    let diagonal_on = |s: usize, q: u32| match op_at(s) {
        Some(o) if o.cond.is_none() => match &o.kind {
            OpKind::Gate { m, target, controls, .. } if controls.is_empty() && *target == q && m[0][1].abs() < 1e-12 && m[1][0].abs() < 1e-12 => Some(m[1][1].arg() - m[0][0].arg()),
            _ => None,
        },
        _ => None,
    };
    let mut skip = 0;
    for (s, step) in steps.iter().enumerate() {
        if s % PULSE == PULSE - 1 {
            watch.advance(PULSE as u64)?;
            watch.fits(b.body.len())?;
        }
        if skip > 0 {
            skip -= 1;
            continue;
        }
        let k = match *step {
            Step::Op(k) => k as usize,
            Step::Swap(p, q) => {
                if in_flow {
                    return Err("Two qubits that are not neighbours meet inside an `if` block, and nothing can be moved inside a decision. Write that gate before the `if`, or as a one-line `if (c[0] == 1) cnot q[0], q[1];`.".into());
                }
                if open.take().is_some() {
                    b.close_if();
                }
                b.swap_adjacent(p as usize, q as usize);
                b.swaps += 1;
                continue;
            }
        };
        let op = &program.ops[k];
        let (tw, cw) = (of[k].0 as usize, of[k].1 as usize);
        if fractional && open.is_none() && !in_flow {
            if let Some((c, t)) = is_cx(s) {
                if let (Some(phi), Some(again)) = (diagonal_on(s + 1, t), is_cx(s + 2)) {
                    if again == (c, t) {
                        mid_measurements |= measured[cw] || measured[tw];
                        let (pc, pt) = b.bring_together(cw, tw);
                        b.met += 1; // the second `cx` was a meeting too
                        b.rzz_adjacent(pc, pt, phi);
                        skip = 2;
                        continue;
                    }
                }
            }
        }
        if open.is_some() && open != op.cond.as_ref() {
            b.close_if();
            open = None;
        }
        if let Some(cond) = &op.cond {
            if in_flow {
                return Err(format!("Line {}: an `if` inside another `if`. IBM's hardware does not run nested decisions: join the two conditions in one, as in `if (c[0] == 1 && c[1] == 1) x q[2];`.", op.line));
            }
            // Two qubits that are apart are brought together before the `if`: inside, nothing may move.
            if paired(k) && b.apart(cw, tw) {
                if open.take().is_some() {
                    b.close_if();
                }
                b.bring_together(cw, tw);
                b.met -= 1; // the gate itself counts this meeting, below
            }
            if open.is_none() {
                b.open_if(&cond_qasm(cond, n_clbits));
                open = Some(cond);
            }
        }
        if let OpKind::Gate { .. } = &op.kind {
            mid_measurements |= measured[tw] || paired(k) && measured[cw];
        }
        match &op.kind {
            OpKind::Breakpoint { .. } => {}
            OpKind::Flow { kind: Flow::If, cond, .. } => {
                if in_flow || open.is_some() {
                    return Err(format!("Line {}: an `if` inside another `if`. IBM's hardware does not run nested decisions: join the two conditions in one, as in `if (c[0] == 1 && c[1] == 1) x q[2];`.", op.line));
                }
                let condition = cond.as_ref().ok_or_else(|| format!("Line {}: internal error, an `if` without a condition.", op.line))?;
                let text = cexpr_qasm(condition, n_clbits).map_err(|why| format!("Line {}: {why}", op.line))?;
                b.open_if(&text);
                in_flow = true;
            }
            OpKind::Flow { kind: Flow::Else, .. } => b.else_branch(),
            OpKind::Flow { kind: Flow::EndIf, .. } => {
                b.close_if();
                in_flow = false;
            }
            OpKind::Flow { .. } => {
                return Err(format!("Line {}: a `while` loop. IBM's hardware runs no loops that depend on measurements; a loop with a fixed count works, for example `for k in 0..4`.", op.line));
            }
            OpKind::Assign { .. } => {
                return Err(format!("Line {}: an `int` variable changed at run time. IBM's hardware can only decide on measured bits: compare them directly, for example `if (c == 3)`.", op.line));
            }
            OpKind::Gate { m, controls, .. } => match controls.as_slice() {
                [] => {
                    let p = b.pos[tw];
                    b.push_1q(p, m);
                }
                [_] => {
                    if b.block.is_some() && b.apart(cw, tw) {
                        return Err(format!("Line {}: inside an `if` block, a two-qubit gate between qubits that are not neighbours on the chip. Nothing can be moved inside a decision: write that gate before the `if`, or as a one-line `if (creg == value) gate;`.", op.line));
                    }
                    b.controlled(cw, tw, m)
                }
                _ => return Err(format!("Line {}: internal error, a gate with {} controls reached the hardware translator.", op.line, controls.len())),
            },
            OpKind::Swap { .. } if b.block.is_some() => {
                return Err(format!("Line {}: a `swap` inside an `if`. It only renames qubits, and that cannot depend on a measurement: write it before or after the `if`, or as three gates: `cnot a, b; cnot b, a; cnot a, b;`.", op.line));
            }
            OpKind::Swap { controls, .. } if controls.is_empty() => {
                // A `swap` needs no gates: from here on its two qubits are on
                // each other's wires, and `of` already says so.
            }
            OpKind::Measure { c, reset, .. } => {
                mid_measurements |= *reset || measured[tw];
                measured[tw] = true;
                let p = b.pos[tw];
                read.push(b.line[p]);
                b.flush(p);
                b.last_cz[p] = None;
                b.body.push(Line::Measure(*c, p as u32));
                if *reset {
                    b.body.push(Line::Reset(p as u32));
                }
                b.measurements += 1;
            }
            _ => return Err(format!("Line {}: this operation cannot be translated to hardware gates.", op.line)),
        }
    }
    if open.is_some() {
        b.close_if();
    }
    if b.measurements == 0 {
        if require_measure {
            return Err("The program measures nothing. Add a `measure` so the device has something to return, for example `measure q -> c;`.".into());
        }
        // Without measurements (tests): emit what is pending so that the final state is the same.
        for i in 0..line.len() {
            b.flush(i);
        }
    }
    // Depth in layers of `cz`, over the ones that remain.
    let mut layer = vec![0usize; line.len()];
    let mut couplings = std::collections::BTreeMap::new();
    for &(alive, i, j) in &b.czs {
        if alive != usize::MAX {
            let depth = layer[i].max(layer[j]) + 1;
            layer[i] = depth;
            layer[j] = depth;
            *couplings.entry((line[i].min(line[j]), line[i].max(line[j]))).or_insert(0) += 1;
        }
    }
    let isa = IsaCircuit {
        qasm: String::new(),
        physical: b.line.clone(),
        read,
        couplings: couplings.into_iter().map(|((x, y), k)| (x, y, k)).collect(),
        two_qubit_gates: b.two_qubit_gates,
        fractional_gates: b.fractional_gates,
        fractional_pulses: b.fractional_pulses,
        one_qubit_pulses: b.one_qubit_pulses,
        swaps: b.swaps,
        two_qubit_depth: layer.iter().copied().max().unwrap_or(0),
        measurements: b.measurements,
        mid_measurements,
        conditionals: b.conditionals,
        final_positions: wire.iter().map(|w| b.pos[*w]).collect(),
    };
    Ok(Draft { isa, lines: b.body, inside: b.inside, physical_names, n_clbits })
}

/// Final position (in the row) of each logical qubit after routing. Only
/// needed by the tests, which compare states without measuring.
pub fn final_positions(program: &Program, target: &Target) -> Option<Vec<usize>> {
    to_isa(program, target, false, false).ok().map(|isa| isa.final_positions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zyz_reconstructs_any_unitary() {
        for (i, u) in [gate_h(), gate_x(), gate_y(), gate_z(), gate_sx(), gate_rx(0.37), gate_ry(-2.1), gate_phase(1.3), gate_u(0.4, 1.9, -0.8), gate_u(PI, 0.3, 0.2)].iter().enumerate() {
            let (alpha, beta, gamma, delta) = zyz(u);
            let back = mat2_mul(&rz(beta), &mat2_mul(&ry(gamma), &rz(delta)));
            let phase = C64::from_polar(1.0, alpha);
            for r in 0..2 {
                for c in 0..2 {
                    assert!((back[r][c] * phase - u[r][c]).abs() < 1e-9, "matrix {i}, element ({r},{c})");
                }
            }
        }
    }

    #[test]
    fn finds_a_row_on_a_hexagonal_chip() {
        // A ring of 12 with two "bridges": similar to a heavy-hex cell.
        let mut edges: Vec<(u32, u32)> = (0..12).map(|i| (i, (i + 1) % 12)).collect();
        edges.extend([(0, 12), (12, 13), (6, 14)]);
        let target = Target { n_qubits: 15, edges: edges.clone(), fractional: false };
        let line = find_line(&target, 12).expect("there is a path of 12");
        assert_eq!(line.len(), 12);
        for w in line.windows(2) {
            assert!(edges.iter().any(|&(a, b)| (a, b) == (w[0], w[1]) || (b, a) == (w[0], w[1])), "{w:?} are not neighbours");
        }
        assert!(find_line(&Target::line(3), 4).is_none());
    }

    /// Placing the qubits well and spending no gates on the `swap`s lowers the
    /// `cz` count (the largest source of noise) in typical circuits.
    #[test]
    fn placing_and_relabelling_saves_gates() {
        use crate::{compile, CompileOptions, Fusion};
        let opts = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
        let star = format!("qreg q[8]; creg c[8]; h q[0]; {} measure q -> c;", (1..8).map(|i| format!("cnot q[0], q[{i}];")).collect::<String>());
        let cases = [
            ("star GHZ, 8 qubits", star.as_str()),
            ("6-qubit QFT", "qreg q[6]; creg c[6]; x q[0]; qft q; measure q -> c;"),
            ("distant pairs", "qreg q[6]; creg c[6]; h q; cnot q[0], q[5]; cnot q[0], q[5]; cz q[1], q[4]; cnot q[5], q[0]; measure q -> c;"),
            ("explicit swap", "qreg q[5]; creg c[5]; h q[0]; swap q[0], q[4]; cnot q[4], q[3]; measure q -> c;"),
        ];
        for (name, src) in cases {
            let program = compile(src, &opts).unwrap();
            let n = program.n_qubits;
            let line: Vec<u32> = (0..n as u32).collect();
            let plain = translate(&program, &line, (0..n).collect(), Route::FirstWalks, None, false, true, true, &Watch::default()).unwrap().isa;
            let best = to_isa(&program, &Target::line(n), true, true).unwrap();
            println!("{name}: {} cz in declared order, {} cz chosen ({} swaps)", plain.two_qubit_gates, best.two_qubit_gates, best.swaps);
            assert!(best.two_qubit_gates <= plain.two_qubit_gates, "{name}: choosing never makes it worse");
        }
        // The explicit `swap` costs no gates: only the `cnot` that follows.
        let free = to_isa(&compile(cases[3].1, &opts).unwrap(), &Target::line(5), true, true).unwrap();
        assert_eq!(free.two_qubit_gates, 1);
        // Two distant pairs that interact: seated together, no swaps.
        let far = to_isa(&compile(cases[2].1, &opts).unwrap(), &Target::line(6), true, true).unwrap();
        assert_eq!((far.two_qubit_gates, far.swaps), (2, 0));
        // On a row every pair of a QFT costs a controlled phase and a swap that
        // share a `cz` (3 in all), except the last pair, which needs no swap (2).
        for n in [3usize, 6, 10] {
            let src = format!("qreg q[{n}]; creg c[{n}]; x q[0]; qft q; measure q -> c;");
            let isa = to_isa(&compile(&src, &opts).unwrap(), &Target::line(n), true, true).unwrap();
            let best_known = 3 * n * (n - 1) / 2 - 1;
            println!("QFT on {n}: {} cz, {} layers", isa.two_qubit_gates, isa.two_qubit_depth);
            assert!(isa.two_qubit_gates <= best_known, "QFT on {n}: {} cz, expected at most {best_known}", isa.two_qubit_gates);
        }
    }

    /// With fractional gates a controlled rotation costs one `rzz` instead of
    /// two `cz`, and a general one-qubit gate one pulse instead of two.
    #[test]
    fn fractional_gates_save_two_qubit_gates() {
        use crate::{compile, CompileOptions, Fusion};
        let opts = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
        let qaoa = "OPENQASM 3.0; include \"stdgates.inc\"; qubit[5] q; bit[5] c; h q; rzz(0.4) q[0], q[1]; rzz(0.4) q[1], q[2]; rzz(0.4) q[2], q[3]; rzz(0.4) q[3], q[4]; rx(0.7) q; rzz(-2.9) q[0], q[1]; rzz(1.9) q[1], q[2]; rx(1.1) q; c = measure q;";
        let cases = [
            ("QAOA layers on a row, 5 qubits", qaoa, 6, 12),
            ("random rotations", "qreg q[4]; creg c[4]; h q; ctrl(q[0]) ry(0.9) q[1]; ctrl(q[1]) rx(0.3) q[2]; ctrl(q[2]) u(0.4, 1.2, -0.7) q[3]; ctrl(q[3]) ry(2.2) q[2]; measure q -> c;", 4, 8),
            ("controlled rotations", "qreg q[3]; creg c[3]; h q; ctrl(q[0]) ry(0.9) q[1]; cphase(1.3) q[1], q[2]; ctrl(q[2]) rz(0.5) q[1]; measure q -> c;", 3, 6),
        ];
        // A QFT on a row is cheaper with `cz` shared with each swap: it stays as it was.
        let qft = compile("qreg q[6]; creg c[6]; x q[0]; qft q; measure q -> c;", &opts).unwrap();
        let frac = to_isa(&qft, &Target { fractional: true, ..Target::line(6) }, true, true).unwrap();
        assert!(frac.two_qubit_gates <= 44, "QFT: {}", frac.two_qubit_gates);
        // Nothing to save on two-qubit gates: nothing fractional at all, not even `rx`.
        let bell = compile("qreg q[2]; creg c[2]; ry(1.57) q[0]; cnot q[0], q[1]; measure q -> c;", &opts).unwrap();
        let same = to_isa(&bell, &Target { fractional: true, ..Target::line(2) }, true, true).unwrap();
        assert_eq!((same.fractional_gates, same.fractional_pulses), (0, 0), "{}", same.qasm);
        for (name, src, rzz_at_most, cz_before) in cases {
            let program = compile(src, &opts).unwrap();
            let n = program.n_qubits;
            let plain = to_isa(&program, &Target::line(n), true, true).unwrap();
            let frac = to_isa(&program, &Target { fractional: true, ..Target::line(n) }, true, true).unwrap();
            println!("{name}: {} cz and {} pulses → {} two-qubit gates ({} rzz) and {} pulses", plain.two_qubit_gates, plain.one_qubit_pulses, frac.two_qubit_gates, frac.fractional_gates, frac.one_qubit_pulses);
            assert!(plain.two_qubit_gates <= cz_before, "{name}: {} cz without fractional gates", plain.two_qubit_gates);
            assert!(frac.fractional_gates <= rzz_at_most && frac.two_qubit_gates < plain.two_qubit_gates, "{name}: {} two-qubit gates", frac.two_qubit_gates);
            assert!(frac.one_qubit_pulses <= plain.one_qubit_pulses);
            assert!(!plain.qasm.contains("rzz") && !plain.qasm.contains("rx("), "without the option nothing fractional comes out");
        }
    }

    /// With calibration, the chosen row is the one with the lowest error: compared
    /// against exhaustive search on small chips with random errors.
    #[test]
    fn a_broken_coupling_is_never_used() {
        use crate::{compile, CompileOptions, Fusion};
        let target = Target { n_qubits: 3, edges: vec![(0, 1), (1, 2)], fractional: false };
        let mut cal = Calibration::default();
        cal.cz_error.insert((0, 1), 1.0);
        let program = |n: usize| compile(&format!("qreg q[{n}]; creg c[{n}]; h q[0]; cnot q[0], q[{}]; measure q -> c;", n - 1), &CompileOptions { arity2: true, fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
        let two = to_isa_with(&program(2), &target, Some(&cal), true, true).unwrap();
        assert!(!two.qasm.contains("$0"), "{}", two.qasm);
        let e = to_isa_with(&program(3), &target, Some(&cal), true, true).err().expect("there is no healthy row of three");
        assert!(e.contains("the part of this device that works has 2"), "{e}");
    }

    #[test]
    fn with_calibration_it_picks_the_best_row() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        for case in 0..40 {
            // 3×4 grid with scattered errors and the occasional broken coupling.
            let (w, h) = (4u32, 3u32);
            let mut edges = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    if x + 1 < w { edges.push((y * w + x, y * w + x + 1)); }
                    if y + 1 < h { edges.push((y * w + x, (y + 1) * w + x)); }
                }
            }
            let target = Target { n_qubits: 12, edges: edges.clone(), fractional: false };
            let mut cal = Calibration { readout_error: (0..12).map(|_| 0.005 + 0.05 * rnd()).collect(), ..Default::default() };
            for &(a, b) in &edges {
                let broken = rnd() < 0.12;
                cal.cz_error.insert((a.min(b), a.max(b)), if broken { 1.0 } else { 0.001 + 0.02 * rnd() });
            }
            let n = 2 + case % 5;
            // Brute force: all simple paths of n qubits with nothing broken.
            fn all(adj: &[Vec<u32>], path: &mut Vec<u32>, n: usize, out: &mut Vec<Vec<u32>>) {
                if path.len() == n { out.push(path.clone()); return; }
                for &q in &adj[*path.last().unwrap() as usize] {
                    if !path.contains(&q) { path.push(q); all(adj, path, n, out); path.pop(); }
                }
            }
            let mut adj = vec![Vec::new(); 12];
            for &(a, b) in &edges {
                if cal.cz(a, b).unwrap() < UNUSABLE { adj[a as usize].push(b); adj[b as usize].push(a); }
            }
            let mut paths = Vec::new();
            for s in 0..12 { all(&adj, &mut vec![s], n, &mut paths); }
            let optimum = paths.iter().map(|p| cal.line_cost(p)).fold(f64::INFINITY, f64::min);
            match find_best_line(&target, n, &cal) {
                Some(line) => {
                    assert!(line.windows(2).all(|w| cal.cz(w[0], w[1]).unwrap() < UNUSABLE), "case {case}: uses a broken coupling");
                    assert!((cal.line_cost(&line) - optimum).abs() < 1e-12, "case {case}: cost {} and the optimum is {optimum}", cal.line_cost(&line));
                }
                None => assert!(paths.is_empty(), "case {case}: there were rows and it found none"),
            }
        }
        // On a large chip (ring of 150) with a bad zone, it avoids it.
        let ring = Target { n_qubits: 150, edges: (0..150).map(|i| (i, (i + 1) % 150)).collect(), fractional: false };
        let mut cal = Calibration { readout_error: (0..150).map(|q| if (40..110).contains(&q) { 0.01 } else { 0.06 }).collect(), ..Default::default() };
        for i in 0..150u32 {
            let j = (i + 1) % 150;
            cal.cz_error.insert((i.min(j), i.max(j)), if i == 70 { 1.0 } else { 0.003 });
        }
        let line = find_best_line(&ring, 20, &cal).expect("there is room");
        assert!(line.iter().all(|q| (40..110).contains(q)), "it left the good zone: {line:?}");
        assert!(!line.windows(2).any(|w| (w[0].min(w[1]), w[0].max(w[1])) == (70, 71)), "it used the broken coupling");
        // Without data (empty calibration) it behaves as before.
        assert!(to_isa_with(&crate::compile("qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;", &crate::CompileOptions { arity2: true, fusion: crate::Fusion::Off, fuse_max_qubits: 0, ..crate::CompileOptions::exact() }).unwrap(), &Target::line(3), Some(&Calibration::default()), true, true).is_ok());
    }

    /// Awkwardly shaped chips: the translated circuit only uses couplings that
    /// exist, and when there is no room it says so with a message, not a panic.
    #[test]
    fn oddly_shaped_chips() {
        use crate::{compile, CompileOptions, Fusion};
        let opts = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
        let program = |n: usize| {
            let toffoli = if n >= 3 { format!("ccx q[0], q[1], q[{}];", n - 1) } else { String::new() };
            let src = format!("qreg q[{n}]; creg c[{n}]; h q; cnot q[0], q[{}]; {toffoli} qft q; measure q -> c;", n - 1);
            compile(&src, &opts).unwrap()
        };
        let grid = |w: u32, h: u32| {
            let mut e = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    if x + 1 < w { e.push((y * w + x, y * w + x + 1)); }
                    if y + 1 < h { e.push((y * w + x, (y + 1) * w + x)); }
                }
            }
            Target { n_qubits: (w * h) as usize, edges: e, fractional: false }
        };
        // (name, chip, qubits requested, must it fit?)
        let cases: Vec<(&str, Target, usize, bool)> = vec![
            ("ring", Target { n_qubits: 8, edges: (0..8).map(|i| (i, (i + 1) % 8)).collect(), fractional: false }, 8, true),
            ("star", Target { n_qubits: 6, edges: (1..6).map(|i| (0, i)).collect(), fractional: false }, 3, true),
            ("star without a long row", Target { n_qubits: 6, edges: (1..6).map(|i| (0, i)).collect(), fractional: false }, 4, true),
            ("T", Target { n_qubits: 7, edges: vec![(0, 1), (1, 2), (2, 3), (3, 4), (2, 5), (5, 6)], fractional: false }, 5, true),
            ("full 4x4 grid", grid(4, 4), 16, true),
            ("3x5 grid", grid(3, 5), 11, true),
            ("two islands", Target { n_qubits: 8, edges: vec![(0, 1), (1, 2), (4, 5), (5, 6), (6, 7)], fractional: false }, 4, true),
            ("two small islands", Target { n_qubits: 8, edges: vec![(0, 1), (1, 2), (4, 5), (5, 6), (6, 7)], fractional: false }, 5, false),
            ("repeated and reversed edges", Target { n_qubits: 4, edges: vec![(1, 0), (0, 1), (2, 1), (1, 2), (3, 2), (2, 2), (9, 1)], fractional: false }, 4, true),
            ("no couplings", Target { n_qubits: 5, edges: vec![], fractional: false }, 2, false),
            ("non-contiguous numbering", Target { n_qubits: 40, edges: vec![(31, 7), (7, 22), (22, 3), (3, 39)], fractional: false }, 5, true),
        ];
        for (name, target, n, fits) in cases {
            let out = to_isa(&program(n), &target, true, true);
            if !fits {
                assert!(out.unwrap_err().contains("the part of this device that works has"), "{name}: should have been rejected with a clear message");
                continue;
            }
            let isa = out.unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(isa.physical.len(), n, "{name}");
            let mut seen = isa.physical.clone();
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen.len(), n, "{name}: repeated physical qubits");
            let joined = |a: u32, b: u32| target.edges.iter().any(|&(x, y)| (x, y) == (a, b) || (y, x) == (a, b));
            let mut czs = 0;
            for line in isa.qasm.lines().filter(|l| l.starts_with("cz ")) {
                let q: Vec<u32> = line.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap()).collect();
                assert!(joined(q[0], q[1]), "{name}: `{line}` uses a coupling that does not exist");
                czs += 1;
            }
            assert_eq!(czs, isa.two_qubit_gates, "{name}: the count does not match the circuit");
            assert_eq!(isa.measurements, n, "{name}");
        }
        // A single qubit fits anywhere, even without couplings.
        let one = compile("qreg q[1]; creg c[1]; h q[0]; measure q -> c;", &opts).unwrap();
        assert!(to_isa(&one, &Target { n_qubits: 3, edges: vec![], fractional: false }, true, true).is_ok());
    }
}
