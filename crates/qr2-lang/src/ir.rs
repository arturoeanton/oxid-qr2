//! Intermediate representation: operations (`Op`) and compiled program (`Program`, the "QBC bytecode").
//!
//! A single `Op` structure travels the whole pipeline:
//!
//! ```text
//! source ──lexer/parser──▶ AST ──elaboration──▶ HIR (Vec<Op> with high-level Qft / ModMul)
//!        ──lowering──▶ elementary gates ──DAG + gate fusion──▶ Program (linear QBC)
//! ```
//!
//! The HIR keeps `qft` and `mod_mul` as primitives: that way the *same* program
//! can be compiled to pure gates (exact / MPS backend) or leave
//! `mod_mul` as a reversible oracle (hybrid backend).

use crate::math::{Mat2, Mat4, C64};
use std::collections::{HashMap, HashSet};

/// Classical condition `if (creg == value)`: evaluated at run time against the measured bits.
#[derive(Clone, Debug, PartialEq)]
pub struct Cond {
    /// Global indices of classical bits, LSB first.
    pub bits: Vec<u32>,
    pub value: u64,
}

/// Classical expression evaluated **at run time** (signed 64-bit
/// integers). It is what sets a `while` apart from a `for`: the `for` is
/// unrolled at compile time; a `while` depends on what was measured.
#[derive(Clone, Debug, PartialEq)]
pub enum CExpr {
    Const(i64),
    /// `int` variable (position in the machine's classical memory).
    Var(u32),
    /// Element of an array `int a[n]`: position `base + index`.
    Elem { base: u32, len: u32, index: Box<CExpr> },
    /// Measured classical bits, read as an unsigned integer (LSB first).
    Bits { start: u32, size: u32 },
    Neg(Box<CExpr>),
    Not(Box<CExpr>),
    Bin(&'static str, Box<CExpr>, Box<CExpr>),
}

impl CExpr {
    /// Evaluates against the classical state. Comparisons give 0 or 1.
    pub fn eval(&self, clbits: u64, vars: &[i64]) -> Result<i64, String> {
        Ok(match self {
            CExpr::Const(v) => *v,
            CExpr::Var(i) => vars[*i as usize],
            CExpr::Elem { base, len, index } => {
                let i = index.eval(clbits, vars)?;
                if i < 0 || i >= *len as i64 {
                    return Err(format!("index {i} out of range (the array has {len} elements)"));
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
                // Short circuit: in `i < n && a[i] == 0` the second term is not evaluated.
                match *op {
                    "&&" if x == 0 => return Ok(0),
                    "||" if x != 0 => return Ok(1),
                    _ => {}
                }
                let y = b.eval(clbits, vars)?;
                // Whole numbers have 64 bits with the sign: a full 64-bit register may not fit.
                let too_large = |e: &CExpr, v: i64| v < 0 && matches!(e, CExpr::Bits { .. });
                if matches!(*op, "/" | "%" | "<" | ">" | "<=" | ">=" | ">>") && (too_large(a, x) || too_large(b, y)) {
                    return Err(format!("`{op}` on a 64-bit register whose highest bit is 1: numbers go up to 2^63 - 1 while the program runs"));
                }
                match *op {
                    "+" => x.wrapping_add(y),
                    "-" => x.wrapping_sub(y),
                    "*" => x.wrapping_mul(y),
                    "/" | "%" if y == 0 => return Err("division by zero".into()),
                    "/" => x.wrapping_div(y),
                    "%" => x.wrapping_rem_euclid(y),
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
                    other => return Err(format!("operator `{other}` not available at run time")),
                }
            }
        })
    }

    /// Can it be negative? `signed` are the variables that can (see [`signed_vars`]).
    pub fn may_be_negative(&self, signed: &HashSet<u32>) -> bool {
        match self {
            CExpr::Const(v) => *v < 0,
            CExpr::Var(slot) => signed.contains(slot),
            CExpr::Elem { base, .. } => signed.contains(base),
            CExpr::Bits { .. } | CExpr::Not(_) => false,
            CExpr::Neg(_) => true,
            CExpr::Bin("-" | "<<", ..) => true,
            CExpr::Bin("&", a, b) => a.may_be_negative(signed) && b.may_be_negative(signed),
            CExpr::Bin(">>", a, _) => a.may_be_negative(signed),
            CExpr::Bin("+" | "*" | "/" | "|" | "^", a, b) => a.may_be_negative(signed) || b.may_be_negative(signed),
            // Comparisons, and `%`, which here is never negative.
            CExpr::Bin(..) => false,
        }
    }

    /// Where this condition holds, the least that each variable in it can be.
    fn at_least(&self, signed: &HashSet<u32>, least: &mut HashMap<u32, i64>) {
        let (slot, n) = match self {
            CExpr::Bin("&&", a, b) => {
                a.at_least(signed, least);
                return b.at_least(signed, least);
            }
            CExpr::Var(slot) if !signed.contains(slot) => (*slot, 1),
            CExpr::Bin(op, a, b) => match (*op, &**a, &**b) {
                (">", CExpr::Var(slot), CExpr::Const(n)) | ("<", CExpr::Const(n), CExpr::Var(slot)) => (*slot, n.saturating_add(1)),
                (">=", CExpr::Var(slot), CExpr::Const(n)) | ("<=", CExpr::Const(n), CExpr::Var(slot)) => (*slot, *n),
                ("!=", CExpr::Var(slot), CExpr::Const(0)) if !signed.contains(slot) => (*slot, 1),
                _ => return,
            },
            _ => return,
        };
        let known = least.entry(slot).or_insert(n);
        *known = n.max(*known);
    }

    /// The same value without the remainder of a number that may be negative: OpenQASM
    /// does not say which sign it has. `((a % n) + n) % n` is right with either.
    pub fn without_signed_remainders(self, signed: &HashSet<u32>) -> CExpr {
        self.rewritten(&|e| match e {
            CExpr::Bin("%", a, n) if a.may_be_negative(signed) => {
                let rest = CExpr::Bin("%", a, n.clone());
                CExpr::Bin("%", Box::new(CExpr::Bin("+", Box::new(rest), n.clone())), n)
            }
            other => other,
        })
    }

    /// The other way round: `((a % n) + n) % n` is `a % n` again.
    pub fn with_plain_remainders(self) -> CExpr {
        self.rewritten(&|e| match e {
            CExpr::Bin("%", sum, n) => match *sum {
                CExpr::Bin("+", rest, k) if k == n && matches!(&*rest, CExpr::Bin("%", _, m) if *m == n) => *rest,
                sum => CExpr::Bin("%", Box::new(sum), n),
            },
            other => other,
        })
    }

    /// Changes each part of the expression, the inner ones first.
    fn rewritten(self, change: &dyn Fn(CExpr) -> CExpr) -> CExpr {
        let inside = |e: Box<CExpr>| Box::new(e.rewritten(change));
        change(match self {
            CExpr::Bin(op, a, b) => CExpr::Bin(op, inside(a), inside(b)),
            CExpr::Neg(a) => CExpr::Neg(inside(a)),
            CExpr::Not(a) => CExpr::Not(inside(a)),
            CExpr::Elem { base, len, index } => CExpr::Elem { base, len, index: inside(index) },
            other => other,
        })
    }

    /// Text of the expression, valid both in `.qr2` and in OpenQASM 3.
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

/// The variables (by their first position) that may hold a negative number at some
/// moment. In a countdown, `while (n > 0) { n = n - 1; }`, the condition prevents it.
pub fn signed_vars(ops: &[Op]) -> HashSet<u32> {
    // Until nothing more is learned: a variable can get its sign from another one.
    let mut signed = HashSet::new();
    loop {
        let before = signed.len();
        // The least that each variable can be here, by the conditions around, and what
        // was known before each block that is still open.
        let mut least: HashMap<u32, i64> = HashMap::new();
        let mut open: Vec<HashMap<u32, i64>> = Vec::new();
        for op in ops {
            match &op.kind {
                OpKind::Flow { kind, cond, .. } => {
                    match kind {
                        Flow::While | Flow::If => open.push(least.clone()),
                        Flow::Else => least = open.last().cloned().unwrap_or_default(),
                        Flow::EndWhile | Flow::EndIf => least = open.pop().unwrap_or_default(),
                    }
                    if *kind == Flow::While {
                        // The body may have changed the rest in the round before.
                        least.clear();
                    }
                    if let Some(cond) = cond {
                        cond.at_least(&signed, &mut least);
                    }
                }
                OpKind::Assign { dest: Dest::Var(slot) | Dest::Elem { base: slot, .. }, value } => {
                    let enough = matches!(value, CExpr::Bin("-", a, b) if matches!((&**a, &**b), (CExpr::Var(v), CExpr::Const(k)) if least.get(v).is_some_and(|n| n >= k)));
                    if !enough && value.may_be_negative(&signed) {
                        signed.insert(*slot);
                    }
                    least.remove(slot);
                    open.iter_mut().for_each(|known| {
                        known.remove(slot);
                    });
                }
                _ => {}
            }
        }
        if signed.len() == before {
            return signed;
        }
    }
}

/// Destination of a run-time classical assignment.
#[derive(Clone, Debug, PartialEq)]
pub enum Dest {
    Var(u32),
    Elem { base: u32, len: u32, index: CExpr },
    /// Bits of a `creg` (the value is truncated to its width).
    Bits { start: u32, size: u32 },
}

/// Control flow marks. The bytecode is still a flat list: a
/// `while` is two marks (head and tail) that the machine interprets as
/// jumps. Storing them as *structured* marks, rather than loose jumps,
/// also makes it possible to draw them and export them back to `while { … }`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// If the condition is false, jumps past its `EndWhile`.
    While,
    /// Goes back to its `While`.
    EndWhile,
    /// If the condition is false, jumps past its `Else` (or its `EndIf`).
    If,
    /// End of the true branch: jumps to its `EndIf`.
    Else,
    EndIf,
}

/// Run-time classical variable declared with `int`.
#[derive(Clone, Debug, PartialEq)]
pub struct Var {
    pub name: String,
    /// First position in the machine's classical memory.
    pub slot: u32,
    /// 1 for a scalar; `n` for `int a[n]`.
    pub len: u32,
    pub array: bool,
}

#[derive(Clone, Debug)]
pub enum OpKind {
    /// Control flow mark. `id` pairs up the marks of one same
    /// construct; `target` is the index of the mark it jumps to (resolved by
    /// [`resolve_flow`] at the end, when the bytecode no longer changes).
    Flow { kind: Flow, id: u32, cond: Option<CExpr>, target: u32 },
    /// Run-time classical assignment: `i = i + 1;`, `c = 0;`.
    Assign { dest: Dest, value: CExpr },
    /// 1-qubit gate `m` on `target`, optionally (multi-)controlled.
    Gate { name: &'static str, m: Mat2, target: u32, controls: Vec<u32> },
    /// Dense 2-qubit gate produced by fusion. Basis index = `bit_a + 2·bit_b`.
    Gate2 { a: u32, b: u32, m: Box<Mat4> },
    /// Dense unitary on `k = qubits.len()` qubits (3 or 4) produced by multi-qubit
    /// fusion: `2^k × 2^k` row-major, bit `j` of the index ↔ `qubits[j]`.
    GateK { qubits: Vec<u32>, m: Vec<C64> },
    Swap { a: u32, b: u32, controls: Vec<u32> },
    /// High-level QFT (only exists in the HIR; the lowering always expands it).
    Qft { qubits: Vec<u32>, inverse: bool, cutoff: Option<u32>, controls: Vec<u32> },
    /// `|x> → |a·x mod n>` on `targets` (LSB first). Identity for `x >= n`.
    ModMul { a: u64, n: u64, targets: Vec<u32>, controls: Vec<u32> },
    Measure { q: u32, c: u32, reset: bool },
    Breakpoint { msg: String },
}

#[derive(Clone, Debug)]
pub struct Op {
    pub kind: OpKind,
    /// Source line (1-based) that originated the operation.
    pub line: u32,
    /// *Statement* identifier: all the gates that come from one
    /// source statement (e.g. a whole `qft reg;`) share a group.
    /// The IDE's `Step` button advances one group at a time.
    pub group: u32,
    pub cond: Option<Cond>,
    /// Internal mark: the op belongs to a `compute`/`uncompute`. An outer
    /// `ctrl` does NOT need to control it (see `elab.rs`).
    pub conj: bool,
    /// Where noise acts after this op, if it is not on its own qubits: a gate
    /// split into pieces is still ONE gate, so its errors come after the last
    /// piece, on all the qubits of the original.
    pub noise_on: Option<Vec<u32>>,
}

impl Op {
    /// The qubits the operation touches (controls first), without asking for memory:
    /// the compiler goes through them several times for each gate.
    pub fn wires(&self) -> impl Iterator<Item = u32> + Clone + '_ {
        const NONE: &[u32] = &[];
        let (controls, targets, own) = match &self.kind {
            OpKind::Gate { target, controls, .. } => (controls.as_slice(), NONE, [Some(*target), None]),
            OpKind::Gate2 { a, b, .. } => (NONE, NONE, [Some(*a), Some(*b)]),
            OpKind::GateK { qubits, .. } => (NONE, qubits.as_slice(), [None, None]),
            OpKind::Swap { a, b, controls } => (controls.as_slice(), NONE, [Some(*a), Some(*b)]),
            OpKind::Qft { qubits, controls, .. } => (controls.as_slice(), qubits.as_slice(), [None, None]),
            OpKind::ModMul { targets, controls, .. } => (controls.as_slice(), targets.as_slice(), [None, None]),
            OpKind::Measure { q, .. } => (NONE, NONE, [Some(*q), None]),
            OpKind::Breakpoint { .. } | OpKind::Flow { .. } | OpKind::Assign { .. } => (NONE, NONE, [None, None]),
        };
        controls.iter().chain(targets).copied().chain(own.into_iter().flatten())
    }

    /// The same, as a list.
    pub fn qubits(&self) -> Vec<u32> {
        self.wires().collect()
    }

    pub fn is_unitary(&self) -> bool {
        !matches!(self.kind, OpKind::Measure { .. } | OpKind::Breakpoint { .. } | OpKind::Flow { .. } | OpKind::Assign { .. })
    }

    /// The qubits where an error may happen after this op.
    pub fn noise_qubits(&self) -> Vec<u32> {
        self.noise_on.clone().unwrap_or_else(|| self.qubits())
    }

    /// Does it change any of these classical bits?
    pub fn writes(&self, bits: &[u32]) -> bool {
        match &self.kind {
            OpKind::Measure { c, .. } => bits.contains(c),
            OpKind::Assign { dest: Dest::Bits { start, size }, .. } => bits.iter().any(|b| (*start..start + size).contains(b)),
            _ => false,
        }
    }

    /// Is it part of the classical machine (control flow or assignment)?
    pub fn is_classical(&self) -> bool {
        matches!(self.kind, OpKind::Flow { .. } | OpKind::Assign { .. })
    }
}

#[derive(Clone, Debug)]
pub struct Reg {
    pub name: String,
    pub start: u32,
    pub size: u32,
    /// Auxiliary register created by the compiler (lowering ancillas).
    pub ancilla: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    /// Operations in the HIR (what the user wrote, with loops unrolled).
    pub hir_ops: usize,
    /// Operations after lowering to elementary gates.
    pub lowered_ops: usize,
    /// Final operations of the QBC (after fusion).
    pub final_ops: usize,
    /// Fusions whose result is a 1-qubit gate.
    pub fused_1q: usize,
    /// Fusions whose result is a dense block of 2 to 4 qubits.
    pub fused_2q: usize,
    /// Original gates that ended up inside a fused block.
    pub fused_inputs: usize,
    /// Resulting fused blocks.
    pub fused_blocks: usize,
    pub cancelled: usize,
    /// Circuit depth (critical path of the DAG).
    pub depth: usize,
}

/// Input parameter declared with `param`.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: String,
    /// Value written in the code.
    pub default: f64,
    /// Effective value in this compilation (the default or the injected one).
    pub value: f64,
    pub line: u32,
}

/// Interface panel declared with `ui`: plain HTML that the IDE isolates in an iframe.
#[derive(Clone, Debug, PartialEq)]
pub struct UiPanel {
    pub name: String,
    pub html: String,
    /// File the HTML came from (`None` if it is written inline in the .qr2).
    pub file: Option<String>,
    pub line: u32,
}

/// Fills in the `target` of each control flow mark with the index of its
/// partner. Called only once, on the final bytecode.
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

/// Cap on diagram items: beyond this nobody reads it, and it is just weight.
pub const MAX_CIRCUIT_ITEMS: usize = 6000;

/// One item of the **circuit diagram**: the program as the user wrote it
/// (HIR), before lowering and fusion. A `qft` or a
/// `mod_mul` is a single box, not the hundreds of gates it expands to.
#[derive(Clone, Debug, PartialEq)]
pub struct CircuitItem {
    /// `gate`, `swap`, `block` (qft / mod_mul), `measure`, `breakpoint`,
    /// `flow` (while / if / else / end) or `assign`.
    pub kind: &'static str,
    pub label: String,
    pub targets: Vec<u32>,
    pub controls: Vec<u32>,
    /// Destination classical bit (`measure` only).
    pub clbit: Option<u32>,
    /// Classical condition, already readable: `c == 3`, `m[1] == 1`.
    pub cond: Option<String>,
    pub line: u32,
    /// Statement it belongs to: this is what links the diagram to the
    /// bytecode that actually runs (see `Op::group`).
    pub group: u32,
}

/// Builds the diagram from the HIR.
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

/// Text of an assignment's destination (`i`, `a[i + 1]`, `c`, `c[0]`).
pub fn dest_text(dest: &Dest, vars: &[Var], cregs: &[Reg]) -> String {
    match dest {
        Dest::Var(slot) => CExpr::Var(*slot).text(vars, cregs),
        Dest::Elem { base, len, index } => CExpr::Elem { base: *base, len: *len, index: Box::new(index.clone()) }.text(vars, cregs),
        Dest::Bits { start, size } => CExpr::Bits { start: *start, size: *size }.text(vars, cregs),
    }
}

/// Compiled program: what the backends run.
#[derive(Clone, Debug)]
pub struct Program {
    /// Circuit diagram (HIR), truncated to [`MAX_CIRCUIT_ITEMS`].
    pub circuit: Vec<CircuitItem>,
    pub n_qubits: usize,
    pub n_clbits: usize,
    pub qregs: Vec<Reg>,
    pub cregs: Vec<Reg>,
    pub ops: Vec<Op>,
    pub stats: Stats,
    pub params: Vec<Param>,
    pub ui: Vec<UiPanel>,
    /// Run-time classical variables (`int`), and how much memory they take.
    pub vars: Vec<Var>,
    pub n_slots: usize,
}

impl Program {
    /// Semantic label of each qubit: `work[3]`, `ctrl[0]`, …
    pub fn qubit_labels(&self) -> Vec<String> {
        let mut v = vec![String::new(); self.n_qubits];
        for r in &self.qregs {
            for i in 0..r.size {
                v[(r.start + i) as usize] = format!("{}[{}]", r.name, i);
            }
        }
        v
    }

    /// Integer value of a classical register given the global bit vector.
    pub fn creg_value(&self, name: &str, clbits: u64) -> Option<u64> {
        let r = self.cregs.iter().find(|r| r.name == name)?;
        let mask = if r.size >= 64 { u64::MAX } else { (1u64 << r.size) - 1 };
        Some((clbits >> r.start) & mask)
    }
}
