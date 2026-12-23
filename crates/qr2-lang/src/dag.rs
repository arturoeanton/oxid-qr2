//! Circuit as a DAG + **Gate Fusion** optimizer.
//!
//! The DAG is stored in an *arena*: a `Vec<Node>`, contiguous in memory, with
//! no `Rc<RefCell<…>>` and no ownership cycles.
//!
//! Each node is an operation; there is an edge `p → n` if `n` uses a qubit
//! (or classical bit) whose last user was `p`. The edges are not stored: the
//! last user of each wire is all that fusion and depth need. Insertion order
//! is already a valid topological order, so linearizing is just walking the `Vec`.
//!
//! ## Gate fusion
//! Applying a gate to a statevector of `n` qubits costs one pass over
//! `2^n` amplitudes (memory bandwidth dominates!). Multiplying two 2×2
//! matrices costs nanoseconds. So if two 1-qubit gates are neighbours on
//! the same wire of the DAG, it pays to compose them *in the compiler*
//! and make a single pass:
//!
//! ```text
//!   ──H──T──H──   ⇒   ──[H·T·H]──        (3 passes → 1)
//! ```
//!
//! The same holds for **connected cones** of gates over up to `k` qubits
//! (k ≤ 4): they collapse into a single dense `2^k × 2^k` unitary applied in
//! one memory sweep. The statevector is limited by RAM bandwidth
//! (arithmetic intensity < 0.4 FLOP/byte per individual gate): doing 16
//! multiplications per amplitude in one pass is much cheaper than doing
//! 8 passes of 2. All composition is done in `f64`.
//!
//! ### Algorithm (greedy, one pass)
//! A block is *open* while it is the last node on **all** of its wires:
//! nothing later touches it, so it can "slide" up to the present without
//! changing the circuit. For each new gate, the open blocks on its wires are
//! collected; if the union of qubits fits in `k`, they are all merged with it
//! into a new block (distinct open blocks act on disjoint qubits, and
//! therefore commute).

use crate::ir::{Op, OpKind};
use crate::math::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fusion {
    Off,
    /// Only within a single source statement: `Step` still shows
    /// exactly the effect of each line (the IDE's default mode).
    PerStatement,
    /// Fusion across statements (maximum performance for `Run`).
    Global,
}

pub struct Node {
    pub op: Op,
    /// Operations one after another up to this one, itself included.
    pub depth: u32,
    alive: bool,
    /// How many original gates it contains (1 = not fused).
    merged: usize,
}

pub struct Dag {
    pub nodes: Vec<Node>,
    n_qubits: usize,
    n_clbits: usize,
    pub fused_1q: usize,
    pub fused_2q: usize,
    pub cancelled: usize,
    pub fused_inputs: usize,
    pub fused_blocks: usize,
}

/// The qubits of an op that can be fused, if there are at most `max` (up to 4).
#[derive(Clone, Copy)]
struct Wires {
    q: [u32; 4],
    n: usize,
}
impl std::ops::Deref for Wires {
    type Target = [u32];
    fn deref(&self) -> &[u32] {
        &self.q[..self.n]
    }
}
fn fusable(op: &Op, max: usize) -> Option<Wires> {
    if op.cond.is_some() || !matches!(op.kind, OpKind::Gate { .. } | OpKind::Swap { .. } | OpKind::Gate2 { .. } | OpKind::GateK { .. }) {
        return None;
    }
    let mut w = Wires { q: [0; 4], n: 0 };
    for q in op.wires() {
        if w.n == max.min(4) {
            return None;
        }
        w.q[w.n] = q;
        w.n += 1;
    }
    Some(w)
}

/// Dense matrix (`2^k × 2^k`, on its qubits in the order of `wires`) of an op that `fusable` accepted.
fn dense(op: &Op) -> Vec<C64> {
    let dim = 1usize << op.wires().count();
    match &op.kind {
        OpKind::Gate { m, controls, .. } => {
            // Identity except in the subspace where all the controls (low bits) are 1.
            let (c, cm) = (controls.len(), (1usize << controls.len()) - 1);
            let mut d = dense_identity(dim);
            for i in 0..2 {
                for j in 0..2 {
                    d[(cm | i << c) * dim + (cm | j << c)] = m[i][j];
                }
            }
            d
        }
        OpKind::Swap { controls, .. } => {
            let (c, cm) = (controls.len(), (1usize << controls.len()) - 1);
            let mut d = dense_identity(dim);
            let (i01, i10) = (cm | 1 << c, cm | 2 << c);
            d[i01 * dim + i01] = C64::ZERO;
            d[i10 * dim + i10] = C64::ZERO;
            d[i01 * dim + i10] = C64::ONE;
            d[i10 * dim + i01] = C64::ONE;
            d
        }
        OpKind::Gate2 { m, .. } => m.iter().flatten().copied().collect(),
        OpKind::GateK { m, .. } => m.clone(),
        _ => unreachable!("only what `fusable` accepts"),
    }
}

/// Picks the most compact representation for a fused block.
fn dense_to_kind(qubits: Vec<u32>, m: Vec<C64>) -> OpKind {
    match qubits.len() {
        1 => OpKind::Gate { name: "u", m: [[m[0], m[1]], [m[2], m[3]]], target: qubits[0], controls: vec![] },
        2 => {
            let mut g = mat4_identity();
            for (i, row) in g.iter_mut().enumerate() {
                row.copy_from_slice(&m[i * 4..i * 4 + 4]);
            }
            OpKind::Gate2 { a: qubits[0], b: qubits[1], m: Box::new(g) }
        }
        _ => OpKind::GateK { qubits, m },
    }
}

impl Dag {
    /// Builds the DAG, fusing blocks of up to `max_qubits` qubits on the fly.
    pub fn build(ops: Vec<Op>, n_qubits: usize, n_clbits: usize, fusion: Fusion, max_qubits: usize) -> Dag {
        let mut dag = Dag {
            nodes: Vec::with_capacity(ops.len()),
            n_qubits,
            n_clbits,
            fused_1q: 0,
            fused_2q: 0,
            cancelled: 0,
            fused_inputs: 0,
            fused_blocks: 0,
        };
        let max = if fusion == Fusion::Off { 0 } else { max_qubits.min(4) };
        // Last live node on each quantum wire.
        let mut last: Vec<Option<usize>> = vec![None; n_qubits];

        for op in ops {
            // Control-flow markers and assignments are barriers too: what is on
            // one side of a jump cannot be merged with what is on the other,
            // because they are not always executed together.
            if matches!(op.kind, OpKind::Breakpoint { .. }) || op.is_classical() {
                // Full barrier: at a breakpoint the state must be exactly the one
                // the user expects to see; nothing may "cross" the pause.
                last.iter_mut().for_each(|l| *l = None);
                dag.push(op);
                continue;
            }
            if let Some(qs) = fusable(&op, max) {
                // Open, fusable blocks on the wires of this gate. The matrices
                // are written only when there is something to multiply.
                let mut union = qs;
                let mut chosen: [Option<(usize, Wires)>; 4] = [None; 4];
                let mut found = 0;
                for &q in qs.iter() {
                    let Some(p) = last[q as usize] else { continue };
                    if chosen.iter().flatten().any(|c| c.0 == p) {
                        continue;
                    }
                    let node = &dag.nodes[p];
                    let allowed = fusion == Fusion::Global || node.op.group == op.group;
                    let Some(pq) = (if allowed { fusable(&node.op, max) } else { None }) else { continue };
                    let open = pq.iter().all(|&x| last[x as usize] == Some(p));
                    let extra = pq.iter().filter(|x| !union.contains(x)).count();
                    if open && union.n + extra <= max {
                        for &x in pq.iter() {
                            if !union.contains(&x) {
                                union.q[union.n] = x;
                                union.n += 1;
                            }
                        }
                        chosen[found] = Some((p, pq));
                        found += 1;
                    }
                }
                if found > 0 {
                    let dim = 1usize << union.n;
                    let mut acc: Option<Vec<C64>> = None;
                    let mut merged = 1;
                    for (p, pq) in chosen.iter().flatten() {
                        let block = dense_embed(&dense(&dag.nodes[*p].op), pq, &union);
                        acc = Some(match acc {
                            Some(acc) => dense_mul(&block, &acc, dim),
                            None => block,
                        });
                        merged += dag.nodes[*p].merged;
                        dag.nodes[*p].alive = false;
                        if union.n == 1 {
                            dag.fused_1q += 1;
                        } else {
                            dag.fused_2q += 1;
                        }
                    }
                    let acc = dense_mul(&dense_embed(&dense(&op), &qs, &union), &acc.expect("at least one block"), dim);
                    let mut fused = op;
                    fused.kind = dense_to_kind(union.to_vec(), acc);
                    let id = dag.push(fused);
                    dag.nodes[id].merged = merged;
                    for &q in union.iter() {
                        last[q as usize] = Some(id);
                    }
                    continue;
                }
            }
            let id = dag.nodes.len();
            for q in op.wires() {
                last[q as usize] = Some(id);
            }
            dag.push(op);
        }

        // Cancellations: a block that came out as the exact identity (H·H, U·U†) is removed.
        for node in &mut dag.nodes {
            if node.alive && node.merged > 1 {
                if let Some(qs) = fusable(&node.op, 4) {
                    if dense_is_identity(&dense(&node.op), 1 << qs.len(), 1e-12) {
                        node.alive = false;
                        dag.cancelled += 1;
                        continue;
                    }
                }
                dag.fused_inputs += node.merged;
                dag.fused_blocks += 1;
            }
        }
        dag.nodes.retain(|n| n.alive);
        dag.wire();
        dag
    }

    fn push(&mut self, op: Op) -> usize {
        self.nodes.push(Node { op, depth: 0, alive: true, merged: 1 });
        self.nodes.len() - 1
    }

    /// Computes the depth of each node: one more than the deepest of the
    /// operations it depends on, which are the last ones on its wires.
    fn wire(&mut self) {
        let mut on_q = vec![0u32; self.n_qubits];
        let mut on_c = vec![0u32; self.n_clbits];
        for node in &mut self.nodes {
            let op = &node.op;
            let result = if let OpKind::Measure { c, .. } = op.kind { Some(c) } else { None };
            let read = op.cond.iter().flat_map(|c| &c.bits).copied().chain(result).map(|c| on_c[c as usize]);
            let base = op.wires().map(|q| on_q[q as usize]).chain(read).max().unwrap_or(0);
            let is_bp = matches!(op.kind, OpKind::Breakpoint { .. }) || op.is_classical();
            node.depth = if is_bp { base } else { base + 1 };
            for q in op.wires() {
                on_q[q as usize] = node.depth;
            }
            if let Some(c) = result {
                on_c[c as usize] = node.depth;
            }
        }
    }

    pub fn depth(&self) -> usize {
        self.nodes.iter().map(|n| n.depth as usize).max().unwrap_or(0)
    }

    /// Linearizes to bytecode: the arena order is already topological.
    pub fn into_ops(self) -> Vec<Op> {
        self.nodes.into_iter().map(|n| n.op).collect()
    }
}
