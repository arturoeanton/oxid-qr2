//! Elaboration: AST → HIR.
//!
//! Everything that is "classical at compile time" happens in this pass:
//! constant evaluation, `for` unrolling, static `if`s, expansion of the
//! `ctrl` / `inv` / `compute-action-uncompute` modifiers, and the
//! **quantum typechecker**.
//!
//! ## Typechecker: no-aliasing ⇒ unitarity
//! A controlled gate `ctrl(c) U t` is the unitary
//! `|0><0|_c ⊗ I + |1><1|_c ⊗ U_t`. If `c` and `t` were the same qubit, that
//! would no longer be a well-defined operator (for `U = X` it would be `|1> → |0>`
//! and `|0> → |0>`: a non-injective function, i.e. it *erases* information). The
//! same applies if a slice is used both as control and as target. Rejecting it at
//! compile time is the quantum equivalent of the borrow checker: no qubit may
//! appear twice in the same instruction.
//!
//! ## `compute { C } action { A } uncompute;`
//! Emits `C · A · C†`. A classic quantum compiler trick: if the whole block
//! ends up under a `ctrl(q)`, **only `A` needs the control**, because with the
//! control off `C · C† = I`. The ops of `C` and `C†` are marked with
//! `conj = true` and `ctrl` skips them: fewer multi-controlled gates.

use crate::ir::{CExpr, Cond, Dest, Flow, Op, OpKind, Param, Reg, UiPanel, Var};
use crate::lexer::Pos;
use crate::math::*;
use crate::parser::{Expr, QArg, Sel, Stmt, StmtKind, UiSource};
use crate::{CompileEnv, Diag};

pub(crate) const MAX_OPS: usize = 4_000_000;
/// Blocks one inside another, counting the ones of the subroutines called.
const MAX_NESTING: u32 = 128;

/// Gates and statements the language understands (for suggestions on a typo).
pub(crate) const KNOWN_GATES: &[&str] = &[
    "h", "x", "y", "z", "s", "sdg", "t", "tdg", "sx", "sxdg", "rx", "ry", "rz", "phase", "u", "cnot", "cx", "cz", "cy", "cphase", "ccx", "toffoli", "swap",
    "qft", "iqft", "aqft", "mod_mul", "measure", "reset", "breakpoint", "qreg", "creg", "let", "param", "def", "ctrl", "if", "while", "for", "switch",
];
/// Functions that can be used in an expression.
/// How the OpenQASM importer writes an index of a slice given a name with `let`:
/// `__in_slice(k, first, last)`. No program can call it: it is not a known function.
pub(crate) const IN_SLICE: &str = "__in_slice";
const KNOWN_FUNCTIONS: &[&str] = &["sqrt", "sin", "cos", "tan", "asin", "acos", "atan", "exp", "ln", "log2", "floor", "ceil", "round", "trunc", "min", "max", "pow", "gcd", "mod_inv", "len"];
/// Names people bring from other languages → how it is written here.
const OTHER_NAMES: &[(&str, &str)] = &[
    ("hadamard", "h"), ("not", "x"), ("pauli_x", "x"), ("pauli_y", "y"), ("pauli_z", "z"), ("cnot_gate", "cnot"), ("ccnot", "ccx"), ("ccz", "ctrl(a, b) z c"),
    ("cswap", "ctrl(c) swap a, b"), ("fredkin", "ctrl(c) swap a, b"), ("crz", "ctrl(c) rz(θ) t"), ("crx", "ctrl(c) rx(θ) t"), ("cry", "ctrl(c) ry(θ) t"), ("ch", "ctrl(c) h t"),
    ("cu1", "cphase"), ("u1", "phase"), ("measure_all", "measure q -> c"), ("barrier", "breakpoint \"…\""), ("print", "breakpoint \"…\""),
    ("sdag", "sdg"), ("tdag", "tdg"), ("sqrt_x", "sx"), ("v", "sx"), ("r", "u"), ("u3", "u"), ("u2", "u"), ("log", "ln"), ("abs", "sqrt(x * x)"),
];

/// Edit distance (insertions, deletions, substitutions and adjacent transpositions).
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=b.len() {
        d[0][j] = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// "did you mean `x`?": the candidate most similar to `name`, if any is
/// similar enough. Returns the text ready to append to the end of the message
/// (empty if there is nothing reasonable to suggest).
pub(crate) fn did_you_mean<'c>(name: &str, candidates: impl IntoIterator<Item = &'c str>) -> String {
    let lower = name.to_lowercase();
    if let Some((_, ours)) = OTHER_NAMES.iter().find(|(other, _)| *other == lower) {
        return format!(" — did you mean `{ours}`?");
    }
    // The shorter the name, the fewer mistakes are forgiven (with one letter, none).
    let allowed = match lower.chars().count() {
        0..=1 => 0,
        2..=4 => 1,
        _ => 2,
    };
    let best = candidates
        .into_iter()
        .filter(|c| *c != name)
        .map(|c| (if c.to_lowercase() == lower { 0 } else { edit_distance(&lower, &c.to_lowercase()) }, c))
        .filter(|(d, _)| *d <= allowed)
        .min_by_key(|(d, c)| (*d, c.len().abs_diff(name.len())));
    best.map(|(_, c)| format!(" — did you mean `{c}`?")).unwrap_or_default()
}

pub struct Elab<'a> {
    consts: Vec<(String, f64)>,
    pub qregs: Vec<Reg>,
    pub cregs: Vec<Reg>,
    pub nq: u32,
    pub nc: u32,
    group: u32,
    nesting: u32,
    emitted: usize,
    pub params: Vec<Param>,
    pub ui: Vec<UiPanel>,
    env: CompileEnv<'a>,
    /// Runtime variables (`int`) and the classical memory they take up.
    pub vars: Vec<Var>,
    pub n_slots: u32,
    /// Constant arrays (`let xs = [...]`).
    arrays: Vec<(String, Vec<f64>)>,
    /// `def` subroutines, by name.
    defs: Vec<(String, Def)>,
    /// Quantum operands of the current subroutine: formal name → actual qubits.
    aliases: Vec<Reg>,
    /// Subroutines being expanded (to reject recursion).
    calls: Vec<String>,
    /// How many constants are global (visible to the body of a `def`).
    global_consts: usize,
    flow_ids: u32,
    /// Where an operation between integers did not give one, or took the
    /// remainder of a negative number: other languages need to know.
    pub inexact: std::cell::RefCell<std::collections::HashSet<(u32, u32)>>,
    /// The run-time `%`, by their place in the source, with the number they divide.
    pub remainders: std::cell::RefCell<Vec<((u32, u32), CExpr)>>,
}

#[derive(Clone)]
struct Def {
    params: Vec<String>,
    qargs: Vec<String>,
    body: Vec<Stmt>,
}

/// Maximum classical memory of a program, in 64-bit integers.
const MAX_SLOTS: u64 = 1 << 16;

type EResult<T> = Result<T, Diag>;

impl<'a> Elab<'a> {
    pub fn new(env: CompileEnv<'a>) -> Self {
        Elab { consts: vec![], qregs: vec![], cregs: vec![], nq: 0, nc: 0, group: 0, nesting: 0, emitted: 0, params: vec![], ui: vec![], env, vars: vec![], n_slots: 0, arrays: vec![], defs: vec![], aliases: vec![], calls: vec![], global_consts: 0, flow_ids: 0, inexact: Default::default(), remainders: Default::default() }
    }

    pub fn program(&mut self, stmts: &[Stmt]) -> EResult<Vec<Op>> {
        let mut out = Vec::new();
        for s in stmts {
            self.stmt(s, &mut out)?;
            self.global_consts = self.consts.len();
        }
        if let Some((name, _)) = self.env.params.iter().find(|(n, _)| !self.params.iter().any(|p| p.name == *n)) {
            return Err(Diag { line: 1, col: 1, msg: format!("tried to inject `{name}`, but the program does not declare `param {name}`") });
        }
        Ok(out)
    }

    /// The value of an expression without names.
    pub(crate) fn constant(&self, e: &Expr) -> EResult<f64> {
        self.eval(e)
    }

    // ------------------------------------------------------------------ util

    fn lookup(&self, name: &str) -> Option<f64> {
        self.consts.iter().rev().find(|(n, _)| n == name).map(|(_, v)| *v)
    }
    fn qreg(&self, name: &str) -> Option<&Reg> {
        // Inside a `def`, its formal operands shadow the global registers.
        self.aliases.iter().rev().find(|r| r.name == name).or_else(|| self.qregs.iter().find(|r| r.name == name))
    }
    fn var(&self, name: &str) -> Option<&Var> {
        self.vars.iter().find(|v| v.name == name)
    }
    fn array(&self, name: &str) -> Option<&Vec<f64>> {
        self.arrays.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v)
    }
    fn name_in_use(&self, name: &str) -> bool {
        self.qregs.iter().any(|r| r.name == name) || self.creg(name).is_some() || self.lookup(name).is_some() || self.var(name).is_some() || self.array(name).is_some() || self.defs.iter().any(|(n, _)| n == name)
    }

    /// Does the expression depend on something that only exists at run time (a
    /// measured `creg` or an `int` variable)? If not, it is fully resolved at compile time.
    fn is_runtime(&self, e: &Expr) -> bool {
        match e {
            Expr::Num(_) => false,
            Expr::Ident(name, _) => self.lookup(name).is_none() && (self.var(name).is_some() || self.creg(name).is_some()),
            Expr::Index(name, idx, _) => self.var(name).is_some() || self.creg(name).is_some() || self.is_runtime(idx),
            Expr::Neg(a) | Expr::Not(a) => self.is_runtime(a),
            Expr::Bin(a, _, b, _) => self.is_runtime(a) || self.is_runtime(b),
            // `len(reg)` is constant even if `reg` is a creg.
            Expr::Call(name, args, _) => name != "len" && args.iter().any(|a| self.is_runtime(a)),
        }
    }

    /// Translates an expression to its run time form. The constant parts are
    /// computed right away; at run time there are only integers.
    fn cexpr(&self, e: &Expr, pos: Pos) -> EResult<CExpr> {
        if !self.is_runtime(e) {
            let v = self.eval(e)?;
            if !v.is_finite() || (v - v.round()).abs() > 1e-9 || v.abs() > 9.0e15 {
                return Err(Diag::new(pos, format!("there are only integers at run time, and this part of the expression is {v}")));
            }
            return Ok(CExpr::Const(v.round() as i64));
        }
        Ok(match e {
            Expr::Ident(name, _) => match (self.var(name), self.creg(name)) {
                (Some(v), _) if v.array => return Err(Diag::new(pos, format!("`{name}` is an array: it must be indexed (`{name}[i]`)"))),
                (Some(v), _) => CExpr::Var(v.slot),
                (None, Some(r)) => CExpr::Bits { start: r.start, size: r.size },
                (None, None) => unreachable!("already checked by is_runtime"),
            },
            Expr::Index(name, idx, ipos) => {
                if let Some(v) = self.var(name) {
                    if !v.array {
                        return Err(Diag::new(*ipos, format!("`{name}` is not an array")));
                    }
                    CExpr::Elem { base: v.slot, len: v.len, index: Box::new(self.cexpr(idx, *ipos)?) }
                } else if let Some(r) = self.creg(name) {
                    if self.is_runtime(idx) {
                        return Err(Diag::new(*ipos, format!("the index of `{name}[…]` must be known at compile time")));
                    }
                    let i = self.to_int(self.eval(idx)?, *ipos, "the index")?;
                    if i >= r.size as u64 {
                        return Err(Diag::new(*ipos, format!("index {i} out of range in `{name}`")));
                    }
                    CExpr::Bits { start: r.start + i as u32, size: 1 }
                } else {
                    return Err(Diag::new(*ipos, format!("a constant array (`{name}`) cannot be indexed with a run time value; declare it with `int {name}[n];`")));
                }
            }
            Expr::Neg(a) => CExpr::Neg(Box::new(self.cexpr(a, pos)?)),
            Expr::Not(a) => CExpr::Not(Box::new(self.cexpr(a, pos)?)),
            Expr::Bin(a, op, b, bpos) => {
                if *op == "**" {
                    return Err(Diag::new(*bpos, "`**` is not available on run time values"));
                }
                let op = if *op == "div" { "/" } else { *op };
                let (a, b) = (self.cexpr(a, *bpos)?, self.cexpr(b, *bpos)?);
                if op == "%" {
                    self.remainders.borrow_mut().push(((bpos.line, bpos.col), a.clone()));
                }
                CExpr::Bin(op, Box::new(a), Box::new(b))
            }
            Expr::Call(name, _, cpos) => return Err(Diag::new(*cpos, format!("`{name}(…)` cannot be applied to run time values"))),
            Expr::Num(_) => unreachable!("a constant is not a run time value"),
        })
    }

    /// Emits a control-flow marker (each one is its own statement).
    fn flow(&mut self, out: &mut Vec<Op>, kind: Flow, id: u32, cond: Option<CExpr>, pos: Pos) -> EResult<()> {
        self.group += 1;
        self.push(out, OpKind::Flow { kind, id, cond, target: 0 }, pos)
    }
    fn creg(&self, name: &str) -> Option<&Reg> {
        self.cregs.iter().find(|r| r.name == name)
    }
    fn label(&self, q: u32) -> String {
        for r in &self.qregs {
            if q >= r.start && q < r.start + r.size {
                return format!("{}[{}]", r.name, q - r.start);
            }
        }
        format!("q#{q}")
    }

    fn to_int(&self, v: f64, pos: Pos, what: &str) -> EResult<u64> {
        if !v.is_finite() || v < -1e-9 || (v - v.round()).abs() > 1e-9 || v > 9.0e15 {
            return Err(Diag::new(pos, format!("{what} must be a non-negative integer (got {v})")));
        }
        Ok(v.round() as u64)
    }

    fn eval(&self, e: &Expr) -> EResult<f64> {
        Ok(match e {
            Expr::Num(n) => *n,
            Expr::Ident(name, pos) => {
                if let Some(v) = self.lookup(name) {
                    v
                } else if name == "pi" {
                    std::f64::consts::PI
                } else if self.creg(name).is_some() || self.var(name).is_some() {
                    return Err(Diag::new(
                        *pos,
                        format!("`{name}` is only known at run time: a value fixed at compile time is needed here (it can be used in `if`, `while`, `switch` and assignments)"),
                    ));
                } else if self.array(name).is_some() {
                    return Err(Diag::new(*pos, format!("`{name}` is an array: it must be indexed (`{name}[i]`)")));
                } else {
                    let known = self.consts.iter().map(|(n, _)| n.as_str()).chain(self.params.iter().map(|p| p.name.as_str())).chain(self.vars.iter().map(|v| v.name.as_str())).chain(self.arrays.iter().map(|(n, _)| n.as_str())).chain(["pi", "tau", "e"]);
                    let hint = did_you_mean(name, known);
                    let hint = if hint.is_empty() { format!(" (missing a `let {name} = ...;`?)") } else { hint };
                    return Err(Diag::new(*pos, format!("undefined constant `{name}`{hint}")));
                }
            }
            Expr::Index(name, idx, pos) => {
                let Some(items) = self.array(name) else {
                    return Err(Diag::new(*pos, format!("`{name}[...]` is not a constant expression")));
                };
                let i = self.to_int(self.eval(idx)?, *pos, "the index")?;
                *items.get(i as usize).ok_or_else(|| Diag::new(*pos, format!("index {i} out of range: `{name}` has {} element(s)", items.len())))?
            }
            Expr::Neg(a) => -self.eval(a)?,
            Expr::Not(a) => (self.eval(a)? == 0.0) as u8 as f64,
            // Like at run time, the right side only counts if the left one does not decide.
            Expr::Bin(a, op @ ("&&" | "||"), b, _) => {
                let left = self.eval(a)? != 0.0;
                (if left == (*op == "||") { left } else { self.eval(b)? != 0.0 }) as u8 as f64
            }
            Expr::Bin(a, op, b, pos) => {
                let (x, y) = (self.eval(a)?, self.eval(b)?);
                if x.fract() == 0.0 && y.fract() == 0.0 && y != 0.0 && match *op { "/" => (x / y).fract() != 0.0, "**" => x.powf(y).fract() != 0.0, "%" => x < 0.0, _ => false } {
                    self.inexact.borrow_mut().insert((pos.line, pos.col));
                }
                let b2f = |c: bool| if c { 1.0 } else { 0.0 };
                match *op {
                    "+" => x + y,
                    "-" => x - y,
                    "*" => x * y,
                    "/" | "div" => {
                        if y == 0.0 {
                            return Err(Diag::new(*pos, "division by zero"));
                        }
                        if *op == "div" { (x / y).trunc() } else { x / y }
                    }
                    "%" => {
                        if y == 0.0 {
                            return Err(Diag::new(*pos, "modulo by zero"));
                        }
                        x.rem_euclid(y)
                    }
                    "**" => x.powf(y),
                    "<<" => self.to_int(x, *pos, "the operand of `<<`")? as f64 * 2f64.powi(self.to_int(y, *pos, "the shift amount")?.min(1100) as i32),
                    ">>" => (self.to_int(x, *pos, "the operand of `>>`")? >> self.to_int(y, *pos, "the shift amount")?.min(63)) as f64,
                    "&" => (self.to_int(x, *pos, "the operand of `&`")? & self.to_int(y, *pos, "the operand of `&`")?) as f64,
                    "|" => (self.to_int(x, *pos, "the operand of `|`")? | self.to_int(y, *pos, "the operand of `|`")?) as f64,
                    "^" => (self.to_int(x, *pos, "the operand of `^`")? ^ self.to_int(y, *pos, "the operand of `^`")?) as f64,
                    "==" => b2f((x - y).abs() < 1e-12),
                    "!=" => b2f((x - y).abs() >= 1e-12),
                    "<" => b2f(x < y),
                    ">" => b2f(x > y),
                    "<=" => b2f(x <= y),
                    ">=" => b2f(x >= y),
                    _ => unreachable!(),
                }
            }
            Expr::Call(name, args, pos) => {
                // `len(reg)` takes a register, not a number.
                if name == "len" {
                    if let [Expr::Ident(r, _)] = args.as_slice() {
                        if let Some(reg) = self.qreg(r).or_else(|| self.creg(r)) {
                            return Ok(reg.size as f64);
                        }
                        if let Some(items) = self.array(r) {
                            return Ok(items.len() as f64);
                        }
                        if let Some(v) = self.var(r).filter(|v| v.array) {
                            return Ok(v.len as f64);
                        }
                    }
                    return Err(Diag::new(*pos, "`len(x)` expects the name of a register or an array"));
                }
                let vals: Vec<f64> = args.iter().map(|a| self.eval(a)).collect::<EResult<_>>()?;
                let arity = |n: usize| -> EResult<()> {
                    if vals.len() != n {
                        Err(Diag::new(*pos, format!("`{name}` expects {n} argument(s) but got {}", vals.len())))
                    } else {
                        Ok(())
                    }
                };
                let int = |i: usize| self.to_int(vals[i], *pos, "the argument");
                match name.as_str() {
                    "sqrt" => (arity(1)?, vals[0].sqrt()).1,
                    "sin" => (arity(1)?, vals[0].sin()).1,
                    "cos" => (arity(1)?, vals[0].cos()).1,
                    "asin" => (arity(1)?, vals[0].asin()).1,
                    "acos" => (arity(1)?, vals[0].acos()).1,
                    "tan" => (arity(1)?, vals[0].tan()).1,
                    "atan" => (arity(1)?, vals[0].atan()).1,
                    "exp" => (arity(1)?, vals[0].exp()).1,
                    "ln" => (arity(1)?, vals[0].ln()).1,
                    "floor" => (arity(1)?, vals[0].floor()).1,
                    "trunc" => (arity(1)?, vals[0].trunc()).1,
                    "ceil" => (arity(1)?, vals[0].ceil()).1,
                    "round" => (arity(1)?, vals[0].round()).1,
                    "log2" => (arity(1)?, vals[0].log2()).1,
                    "min" => (arity(2)?, vals[0].min(vals[1])).1,
                    "max" => (arity(2)?, vals[0].max(vals[1])).1,
                    "pow" => (arity(2)?, vals[0].powf(vals[1])).1,
                    "gcd" => {
                        arity(2)?;
                        gcd(int(0)?, int(1)?) as f64
                    }
                    IN_SLICE => {
                        arity(3)?;
                        let (k, first, size) = (vals[0], vals[1], vals[2] - vals[1] + 1.0);
                        if k >= size || k < -size {
                            return Err(Diag::new(*pos, format!("index {k} out of range: the slice has {size} element(s)")));
                        }
                        first + if k < 0.0 { size + k } else { k }
                    }
                    "pow_mod" => {
                        arity(3)?;
                        let n = int(2)?;
                        if n == 0 {
                            return Err(Diag::new(*pos, "`pow_mod`: the modulus cannot be 0"));
                        }
                        pow_mod(int(0)?, int(1)?, n) as f64
                    }
                    "mod_inv" => {
                        arity(2)?;
                        let (a, n) = (int(0)?, int(1)?);
                        match if n > 1 { mod_inv(a, n) } else { None } {
                            Some(v) => v as f64,
                            None => return Err(Diag::new(*pos, format!("`mod_inv({a}, {n})` does not exist: gcd(a, N) != 1"))),
                        }
                    }
                    _ => return Err(Diag::new(*pos, format!("unknown function `{name}`{}", did_you_mean(name, KNOWN_FUNCTIONS.iter().copied())))),
                }
            }
        })
    }

    /// Resolves `q`, `q[i]` or `q[a..b]` to global qubit indices.
    fn resolve(&self, a: &QArg, classical: bool) -> EResult<Vec<u32>> {
        let reg = if classical { self.creg(&a.name) } else { self.qreg(&a.name) };
        let Some(reg) = reg else {
            let kind = if classical { "classical (`creg`)" } else { "quantum (`qreg`)" };
            let hint = if !classical && self.creg(&a.name).is_some() {
                " — it exists as a `creg`, but a `qreg` is needed here"
            } else if classical && self.qreg(&a.name).is_some() {
                " — it exists as a `qreg`, but a `creg` is needed here"
            } else {
                ""
            };
            let hint = if hint.is_empty() {
                let regs = if classical { &self.cregs } else { &self.qregs };
                did_you_mean(&a.name, regs.iter().chain(if classical { [].iter() } else { self.aliases.iter() }).map(|r| r.name.as_str()))
            } else {
                hint.to_string()
            };
            return Err(Diag::new(a.pos, format!("undeclared {kind} register `{}`{hint}", a.name)));
        };
        let (start, size) = (reg.start, reg.size as u64);
        Ok(match &a.sel {
            Sel::All => (start..start + reg.size).collect(),
            Sel::Index(e) => {
                let i = self.to_int(self.eval(e)?, a.pos, "the index")?;
                if i >= size {
                    return Err(Diag::new(a.pos, format!("index {i} out of range: `{}` has {size} element(s)", a.name)));
                }
                vec![start + i as u32]
            }
            Sel::Range(lo, hi) => {
                let lo = self.to_int(self.eval(lo)?, a.pos, "the start of the range")?;
                let hi = self.to_int(self.eval(hi)?, a.pos, "the end of the range")?;
                if lo > hi || hi > size {
                    return Err(Diag::new(a.pos, format!("invalid range {lo}..{hi}: `{}` has {size} element(s)", a.name)));
                }
                (start + lo as u32..start + hi as u32).collect()
            }
        })
    }

    fn resolve_many(&self, args: &[QArg]) -> EResult<Vec<u32>> {
        let mut v = Vec::new();
        for a in args {
            v.extend(self.resolve(a, false)?);
        }
        Ok(v)
    }

    /// Typechecker: no qubit may be repeated within an instruction.
    fn check_alias(&self, op: &Op, pos: Pos) -> EResult<()> {
        for (i, q) in op.wires().enumerate() {
            if op.wires().take(i).any(|p| p == q) {
                return Err(Diag::new(
                    pos,
                    format!(
                        "illegal aliasing: qubit `{}` appears more than once in the same instruction \
                         (a qubit cannot be both control and target, nor a repeated operand: it would violate unitarity / no-cloning)",
                        self.label(q)
                    ),
                ));
            }
        }
        Ok(())
    }

    /// One more operation, or one more turn of a loop.
    fn count_step(&mut self, pos: Pos) -> EResult<()> {
        self.count_steps(1, pos)
    }
    fn count_steps(&mut self, n: usize, pos: Pos) -> EResult<()> {
        self.emitted += n;
        if self.emitted > MAX_OPS {
            return Err(Diag::new(pos, format!("the unrolled program exceeds {MAX_OPS} operations")));
        }
        Ok(())
    }

    fn push(&mut self, out: &mut Vec<Op>, kind: OpKind, pos: Pos) -> EResult<()> {
        let op = Op { kind, line: pos.line, group: self.group, cond: None, conj: false, noise_on: None };
        self.check_alias(&op, pos)?;
        self.count_step(pos)?;
        out.push(op);
        Ok(())
    }

    // ------------------------------------------------------------ statements

    fn block(&mut self, stmts: &[Stmt]) -> EResult<Vec<Op>> {
        let mut out = Vec::new();
        self.block_into(stmts, &mut out)?;
        Ok(out)
    }
    /// The same, written at the end of `out`: the turns of a loop are not copied twice.
    fn block_into(&mut self, stmts: &[Stmt], out: &mut Vec<Op>) -> EResult<()> {
        // Subroutines and gates nest as well, each one inside the previous one.
        if self.nesting >= MAX_NESTING {
            let pos = stmts.first().map_or(Pos { line: 1, col: 1 }, |s| s.pos);
            return Err(Diag::new(pos, format!("too many blocks and subroutines one inside another (the limit is {MAX_NESTING})")));
        }
        let scope = self.consts.len();
        self.nesting += 1;
        let mut res = Ok(());
        for s in stmts {
            res = self.stmt(s, out);
            if res.is_err() {
                break;
            }
        }
        self.nesting -= 1;
        self.consts.truncate(scope);
        res
    }

    fn stmt(&mut self, s: &Stmt, out: &mut Vec<Op>) -> EResult<()> {
        let pos = s.pos;
        match &s.kind {
            StmtKind::QReg { name, size } | StmtKind::CReg { name, size } => {
                let classical = matches!(s.kind, StmtKind::CReg { .. });
                if self.nesting > 0 {
                    return Err(Diag::new(pos, "registers can only be declared at the top level of the program"));
                }
                if self.name_in_use(name) {
                    return Err(Diag::new(pos, format!("the name `{name}` is already in use")));
                }
                let size = self.to_int(self.eval(size)?, pos, "the register size")?;
                if size == 0 || size > 4096 {
                    return Err(Diag::new(pos, format!("invalid register size: {size}")));
                }
                if classical {
                    if self.nc as u64 + size > 64 {
                        return Err(Diag::new(pos, "a program has at most 64 classical bits in all: measure only the qubits you need, for example `creg c[2]; measure q[0] -> c[0];`"));
                    }
                    self.cregs.push(Reg { name: name.clone(), start: self.nc, size: size as u32, ancilla: false });
                    self.nc += size as u32;
                } else {
                    self.qregs.push(Reg { name: name.clone(), start: self.nq, size: size as u32, ancilla: false });
                    self.nq += size as u32;
                }
            }
            StmtKind::Let { name, value } => {
                if self.qreg(name).is_some() || self.creg(name).is_some() || self.var(name).is_some() {
                    return Err(Diag::new(pos, format!("`{name}` is already a register or a variable")));
                }
                let v = self.eval(value)?;
                self.consts.push((name.clone(), v));
            }
            StmtKind::Param { name, value } => {
                if self.nesting > 0 {
                    return Err(Diag::new(pos, "`param` can only be declared at the top level of the program"));
                }
                if self.params.iter().any(|p| p.name == *name) {
                    return Err(Diag::new(pos, format!("duplicate `param {name}`: each parameter is declared only once")));
                }
                if self.name_in_use(name) {
                    return Err(Diag::new(pos, format!("the name `{name}` is already in use")));
                }
                // The default is always evaluated (so an error in it is not hidden by an injection).
                let default = self.eval(value)?;
                let value = self.env.params.iter().find(|(n, _)| n == name).map_or(default, |(_, v)| *v);
                if !value.is_finite() {
                    return Err(Diag::new(pos, format!("the value injected for `{name}` is not a finite number")));
                }
                self.params.push(Param { name: name.clone(), default, value, line: pos.line });
                self.consts.push((name.clone(), value));
            }
            StmtKind::Ui { name, source, source_pos } => {
                if self.nesting > 0 {
                    return Err(Diag::new(pos, "`ui` can only be declared at the top level of the program"));
                }
                if self.ui.iter().any(|u| u.name == *name) {
                    return Err(Diag::new(pos, format!("panel `{name}` is already declared")));
                }
                let file = match source {
                    UiSource::Inline(_) => None,
                    UiSource::File(path) => Some(path.clone()),
                };
                let html = match source {
                    UiSource::Inline(html) => html.clone(),
                    UiSource::File(path) => {
                        // Only "downward" relative paths: a .qr2 cannot read arbitrary files.
                        let unsafe_path = path.starts_with('/') || path.contains('\\') || path.contains(':') || path.split('/').any(|c| c == "..");
                        if unsafe_path || !path.ends_with(".html") {
                            return Err(Diag::new(*source_pos, format!("invalid panel path `{path}`: it must be relative, without `..`, and end in .html")));
                        }
                        self.env.assets.and_then(|load| load(path)).ok_or_else(|| Diag::new(*source_pos, format!("panel file `{path}` not found")))?
                    }
                };
                if html.trim().is_empty() {
                    return Err(Diag::new(*source_pos, format!("panel `{name}` has no HTML (it is empty)")));
                }
                self.ui.push(UiPanel { name: name.clone(), html, file, line: pos.line });
            }
            StmtKind::For { var, lo, hi, body } => {
                let lo = self.to_int(self.eval(lo)?, pos, "the start of the `for`")?;
                let hi = self.to_int(self.eval(hi)?, pos, "the end of the `for`")?;
                // Static loop: fully unrolled at compile time.
                for i in lo..hi {
                    self.count_step(pos)?; // an empty loop also takes time
                    self.consts.push((var.clone(), i as f64));
                    let r = self.block_into(body, out);
                    self.consts.pop();
                    r?;
                }
            }
            StmtKind::LetArray { name, items } => {
                if self.qreg(name).is_some() || self.creg(name).is_some() || self.var(name).is_some() || self.lookup(name).is_some() {
                    return Err(Diag::new(pos, format!("the name `{name}` is already in use")));
                }
                let values = items.iter().map(|e| self.eval(e)).collect::<EResult<Vec<f64>>>()?;
                if self.nesting > 0 {
                    return Err(Diag::new(pos, "constant arrays are declared at the top level of the program"));
                }
                self.arrays.push((name.clone(), values));
            }
            StmtKind::Int { name, size, init } => {
                if self.name_in_use(name) {
                    return Err(Diag::new(pos, format!("the name `{name}` is already in use (an `int` variable is declared only once: if it is inside a `for` or a `def`, move it outside)")));
                }
                let len = match size {
                    None => 1,
                    Some(e) => self.to_int(self.eval(e)?, pos, "the array size")?,
                };
                if len == 0 || self.n_slots as u64 + len > MAX_SLOTS {
                    return Err(Diag::new(pos, format!("invalid size for `{name}`: {len} (classical memory holds {MAX_SLOTS} integers in total)")));
                }
                let slot = self.n_slots;
                self.n_slots += len as u32;
                self.vars.push(Var { name: name.clone(), slot, len: len as u32, array: size.is_some() });
                if let Some(init) = init {
                    if size.is_some() {
                        return Err(Diag::new(pos, "an `int` array starts as zeros; assign its elements one by one"));
                    }
                    let value = self.cexpr(init, pos)?;
                    self.group += 1;
                    self.push(out, OpKind::Assign { dest: Dest::Var(slot), value }, pos)?;
                }
            }
            StmtKind::Assign { name, index, value } => {
                let dest = if let Some(v) = self.var(name).cloned() {
                    match index {
                        None if v.array => return Err(Diag::new(pos, format!("`{name}` is an array: assign one element (`{name}[i] = …`)"))),
                        None => Dest::Var(v.slot),
                        Some(_) if !v.array => return Err(Diag::new(pos, format!("`{name}` is not an array"))),
                        Some(i) => Dest::Elem { base: v.slot, len: v.len, index: self.cexpr(i, pos)? },
                    }
                } else if let Some(r) = self.creg(name).cloned() {
                    match index {
                        None => Dest::Bits { start: r.start, size: r.size },
                        Some(i) => {
                            if self.is_runtime(i) {
                                return Err(Diag::new(pos, format!("the index of `{name}[…]` must be known at compile time")));
                            }
                            let i = self.to_int(self.eval(i)?, pos, "the index")?;
                            if i >= r.size as u64 {
                                return Err(Diag::new(pos, format!("index {i} out of range in `{name}`")));
                            }
                            Dest::Bits { start: r.start + i as u32, size: 1 }
                        }
                    }
                } else if self.lookup(name).is_some() || self.array(name).is_some() {
                    return Err(Diag::new(pos, format!("`{name}` is a constant (`let` / `param`): to change it at run time, declare it with `int {name} = …;`")));
                } else {
                    return Err(Diag::new(pos, format!("`{name}` is not declared: a run time variable is declared with `int {name} = …;`")));
                };
                let value = self.cexpr(value, pos)?;
                self.group += 1;
                self.push(out, OpKind::Assign { dest, value }, pos)?;
            }
            StmtKind::If { cond, body, otherwise } => {
                if !self.is_runtime(cond) {
                    // Condition known at compile time: only the chosen branch exists.
                    if self.eval(cond)? != 0.0 {
                        self.block_into(body, out)?;
                    } else if let Some(otherwise) = otherwise {
                        self.block_into(otherwise, out)?;
                    }
                    return Ok(());
                }
                let mut ops = self.block(body)?;
                // Simple and common case, `if (creg == v) gates`: the condition
                // travels attached to each gate (no jumps), so it keeps working
                // inside `ctrl` / `inv`.
                let simple = if otherwise.is_none() && !ops.iter().any(|o| o.is_classical()) { self.runtime_cond(cond)? } else { None };
                // The branch is chosen once: a measurement that changes the condition
                // must not change what is left of the body.
                let simple = simple.filter(|c| !ops.iter().any(|o| o.writes(&c.bits)));
                // A condition attached to a gate holds up to 64 bits: more than that, a jump.
                let simple = simple.filter(|c| ops.iter().all(|o| c.bits.len() + o.cond.as_ref().map_or(0, |i| i.bits.len()) <= 64));
                if let Some(c) = simple {
                    for op in &mut ops {
                        op.cond = Some(match op.cond.take() {
                            None => c.clone(),
                            // Nested `if`s: conjunction of both conditions.
                            Some(inner) => {
                                let shift = c.bits.len();
                                let mut bits = c.bits.clone();
                                bits.extend(inner.bits);
                                Cond { bits, value: c.value | (inner.value << shift) }
                            }
                        });
                    }
                    out.extend(ops);
                    return Ok(());
                }
                // General case: conditional jump at run time.
                let test = self.cexpr(cond, pos)?;
                let else_ops = match otherwise {
                    Some(otherwise) => Some(self.block(otherwise)?),
                    None => None,
                };
                self.flow_ids += 1;
                let id = self.flow_ids;
                let mut head = Vec::new();
                self.flow(&mut head, Flow::If, id, Some(test), pos)?;
                // The head goes before the body even though it was elaborated later.
                out.extend(head);
                out.extend(ops);
                if let Some(else_ops) = else_ops {
                    self.flow(out, Flow::Else, id, None, pos)?;
                    out.extend(else_ops);
                }
                self.flow(out, Flow::EndIf, id, None, pos)?;
            }
            StmtKind::While { cond, body } => {
                if !self.is_runtime(cond) {
                    if self.eval(cond)? == 0.0 {
                        return Ok(());
                    }
                    return Err(Diag::new(pos, "the `while` condition is constant and true: it would be an infinite loop (did you want a `for`?)"));
                }
                let test = self.cexpr(cond, pos)?;
                self.flow_ids += 1;
                let id = self.flow_ids;
                self.flow(out, Flow::While, id, Some(test), pos)?;
                // The body is elaborated ONCE: the loop happens at run time.
                self.block_into(body, out)?;
                self.flow(out, Flow::EndWhile, id, None, pos)?;
            }
            StmtKind::Switch { value, cases, default } => {
                // Syntactic sugar: a chain of `if … else if … else`.
                let mut chain: Option<Vec<Stmt>> = default.clone();
                for (values, body) in cases.iter().rev() {
                    let mut cond: Option<Expr> = None;
                    for v in values {
                        let eq = Expr::Bin(Box::new(value.clone()), "==", Box::new(v.clone()), pos);
                        cond = Some(match cond {
                            None => eq,
                            Some(c) => Expr::Bin(Box::new(c), "||", Box::new(eq), pos),
                        });
                    }
                    let cond = cond.expect("the parser requires at least one value per `case`");
                    chain = Some(vec![Stmt { kind: StmtKind::If { cond, body: body.clone(), otherwise: chain }, pos }]);
                }
                if let Some(stmts) = chain {
                    self.block_into(&stmts, out)?;
                }
            }
            StmtKind::Def { name, params, qargs, body } => {
                if self.nesting > 0 {
                    return Err(Diag::new(pos, "`def` can only be declared at the top level of the program"));
                }
                if self.name_in_use(name) {
                    return Err(Diag::new(pos, format!("the name `{name}` is already in use")));
                }
                let mut seen: Vec<&String> = Vec::new();
                for n in params.iter().chain(qargs) {
                    if seen.contains(&n) {
                        return Err(Diag::new(pos, format!("`def {name}`: the name `{n}` is repeated")));
                    }
                    seen.push(n);
                }
                self.defs.push((name.clone(), Def { params: params.clone(), qargs: qargs.clone(), body: body.clone() }));
            }
            StmtKind::Ctrl { controls, body } => {
                let ctrls = self.resolve_many(controls)?;
                for (i, c) in ctrls.iter().enumerate() {
                    if ctrls[..i].contains(c) {
                        return Err(Diag::new(pos, format!("illegal aliasing: control `{}` is repeated", self.label(*c))));
                    }
                }
                let mut ops = self.block(body)?;
                for op in &mut ops {
                    if op.conj {
                        // compute/uncompute need no control: C(U·A·U†) = U·C(A)·U†.
                        // But that identity only holds if U does NOT touch the controls:
                        // if it modified them, the action would be controlled by a different value.
                        if let Some(q) = op.wires().find(|q| ctrls.contains(q)) {
                            return Err(Diag::new(
                                Pos { line: op.line, col: pos.col },
                                format!(
                                    "illegal aliasing: the `compute` block touches `{}`, which is a control of the enclosing `ctrl` \
                                     (the compute/uncompute shortcut would no longer be correct)",
                                    self.label(q)
                                ),
                            ));
                        }
                        continue;
                    }
                    match &mut op.kind {
                        OpKind::Gate { controls, .. }
                        | OpKind::Swap { controls, .. }
                        | OpKind::Qft { controls, .. }
                        | OpKind::ModMul { controls, .. } => {
                            let mut c = ctrls.clone();
                            c.append(controls);
                            *controls = c;
                        }
                        OpKind::Gate2 { .. } | OpKind::GateK { .. } => unreachable!("dense blocks are only created by fusion"),
                        OpKind::Measure { .. } => {
                            return Err(Diag::new(
                                Pos { line: op.line, col: pos.col },
                                "a measurement cannot be inside `ctrl`: measuring is not unitary (use `if (c == 1) ...` for classical control)",
                            ));
                        }
                        OpKind::Flow { .. } | OpKind::Assign { .. } => {
                            return Err(Diag::new(
                                Pos { line: op.line, col: pos.col },
                                "`while`, run time `if` and assignments cannot be inside `ctrl`: they are not unitary operations",
                            ));
                        }
                        OpKind::Breakpoint { .. } => {}
                    }
                    self.check_alias(op, Pos { line: op.line, col: pos.col })?;
                }
                out.extend(ops);
            }
            StmtKind::Inv { body } => {
                let ops = self.block(body)?;
                out.extend(self.invert(ops, pos)?);
            }
            StmtKind::Power { k, body } => {
                let k = self.eval(k)?;
                if (k - k.round()).abs() > 1e-9 {
                    let ops = self.block(body)?;
                    out.extend(self.fractional_power(ops, k, pos)?);
                } else {
                    // (an endless count stops at the limit of steps)
                    let mut left = k.round().abs();
                    while left > 0.0 {
                        self.count_step(pos)?;
                        let ops = self.block(body)?;
                        out.extend(if k < 0.0 { self.invert(ops, pos)? } else { ops });
                        left -= 1.0;
                    }
                }
            }
            StmtKind::Compute { compute, action } => {
                let mut c = self.block(compute)?;
                for op in &mut c {
                    if !op.is_unitary() && !matches!(op.kind, OpKind::Breakpoint { .. }) {
                        return Err(Diag::new(pos, "the `compute` block must be unitary (no measurements or run time control flow) so that it can be uncomputed"));
                    }
                    op.conj = true;
                }
                let a = self.block(action)?;
                let read: Vec<u32> = c.iter().filter_map(|o| o.cond.as_ref()).flat_map(|c| c.bits.iter().copied()).collect();
                if a.iter().any(|o| o.writes(&read)) {
                    return Err(Diag::new(pos, "the `action` changes a classical bit that an `if` of the `compute` block reads: `uncompute` could not undo what was done"));
                }
                // `uncompute` = automatic adjoint of the compute block. Returns the
                // ancillas to |0> and undoes the temporary entanglement.
                self.group += 1;
                let g = self.group;
                self.count_steps(c.len(), pos)?;
                let mut u = self.invert(c.iter().filter(|o| o.is_unitary()).cloned().collect(), pos)?;
                for op in &mut u {
                    op.group = g;
                    op.line = pos.line;
                }
                out.extend(c);
                out.extend(a);
                out.extend(u);
            }
            StmtKind::Measure { q, c, reset } => {
                self.group += 1;
                let qs = self.resolve(q, false)?;
                let mut cs = self.resolve(c, true)?;
                // A `reset` throws every outcome away in the same bit.
                if c.name == crate::qasm::RESET_BIT {
                    cs = vec![cs[0]; qs.len()];
                }
                if qs.len() != cs.len() {
                    return Err(Diag::new(
                        pos,
                        format!("`measure`: {} qubit(s) do not fit in {} classical bit(s)", qs.len(), cs.len()),
                    ));
                }
                for (q, c) in qs.into_iter().zip(cs) {
                    self.push(out, OpKind::Measure { q, c, reset: *reset }, pos)?;
                }
            }
            StmtKind::Breakpoint(msg) => {
                self.group += 1;
                self.push(out, OpKind::Breakpoint { msg: msg.clone() }, pos)?;
            }
            StmtKind::Gate { name, params, args } => {
                self.group += 1;
                self.gate(name, params, args, pos, out)?;
            }
        }
        Ok(())
    }

    /// Is it `creg == value` or `creg[i] == value`? Then it is a run time condition.
    fn runtime_cond(&self, cond: &Expr) -> EResult<Option<Cond>> {
        let Expr::Bin(lhs, "==", rhs, pos) = cond else { return Ok(None) };
        if self.is_runtime(rhs) {
            return Ok(None);
        }
        let bits: Vec<u32> = match &**lhs {
            Expr::Ident(name, _) if self.lookup(name).is_none() => match self.creg(name) {
                Some(r) => (r.start..r.start + r.size).collect(),
                None => return Ok(None),
            },
            Expr::Index(name, idx, ipos) => {
                let r = match self.creg(name) {
                    Some(r) if !self.is_runtime(idx) => r,
                    None if self.var(name).is_none() => return Err(Diag::new(*ipos, format!("`{name}` is not a classical register"))),
                    _ => return Ok(None),
                };
                let i = self.to_int(self.eval(idx)?, *ipos, "the index")?;
                if i >= r.size as u64 {
                    return Err(Diag::new(*ipos, format!("index {i} out of range in `{name}`")));
                }
                vec![r.start + i as u32]
            }
            _ => return Ok(None),
        };
        let value = self.to_int(self.eval(rhs)?, *pos, "the compared value")?;
        if bits.len() < 64 && value >> bits.len() != 0 {
            return Err(Diag::new(*pos, format!("the value {value} does not fit in {} bit(s): the condition would never hold", bits.len())));
        }
        Ok(Some(Cond { bits, value }))
    }

    /// Adjoint of a sequence: reverse order, with each gate conjugate-transposed.
    /// `(U1 · U2 · … · Uk)† = Uk† · … · U2† · U1†`.
    fn invert(&self, ops: Vec<Op>, pos: Pos) -> EResult<Vec<Op>> {
        let mut out = Vec::with_capacity(ops.len());
        for mut op in ops.into_iter().rev() {
            match &mut op.kind {
                OpKind::Gate { name, m, .. } => {
                    *m = mat2_dagger(m);
                    *name = match *name {
                        "s" => "sdg",
                        "sdg" => "s",
                        "t" => "tdg",
                        "tdg" => "t",
                        "sx" => "sxdg",
                        "sxdg" => "sx",
                        other => other,
                    };
                }
                OpKind::Gate2 { m, .. } => **m = mat4_dagger(m),
                OpKind::GateK { .. } => unreachable!("dense blocks are only created by fusion"),
                OpKind::Swap { .. } => {}
                OpKind::Qft { inverse, .. } => *inverse = !*inverse,
                OpKind::ModMul { a, n, .. } => {
                    // The inverse of multiplying by `a` is multiplying by `a⁻¹ mod N`.
                    *a = mod_inv(*a, *n).ok_or_else(|| Diag::new(pos, "mod_mul is not invertible"))?;
                }
                OpKind::Measure { .. } => {
                    return Err(Diag::new(pos, "cannot invert a measurement: collapse is irreversible"));
                }
                OpKind::Flow { .. } | OpKind::Assign { .. } => {
                    return Err(Diag::new(pos, "cannot invert a block with `while`, run time `if` or assignments: it is not unitary"));
                }
                OpKind::Breakpoint { .. } => {}
            }
            out.push(op);
        }
        Ok(out)
    }

    /// `U^k` for a gate on one qubit, whatever its controls.
    fn fractional_power(&mut self, mut ops: Vec<Op>, k: f64, pos: Pos) -> EResult<Vec<Op>> {
        // `V† U V` to the `k` is `V† U^k V`: the flips around a negated control stay outside.
        if let [Op { kind: OpKind::Gate { m: first, target: t1, controls: c1, .. }, .. }, .., Op { kind: OpKind::Gate { m: last, target: t2, controls: c2, .. }, .. }] = ops.as_slice() {
            let product = mat2_mul(last, first);
            let undone = product.iter().flatten().zip(mat2_identity().iter().flatten()).all(|(a, b)| (*a - *b).abs() < 1e-12);
            if t1 == t2 && c1 == c2 && undone {
                let last = ops.pop();
                let inside = self.fractional_power(ops.split_off(1), k, pos)?;
                ops.extend(inside);
                ops.extend(last);
                return Ok(ops);
            }
        }
        let mut whole: Option<Op> = None;
        for op in ops {
            let OpKind::Gate { m, target, controls, .. } = &op.kind else { return Err(self.no_power(k, pos)) };
            match &mut whole {
                None => whole = Some(op),
                Some(Op { kind: OpKind::Gate { m: all, target: t, controls: c, .. }, .. }) if t == target && c == controls => *all = mat2_mul(m, all),
                Some(_) => return Err(self.no_power(k, pos)),
            }
        }
        if let Some(Op { kind: OpKind::Gate { name, m, .. }, .. }) = &mut whole {
            *m = mat2_pow(m, k);
            *name = "u";
        }
        Ok(whole.into_iter().collect())
    }
    fn no_power(&self, k: f64, pos: Pos) -> Diag {
        Diag::new(pos, format!("a fractional power (`pow({k})`) is only available for gates on one qubit, with or without controls"))
    }

    // ------------------------------------------------------------ gates

    /// Call to a `def` subroutine: expanded in place, with its parameters
    /// as constants and its operands as aliases of actual qubits.
    fn call(&mut self, name: &str, def: Def, params: &[Expr], args: &[QArg], pos: Pos, out: &mut Vec<Op>) -> EResult<()> {
        if params.len() != def.params.len() || args.len() != def.qargs.len() {
            return Err(Diag::new(pos, format!(
                "`{name}` expects {} parameter(s) and {} quantum operand(s); got {} and {}",
                def.params.len(), def.qargs.len(), params.len(), args.len()
            )));
        }
        if self.calls.iter().any(|c| c == name) {
            return Err(Diag::new(pos, format!("`{name}` calls itself: recursion is not supported (subroutines are expanded at compile time)")));
        }
        self.count_step(pos)?;
        let values = params.iter().map(|e| self.eval(e)).collect::<EResult<Vec<f64>>>()?;
        let mut aliases = Vec::new();
        for (formal, actual) in def.qargs.iter().zip(args) {
            let qubits = self.resolve(actual, false)?;
            // Every selection (`q`, `q[i]`, `q[a..b]`) is a contiguous range.
            aliases.push(Reg { name: formal.clone(), start: qubits.first().copied().unwrap_or(0), size: qubits.len() as u32, ancilla: false });
        }
        // The body sees the global constants and its own names, not the caller's.
        let hidden = self.consts.split_off(self.global_consts.min(self.consts.len()));
        let outer = std::mem::replace(&mut self.aliases, aliases);
        self.consts.extend(def.params.iter().cloned().zip(values));
        self.calls.push(name.to_string());
        let result = self.block_into(&def.body, out);
        self.calls.pop();
        self.aliases = outer;
        self.consts.truncate(self.global_consts.min(self.consts.len()));
        self.consts.extend(hidden);
        result
    }

    fn gate(&mut self, name: &str, params: &[Expr], args: &[QArg], pos: Pos, out: &mut Vec<Op>) -> EResult<()> {
        if let Some(def) = self.defs.iter().find(|(n, _)| n == name).map(|(_, d)| d.clone()) {
            return self.call(name, def, params, args, pos, out);
        }
        let p: Vec<f64> = params.iter().map(|e| self.eval(e)).collect::<EResult<_>>()?;
        if let Some(bad) = p.iter().find(|v| !v.is_finite()) {
            return Err(Diag::new(pos, format!("the angle of `{name}` is {}, not a number", if bad.is_nan() { "undefined (for example, the square root of a negative number)" } else { "infinite (too large to compute)" })));
        }
        let want_params = |n: usize| -> EResult<()> {
            if p.len() != n {
                Err(Diag::new(pos, format!("`{name}` expects {n} parameter(s) in parentheses but got {}", p.len())))
            } else {
                Ok(())
            }
        };
        let want_args = |n: usize| -> EResult<()> {
            if args.len() != n {
                Err(Diag::new(pos, format!("`{name}` expects {n} quantum operand(s) but got {}", args.len())))
            } else {
                Ok(())
            }
        };

        // --- 1 qubit (with broadcast: `h q;` applies H to the whole register) ---
        let one: Option<(&'static str, Mat2)> = match name {
            // Identity: does nothing… except let time pass. With noise it is
            // one more place where an error can occur (a qubit "waiting").
            "id" => Some(("id", mat2_identity())),
            "h" => Some(("h", gate_h())),
            "x" => Some(("x", gate_x())),
            "y" => Some(("y", gate_y())),
            "z" => Some(("z", gate_z())),
            "s" => Some(("s", gate_phase(std::f64::consts::FRAC_PI_2))),
            "sdg" => Some(("sdg", gate_phase(-std::f64::consts::FRAC_PI_2))),
            "t" => Some(("t", gate_phase(std::f64::consts::FRAC_PI_4))),
            "tdg" => Some(("tdg", gate_phase(-std::f64::consts::FRAC_PI_4))),
            "sx" => Some(("sx", gate_sx())),
            "sxdg" => Some(("sxdg", mat2_dagger(&gate_sx()))),
            "rx" | "ry" | "rz" | "phase" | "p" | "gphase" => {
                want_params(1)?;
                Some(match name {
                    "rx" => ("rx", gate_rx(p[0])),
                    "ry" => ("ry", gate_ry(p[0])),
                    "rz" => ("rz", gate_rz(p[0])),
                    // Global phase e^{iγ}·I: unobservable on its own, but under a
                    // `ctrl` it becomes a relative phase (which is why it exists).
                    "gphase" => ("gphase", [[C64::from_polar(1.0, p[0]), C64::ZERO], [C64::ZERO, C64::from_polar(1.0, p[0])]]),
                    _ => ("phase", gate_phase(p[0])),
                })
            }
            // General rotation (OpenQASM 3 convention): u(θ, φ, λ).
            "u" => {
                want_params(3)?;
                Some(("u", gate_u(p[0], p[1], p[2])))
            }
            _ => None,
        };
        if let Some((gname, m)) = one {
            if !matches!(name, "rx" | "ry" | "rz" | "phase" | "p" | "gphase" | "u") {
                want_params(0)?;
            }
            for q in self.resolve_many(args)? {
                self.push(out, OpKind::Gate { name: gname, m, target: q, controls: vec![] }, pos)?;
            }
            return Ok(());
        }

        match name {
            // --- Controlled 2-qubit gates: `cnot c, t;` -------------------
            "cnot" | "cx" | "cz" | "cy" | "cphase" | "cp" => {
                let (gname, m): (&'static str, Mat2) = match name {
                    "cnot" | "cx" => (want_params(0)?, ("x", gate_x())).1,
                    "cz" => (want_params(0)?, ("z", gate_z())).1,
                    "cy" => (want_params(0)?, ("y", gate_y())).1,
                    _ => (want_params(1)?, ("phase", gate_phase(p[0]))).1,
                };
                want_args(2)?;
                for (c, t) in self.pairs(&args[0], &args[1], pos)? {
                    self.push(out, OpKind::Gate { name: gname, m, target: t, controls: vec![c] }, pos)?;
                }
            }
            "ccx" | "toffoli" => {
                want_params(0)?;
                want_args(3)?;
                let q: Vec<Vec<u32>> = args.iter().map(|a| self.resolve(a, false)).collect::<EResult<_>>()?;
                if q.iter().any(|v| v.len() != 1) {
                    return Err(Diag::new(pos, "`ccx` expects three individual qubits (e.g. `ccx q[0], q[1], q[2];`)"));
                }
                self.push(out, OpKind::Gate { name: "x", m: gate_x(), target: q[2][0], controls: vec![q[0][0], q[1][0]] }, pos)?;
            }
            "swap" => {
                want_params(0)?;
                want_args(2)?;
                for (a, b) in self.pairs(&args[0], &args[1], pos)? {
                    self.push(out, OpKind::Swap { a, b, controls: vec![] }, pos)?;
                }
            }
            // --- High-level primitives ------------------------------------
            "qft" | "iqft" | "aqft" => {
                let cutoff = if name == "aqft" {
                    want_params(1)?;
                    Some(self.to_int(p[0], pos, "the `aqft` cutoff")?.max(1) as u32)
                } else {
                    want_params(0)?;
                    None
                };
                let qubits = self.resolve_many(args)?;
                self.push(out, OpKind::Qft { qubits, inverse: name == "iqft", cutoff, controls: vec![] }, pos)?;
            }
            "mod_mul" => {
                want_params(2)?;
                let a = self.to_int(p[0], pos, "the multiplier `a`")?;
                let n = self.to_int(p[1], pos, "the modulus `N`")?;
                let targets = self.resolve_many(args)?;
                if n < 2 {
                    return Err(Diag::new(pos, "`mod_mul`: the modulus N must be >= 2"));
                }
                if targets.len() > 62 || (n - 1) >> targets.len() != 0 {
                    return Err(Diag::new(
                        pos,
                        format!("`mod_mul`: N = {n} does not fit in a register of {} qubit(s)", targets.len()),
                    ));
                }
                let a = a % n;
                if gcd(a, n) != 1 {
                    return Err(Diag::new(
                        pos,
                        format!(
                            "`mod_mul({a}, {n})` is not reversible: gcd(a, N) = {} != 1, so x → a·x mod N is not a permutation (it would not be unitary)",
                            gcd(a, n)
                        ),
                    ));
                }
                self.push(out, OpKind::ModMul { a, n, targets, controls: vec![] }, pos)?;
            }
            _ => {
                return Err(Diag::new(
                    pos,
                    {
                        let hint = did_you_mean(name, KNOWN_GATES.iter().copied().chain(self.defs.iter().map(|(n, _)| n.as_str())));
                        if hint.is_empty() {
                            format!("unknown gate, subroutine or statement `{name}` (gates: h x y z s sdg t tdg sx rx ry rz phase u cnot cz cphase ccx swap qft iqft aqft mod_mul; subroutines: declared with `def`)")
                        } else {
                            format!("unknown gate, subroutine or statement `{name}`{hint}")
                        }
                    },
                ));
            }
        }
        Ok(())
    }

    /// Pairs up two operands: same length → pairwise; length 1 → broadcast.
    fn pairs(&self, a: &QArg, b: &QArg, pos: Pos) -> EResult<Vec<(u32, u32)>> {
        let (qa, qb) = (self.resolve(a, false)?, self.resolve(b, false)?);
        if qa.len() == qb.len() {
            Ok(qa.into_iter().zip(qb).collect())
        } else if qa.len() == 1 {
            Ok(qb.into_iter().map(|t| (qa[0], t)).collect())
        } else if qb.len() == 1 {
            Ok(qa.into_iter().map(|c| (c, qb[0])).collect())
        } else {
            Err(Diag::new(pos, format!("operands of incompatible sizes ({} and {})", qa.len(), qb.len())))
        }
    }
}
