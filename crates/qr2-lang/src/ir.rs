//! Representación intermedia: operaciones (`Op`) y programa compilado (`Program`, el "bytecode QBC").
//!
//! Una misma estructura `Op` recorre todo el pipeline:
//!
//! ```text
//! fuente ──lexer/parser──▶ AST ──elaboración──▶ HIR (Vec<Op> con Qft / ModMul de alto nivel)
//!        ──lowering──▶ compuertas elementales ──DAG + gate fusion──▶ Program (QBC lineal)
//! ```
//!
//! El HIR conserva `qft` y `mod_mul` como primitivas: así el *mismo* programa
//! puede compilarse a compuertas puras (backend exacto / MPS) o dejar
//! `mod_mul` como oráculo reversible (backend híbrido).

use crate::math::{Mat2, Mat4, C64};

/// Condición clásica `if (creg == valor)`: se evalúa en ejecución contra los bits medidos.
#[derive(Clone, Debug, PartialEq)]
pub struct Cond {
    /// Índices globales de bits clásicos, LSB primero.
    pub bits: Vec<u32>,
    pub value: u64,
}

#[derive(Clone, Debug)]
pub enum OpKind {
    /// Compuerta de 1 qubit `m` sobre `target`, opcionalmente (multi)controlada.
    Gate { name: &'static str, m: Mat2, target: u32, controls: Vec<u32> },
    /// Compuerta densa de 2 qubits producto de la fusión. Índice de base = `bit_a + 2·bit_b`.
    Gate2 { a: u32, b: u32, m: Box<Mat4> },
    /// Unitaria densa de `k = qubits.len()` qubits (3 ó 4) producto de la fusión
    /// multi-qubit: `2^k × 2^k` row-major, bit `j` del índice ↔ `qubits[j]`.
    GateK { qubits: Vec<u32>, m: Vec<C64> },
    Swap { a: u32, b: u32, controls: Vec<u32> },
    /// QFT de alto nivel (sólo existe en el HIR; el lowering siempre la expande).
    Qft { qubits: Vec<u32>, inverse: bool, cutoff: Option<u32>, controls: Vec<u32> },
    /// `|x> → |a·x mod n>` sobre `targets` (LSB primero). Identidad para `x >= n`.
    ModMul { a: u64, n: u64, targets: Vec<u32>, controls: Vec<u32> },
    Measure { q: u32, c: u32, reset: bool },
    Breakpoint { msg: String },
}

#[derive(Clone, Debug)]
pub struct Op {
    pub kind: OpKind,
    /// Línea del fuente (1-based) que originó la operación.
    pub line: u32,
    /// Identificador de *sentencia*: todas las compuertas que salen de una
    /// misma sentencia fuente (p. ej. un `qft reg;` entero) comparten grupo.
    /// El botón `Step` del IDE avanza de a un grupo.
    pub group: u32,
    pub cond: Option<Cond>,
    /// Marca interna: la op pertenece a un `compute`/`uncompute`. Un `ctrl`
    /// externo NO necesita controlarla (ver `elab.rs`).
    pub conj: bool,
}

impl Op {
    /// Todos los qubits que toca la operación (controles primero).
    pub fn qubits(&self) -> Vec<u32> {
        match &self.kind {
            OpKind::Gate { target, controls, .. } => {
                let mut v = controls.clone();
                v.push(*target);
                v
            }
            OpKind::Gate2 { a, b, .. } => vec![*a, *b],
            OpKind::GateK { qubits, .. } => qubits.clone(),
            OpKind::Swap { a, b, controls } => {
                let mut v = controls.clone();
                v.push(*a);
                v.push(*b);
                v
            }
            OpKind::Qft { qubits, controls, .. } => {
                let mut v = controls.clone();
                v.extend(qubits);
                v
            }
            OpKind::ModMul { targets, controls, .. } => {
                let mut v = controls.clone();
                v.extend(targets);
                v
            }
            OpKind::Measure { q, .. } => vec![*q],
            OpKind::Breakpoint { .. } => vec![],
        }
    }

    pub fn is_unitary(&self) -> bool {
        !matches!(self.kind, OpKind::Measure { .. } | OpKind::Breakpoint { .. })
    }
}

#[derive(Clone, Debug)]
pub struct Reg {
    pub name: String,
    pub start: u32,
    pub size: u32,
    /// Registro auxiliar creado por el compilador (ancillas del lowering).
    pub ancilla: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    /// Operaciones en el HIR (lo que escribió el usuario, loops desenrollados).
    pub hir_ops: usize,
    /// Operaciones tras el lowering a compuertas elementales.
    pub lowered_ops: usize,
    /// Operaciones finales del QBC (tras la fusión).
    pub final_ops: usize,
    /// Fusiones cuyo resultado es una compuerta de 1 qubit.
    pub fused_1q: usize,
    /// Fusiones cuyo resultado es un bloque denso de 2 a 4 qubits.
    pub fused_2q: usize,
    /// Compuertas originales que terminaron dentro de un bloque fusionado.
    pub fused_inputs: usize,
    /// Bloques fusionados resultantes.
    pub fused_blocks: usize,
    pub cancelled: usize,
    /// Profundidad del circuito (camino crítico del DAG).
    pub depth: usize,
}

/// Parámetro de entrada declarado con `param`.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: String,
    /// Valor escrito en el código.
    pub default: f64,
    /// Valor efectivo de esta compilación (el default o el inyectado).
    pub value: f64,
    pub line: u32,
}

/// Panel de interfaz declarado con `ui`: HTML puro que el IDE aísla en un iframe.
#[derive(Clone, Debug, PartialEq)]
pub struct UiPanel {
    pub name: String,
    pub html: String,
    /// Archivo del que salió el HTML (`None` si está escrito en línea en el .qr2).
    pub file: Option<String>,
    pub line: u32,
}

/// Programa compilado: lo que ejecutan los backends.
#[derive(Clone, Debug)]
pub struct Program {
    pub n_qubits: usize,
    pub n_clbits: usize,
    pub qregs: Vec<Reg>,
    pub cregs: Vec<Reg>,
    pub ops: Vec<Op>,
    pub stats: Stats,
    pub params: Vec<Param>,
    pub ui: Vec<UiPanel>,
}

impl Program {
    /// Etiqueta semántica de cada qubit: `work[3]`, `ctrl[0]`, …
    pub fn qubit_labels(&self) -> Vec<String> {
        let mut v = vec![String::new(); self.n_qubits];
        for r in &self.qregs {
            for i in 0..r.size {
                v[(r.start + i) as usize] = format!("{}[{}]", r.name, i);
            }
        }
        v
    }

    /// Valor entero de un registro clásico dado el vector global de bits.
    pub fn creg_value(&self, name: &str, clbits: u64) -> Option<u64> {
        let r = self.cregs.iter().find(|r| r.name == name)?;
        let mask = if r.size >= 64 { u64::MAX } else { (1u64 << r.size) - 1 };
        Some((clbits >> r.start) & mask)
    }
}
