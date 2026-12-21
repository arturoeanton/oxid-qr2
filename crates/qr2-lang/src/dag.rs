//! Circuito como DAG + optimizador de **Gate Fusion**.
//!
//! El DAG se guarda en una *arena*: un `Vec<Node>` donde las aristas son
//! índices (`u32`). Es el patrón idiomático en Rust para grafos: sin
//! `Rc<RefCell<…>>`, sin ciclos de ownership, contiguo en memoria.
//!
//! Cada nodo es una operación; hay una arista `p → n` si `n` usa un qubit
//! (o bit clásico) cuyo último usuario fue `p`. El orden de inserción ya es
//! un orden topológico válido, así que linealizar es recorrer el `Vec`.
//!
//! ## Gate fusion
//! Aplicar una compuerta a un statevector de `n` qubits cuesta una pasada por
//! `2^n` amplitudes (¡el ancho de banda de memoria manda!). Multiplicar dos
//! matrices 2×2 cuesta nanosegundos. Entonces, si dos compuertas de 1 qubit
//! son vecinas en el mismo cable del DAG, conviene componerlas *en el
//! compilador* y hacer una sola pasada:
//!
//! ```text
//!   ──H──T──H──   ⇒   ──[H·T·H]──        (3 pasadas → 1)
//! ```
//!
//! Lo mismo vale para **conos conexos** de compuertas sobre hasta `k` qubits
//! (k ≤ 4): colapsan a una única unitaria densa `2^k × 2^k` que se aplica en
//! un solo barrido de memoria. El statevector está limitado por ancho de
//! banda de RAM (intensidad aritmética < 0.4 FLOP/byte por compuerta suelta):
//! hacer 16 multiplicaciones por amplitud en una pasada es mucho más barato
//! que hacer 8 pasadas de 2. Toda la composición se hace en `f64`.
//!
//! ### Algoritmo (voraz, una pasada)
//! Un bloque está *abierto* mientras sea el último nodo en **todos** sus
//! cables: nada posterior lo toca, así que puede "deslizarse" hasta el
//! presente sin cambiar el circuito. Para cada compuerta nueva se juntan los
//! bloques abiertos de sus cables; si la unión de qubits entra en `k`, todos
//! se funden con ella en un bloque nuevo (bloques abiertos distintos actúan
//! sobre qubits disjuntos, por lo tanto conmutan).

use crate::ir::{Op, OpKind};
use crate::math::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fusion {
    Off,
    /// Sólo dentro de una misma sentencia fuente: `Step` sigue mostrando
    /// exactamente el efecto de cada línea (modo por defecto del IDE).
    PerStatement,
    /// Fusión a través de sentencias (máximo rendimiento para `Run`).
    Global,
}

pub struct Node {
    pub op: Op,
    pub preds: Vec<u32>,
    pub depth: u32,
    alive: bool,
    /// Cuántas compuertas originales contiene (1 = sin fusionar).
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

/// Matriz densa de una op unitaria sin condición: `(qubits, 2^k × 2^k)`.
/// `None` si no es fusionable o si toca más de `max` qubits.
fn op_dense(op: &Op, max: usize) -> Option<(Vec<u32>, Vec<C64>)> {
    if op.cond.is_some() {
        return None;
    }
    let qubits = match &op.kind {
        OpKind::Gate { .. } | OpKind::Swap { .. } | OpKind::Gate2 { .. } | OpKind::GateK { .. } => op.qubits(),
        _ => return None,
    };
    if qubits.len() > max {
        return None;
    }
    let dim = 1usize << qubits.len();
    let m = match &op.kind {
        OpKind::Gate { m, controls, .. } => {
            // Identidad salvo en el subespacio donde todos los controles (bits bajos) valen 1.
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
        _ => unreachable!(),
    };
    Some((qubits, m))
}

/// Elige la representación más compacta para un bloque fusionado.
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
    /// Construye el DAG fusionando sobre la marcha bloques de hasta `max_qubits` qubits.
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
        // Último nodo vivo en cada cable cuántico.
        let mut last: Vec<Option<usize>> = vec![None; n_qubits];

        for op in ops {
            // Las marcas de control de flujo y las asignaciones también son
            // barreras: lo que está de un lado de un salto no se puede fundir
            // con lo del otro, porque no siempre se ejecutan juntos.
            if matches!(op.kind, OpKind::Breakpoint { .. }) || op.is_classical() {
                // Barrera total: en un breakpoint el estado debe ser exactamente
                // el que el usuario espera ver, nada puede "cruzar" la pausa.
                last.iter_mut().for_each(|l| *l = None);
                dag.push(op);
                continue;
            }
            if let Some((qs, m)) = op_dense(&op, max) {
                // Bloques abiertos y fusionables en los cables de esta compuerta.
                let mut union = qs.clone();
                let mut chosen: Vec<(usize, Vec<u32>, Vec<C64>)> = Vec::new();
                for &q in &qs {
                    let Some(p) = last[q as usize] else { continue };
                    if chosen.iter().any(|c| c.0 == p) {
                        continue;
                    }
                    let node = &dag.nodes[p];
                    let allowed = fusion == Fusion::Global || node.op.group == op.group;
                    let Some((pq, pm)) = (if allowed { op_dense(&node.op, max) } else { None }) else { continue };
                    let open = pq.iter().all(|&x| last[x as usize] == Some(p));
                    let extra = pq.iter().filter(|x| !union.contains(x)).count();
                    if open && union.len() + extra <= max {
                        union.extend(pq.iter().filter(|x| !union.contains(x)).copied().collect::<Vec<_>>());
                        chosen.push((p, pq, pm));
                    }
                }
                if !chosen.is_empty() {
                    let dim = 1usize << union.len();
                    let mut acc = dense_identity(dim);
                    let mut merged = 1;
                    for (p, pq, pm) in &chosen {
                        acc = dense_mul(&dense_embed(pm, pq, &union), &acc, dim);
                        merged += dag.nodes[*p].merged;
                        dag.nodes[*p].alive = false;
                        if union.len() == 1 {
                            dag.fused_1q += 1;
                        } else {
                            dag.fused_2q += 1;
                        }
                    }
                    acc = dense_mul(&dense_embed(&m, &qs, &union), &acc, dim);
                    let mut fused = op;
                    fused.kind = dense_to_kind(union.clone(), acc);
                    let id = dag.push(fused);
                    dag.nodes[id].merged = merged;
                    for q in union {
                        last[q as usize] = Some(id);
                    }
                    continue;
                }
            }
            let qs = op.qubits();
            let id = dag.push(op);
            for q in qs {
                last[q as usize] = Some(id);
            }
        }

        // Cancelaciones: un bloque que dio la identidad exacta (H·H, U·U†) se elimina.
        for node in &mut dag.nodes {
            if node.alive && node.merged > 1 {
                if let Some((qs, m)) = op_dense(&node.op, 4) {
                    if dense_is_identity(&m, 1 << qs.len(), 1e-12) {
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
        self.nodes.push(Node { op, preds: Vec::new(), depth: 0, alive: true, merged: 1 });
        self.nodes.len() - 1
    }

    /// Calcula aristas (predecesores) y profundidad de cada nodo.
    fn wire(&mut self) {
        let mut last_q: Vec<Option<u32>> = vec![None; self.n_qubits];
        let mut last_c: Vec<Option<u32>> = vec![None; self.n_clbits];
        for i in 0..self.nodes.len() {
            let mut preds: Vec<u32> = Vec::new();
            let (qs, mut cs): (Vec<u32>, Vec<u32>) = {
                let op = &self.nodes[i].op;
                (op.qubits(), op.cond.as_ref().map(|c| c.bits.clone()).unwrap_or_default())
            };
            let is_bp = matches!(self.nodes[i].op.kind, OpKind::Breakpoint { .. }) || self.nodes[i].op.is_classical();
            if let OpKind::Measure { c, .. } = self.nodes[i].op.kind {
                cs.push(c);
            }
            for &q in &qs {
                if let Some(p) = last_q[q as usize] {
                    if !preds.contains(&p) {
                        preds.push(p);
                    }
                }
            }
            for &c in &cs {
                if let Some(p) = last_c[c as usize] {
                    if !preds.contains(&p) {
                        preds.push(p);
                    }
                }
            }
            let base = preds.iter().map(|&p| self.nodes[p as usize].depth).max().unwrap_or(0);
            self.nodes[i].depth = if is_bp { base } else { base + 1 };
            self.nodes[i].preds = preds;
            for &q in &qs {
                last_q[q as usize] = Some(i as u32);
            }
            if let OpKind::Measure { c, .. } = self.nodes[i].op.kind {
                last_c[c as usize] = Some(i as u32);
            }
        }
    }

    pub fn depth(&self) -> usize {
        self.nodes.iter().map(|n| n.depth as usize).max().unwrap_or(0)
    }

    /// Linealiza a bytecode: el orden de la arena ya es topológico.
    pub fn into_ops(self) -> Vec<Op> {
        self.nodes.into_iter().map(|n| n.op).collect()
    }
}
