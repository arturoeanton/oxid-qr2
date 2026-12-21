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

/// Expresión clásica que se evalúa **en ejecución** (enteros de 64 bits con
/// signo). Es lo que distingue a un `while` de un `for`: el `for` se
/// desenrolla al compilar; un `while` depende de lo que se midió.
#[derive(Clone, Debug, PartialEq)]
pub enum CExpr {
    Const(i64),
    /// Variable `int` (posición en la memoria clásica de la máquina).
    Var(u32),
    /// Elemento de un arreglo `int a[n]`: posición `base + index`.
    Elem { base: u32, len: u32, index: Box<CExpr> },
    /// Bits clásicos medidos, leídos como entero sin signo (LSB primero).
    Bits { start: u32, size: u32 },
    Neg(Box<CExpr>),
    Not(Box<CExpr>),
    Bin(&'static str, Box<CExpr>, Box<CExpr>),
}

impl CExpr {
    /// Evalúa contra el estado clásico. Las comparaciones dan 0 ó 1.
    pub fn eval(&self, clbits: u64, vars: &[i64]) -> Result<i64, String> {
        Ok(match self {
            CExpr::Const(v) => *v,
            CExpr::Var(i) => vars[*i as usize],
            CExpr::Elem { base, len, index } => {
                let i = index.eval(clbits, vars)?;
                if i < 0 || i >= *len as i64 {
                    return Err(format!("índice {i} fuera de rango (el arreglo tiene {len} elementos)"));
                }
                vars[*base as usize + i as usize]
            }
            CExpr::Bits { start, size } => {
                let mask = if *size >= 64 { u64::MAX } else { (1u64 << size) - 1 };
                ((clbits >> start) & mask) as i64
            }
            CExpr::Neg(a) => a.eval(clbits, vars)?.wrapping_neg(),
            CExpr::Not(a) => (a.eval(clbits, vars)? == 0) as i64,
            CExpr::Bin(op, a, b) => {
                let x = a.eval(clbits, vars)?;
                // Cortocircuito: en `i < n && a[i] == 0` el segundo término no se evalúa.
                match *op {
                    "&&" if x == 0 => return Ok(0),
                    "||" if x != 0 => return Ok(1),
                    _ => {}
                }
                let y = b.eval(clbits, vars)?;
                match *op {
                    "+" => x.wrapping_add(y),
                    "-" => x.wrapping_sub(y),
                    "*" => x.wrapping_mul(y),
                    "/" | "%" if y == 0 => return Err("división por cero".into()),
                    "/" => x.wrapping_div(y),
                    "%" => x.rem_euclid(y),
                    "<<" => x.wrapping_shl(y.clamp(0, 63) as u32),
                    ">>" => x.wrapping_shr(y.clamp(0, 63) as u32),
                    "&" => x & y,
                    "|" => x | y,
                    "^" => x ^ y,
                    "==" => (x == y) as i64,
                    "!=" => (x != y) as i64,
                    "<" => (x < y) as i64,
                    ">" => (x > y) as i64,
                    "<=" => (x <= y) as i64,
                    ">=" => (x >= y) as i64,
                    "&&" | "||" => (y != 0) as i64,
                    other => return Err(format!("operador `{other}` no disponible en ejecución")),
                }
            }
        })
    }

    /// Texto de la expresión, válido tanto en `.qr2` como en OpenQASM 3.
    pub fn text(&self, vars: &[Var], cregs: &[Reg]) -> String {
        let var_at = |slot: u32| vars.iter().find(|v| slot >= v.slot && slot < v.slot + v.len).map_or("?", |v| v.name.as_str()).to_string();
        match self {
            CExpr::Const(v) => v.to_string(),
            CExpr::Var(i) => var_at(*i),
            CExpr::Elem { base, index, .. } => format!("{}[{}]", var_at(*base), index.text(vars, cregs)),
            CExpr::Bits { start, size } => match cregs.iter().find(|r| *start >= r.start && start + size <= r.start + r.size) {
                Some(r) if *size == r.size => r.name.clone(),
                Some(r) => format!("{}[{}]", r.name, start - r.start),
                None => "?".into(),
            },
            CExpr::Neg(a) => format!("-{}", a.atom(vars, cregs)),
            CExpr::Not(a) => format!("!{}", a.atom(vars, cregs)),
            CExpr::Bin(op, a, b) => format!("{} {op} {}", a.atom(vars, cregs), b.atom(vars, cregs)),
        }
    }
    fn atom(&self, vars: &[Var], cregs: &[Reg]) -> String {
        match self {
            CExpr::Bin(..) => format!("({})", self.text(vars, cregs)),
            _ => self.text(vars, cregs),
        }
    }
}

/// Destino de una asignación clásica en ejecución.
#[derive(Clone, Debug, PartialEq)]
pub enum Dest {
    Var(u32),
    Elem { base: u32, len: u32, index: CExpr },
    /// Bits de un `creg` (el valor se trunca a su ancho).
    Bits { start: u32, size: u32 },
}

/// Marcas de control de flujo. El bytecode sigue siendo una lista plana: un
/// `while` son dos marcas (cabeza y cola) que la máquina interpreta como
/// saltos. Guardarlas como marcas *estructuradas*, y no como saltos sueltos,
/// permite además dibujarlas y exportarlas de vuelta a `while { … }`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// Si la condición es falsa salta después de su `EndWhile`.
    While,
    /// Vuelve a su `While`.
    EndWhile,
    /// Si la condición es falsa salta después de su `Else` (o de su `EndIf`).
    If,
    /// Fin de la rama verdadera: salta a su `EndIf`.
    Else,
    EndIf,
}

/// Variable clásica de ejecución declarada con `int`.
#[derive(Clone, Debug, PartialEq)]
pub struct Var {
    pub name: String,
    /// Primera posición en la memoria clásica de la máquina.
    pub slot: u32,
    /// 1 para un escalar; `n` para `int a[n]`.
    pub len: u32,
    pub array: bool,
}

#[derive(Clone, Debug)]
pub enum OpKind {
    /// Marca de control de flujo. `id` empareja las marcas de una misma
    /// construcción; `target` es el índice de la marca a la que salta (lo
    /// resuelve [`resolve_flow`] al final, cuando el bytecode ya no cambia).
    Flow { kind: Flow, id: u32, cond: Option<CExpr>, target: u32 },
    /// Asignación clásica en ejecución: `i = i + 1;`, `c = 0;`.
    Assign { dest: Dest, value: CExpr },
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
            OpKind::Breakpoint { .. } | OpKind::Flow { .. } | OpKind::Assign { .. } => vec![],
        }
    }

    pub fn is_unitary(&self) -> bool {
        !matches!(self.kind, OpKind::Measure { .. } | OpKind::Breakpoint { .. } | OpKind::Flow { .. } | OpKind::Assign { .. })
    }

    /// ¿Es parte de la máquina clásica (control de flujo o asignación)?
    pub fn is_classical(&self) -> bool {
        matches!(self.kind, OpKind::Flow { .. } | OpKind::Assign { .. })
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

/// Completa el `target` de cada marca de control de flujo con el índice de su
/// pareja. Se llama una sola vez, sobre el bytecode definitivo.
pub fn resolve_flow(ops: &mut [Op]) {
    use std::collections::HashMap;
    let mut at: HashMap<(u32, u8), u32> = HashMap::new();
    let tag = |k: Flow| k as u8;
    for (i, op) in ops.iter().enumerate() {
        if let OpKind::Flow { kind, id, .. } = &op.kind {
            at.insert((*id, tag(*kind)), i as u32);
        }
    }
    for op in ops.iter_mut() {
        if let OpKind::Flow { kind, id, target, .. } = &mut op.kind {
            let find = |k: Flow| at.get(&(*id, tag(k))).copied();
            *target = match kind {
                Flow::While => find(Flow::EndWhile),
                Flow::EndWhile => find(Flow::While),
                Flow::If => find(Flow::Else).or_else(|| find(Flow::EndIf)),
                Flow::Else => find(Flow::EndIf),
                Flow::EndIf => None,
            }
            .unwrap_or(0);
        }
    }
}

/// Tope de elementos del diagrama: más allá de eso nadie lo lee, y sólo pesa.
pub const MAX_CIRCUIT_ITEMS: usize = 6000;

/// Un elemento del **diagrama de circuito**: el programa tal como lo escribió
/// el usuario (HIR), antes del lowering y de la fusión. Un `qft` o un
/// `mod_mul` son una sola caja, no las cientos de compuertas en que se expanden.
#[derive(Clone, Debug, PartialEq)]
pub struct CircuitItem {
    /// `gate`, `swap`, `block` (qft / mod_mul), `measure`, `breakpoint`,
    /// `flow` (while / if / else / end) o `assign`.
    pub kind: &'static str,
    pub label: String,
    pub targets: Vec<u32>,
    pub controls: Vec<u32>,
    /// Bit clásico de destino (sólo `measure`).
    pub clbit: Option<u32>,
    /// Condición clásica, ya legible: `c == 3`, `m[1] == 1`.
    pub cond: Option<String>,
    pub line: u32,
    /// Sentencia a la que pertenece: es lo que une el diagrama con el
    /// bytecode que realmente se ejecuta (ver `Op::group`).
    pub group: u32,
}

/// Arma el diagrama a partir del HIR.
pub fn circuit_of(hir: &[Op], cregs: &[Reg], vars: &[Var]) -> Vec<CircuitItem> {
    let cond_text = |c: &Cond| -> String {
        let (lo, hi) = (c.bits.iter().copied().min().unwrap_or(0), c.bits.iter().copied().max().unwrap_or(0));
        match cregs.iter().find(|r| lo >= r.start && hi < r.start + r.size) {
            Some(r) if c.bits.len() as u32 == r.size => format!("{} == {}", r.name, c.value),
            Some(r) if c.bits.len() == 1 => format!("{}[{}] == {}", r.name, lo - r.start, c.value),
            _ => format!("bits == {}", c.value),
        }
    };
    hir.iter()
        .take(MAX_CIRCUIT_ITEMS)
        .map(|op| {
            let (kind, label, targets, controls, clbit) = match &op.kind {
                OpKind::Gate { name, target, controls, .. } => ("gate", name.to_string(), vec![*target], controls.clone(), None),
                OpKind::Gate2 { a, b, .. } => ("block", "U".to_string(), vec![*a, *b], vec![], None),
                OpKind::GateK { qubits, .. } => ("block", "U".to_string(), qubits.clone(), vec![], None),
                OpKind::Swap { a, b, controls } => ("swap", "swap".to_string(), vec![*a, *b], controls.clone(), None),
                OpKind::Qft { qubits, inverse, controls, .. } => ("block", if *inverse { "QFT†" } else { "QFT" }.to_string(), qubits.clone(), controls.clone(), None),
                OpKind::ModMul { a, n, targets, controls } => ("block", format!("×{a} mod {n}"), targets.clone(), controls.clone(), None),
                OpKind::Measure { q, c, reset } => ("measure", if *reset { "measure + reset" } else { "measure" }.to_string(), vec![*q], vec![], Some(*c)),
                OpKind::Breakpoint { msg } => ("breakpoint", msg.clone(), vec![], vec![], None),
                OpKind::Flow { kind, cond, .. } => {
                    let c = cond.as_ref().map(|c| c.text(vars, cregs)).unwrap_or_default();
                    let label = match kind {
                        Flow::While => format!("while ({c})"),
                        Flow::EndWhile => "end while".into(),
                        Flow::If => format!("if ({c})"),
                        Flow::Else => "else".into(),
                        Flow::EndIf => "end if".into(),
                    };
                    ("flow", label, vec![], vec![], None)
                }
                OpKind::Assign { dest, value } => ("assign", format!("{} = {}", dest_text(dest, vars, cregs), value.text(vars, cregs)), vec![], vec![], None),
            };
            CircuitItem { kind, label, targets, controls, clbit, cond: op.cond.as_ref().map(cond_text), line: op.line, group: op.group }
        })
        .collect()
}

/// Texto del destino de una asignación (`i`, `a[i + 1]`, `c`, `c[0]`).
pub fn dest_text(dest: &Dest, vars: &[Var], cregs: &[Reg]) -> String {
    match dest {
        Dest::Var(slot) => CExpr::Var(*slot).text(vars, cregs),
        Dest::Elem { base, len, index } => CExpr::Elem { base: *base, len: *len, index: Box::new(index.clone()) }.text(vars, cregs),
        Dest::Bits { start, size } => CExpr::Bits { start: *start, size: *size }.text(vars, cregs),
    }
}

/// Programa compilado: lo que ejecutan los backends.
#[derive(Clone, Debug)]
pub struct Program {
    /// Diagrama del circuito (HIR), truncado a [`MAX_CIRCUIT_ITEMS`].
    pub circuit: Vec<CircuitItem>,
    pub n_qubits: usize,
    pub n_clbits: usize,
    pub qregs: Vec<Reg>,
    pub cregs: Vec<Reg>,
    pub ops: Vec<Op>,
    pub stats: Stats,
    pub params: Vec<Param>,
    pub ui: Vec<UiPanel>,
    /// Variables clásicas de ejecución (`int`), y cuánta memoria ocupan.
    pub vars: Vec<Var>,
    pub n_slots: usize,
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
