//! **Readable export**: a `.qr2` program written as the OpenQASM 3 that a person
//! would write, with its loops, conditions, subroutines, names and comments.
//!
//! It is written from the syntax tree, not from the compiled circuit. What
//! OpenQASM 3 cannot say is lowered *only there*, with a comment that says why:
//!
//! | `.qr2` | OpenQASM 3 |
//! |---|---|
//! | `let` | `const`, or a variable if it depends on an `input` or a loop |
//! | `param` | `input`; `const` if a size, an index or a count depends on it |
//! | `for i in a..b` | `for int i in [a:b-1]`, the end included |
//! | `ctrl(c) { … }`, `inv { … }` | `ctrl @`, `inv @` on each statement |
//! | `compute` / `action` / `uncompute` | a `gate`, the action, and `inv @` that gate |
//! | `def` | `gate`, or `def` if it takes registers; written out if it measures |
//! | `qft`, `mod_mul` | a `gate` with their circuit |
//!
//! A loop is unrolled when the *shape* of its body changes from one turn to the
//! next (a list of controls that grows, a multiplier computed with `pow_mod`).
//!
//! The result is checked before handing it over: it is imported again and must
//! give the same circuit, gate by gate. If it does not, the caller gets an
//! error and exports the lowered circuit instead (see [`crate::export_readable`]).

use crate::elab::Elab;
use crate::ir::{Op, OpKind};
use crate::lexer::Pos;
use crate::parser::{Expr, QArg, Sel, Stmt, StmtKind, UiSource};
use crate::qasm::{angle, gate_lines, library_names, mentions, RESERVED};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The text and, for each of its lines, the line of the source it comes from.
#[derive(Clone, Debug, Default)]
pub struct Readable {
    pub text: String,
    /// One entry per line of `text` (0: it comes from no line in particular).
    pub lines: Vec<u32>,
}

/// Written next to `include "qr2.inc";`.
pub(crate) const LIBRARY_NOTE: &str = "// the gates that oxid-qr2 adds: a file that goes with this one";
/// Written before a `param` that becomes a `const`.
pub(crate) const PARAM_NOTE: &str = "// A `param` that sizes or counts something is a `const` here: OpenQASM needs its value to compile.";

/// Why a piece could not be written as it was.
#[derive(Debug)]
enum Stop {
    /// Its shape depends on these loop variables: unroll one of them.
    Unroll(BTreeSet<String>, String),
    /// This `param` fixes a shape: it cannot be an `input`.
    Const(String),
    /// It cannot be inside a `gate` or a `def`.
    Inline(String),
    /// Something was learned: write everything again.
    Again,
    Fail(String),
}
type W<T> = Result<T, Stop>;

fn fail<T>(why: impl Into<String>) -> W<T> {
    Err(Stop::Fail(why.into()))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ty {
    Int,
    Float,
    Bool,
    /// A register of measured bits, or one bit of it.
    Bits(u32),
    Bit,
}

/// `c + Σ kᵢ·varᵢ`.
#[derive(Clone, Debug, Default, PartialEq)]
struct Lin(f64, BTreeMap<String, f64>);

impl Lin {
    fn add(&self, o: &Lin, k: f64) -> Lin {
        let mut out = self.clone();
        out.0 += k * o.0;
        for (v, c) in &o.1 {
            *out.1.entry(v.clone()).or_default() += k * c;
        }
        out.1.retain(|_, c| *c != 0.0);
        out
    }
    fn scale(&self, k: f64) -> Lin {
        Lin::default().add(self, k)
    }
    fn constant(&self) -> Option<f64> {
        self.1.is_empty().then_some(self.0)
    }
    fn text(&self) -> String {
        let mut out = String::new();
        for (v, k) in &self.1 {
            let name = v.split('#').next().unwrap_or(v);
            let sign = if out.is_empty() { if *k < 0.0 { "-" } else { "" } } else if *k < 0.0 { " - " } else { " + " };
            out += sign;
            out += &if k.abs() == 1.0 { name.to_string() } else { format!("{} * {name}", k.abs()) };
        }
        match self.0 {
            c if out.is_empty() => format!("{c}"),
            c if c > 0.0 => format!("{out} + {c}"),
            c if c < 0.0 => format!("{out} - {}", -c),
            _ => out,
        }
    }
}

/// An expression already written, with all that is known about it.
#[derive(Clone, Debug)]
struct Val {
    text: String,
    prec: u8,
    ty: Ty,
    known: Option<f64>,
    lin: Option<Lin>,
    /// `param`s that are `input`s, by their name in the source.
    inputs: BTreeSet<String>,
    /// Loop variables and arguments of a `def` it depends on.
    vars: BTreeSet<String>,
    /// Names that a gate would have to receive, and the frame where they live.
    free: Vec<(String, usize)>,
    /// It is written as its value (a function OpenQASM does not have, or the
    /// variable of an unrolled loop).
    fold: bool,
    runtime: bool,
}

const ATOM: u8 = 13;
const UNARY: u8 = 11;

fn precedence(op: &str) -> u8 {
    match op {
        "||" => 1,
        "&&" => 2,
        "|" => 3,
        "^" => 4,
        "&" => 5,
        "==" | "!=" => 6,
        "<" | ">" | "<=" | ">=" => 7,
        "<<" | ">>" => 8,
        "+" | "-" => 9,
        "*" | "/" | "%" => 10,
        _ => 12,
    }
}

fn number(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 9.0e15 { format!("{v}") } else { angle(v) }
}

impl Val {
    fn num(v: f64) -> Val {
        let ty = if v.fract() == 0.0 && v.abs() < 9.0e15 { Ty::Int } else { Ty::Float };
        let text = if ty == Ty::Int { format!("{v}") } else { format!("{v:?}") };
        Val { text, prec: if v < 0.0 { UNARY } else { ATOM }, ty, known: Some(v), lin: Some(Lin(v, BTreeMap::new())), inputs: BTreeSet::new(), vars: BTreeSet::new(), free: vec![], fold: false, runtime: false }
    }
    /// The value itself, when that is how it has to be written.
    fn settled(self) -> Val {
        match self.known {
            Some(v) if self.fold => {
                let text = number(v);
                // `pi/4` is a quotient, `-3` has a sign.
                let prec = if text.contains(['/', '*']) { 10 } else if v < 0.0 { UNARY } else { ATOM };
                Val { text, prec, ..Val::num(v) }
            }
            _ => self,
        }
    }
    fn at(&self, prec: u8) -> String {
        if self.prec >= prec { self.text.clone() } else { format!("({})", self.text) }
    }
    /// As a number, for arithmetic: measured bits and truth values are converted.
    fn numeric(self) -> Val {
        let cast = match self.ty {
            Ty::Int | Ty::Float => return self,
            Ty::Bits(n) => format!("uint[{n}]"),
            Ty::Bool | Ty::Bit => "int[64]".into(),
        };
        Val { text: format!("{cast}({})", self.text), prec: ATOM, ty: Ty::Int, ..self }
    }
    fn literal(&self) -> bool {
        self.text.bytes().all(|b| b.is_ascii_digit())
    }
    fn real(self) -> Val {
        match self.ty {
            Ty::Int if self.literal() => Val { text: format!("{}.0", self.text), ty: Ty::Float, ..self },
            Ty::Int => Val { text: format!("float[64]({})", self.text), prec: ATOM, ty: Ty::Float, ..self },
            _ => self,
        }
    }
}

#[derive(Clone, Debug)]
enum Base {
    /// A register, whose elements are written `name[i]`.
    Reg { text: String },
    /// One name per qubit, inside a gate.
    Names(Vec<String>),
}

/// Some consecutive qubits of a register.
#[derive(Clone, Debug)]
struct Place {
    base: Base,
    /// How many frames were open where its name was declared.
    level: usize,
    start: Val,
    len: usize,
    /// How the compact form is written, if it is not the whole register.
    range: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// The `gate` of a `compute` block: its qubits are found as it is written.
    Compute,
    /// A `def` written as a `gate`.
    Gate,
    /// A `def` written as a `def`.
    Sub,
}

#[derive(Clone, Debug)]
struct Frame {
    kind: Kind,
    formals: Vec<Formal>,
    /// Names from outside that it receives as angles.
    params: Vec<String>,
}

#[derive(Clone, Debug)]
struct Formal {
    register: String,
    index: Option<Lin>,
    actual: String,
    name: String,
}

#[derive(Clone, Debug)]
enum Known {
    Const(Val),
    Array(Vec<Val>, String),
    Var { text: String, array: Option<u32> },
    CReg { text: String, size: u32 },
}

#[derive(Clone, Debug)]
struct Def {
    params: Vec<String>,
    qargs: Vec<String>,
    body: Vec<Stmt>,
    pos: Pos,
}

/// A version of a `def`: the sizes of its operands and the values that are fixed.
#[derive(Clone, Debug, PartialEq)]
struct Version {
    def: String,
    kind: Kind,
    sizes: Vec<usize>,
    /// Type of each parameter, or the value it is written for.
    params: Vec<(bool, Option<f64>)>,
}

pub(crate) struct Comment {
    pub(crate) pos: Pos,
    /// Is there code before it on its line?
    pub(crate) trailing: bool,
    pub(crate) text: Vec<String>,
}

pub(crate) struct Line {
    pub(crate) indent: usize,
    pub(crate) text: String,
    pub(crate) src: u32,
}

/// What is learned in one attempt and used in the next one.
#[derive(Default)]
struct Learned {
    /// The program needs a gate of `qr2.inc`.
    library: bool,
    consts: BTreeSet<String>,
    unroll: HashMap<(u32, u32), String>,
    versions: Vec<Version>,
    /// Parameters of a `def` that must be written with their value.
    fixed: HashSet<(String, usize)>,
    inline: HashMap<String, String>,
}

struct Writer<'a> {
    env: &'a [(String, f64)],
    learned: &'a mut Learned,
    /// Where `int / int` was not an integer, or a remainder started below zero.
    inexact: &'a HashSet<(u32, u32)>,
    /// Run-time remainders of a number that can be negative.
    remainders: HashSet<(u32, u32)>,
    /// Constants that are used in shifts and masks.
    masks: HashSet<String>,
    wholes: HashSet<String>,
    /// The parameters written as constants, and what is worked out from them.
    tied: HashSet<String>,
    fixed: HashSet<String>,
    source: &'a str,
    /// Something was written with the value that a parameter has now.
    frozen: Cell<bool>,
    comments: Vec<Comment>,
    next_comment: usize,
    blank: HashSet<u32>,
    /// Closing braces and depth of each token.
    braces: Vec<(Pos, i32, bool)>,

    names: Vec<(String, Known)>,
    places: Vec<(String, Place)>,
    defs: HashMap<String, Def>,
    /// Name in the text and extra parameters of each version already written.
    written: Vec<(Version, String, Vec<String>)>,
    calls: Vec<String>,
    declared: Vec<HashSet<String>>,
    /// Every name of the program or given here.
    taken: HashSet<String>,

    out: Vec<Line>,
    indent: usize,
    hoisted: Vec<Line>,
    /// Gates given here, by their definition.
    library: HashMap<String, String>,
    anc: Option<(String, u32)>,
    frames: Vec<Frame>,
    ctrls: Vec<String>,
    inv: bool,
    /// Undoing a `compute` block: its breakpoints were already shown.
    silent: bool,
    explained: HashSet<&'static str>,
    renamed: Vec<(String, String)>,
}

/// What a failed attempt at a loop has to undo.
struct Mark {
    out: usize,
    hoisted: usize,
    comment: usize,
    names: usize,
    places: usize,
    library: HashMap<String, String>,
    anc: Option<(String, u32)>,
    frames: Vec<Frame>,
    ctrls: Vec<String>,
    inv: bool,
    silent: bool,
    indent: usize,
    calls: usize,
    declared: Vec<HashSet<String>>,
    explained: HashSet<&'static str>,
}

const MAX_LINES: usize = 200_000;

/// The names of the qubit registers in the text, for the check.
pub(crate) struct Written {
    pub readable: Readable,
    pub registers: Vec<(String, String)>,
}

///
/// `fixed` are the parameters whose value shapes what is written: another value would
/// need another text. What depends on them goes with its `.qr2` source.
pub(crate) fn write(src: &str, ast: &[Stmt], el: &Elab, ops: &[Op], env: &[(String, f64)], fixed: &[(String, f64)]) -> Result<Written, String> {
    let mut learned = Learned::default();
    let inexact = el.inexact.borrow().clone();
    let signed = crate::ir::signed_vars(ops);
    let remainders: HashSet<(u32, u32)> = el.remainders.borrow().iter().filter(|(_, a)| a.may_be_negative(&signed)).map(|(pos, _)| *pos).collect();
    // Each attempt learns one thing more; no real program needs many.
    for _ in 0..500 {
        let mut w = Writer::new(src, ast, env, &mut learned, &inexact);
        w.remainders = remainders.clone();
        w.fixed = fixed.iter().map(|(name, _)| name.clone()).collect();
        w.source = src;
        match w.program(ast) {
            Ok(()) => {
                let mut done = w.finish();
                for (name, value) in fixed {
                    let name = done.registers.iter().find(|(old, _)| *old == format!("param {name}")).map_or(name.as_str(), |(_, new)| new);
                    done.readable.text = done.readable.text.replace(&format!("// @qr2 param {name}\n"), &format!("// @qr2 param {name} fixed {value}\n"));
                }
                return Ok(done);
            }
            Err(Stop::Again) => {}
            Err(Stop::Const(name)) => {
                if !learned.consts.insert(name.clone()) {
                    return Err(format!("`{name}` could not be made constant"));
                }
            }
            Err(Stop::Unroll(_, why) | Stop::Inline(why) | Stop::Fail(why)) => return Err(why),
        }
    }
    Err("too many versions of its subroutines".into())
}

/// Names used directly in a shift or a mask, minus those that are subtracted;
/// and names whose remainder is taken.
fn mask_names(ast: &[Stmt]) -> (HashSet<String>, HashSet<String>) {
    fn expr(e: &Expr, yes: &mut HashSet<String>, no: &mut HashSet<String>, whole: &mut HashSet<String>) {
        match e {
            Expr::Bin(a, op, b, _) => {
                for side in [a, b] {
                    if let Expr::Ident(n, _) = &**side {
                        match *op {
                            "<<" | ">>" if std::ptr::eq(side, a) => drop(yes.insert(n.clone())),
                            "&" | "|" | "^" => drop(yes.insert(n.clone())),
                            "%" => drop(whole.insert(n.clone())),
                            "-" => drop(no.insert(n.clone())),
                            _ => {}
                        }
                    }
                    expr(side, yes, no, whole);
                }
            }
            Expr::Neg(a) => {
                if let Expr::Ident(n, _) = &**a {
                    no.insert(n.clone());
                }
                expr(a, yes, no, whole);
            }
            Expr::Not(a) | Expr::Index(_, a, _) => expr(a, yes, no, whole),
            Expr::Call(_, args, _) => args.iter().for_each(|a| expr(a, yes, no, whole)),
            Expr::Num(_) | Expr::Ident(..) => {}
        }
    }
    fn arg(a: &QArg, yes: &mut HashSet<String>, no: &mut HashSet<String>, whole: &mut HashSet<String>) {
        match &a.sel {
            Sel::All => {}
            Sel::Index(e) => expr(e, yes, no, whole),
            Sel::Range(a, b) => [a, b].into_iter().for_each(|e| expr(e, yes, no, whole)),
        }
    }
    fn walk(stmts: &[Stmt], yes: &mut HashSet<String>, no: &mut HashSet<String>, whole: &mut HashSet<String>) {
        for s in stmts {
            match &s.kind {
                StmtKind::QReg { size: e, .. } | StmtKind::CReg { size: e, .. } | StmtKind::Let { value: e, .. } | StmtKind::Param { value: e, .. } => expr(e, yes, no, whole),
                StmtKind::LetArray { items, .. } => items.iter().for_each(|e| expr(e, yes, no, whole)),
                StmtKind::Int { size, init, .. } => size.iter().chain(init).for_each(|e| expr(e, yes, no, whole)),
                StmtKind::Assign { index, value, .. } => index.iter().chain([value]).for_each(|e| expr(e, yes, no, whole)),
                StmtKind::For { lo, hi, body, .. } => {
                    [lo, hi].into_iter().for_each(|e| expr(e, yes, no, whole));
                    walk(body, yes, no, whole);
                }
                StmtKind::If { cond, body, otherwise } => {
                    expr(cond, yes, no, whole);
                    walk(body, yes, no, whole);
                    otherwise.iter().for_each(|b| walk(b, yes, no, whole));
                }
                StmtKind::While { cond, body } => {
                    expr(cond, yes, no, whole);
                    walk(body, yes, no, whole);
                }
                StmtKind::Switch { value, cases, default } => {
                    expr(value, yes, no, whole);
                    cases.iter().for_each(|(_, b)| walk(b, yes, no, whole));
                    default.iter().for_each(|b| walk(b, yes, no, whole));
                }
                StmtKind::Def { body, .. } | StmtKind::Inv { body } | StmtKind::Power { body, .. } => walk(body, yes, no, whole),
                StmtKind::Ctrl { controls, body } => {
                    controls.iter().for_each(|a| arg(a, yes, no, whole));
                    walk(body, yes, no, whole);
                }
                StmtKind::Compute { compute, action } => {
                    walk(compute, yes, no, whole);
                    walk(action, yes, no, whole);
                }
                StmtKind::Measure { q, c, .. } => [q, c].into_iter().for_each(|a| arg(a, yes, no, whole)),
                StmtKind::Gate { params, args, .. } => {
                    params.iter().for_each(|e| expr(e, yes, no, whole));
                    args.iter().for_each(|a| arg(a, yes, no, whole));
                }
                StmtKind::Ui { .. } | StmtKind::Breakpoint(_) => {}
            }
        }
    }
    let (mut yes, mut no, mut whole) = (HashSet::new(), HashSet::new(), HashSet::new());
    walk(ast, &mut yes, &mut no, &mut whole);
    yes.retain(|n| !no.contains(n));
    (yes, whole)
}

/// Comments, blank lines and braces: what the syntax tree does not keep.
#[allow(clippy::type_complexity)]
pub(crate) fn layout(src: &str) -> (Vec<Comment>, HashSet<u32>, Vec<(Pos, i32, bool)>, HashSet<String>) {
    let c: Vec<char> = src.chars().collect();
    let (mut comments, mut braces, mut words) = (Vec::new(), Vec::new(), HashSet::new());
    let (mut i, mut line, mut col, mut depth, mut code) = (0, 1u32, 1u32, 0, false);
    let starts = |i: usize, s: &str| s.chars().enumerate().all(|(k, x)| c.get(i + k) == Some(&x));
    while i < c.len() {
        let pos = Pos { line, col };
        let from = i;
        if starts(i, "//") {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
            let text: String = c[from..i].iter().collect();
            comments.push(Comment { pos, trailing: code, text: vec![text.trim_end().to_string()] });
        } else if starts(i, "/*") {
            i += 2;
            while i < c.len() && !starts(i, "*/") {
                i += 1;
            }
            i = (i + 2).min(c.len());
            let text: String = c[from..i].iter().collect();
            comments.push(Comment { pos, trailing: code, text: text.lines().map(|l| l.trim_end().to_string()).collect() });
        } else if starts(i, "\"\"\"") {
            i += 3;
            while i < c.len() && !starts(i, "\"\"\"") {
                i += 1;
            }
            i = (i + 3).min(c.len());
            code = true;
        } else if c[i] == '"' {
            i += 1;
            while i < c.len() && c[i] != '"' {
                i += if c[i] == '\\' { 2 } else { 1 };
            }
            i = (i + 1).min(c.len());
            code = true;
        } else if c[i].is_alphanumeric() || c[i] == '_' {
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            words.insert(c[from..i].iter().collect());
            braces.push((pos, depth, false));
            code = true;
        } else {
            if c[i] == '}' {
                depth -= 1;
                braces.push((pos, depth, true));
            } else if c[i] == '{' {
                depth += 1;
            }
            code |= !c[i].is_whitespace();
            i += 1;
        }
        for x in &c[from..i] {
            if *x == '\n' {
                line += 1;
                col = 1;
                code = false;
            } else {
                col += 1;
            }
        }
    }
    let blank = src.lines().enumerate().filter(|(_, l)| l.trim().is_empty()).map(|(k, _)| k as u32 + 1).collect();
    (comments, blank, braces, words)
}

/// The text of a statement: from where it starts to its last character, before `next`.
fn piece(src: &str, from: Pos, next: Option<Pos>) -> String {
    let (comments, ..) = layout(src);
    let mut out: Vec<String> = Vec::new();
    let mut end = 0;
    for (k, l) in src.lines().enumerate() {
        let line = k as u32 + 1;
        if line < from.line || next.is_some_and(|n| line > n.line) {
            continue;
        }
        let first = if line == from.line { from.col as usize - 1 } else { 0 };
        let last = next.filter(|n| n.line == line).map_or(usize::MAX, |n| n.col as usize - 1);
        out.push(l.chars().take(last).skip(first).collect());
        // Comments and blank lines after it are not part of it.
        let comment = comments.iter().find(|c| c.pos.line <= line && line < c.pos.line + c.text.len() as u32);
        let code = comment.map_or(usize::MAX, |c| if c.pos.line == line { c.pos.col as usize - 1 } else { 0 });
        if l.chars().take(last.min(code)).skip(first).any(|c| !c.is_whitespace()) {
            end = out.len();
        }
    }
    out.truncate(end);
    out.join("\n").trim_end().to_string()
}

/// Between a statement and the comment at the end of its line, until they are aligned.
pub(crate) const NOTE: char = '\u{1}';

/// Comments at the end of consecutive lines start in the same column.
pub(crate) fn align_notes(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let width = |l: &str| l.split_once(NOTE).map(|(code, _)| code.chars().count());
    let mut out = String::with_capacity(text.len());
    let mut k = 0;
    while k < lines.len() {
        // (a directive belongs to the declaration below it)
        let run = lines[k..].iter().take_while(|l| l.contains(NOTE) || l.starts_with("// @qr2")).count();
        let column = lines[k..k + run].iter().filter_map(|l| width(l)).filter(|w| *w <= 48).max().unwrap_or(0);
        for l in &lines[k..k + run.max(1)] {
            match l.split_once(NOTE) {
                Some((code, note)) => out += &format!("{code}{}  {note}", " ".repeat(column.saturating_sub(code.chars().count()))),
                None => out += l,
            }
            out.push('\n');
        }
        k += run.max(1);
    }
    out
}

/// `e - 1`, simplified when it is easy.
fn minus_one(e: &Expr, pos: Pos) -> Expr {
    let bin = |a: &Expr, op, k: f64| Expr::Bin(Box::new(a.clone()), op, Box::new(Expr::Num(k)), pos);
    match e {
        Expr::Num(v) if *v >= 0.0 => Expr::Num(v - 1.0),
        Expr::Bin(a, "+", b, _) if matches!(**b, Expr::Num(1.0)) => (**a).clone(),
        Expr::Bin(a, "+", b, _) if matches!(**b, Expr::Num(v) if v > 1.0) => bin(a, "+", if let Expr::Num(v) = **b { v - 1.0 } else { 0.0 }),
        Expr::Bin(a, "-", b, _) if matches!(**b, Expr::Num(v) if v >= 0.0) => bin(a, "-", if let Expr::Num(v) = **b { v + 1.0 } else { 0.0 }),
        _ => bin(e, "-", 1.0),
    }
}

/// An expression as the `.qr2` wrote it.
pub(crate) fn show(e: &Expr) -> String {
    fn go(e: &Expr) -> (String, u8) {
        let list = |args: &[Expr]| args.iter().map(|a| go(a).0).collect::<Vec<_>>().join(", ");
        let at = |e: &Expr, p: u8| {
            let (t, q) = go(e);
            if q >= p { t } else { format!("({t})") }
        };
        // The precedences of `.qr2`: a comparison binds less than a mask.
        let prec = |op: &str| match op {
            "||" => 1,
            "&&" => 2,
            "==" | "!=" | "<" | ">" | "<=" | ">=" => 3,
            "|" => 4,
            "^" => 5,
            "&" => 6,
            other => precedence(other),
        };
        match e {
            Expr::Num(v) => (if v.fract() == 0.0 && v.abs() < 9.0e15 { format!("{v}") } else { format!("{v:?}") }, if *v < 0.0 { UNARY } else { ATOM }),
            Expr::Ident(n, _) => (n.clone(), ATOM),
            Expr::Index(n, i, _) => (format!("{n}[{}]", go(i).0), ATOM),
            Expr::Neg(a) => (format!("-{}", at(a, UNARY)), UNARY),
            Expr::Not(a) => (format!("!{}", at(a, UNARY)), UNARY),
            Expr::Bin(a, "**", b, _) => (format!("{}**{}", at(a, ATOM), at(b, UNARY)), 12),
            Expr::Bin(a, op, b, _) => {
                let p = prec(op);
                // Comparisons do not chain.
                let left = if p == 3 { 4 } else { p };
                (format!("{} {op} {}", at(a, left), at(b, p + 1)), p)
            }
            Expr::Call(n, args, _) => (format!("{n}({})", list(args)), ATOM),
        }
    }
    go(e).0
}

impl<'a> Writer<'a> {
    fn new(src: &str, ast: &[Stmt], env: &'a [(String, f64)], learned: &'a mut Learned, inexact: &'a HashSet<(u32, u32)>) -> Self {
        let (comments, blank, braces, taken) = layout(src);
        let (masks, wholes) = mask_names(ast);
        Writer {
            env, learned, inexact, remainders: HashSet::new(), masks, wholes, tied: HashSet::new(), fixed: HashSet::new(), source: "", frozen: Cell::new(false), comments, next_comment: 0, blank, braces,
            names: vec![], places: vec![], defs: HashMap::new(), written: vec![], calls: vec![], declared: vec![HashSet::new()], taken,
            out: vec![], indent: 0, hoisted: vec![], library: HashMap::new(), anc: None, frames: vec![], ctrls: vec![], inv: false, silent: false,
            explained: HashSet::new(), renamed: vec![],
        }
    }

    // ------------------------------------------------------------ text

    fn line(&mut self, text: impl Into<String>, src: u32) {
        let mut text = text.into();
        // The comment at the end of the same line goes along.
        if self.next_comment < self.comments.len() {
            let c = &self.comments[self.next_comment];
            if c.trailing && c.pos.line == src && c.text.len() == 1 {
                text = format!("{text}{NOTE}{}", c.text[0]);
                self.next_comment += 1;
            }
        }
        self.plain(text, src);
    }
    /// A line that takes no comment from the source.
    fn plain(&mut self, text: impl Into<String>, src: u32) {
        self.out.push(Line { indent: self.indent, text: text.into(), src });
    }
    /// The comments and the blank line before `pos`.
    fn lead(&mut self, pos: Pos) {
        while let Some(c) = self.comments.get(self.next_comment).filter(|c| c.pos < pos) {
            let (at, text) = (c.pos, c.text.clone());
            self.next_comment += 1;
            self.gap(at.line);
            for (k, t) in text.into_iter().enumerate() {
                self.plain(t, at.line + k as u32);
            }
        }
        self.gap(pos.line);
    }
    fn gap(&mut self, line: u32) {
        let first = self.out.last().is_none_or(|l| l.text.is_empty() || (l.text.ends_with('{') && l.indent < self.indent));
        if line > 1 && self.blank.contains(&(line - 1)) && !first {
            self.plain("", 0);
        }
    }
    fn depth_at(&self, pos: Pos) -> (usize, i32) {
        let k = self.braces.partition_point(|(p, ..)| *p < pos);
        (k, self.braces.get(k).map_or(0, |b| b.1))
    }
    /// The comments between the last statement of a block and its `}`.
    fn tail(&mut self, outside: Pos, body: &[Stmt]) {
        let Some(last) = body.last() else { return };
        let (k, depth) = self.depth_at(last.pos);
        if depth <= self.depth_at(outside).1 {
            return;
        }
        if let Some((end, ..)) = self.braces[k..].iter().find(|(_, d, close)| *close && *d < depth).copied() {
            if self.comments.get(self.next_comment).is_some_and(|c| c.pos < end) {
                self.lead(end);
            }
        }
    }

    fn mark(&self) -> Mark {
        Mark {
            out: self.out.len(), hoisted: self.hoisted.len(), comment: self.next_comment, names: self.names.len(), places: self.places.len(),
            library: self.library.clone(), anc: self.anc.clone(), frames: self.frames.clone(), ctrls: self.ctrls.clone(), inv: self.inv, silent: self.silent,
            indent: self.indent, calls: self.calls.len(), declared: self.declared.clone(), explained: self.explained.clone(),
        }
    }
    fn rewind(&mut self, m: Mark) {
        self.out.truncate(m.out);
        self.hoisted.truncate(m.hoisted);
        self.next_comment = m.comment;
        self.names.truncate(m.names);
        self.places.truncate(m.places);
        self.calls.truncate(m.calls);
        (self.library, self.anc, self.frames, self.ctrls) = (m.library, m.anc, m.frames, m.ctrls);
        (self.inv, self.silent, self.indent, self.declared, self.explained) = (m.inv, m.silent, m.indent, m.declared, m.explained);
    }

    // ------------------------------------------------------------ names

    /// A name for something the text needs and the program does not have.
    fn fresh(&mut self, wish: &str) -> String {
        let mut name = wish.to_string();
        let mut k = 1;
        while self.taken.contains(&name) || RESERVED.contains(&name.as_str()) || library_names().contains(name.as_str()) {
            k += 1;
            name = format!("{}_{k}", wish.strip_suffix("_1").unwrap_or(wish));
        }
        self.taken.insert(name.clone());
        name
    }
    /// The name in the text of something the program declares here.
    fn declare(&mut self, name: &str) -> String {
        let here = self.declared.last().expect("there is always a block");
        let mut text = name.to_string();
        if RESERVED.contains(&name) || self.library.values().any(|n| n == name) || self.learned.library && library_names().contains(name) {
            text.push('_');
            while self.taken.contains(&text) && !here.contains(&text) {
                text.push('_');
            }
        }
        if here.contains(&text) {
            let mut k = 2;
            while here.contains(&format!("{text}_{k}")) || self.taken.contains(&format!("{text}_{k}")) {
                k += 1;
            }
            text = format!("{text}_{k}");
        }
        self.declared.last_mut().expect("there is always a block").insert(text.clone());
        text
    }
    fn lookup(&self, name: &str) -> Option<&Known> {
        self.names.iter().rev().find(|(n, _)| n == name).map(|(_, k)| k)
    }
    fn flat(&self) -> bool {
        self.frames.last().is_some_and(|f| f.kind != Kind::Sub)
    }

    // ------------------------------------------------------------ expressions

    fn value(&self, e: &Expr) -> W<Val> {
        self.expr(e).map(Val::settled)
    }

    fn expr(&self, e: &Expr) -> W<Val> {
        let v = self.any_value(e)?;
        if v.known.is_some_and(|k| !k.is_finite()) {
            return Err(Stop::Fail("a value without limit cannot be written".into()));
        }
        if v.fold {
            self.frozen.set(true);
        }
        Ok(v)
    }
    fn any_value(&self, e: &Expr) -> W<Val> {
        Ok(match e {
            Expr::Num(v) => Val::num(*v),
            Expr::Ident(name, _) => match self.lookup(name) {
                Some(Known::Const(v)) => v.clone(),
                Some(Known::Var { text, array: None }) => Val { text: text.clone(), prec: ATOM, ty: Ty::Int, known: None, lin: None, runtime: true, ..Val::num(0.0) },
                Some(Known::CReg { text, size }) => Val { text: text.clone(), prec: ATOM, ty: Ty::Bits(*size), known: None, lin: None, runtime: true, ..Val::num(0.0) },
                None if name == "pi" => Val { text: "pi".into(), ty: Ty::Float, ..Val::num(std::f64::consts::PI) },
                _ => return fail(format!("`{name}` has no value here")),
            },
            Expr::Index(name, index, _) => {
                let i = self.whole(index)?;
                match self.lookup(name) {
                    Some(Known::Array(items, text)) => {
                        let text = format!("{text}[{}]", i.text);
                        if let Some(k) = i.known {
                            let Some(item) = items.get(k as usize) else { return fail("an index out of range") };
                            return Ok(Val { text, prec: ATOM, fold: i.fold || item.fold, ..item.clone() });
                        }
                        if self.flat() {
                            return Err(self.unknown(&i, "a gate has no arrays"));
                        }
                        let ty = if items.iter().all(|v| v.ty == Ty::Int) { Ty::Int } else { Ty::Float };
                        let inputs = items.iter().flat_map(|v| v.inputs.iter().cloned()).chain(i.inputs.clone()).collect();
                        Val { text, prec: ATOM, ty, known: None, lin: None, inputs, ..i }
                    }
                    Some(Known::Var { text, array: Some(_) }) => Val { text: format!("{text}[{}]", i.text), prec: ATOM, ty: Ty::Int, known: None, lin: None, runtime: true, ..i },
                    Some(Known::CReg { text, .. }) => Val { text: format!("{text}[{}]", i.text), prec: ATOM, ty: Ty::Bit, known: None, lin: None, runtime: true, fold: false, ..i },
                    _ => return fail(format!("`{name}` cannot be indexed")),
                }
            }
            Expr::Neg(a) => {
                let v = self.expr(a)?.numeric();
                Val { text: format!("-{}", v.at(UNARY)), prec: UNARY, known: v.known.map(|x| -x), lin: v.lin.as_ref().map(|l| l.scale(-1.0)), ..v }
            }
            Expr::Not(a) => {
                let v = self.expr(a)?;
                Val { text: format!("!{}", v.at(UNARY)), prec: UNARY, ty: Ty::Bool, known: v.known.map(|x| (x == 0.0) as u8 as f64), lin: None, ..v }
            }
            Expr::Bin(a, op, b, pos) => self.binary(a, op, b, *pos)?,
            Expr::Call(name, args, _) => self.function(name, args)?,
        })
    }

    fn binary(&self, a: &Expr, op: &'static str, b: &Expr, pos: Pos) -> W<Val> {
        let (x, y) = (self.expr(a)?, self.expr(b)?);
        let (fold, runtime) = (x.fold || y.fold, x.runtime || y.runtime);
        let known = match (x.known, y.known) {
            (Some(x), Some(y)) => Some(apply(op, x, y).ok_or_else(|| Stop::Fail("an operation without a value".into()))?),
            _ => None,
        };
        let inexact = self.inexact.contains(&(pos.line, pos.col));
        let logic = matches!(op, "&&" | "||");
        let equal = matches!(op, "==" | "!=");
        let order = matches!(op, "<" | ">" | "<=" | ">=");
        let (mut x, mut y) = (x.settled(), y.settled());
        // A bit is compared with a truth value, as the specification requires.
        if equal {
            let (tx, ty) = (x.ty, y.ty);
            for (bit, other) in [(tx, &mut y), (ty, &mut x)] {
                match (bit, other.known) {
                    (Ty::Bit, Some(v)) if v == 0.0 || v == 1.0 => *other = Val { text: if v == 1.0 { "true" } else { "false" }.into(), prec: ATOM, ty: Ty::Bit, ..other.clone() },
                    _ => {}
                }
            }
        }
        if !logic && !(equal && (x.runtime || y.runtime) && (x.ty == y.ty || x.known.is_some() || y.known.is_some())) {
            (x, y) = (x.numeric(), y.numeric());
        }
        let whole = x.ty != Ty::Float && y.ty != Ty::Float;
        let mut ty = if whole { Ty::Int } else { Ty::Float };
        if logic || equal || order {
            ty = Ty::Bool;
        }
        if matches!(op, "/" | "**") && whole && !runtime && inexact {
            ty = Ty::Float;
            if x.literal() { x = x.real() } else { y = y.real() }
        }
        if known.is_some_and(|v| ty == Ty::Int && v.abs() >= 9.0e15) {
            ty = Ty::Float;
        }
        let mut fold = fold;
        let inputs = x.inputs.union(&y.inputs).cloned().collect();
        let vars: BTreeSet<String> = x.vars.union(&y.vars).cloned().collect();
        let mut free = x.free.clone();
        free.extend(y.free.iter().filter(|f| !x.free.contains(f)).cloned());
        let lin = match (op, &x.lin, &y.lin) {
            _ if known.is_some() => known.map(|v| Lin(v, BTreeMap::new())),
            ("+", Some(a), Some(b)) => Some(a.add(b, 1.0)),
            ("-", Some(a), Some(b)) => Some(a.add(b, -1.0)),
            ("*", Some(a), Some(b)) => a.constant().map(|k| b.scale(k)).or_else(|| b.constant().map(|k| a.scale(k))),
            _ => None,
        };
        let prec = precedence(op);
        let text = match op {
            // The remainder of a negative number has its sign in OpenQASM.
            "%" if inexact => {
                fold = true;
                String::new()
            }
            // Not even its sign is the same everywhere: this way it does not matter.
            "%" if runtime && self.remainders.contains(&(pos.line, pos.col)) => format!("({} % {} + {}) % {}", x.at(prec), y.at(prec + 1), y.at(prec), y.at(prec + 1)),
            "%" if !whole => format!("mod({}, {})", x.text, y.text),
            "**" => format!("{}**{}", x.at(ATOM), y.at(UNARY)),
            "div" => format!("{} / {}", x.at(prec), y.at(prec + 1)),
            _ => format!("{} {op} {}", x.at(prec), y.at(prec + 1)),
        };
        let prec = if op == "%" && !whole { ATOM } else { prec };
        let out = Val { text, prec, ty, known, lin, inputs, vars, free, fold, runtime };
        if known.is_none() && op == "%" && inexact {
            return Err(self.unknown(&out, "the remainder of a negative number is another one in OpenQASM"));
        }
        Ok(out)
    }

    fn function(&self, name: &str, args: &[Expr]) -> W<Val> {
        if name == "len" {
            let [Expr::Ident(r, _)] = args else { return fail("`len` of something that is not a register") };
            if let Some((_, p)) = self.places.iter().rev().find(|(n, _)| n == r) {
                return Ok(Val::num(p.len as f64));
            }
            return match self.lookup(r) {
                Some(Known::Array(items, _)) => Ok(Val::num(items.len() as f64)),
                Some(Known::CReg { size, .. } | Known::Var { array: Some(size), .. }) => Ok(Val::num(*size as f64)),
                _ => fail("`len` of something that is not a register"),
            };
        }
        let vals = args.iter().map(|a| self.expr(a).map(|v| v.settled().numeric())).collect::<W<Vec<Val>>>()?;
        let mut all = Val { known: None, lin: None, prec: ATOM, ty: Ty::Float, ..Val::num(0.0) };
        for v in &vals {
            all.inputs.extend(v.inputs.iter().cloned());
            all.vars.extend(v.vars.iter().cloned());
            all.free.extend(v.free.iter().cloned());
            all.fold |= v.fold;
            all.runtime |= v.runtime;
        }
        if vals.iter().all(|v| v.known.is_some()) {
            // The compiler's own functions decide the value.
            let plain = args.iter().zip(&vals).map(|(_, v)| Expr::Num(v.known.unwrap_or(0.0))).collect();
            let v = Elab::new(crate::CompileEnv::default()).constant(&Expr::Call(name.into(), plain, Pos { line: 1, col: 1 })).map_err(|d| Stop::Fail(d.msg))?;
            all.known = Some(v);
            all.lin = Some(Lin(v, BTreeMap::new()));
        }
        let list = vals.iter().map(|v| v.text.clone()).collect::<Vec<_>>().join(", ");
        let text = match (name, vals.as_slice()) {
            ("sqrt" | "sin" | "cos" | "tan" | "exp", _) => format!("{name}({list})"),
            ("asin", _) => format!("arcsin({list})"),
            ("acos", _) => format!("arccos({list})"),
            ("atan", _) => format!("arctan({list})"),
            ("ln", _) => format!("log({list})"),
            ("floor" | "ceil" | "trunc" | "round", [v]) if v.ty == Ty::Int => return Ok(v.clone()),
            ("floor" | "ceil" | "trunc", _) => {
                all.ty = Ty::Int;
                match name {
                    "floor" => format!("int[64](floor({list}))"),
                    "ceil" => format!("int[64](ceiling({list}))"),
                    _ => format!("int[64]({list})"),
                }
            }
            ("pow", [a, b]) => {
                all.prec = 12;
                format!("{}**{}", a.at(ATOM), b.at(UNARY))
            }
            _ => {
                if all.known.is_none() {
                    return Err(self.unknown(&all, &format!("OpenQASM has no `{name}`")));
                }
                all.fold = true;
                String::new()
            }
        };
        Ok(Val { text, ..all })
    }

    /// Something needs the value of `v`, which is not known here.
    fn unknown(&self, v: &Val, why: &str) -> Stop {
        if let Some(name) = v.inputs.iter().next() {
            return Stop::Const(name.clone());
        }
        if !v.vars.is_empty() {
            return Stop::Unroll(v.vars.clone(), why.into());
        }
        Stop::Fail(format!("{why}, and its value is only known at run time"))
    }
    fn need(&self, v: &Val, why: &str) -> W<f64> {
        v.known.ok_or_else(|| self.unknown(v, why))
    }
    /// An index, a size or the end of a loop.
    fn whole(&self, e: &Expr) -> W<Val> {
        let v = self.expr(e)?.settled();
        if !v.inputs.is_empty() {
            return Err(self.unknown(&v, "a size"));
        }
        Ok(match (v.ty, v.known) {
            (Ty::Float, Some(k)) => Val { fold: true, ..v }.settled().rounded(k),
            (Ty::Float, None) => return Err(self.unknown(&v, "an index must be an integer")),
            _ => v.numeric(),
        })
    }
    /// An angle: a gate can only use the names it receives.
    fn angle(&mut self, e: &Expr) -> W<Val> {
        let v = self.value(e)?.numeric();
        if self.flat() && !v.vars.is_empty() && v.known.is_none() {
            let own = |id: &String| id.ends_with("#angle");
            if !v.vars.iter().all(own) {
                return Err(self.unknown(&v, "a gate only receives angles"));
            }
        }
        for (name, level) in &v.free {
            for f in self.frames.iter_mut().skip(*level) {
                if !f.params.contains(name) {
                    f.params.push(name.clone());
                }
            }
        }
        Ok(v)
    }

    // ------------------------------------------------------------ operands

    fn place(&self, a: &QArg) -> W<Place> {
        let Some((_, whole)) = self.places.iter().rev().find(|(n, _)| *n == a.name) else { return fail(format!("unknown register `{}`", a.name)) };
        let plus = |start: &Val, k: Val| -> Val {
            if whole.start.known == Some(0.0) {
                return k;
            }
            let lin = match (&start.lin, &k.lin) {
                (Some(a), Some(b)) => Some(a.add(b, 1.0)),
                _ => None,
            };
            let text = lin.as_ref().map_or_else(|| format!("{} + {}", start.text, k.at(9)), Lin::text);
            Val { text, prec: 9, ty: Ty::Int, known: start.known.zip(k.known).map(|(a, b)| a + b), lin, vars: start.vars.union(&k.vars).cloned().collect(), ..k }
        };
        Ok(match &a.sel {
            Sel::All => whole.clone(),
            Sel::Index(e) => {
                let i = self.whole(e)?;
                if i.known.is_some_and(|k| k < 0.0 || k >= whole.len as f64) {
                    return fail(format!("an index of `{}` out of range", a.name));
                }
                // The only element of a single qubit is itself.
                if whole.len == 1 {
                    return Ok(whole.clone());
                }
                let start = plus(&whole.start, i);
                Place { range: Some(start.text.clone()), start, len: 1, ..whole.clone() }
            }
            Sel::Range(lo, hi) => {
                let (from, to) = (self.whole(lo)?, self.whole(hi)?);
                let len = match (&from.lin, &to.lin) {
                    (Some(a), Some(b)) => b.add(a, -1.0).constant(),
                    _ => None,
                };
                let Some(len) = len else {
                    let both = Val { vars: from.vars.union(&to.vars).cloned().collect(), known: None, ..from };
                    return Err(self.unknown(&both, "the number of qubits changes in each turn"));
                };
                if len < 0.0 || len > whole.len as f64 {
                    return fail(format!("a range of `{}` out of its register", a.name));
                }
                let simple = whole.start.known == Some(0.0);
                let start = plus(&whole.start, from);
                let range = if simple {
                    format!("{}:{}", start.text, self.whole(&minus_one(hi, a.pos))?.text)
                } else {
                    format!("{}:{}", start.text, self.shifted(&start, len - 1.0)?)
                };
                Place { start, len: len as usize, range: Some(range), ..whole.clone() }
            }
        })
    }
    fn shifted(&self, v: &Val, k: f64) -> W<String> {
        if k == 0.0 {
            return Ok(v.text.clone());
        }
        match &v.lin {
            Some(l) => Ok(l.add(&Lin(k, BTreeMap::new()), 1.0).text()),
            None => Ok(format!("{} + {k}", v.at(9))),
        }
    }

    /// The `k`-th qubit of a place, with the name it has here.
    fn one(&mut self, p: &Place, k: usize) -> W<String> {
        let (mut text, mut register, mut index) = match &p.base {
            Base::Names(names) => {
                let at = self.need(&p.start, "a gate names its qubits one by one")? as usize + k;
                match names.get(at) {
                    Some(n) => (n.clone(), n.clone(), None),
                    None => return fail("a qubit out of range"),
                }
            }
            Base::Reg { text, .. } => {
                let lin = p.start.lin.as_ref().map(|l| l.add(&Lin(k as f64, BTreeMap::new()), 1.0));
                (format!("{text}[{}]", self.shifted(&p.start, k as f64)?), text.clone(), Some(lin))
            }
        };
        for f in p.level..self.frames.len() {
            if self.frames[f].kind != Kind::Compute {
                return Err(Stop::Inline("it uses a register of the program".into()));
            }
            if matches!(index, Some(None)) {
                return Err(self.unknown(&p.start, "the qubits of a gate are fixed"));
            }
            let mut found = None;
            for known in self.frames[f].formals.iter().filter(|x| x.register == register) {
                match (&known.index, &index) {
                    (Some(a), Some(Some(b))) => match a.add(b, -1.0).constant() {
                        Some(0.0) => found = Some(known.name.clone()),
                        Some(_) => {}
                        // They may be the same qubit in some turn.
                        None => {
                            let vars = a.1.keys().chain(b.1.keys()).cloned().collect();
                            return Err(Stop::Unroll(vars, "two of its qubits may be the same one".into()));
                        }
                    },
                    _ => found = Some(known.name.clone()),
                }
            }
            let name = match found {
                Some(name) => name,
                None => {
                    let clean: String = text.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' }).collect();
                    let wish = clean.split_whitespace().collect::<Vec<_>>().join("_");
                    let mut name = wish.clone();
                    let mut n = 1;
                    while self.frames[f].formals.iter().any(|x| x.name == name) || self.frames[f].params.contains(&name) || RESERVED.contains(&name.as_str()) || self.library.values().any(|x| *x == name) {
                        n += 1;
                        name = format!("{wish}_{n}");
                    }
                    self.frames[f].formals.push(Formal { register: register.clone(), index: index.clone().flatten(), actual: text.clone(), name: name.clone() });
                    name
                }
            };
            (text, register, index) = (name.clone(), name, None);
        }
        Ok(text)
    }
    fn every(&mut self, p: &Place) -> W<Vec<String>> {
        (0..p.len).map(|k| self.one(p, k)).collect()
    }
    /// The whole place in one operand (`q`, `q[0:3]`), if it can be written.
    fn compact(&self, p: &Place) -> Option<String> {
        match &p.base {
            Base::Reg { text, .. } if p.level == self.frames.len() && p.len > 1 => Some(match &p.range {
                None => text.clone(),
                Some(r) => format!("{text}[{r}]"),
            }),
            _ => None,
        }
    }

    // ------------------------------------------------------------ statements

    fn program(&mut self, ast: &[Stmt]) -> W<()> {
        for (k, s) in ast.iter().enumerate() {
            let start = self.out.len();
            self.frozen.set(false);
            let tied = self.follow(s);
            if tied {
                self.lead(s.pos);
            }
            let from = self.out.len();
            self.stmt(s)?;
            // (a constant has its formula)
            if tied && self.frozen.get() && !matches!(s.kind, StmtKind::Let { .. } | StmtKind::Param { .. }) {
                let text = piece(self.source, s.pos, ast.get(k + 1).map(|s| s.pos));
                let head = [Line { indent: 0, text: "// @qr2 source \"\"\"".into(), src: s.pos.line }];
                let body = text.lines().enumerate().map(|(k, l)| Line { indent: 0, text: format!("// {l}").trim_end().to_string(), src: s.pos.line + k as u32 });
                let tail = [Line { indent: 0, text: "// \"\"\"".into(), src: s.pos.line }];
                self.out.splice(from..from, head.into_iter().chain(body).chain(tail).collect::<Vec<_>>());
                self.plain("// @qr2 end", s.pos.line);
            }
            // The gates it needed go before it.
            if !self.hoisted.is_empty() {
                let mut gates = std::mem::take(&mut self.hoisted);
                if start > 0 && self.out[start - 1].text.is_empty() {
                    gates.remove(0);
                }
                if self.out.get(start).is_none_or(|l| !l.text.is_empty()) {
                    gates.push(Line { indent: 0, text: String::new(), src: 0 });
                }
                self.out.splice(start..start, gates);
            }
            if self.out.len() > MAX_LINES {
                return fail("the text would be too long");
            }
        }
        // What is left at the end of the file.
        self.lead(Pos { line: u32::MAX, col: 0 });
        Ok(())
    }

    /// Does the statement depend on a parameter that is fixed? What it declares does too.
    fn follow(&mut self, s: &Stmt) -> bool {
        let tied = crate::to_qr2::uses(s, &|n| self.fixed.contains(n));
        if tied {
            if let StmtKind::QReg { name, .. } | StmtKind::CReg { name, .. } | StmtKind::Let { name, .. } | StmtKind::LetArray { name, .. } | StmtKind::Int { name, .. } | StmtKind::Def { name, .. } = &s.kind {
                self.fixed.insert(name.clone());
            }
        }
        tied
    }

    fn finish(self) -> Written {
        let mut readable = Readable::default();
        let mut put = |text: &str, src: u32| {
            readable.text += text;
            readable.text.push('\n');
            readable.lines.push(src);
        };
        put("OPENQASM 3.0;", 0);
        put("include \"stdgates.inc\";", 0);
        if self.learned.library {
            put(&format!("include \"qr2.inc\";  {LIBRARY_NOTE}"), 0);
        }
        put("", 0);
        let anc = self.anc.as_ref().map(|(name, size)| (format!("qubit[?] {name};"), format!("qubit[{size}] {name};")));
        let last = self.out.iter().rposition(|l| !l.text.is_empty()).map_or(0, |k| k + 1);
        for l in self.out[..last].iter().skip_while(|l| l.text.is_empty()) {
            // Its size is known now that every multiplication has been written.
            let text = match &anc {
                Some((unknown, known)) => l.text.replace(unknown.as_str(), known),
                None => l.text.clone(),
            };
            put(&if text.is_empty() { text } else { format!("{}{text}", "  ".repeat(l.indent)) }, l.src);
        }
        readable.text = align_notes(&readable.text);
        let mut registers = self.renamed;
        registers.extend(self.anc.map(|(name, _)| ("anc".to_string(), name)));
        Written { readable, registers }
    }

    fn block(&mut self, outside: Pos, body: &[Stmt]) -> W<()> {
        let (names, places) = (self.names.len(), self.places.len());
        self.declared.push(HashSet::new());
        self.sequence(body)?;
        self.declared.pop();
        self.names.truncate(names);
        self.places.truncate(places);
        if !self.inv {
            self.tail(outside, body);
        }
        Ok(())
    }
    /// A block between braces.
    fn braces(&mut self, outside: Pos, body: &[Stmt]) -> W<()> {
        self.indent += 1;
        self.block(outside, body)?;
        self.indent -= 1;
        Ok(())
    }
    fn sequence(&mut self, body: &[Stmt]) -> W<()> {
        if !self.inv {
            return body.iter().try_for_each(|s| self.stmt(s));
        }
        // The inverse of `A; B` is the inverse of B and then that of A.
        let constant = |s: &&Stmt| matches!(s.kind, StmtKind::Let { .. });
        body.iter().filter(constant).try_for_each(|s| self.stmt(s))?;
        body.iter().rev().filter(|s| !constant(s)).try_for_each(|s| self.stmt(s))
    }

    fn stmt(&mut self, s: &Stmt) -> W<()> {
        let pos = s.pos;
        self.lead(pos);
        match &s.kind {
            StmtKind::QReg { name, size } => {
                let v = self.whole(size)?;
                let n = self.need(&v, "a size")? as u32;
                let text = self.declare(name);
                self.line(format!("qubit[{}] {text};", v.text), pos.line);
                self.renamed.push((name.clone(), text.clone()));
                self.places.push((name.clone(), Place { base: Base::Reg { text }, level: 0, start: Val::num(0.0), len: n as usize, range: None }));
            }
            StmtKind::CReg { name, size } => {
                let v = self.whole(size)?;
                let n = self.need(&v, "a size")? as u32;
                let text = self.declare(name);
                self.line(format!("bit[{}] {text};", v.text), pos.line);
                self.names.push((name.clone(), Known::CReg { text, size: n }));
            }
            StmtKind::Let { name, value } => self.constant(name, value, pos)?,
            StmtKind::Param { name, value } => self.param(name, value, pos)?,
            StmtKind::LetArray { name, items } => {
                let vals = items.iter().map(|e| self.value(e).map(Val::numeric)).collect::<W<Vec<Val>>>()?;
                let whole = vals.iter().all(|v| v.ty == Ty::Int);
                let text = self.declare(name);
                let list = vals.iter().map(|v| v.text.clone()).collect::<Vec<_>>().join(", ");
                self.line(format!("array[{}[64], {}] {text} = {{{list}}};", if whole { "int" } else { "float" }, vals.len()), pos.line);
                let level = self.frames.len();
                let vals = vals.into_iter().map(|v| Val { free: if v.free.is_empty() { vec![] } else { vec![(text.clone(), level)] }, ..v }).collect();
                self.names.push((name.clone(), Known::Array(vals, text)));
            }
            StmtKind::Ui { name, source, .. } => match source {
                UiSource::File(file) => self.line(format!("// @qr2 ui {name} \"{file}\""), pos.line),
                UiSource::Inline(html) => {
                    self.plain(format!("// @qr2 ui {name} \"\"\""), pos.line);
                    let html = html.strip_prefix('\n').unwrap_or(html);
                    let html = html.strip_suffix('\n').unwrap_or(html);
                    for (k, l) in html.split('\n').enumerate() {
                        self.plain(format!("// {}", l.trim_end_matches('\r')).trim_end().to_string(), pos.line + 1 + k as u32);
                    }
                    self.plain("// \"\"\"", pos.line);
                }
            },
            StmtKind::Breakpoint(msg) => {
                if self.silent {
                    return Ok(());
                }
                if self.flat() {
                    return Err(Stop::Inline("it has a breakpoint".into()));
                }
                let escaped = msg.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
                self.plain(format!("// @qr2 breakpoint \"{escaped}\""), pos.line);
            }
            StmtKind::For { var, lo, hi, body } => self.for_loop(var, lo, hi, body, pos)?,
            StmtKind::If { cond, body, otherwise } => self.condition(cond, body, otherwise.as_deref(), pos)?,
            StmtKind::While { cond, body } => {
                let v = self.value(cond)?;
                if !v.runtime {
                    // Known when compiling: it can only be a loop that never starts.
                    return Ok(());
                }
                if self.flat() {
                    return Err(Stop::Inline("it decides while it runs".into()));
                }
                self.line(format!("while ({}) {{", v.text), pos.line);
                self.braces(pos, body)?;
                self.plain("}", pos.line);
            }
            StmtKind::Switch { value, cases, default } => self.switch(value, cases, default.as_deref(), pos)?,
            StmtKind::Int { name, size, init } => {
                if !self.frames.is_empty() {
                    return Err(Stop::Inline("it has variables of its own".into()));
                }
                let init = init.as_ref().map(|e| self.value(e).map(|v| v.numeric().text)).transpose()?;
                let text = self.declare(name);
                let array = match size {
                    None => {
                        self.line(format!("int[64] {text} = {};", init.unwrap_or("0".into())), pos.line);
                        None
                    }
                    Some(e) => {
                        let v = self.whole(e)?;
                        let n = self.need(&v, "a size")? as u32;
                        let zeros = vec!["0"; n as usize].join(", ");
                        self.line(format!("array[int[64], {}] {text} = {{{zeros}}};", v.text), pos.line);
                        Some(n)
                    }
                };
                self.names.push((name.clone(), Known::Var { text, array }));
            }
            StmtKind::Assign { name, index, value } => {
                if !self.frames.is_empty() {
                    return Err(Stop::Inline("it changes a variable of the program".into()));
                }
                let index = index.as_ref().map(|e| self.whole(e)).transpose()?;
                let v = self.value(value)?;
                let (text, bits) = match self.lookup(name) {
                    Some(Known::Var { text, .. }) => (text.clone(), false),
                    Some(Known::CReg { text, .. }) => (text.clone(), true),
                    _ => return fail(format!("`{name}` cannot be assigned")),
                };
                let v = if bits && matches!(v.ty, Ty::Bits(_) | Ty::Bit) { v } else { v.numeric() };
                let place = index.map_or(text.clone(), |i| format!("{text}[{}]", i.text));
                self.line(format!("{place} = {};", v.text), pos.line);
            }
            StmtKind::Def { name, params, qargs, body } => {
                self.defs.insert(name.clone(), Def { params: params.clone(), qargs: qargs.clone(), body: body.clone(), pos });
                self.define(name)?;
            }
            StmtKind::Ctrl { controls, body } => {
                let mut added = Vec::new();
                for c in controls {
                    let p = self.place(c)?;
                    added.extend(self.every(&p)?);
                }
                let before = self.ctrls.len();
                self.ctrls.extend(added);
                self.scoped(pos, body)?;
                self.ctrls.truncate(before);
            }
            StmtKind::Inv { body } => {
                self.inv = !self.inv;
                self.scoped(pos, body)?;
                self.inv = !self.inv;
            }
            StmtKind::Compute { compute, action } => self.compute(compute, action, pos)?,
            StmtKind::Measure { q, c, reset } => {
                if !self.frames.is_empty() {
                    return Err(Stop::Inline("it measures".into()));
                }
                let Some(Known::CReg { text, size }) = self.lookup(&c.name).cloned() else { return fail(format!("unknown register `{}`", c.name)) };
                let bits = Place { base: Base::Reg { text }, level: 0, start: Val::num(0.0), len: size as usize, range: None };
                let from = self.place(q)?;
                self.places.push((c.name.clone(), bits));
                let to = self.place(c);
                self.places.pop();
                let to = to?;
                if from.len == 0 {
                    return Ok(());
                }
                let (from, to) = match (self.compact(&from), self.compact(&to)) {
                    (Some(a), Some(b)) => (a, b),
                    _ => (self.one(&from, 0)?, self.one(&to, 0)?),
                };
                self.line(format!("{to} = measure {from};"), pos.line);
                if *reset {
                    self.plain(format!("reset {from};"), pos.line);
                }
            }
            StmtKind::Gate { name, params, args } => self.gate(name, params, args, pos)?,
            StmtKind::Power { .. } => return fail("a power of a block"),
        }
        Ok(())
    }

    /// The body of a `ctrl` or an `inv`: its statements, without braces.
    fn scoped(&mut self, pos: Pos, body: &[Stmt]) -> W<()> {
        self.names_kept(|w| w.sequence(body))?;
        if !self.inv {
            self.tail(pos, body);
        }
        Ok(())
    }
    /// What is declared inside is not seen outside, but shares its block.
    fn names_kept(&mut self, f: impl FnOnce(&mut Self) -> W<()>) -> W<()> {
        let (names, places) = (self.names.len(), self.places.len());
        f(self)?;
        self.names.truncate(names);
        self.places.truncate(places);
        Ok(())
    }

    fn constant(&mut self, name: &str, value: &Expr, pos: Pos) -> W<()> {
        let mut v = self.expr(value)?;
        // `floor(log2(N)) + 1` is written as its value, not as `floor(4.39…) + 1`.
        v.fold |= v.known.is_some() && self.folds(value);
        // In an unrolled loop or in a gate there is nothing to declare.
        let turn = v.known.is_some() && v.fold && !self.folds(value);
        if self.flat() || turn {
            self.names.push((name.to_string(), Known::Const(Val { fold: v.fold || turn, ..v })));
            return Ok(());
        }
        let mut note = if v.fold { format!("  // {}", show(value)) } else { String::new() };
        let folded = v.fold;
        let v = v.settled();
        if mentions(value, &|n| self.tied.contains(n)) {
            self.tied.insert(name.into());
            // So that the value follows the parameter when the program is opened here again.
            if let Some(formula) = Some(value).filter(|_| folded).and_then(|e| self.in_text(e)) {
                self.plain(format!("// @qr2 formula {} <- {}", v.text, show(&formula)), pos.line);
                note.clear();
            }
        }
        let kind = match v.ty {
            Ty::Int if self.masks.contains(name) && v.known.is_some_and(|k| k >= 0.0) => "uint[64]",
            Ty::Int => "int[64]",
            Ty::Bool => "bool",
            _ => "float[64]",
        };
        let text = self.declare(name);
        let fixed = v.known.is_some();
        self.line(format!("{}{kind} {text} = {};{note}", if fixed { "const " } else { "" }, v.text), pos.line);
        let free = if fixed { vec![] } else { vec![(text.clone(), self.frames.len())] };
        self.names.push((name.to_string(), Known::Const(Val { text, prec: ATOM, free, fold: false, ..v })));
        Ok(())
    }
    /// The expression with the names that its constants have in the text.
    fn in_text(&self, e: &Expr) -> Option<Expr> {
        let go = |e: &Expr| self.in_text(e).map(Box::new);
        Some(match e {
            Expr::Num(_) => e.clone(),
            Expr::Ident(n, p) => match self.lookup(n) {
                Some(Known::Const(v)) if v.text.starts_with(|c: char| c.is_alphabetic() || c == '_') && v.prec == ATOM && !v.text.contains(['(', '[']) => Expr::Ident(v.text.clone(), *p),
                None => e.clone(),
                _ => return None,
            },
            Expr::Index(..) => return None,
            Expr::Neg(a) => Expr::Neg(go(a)?),
            Expr::Not(a) => Expr::Not(go(a)?),
            Expr::Bin(a, op, b, p) => Expr::Bin(go(a)?, op, go(b)?, *p),
            Expr::Call(n, args, p) => Expr::Call(n.clone(), args.iter().map(|a| self.in_text(a)).collect::<Option<_>>()?, *p),
        })
    }
    /// Does the expression use a function that OpenQASM lacks?
    fn folds(&self, e: &Expr) -> bool {
        match e {
            Expr::Num(_) | Expr::Ident(..) => false,
            Expr::Neg(a) | Expr::Not(a) | Expr::Index(_, a, _) => self.folds(a),
            Expr::Bin(a, _, b, _) => self.folds(a) || self.folds(b),
            Expr::Call(n, args, _) => matches!(n.as_str(), "round" | "log2" | "min" | "max" | "gcd" | "pow_mod" | "mod_inv") || args.iter().any(|a| self.folds(a)),
        }
    }

    fn param(&mut self, name: &str, value: &Expr, pos: Pos) -> W<()> {
        let default = self.value(value)?;
        let v = match self.env.iter().find(|(n, _)| n == name) {
            Some((_, v)) => *v,
            None => match default.known {
                Some(v) => v,
                None => return Err(self.unknown(&default, "a default value")),
            },
        };
        let text = self.declare(name);
        if self.learned.consts.contains(name) {
            let val = Val::num(v);
            let kind = match val.ty {
                Ty::Int if self.masks.contains(name) && v >= 0.0 => "uint[64]",
                Ty::Int => "int[64]",
                _ => "float[64]",
            };
            if self.explained.insert("const") {
                self.plain(PARAM_NOTE, pos.line);
            }
            self.tied.insert(name.into());
            self.renamed.push((format!("param {name}"), text.clone()));
            self.plain(format!("// @qr2 param {text}"), pos.line);
            self.line(format!("const {kind} {text} = {};", val.text), pos.line);
            self.names.push((name.to_string(), Known::Const(Val { text, prec: ATOM, ..val })));
        } else {
            self.plain(format!("// @qr2 default {text} {v}"), pos.line);
            // One whose remainder is taken, or whose bits are read, is a whole number.
            let whole = v.fract() == 0.0 && (self.wholes.contains(name) || self.masks.contains(name));
            self.line(format!("input {}[64] {text};", if whole { "int" } else { "float" }), pos.line);
            let val = Val { text: text.clone(), prec: ATOM, ty: if whole { Ty::Int } else { Ty::Float }, known: None, lin: None, inputs: [name.to_string()].into(), free: vec![(text, 0)], ..Val::num(0.0) };
            self.names.push((name.to_string(), Known::Const(val)));
        }
        Ok(())
    }

    fn for_loop(&mut self, var: &str, lo: &Expr, hi: &Expr, body: &[Stmt], pos: Pos) -> W<()> {
        let (from, to) = (self.whole(lo)?, self.whole(hi)?);
        let place = (pos.line, pos.col);
        if !self.flat() && !self.learned.unroll.contains_key(&place) {
            let mark = self.mark();
            match self.whole_loop(var, &from, lo, hi, body, pos) {
                Err(Stop::Unroll(vars, why)) if vars.contains(&format!("{var}#{}", place_id(pos))) => {
                    self.rewind(mark);
                    self.learned.unroll.insert(place, why);
                }
                other => return other,
            }
        }
        let why = self.learned.unroll.get(&place).cloned().unwrap_or_default();
        self.frozen.set(true);
        let (a, b) = (self.need(&from, "the turns of a loop")? as i64, self.need(&to, "the turns of a loop")? as i64);
        if !self.flat() {
            self.line(format!("// for {var} in {}..{}: one turn after another, because {why}", show(lo), show(hi)), pos.line);
        }
        let turns: Box<dyn Iterator<Item = i64>> = if self.inv { Box::new((a..b).rev()) } else { Box::new(a..b) };
        for i in turns {
            let v = Val { fold: true, ..Val::num(i as f64) };
            let (names, places) = (self.names.len(), self.places.len());
            self.names.push((var.to_string(), Known::Const(v)));
            self.sequence(body)?;
            self.names.truncate(names);
            self.places.truncate(places);
            if self.out.len() > MAX_LINES {
                return fail("the text would be too long");
            }
        }
        if !self.inv {
            self.tail(pos, body);
        }
        Ok(())
    }
    fn whole_loop(&mut self, var: &str, from: &Val, lo: &Expr, hi: &Expr, body: &[Stmt], pos: Pos) -> W<()> {
        let end = self.whole(hi)?;
        let last = match end.known {
            Some(k) if end.literal() => Val::num(k - 1.0),
            _ => self.whole(&minus_one(hi, pos))?,
        };
        self.declared.push(HashSet::new());
        let text = self.declare(var);
        let id = format!("{var}#{}", place_id(pos));
        let shown = format!("{text}#{}", place_id(pos));
        let range = if self.inv { format!("{}:-1:{}", last.text, from.text) } else { format!("{}:{}", from.text, last.text) };
        let _ = lo;
        self.line(format!("for int {text} in [{range}] {{"), pos.line);
        let val = Val {
            text: text.clone(), prec: ATOM, ty: Ty::Int, known: None, lin: Some(Lin(0.0, [(shown, 1.0)].into())),
            vars: [id].into(), free: vec![(text, self.frames.len())], ..Val::num(0.0)
        };
        self.names.push((var.to_string(), Known::Const(val)));
        self.braces(pos, body)?;
        self.names.pop();
        self.declared.pop();
        self.plain("}", pos.line);
        Ok(())
    }

    fn condition(&mut self, cond: &Expr, body: &[Stmt], otherwise: Option<&[Stmt]>, pos: Pos) -> W<()> {
        let v = self.value(cond)?;
        let decided = match v.known {
            Some(k) if self.flat() || v.literal() => Some(k != 0.0),
            _ => None,
        };
        // Only the chosen branch exists.
        if let Some(yes) = decided {
            return match if yes { Some(body) } else { otherwise } {
                Some(branch) => self.scoped(pos, branch),
                None => Ok(()),
            };
        }
        if self.flat() {
            return Err(if v.runtime { Stop::Inline("it decides while it runs".into()) } else { self.unknown(&v, "a gate cannot decide") });
        }
        if v.runtime && self.frames.iter().any(|f| f.kind == Kind::Sub) {
            return Err(Stop::Inline("it reads the measured bits of the program".into()));
        }
        let mark = self.mark();
        self.line(format!("if ({}) {{", v.text), pos.line);
        let whole = (|| {
            self.braces(pos, body)?;
            if let Some(otherwise) = otherwise {
                self.plain("} else {", otherwise.first().map_or(pos.line, |s| s.pos.line));
                self.braces(pos, otherwise)?;
            }
            self.plain("}", pos.line);
            Ok(())
        })();
        match (whole, v.known) {
            // The branch that does not run may not even make sense.
            (Err(Stop::Fail(_)), Some(k)) => {
                self.rewind(mark);
                self.plain(format!("// if ({}): it is {} here", show(cond), k != 0.0), pos.line);
                match if k != 0.0 { Some(body) } else { otherwise } {
                    Some(branch) => self.scoped(pos, branch),
                    None => Ok(()),
                }
            }
            (other, _) => other,
        }
    }

    fn switch(&mut self, value: &Expr, cases: &[(Vec<Expr>, Vec<Stmt>)], default: Option<&[Stmt]>, pos: Pos) -> W<()> {
        let v = self.value(value)?.numeric();
        if self.flat() {
            if v.runtime {
                return Err(Stop::Inline("it decides while it runs".into()));
            }
            let k = self.need(&v, "a gate cannot decide")?;
            for (values, body) in cases {
                for e in values {
                    let e = self.value(e)?;
                    if (self.need(&e, "a case")? - k).abs() < 1e-12 {
                        return self.scoped(pos, body);
                    }
                }
            }
            return default.map_or(Ok(()), |d| self.scoped(pos, d));
        }
        self.line(format!("switch ({}) {{", v.text), pos.line);
        self.indent += 1;
        for (values, body) in cases {
            let list = values.iter().map(|e| self.whole(e).map(|v| v.text)).collect::<W<Vec<_>>>()?.join(", ");
            let at = body.first().map_or(pos.line, |s| s.pos.line);
            self.plain(format!("case {list} {{"), at);
            self.braces(pos, body)?;
            self.plain("}", at);
        }
        if let Some(body) = default {
            let at = body.first().map_or(pos.line, |s| s.pos.line);
            self.plain("default {", at);
            self.braces(pos, body)?;
            self.plain("}", at);
        }
        self.indent -= 1;
        self.plain("}", pos.line);
        Ok(())
    }

    // ------------------------------------------------------------ gates

    fn mods(&self, inv: bool) -> String {
        let ctrl = match self.ctrls.len() {
            0 => String::new(),
            1 => "ctrl @ ".into(),
            k => format!("ctrl({k}) @ "),
        };
        format!("{ctrl}{}", if inv { "inv @ " } else { "" })
    }
    /// `[modifiers] name operands;`, with the controls first.
    fn call(&mut self, name: &str, inv: bool, operands: &[String], src: u32) {
        let mut all = self.ctrls.clone();
        all.extend(operands.iter().cloned());
        self.line(format!("{}{name} {};", self.mods(inv), all.join(", ")), src);
    }

    fn gate(&mut self, name: &str, params: &[Expr], args: &[QArg], pos: Pos) -> W<()> {
        if let Some(def) = self.defs.get(name).cloned() {
            return self.call_def(name, &def, params, args, pos);
        }
        let places = args.iter().map(|a| self.place(a)).collect::<W<Vec<_>>>()?;
        if matches!(name, "mod_mul" | "qft" | "iqft" | "aqft") {
            self.frozen.set(true);
        }
        if name == "mod_mul" {
            return self.mod_mul(params, &places, pos);
        }
        if matches!(name, "qft" | "iqft" | "aqft") {
            let cutoff = match params.first() {
                Some(e) => {
                    let v = self.whole(e)?;
                    Some(self.need(&v, "the circuit changes in each turn")?.max(1.0) as u32)
                }
                None => None,
            };
            let mut qubits = Vec::new();
            for p in &places {
                qubits.extend(self.every(p)?);
            }
            if qubits.is_empty() {
                return Ok(());
            }
            let gate = self.fourier(qubits.len() as u32, cutoff, pos)?;
            self.call(&gate, (name == "iqft") != self.inv, &qubits, pos.line);
            return Ok(());
        }
        let angles = params.iter().map(|e| self.angle(e)).collect::<W<Vec<_>>>()?;
        let list = angles.iter().map(|v| v.text.clone()).collect::<Vec<_>>().join(", ");
        // The inverse of a gate that has a name is written with it.
        let (text, own_inverse) = match (name, self.inv) {
            ("cnot" | "cx", _) => ("cx".to_string(), true),
            ("toffoli" | "ccx", _) => ("ccx".to_string(), true),
            ("id" | "h" | "x" | "y" | "z" | "cy" | "cz" | "swap", _) => (name.to_string(), true),
            ("s", true) | ("sdg", false) => ("sdg".to_string(), true),
            ("s", false) | ("sdg", true) => ("s".to_string(), true),
            ("t", true) | ("tdg", false) => ("tdg".to_string(), true),
            ("t", false) | ("tdg", true) => ("t".to_string(), true),
            ("sx", inv) => (if inv { "inv @ sx" } else { "sx" }.to_string(), true),
            // `sxdg` is not in stdgates.inc.
            ("sxdg", inv) => (if inv { "sx" } else { "inv @ sx" }.to_string(), true),
            ("rx" | "ry" | "rz", _) => (format!("{name}({list})"), false),
            ("p" | "phase", _) => (format!("p({list})"), false),
            ("cp" | "cphase", _) => (format!("cp({list})"), false),
            ("gphase", _) => (format!("gphase({list})"), false),
            ("u", _) => (format!("U({list})"), false),
            _ => return fail(format!("the gate `{name}`")),
        };
        let inv = self.inv && !own_inverse;
        if name == "gphase" {
            // It has no operand: its qubit only says how many times it is applied.
            for _ in 0..places.iter().map(|p| p.len).sum() {
                let ctrls = self.ctrls.join(", ");
                let text = format!("{}{text}{}{ctrls};", self.mods(inv), if ctrls.is_empty() { "" } else { " " });
                self.line(text, pos.line);
            }
            return Ok(());
        }
        let one_qubit = !matches!(name, "cnot" | "cx" | "cy" | "cz" | "cp" | "cphase" | "swap" | "ccx" | "toffoli");
        let groups: Vec<Vec<Place>> = if one_qubit { places.into_iter().map(|p| vec![p]).collect() } else { vec![places] };
        for group in groups {
            let turns = group.iter().map(|p| p.len).max().unwrap_or(0);
            if group.iter().any(|p| p.len == 0) {
                continue;
            }
            let mut compact = Vec::new();
            for p in &group {
                match self.compact(p) {
                    Some(text) => compact.push(text),
                    None if p.len == 1 => compact.push(self.one(p, 0)?),
                    None => break,
                }
            }
            if compact.len() == group.len() {
                self.call(&text, inv, &compact, pos.line);
                continue;
            }
            for k in 0..turns {
                let qubits = group.iter().map(|p| self.one(p, if p.len == 1 { 0 } else { k })).collect::<W<Vec<_>>>()?;
                self.call(&text, inv, &qubits, pos.line);
            }
        }
        Ok(())
    }

    /// Adds a gate before the current statement, unless there is an equal one.
    fn give(&mut self, wish: &str, params: &[String], qubits: &[String], body: Vec<Line>, note: Vec<String>, src: u32) -> String {
        let list = if params.is_empty() { String::new() } else { format!("({})", params.join(", ")) };
        let head = format!("{list} {} {{", qubits.join(", "));
        let key = format!("{head}\n{}", body.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n"));
        if let Some(name) = self.library.get(&key) {
            return name.clone();
        }
        let name = self.fresh(wish);
        self.library.insert(key, name.clone());
        self.hoisted.push(Line { indent: 0, text: String::new(), src: 0 });
        self.hoisted.extend(note.into_iter().map(|text| Line { indent: 0, text, src }));
        self.hoisted.push(Line { indent: 0, text: format!("gate {name}{head}"), src });
        self.hoisted.extend(body);
        self.hoisted.push(Line { indent: 0, text: "}".into(), src });
        name
    }

    /// The gate of `qr2.inc` with this name, if it has it.
    fn included(&mut self, name: String) -> W<Option<String>> {
        if !library_names().contains(name.as_str()) {
            return Ok(None);
        }
        if !self.learned.library {
            // Its names cannot be used for anything else: from the beginning again.
            self.learned.library = true;
            return Err(Stop::Again);
        }
        Ok(Some(name))
    }

    fn fourier(&mut self, n: u32, cutoff: Option<u32>, pos: Pos) -> W<String> {
        let qubits: Vec<String> = (0..n).map(|k| format!("q{k}")).collect();
        if cutoff.is_none() {
            if let Some(name) = self.included(format!("qft_{n}"))? {
                return Ok(name);
            }
        }
        let kind = OpKind::Qft { qubits: (0..n).collect(), inverse: false, cutoff, controls: vec![] };
        let body = circuit(kind, n, &qubits, pos.line)?;
        let (wish, note) = match cutoff {
            None => (format!("qft_{n}"), format!("// The quantum Fourier transform of {n} qubit{}, the least significant one first.", if n == 1 { "" } else { "s" })),
            Some(c) => (format!("aqft_{c}_{n}"), format!("// The Fourier transform of {n} qubits without its rotations below pi/2^{c}.")),
        };
        Ok(self.give(&wish, &[], &qubits, body, vec![note], pos.line))
    }

    fn mod_mul(&mut self, params: &[Expr], places: &[Place], pos: Pos) -> W<()> {
        let [a, n] = params else { return fail("`mod_mul` without its two numbers") };
        let (a, n) = (self.whole(a)?, self.whole(n)?);
        let why = "each multiplier is another circuit";
        let (mut a, n) = (self.need(&a, why)? as u64, self.need(&n, why)? as u64);
        a %= n;
        if self.inv {
            a = crate::math::mod_inv(a, n).ok_or_else(|| Stop::Fail("a multiplication without an inverse".into()))?;
        }
        if a == 1 {
            let when = if self.ctrls.is_empty() { String::new() } else { format!("{}: ", self.ctrls.join(", ")) };
            self.line(format!("// {when}multiplying by 1 changes nothing"), pos.line);
            return Ok(());
        }
        let mut targets = Vec::new();
        for p in places {
            targets.extend(self.every(p)?);
        }
        let (bits, controls) = (targets.len() as u32, self.ctrls.len() as u32);
        let helpers = bits + 2;
        if self.anc.is_none() {
            let name = self.fresh("anc");
            self.hoisted.push(Line { indent: 0, text: String::new(), src: 0 });
            self.hoisted.push(Line { indent: 0, text: "// Working qubits of the multiplications: they start and end in |0>.".into(), src: pos.line });
            self.hoisted.push(Line { indent: 0, text: format!("qubit[?] {name};"), src: pos.line });
            self.anc = Some((name, 0));
        }
        let (anc, size) = self.anc.as_mut().expect("just declared");
        *size = (*size).max(helpers);
        let anc = Place { base: Base::Reg { text: anc.clone() }, level: 0, start: Val::num(0.0), len: helpers as usize, range: None };
        let gate = self.multiplier(a, n, bits as usize, controls as usize, pos)?;
        let mut all = self.ctrls.clone();
        all.extend(targets);
        all.extend(self.every(&anc)?);
        self.line(format!("{gate} {};", all.join(", ")), pos.line);
        Ok(())
    }

    /// Beauregard's modular multiplication, out of adders with a name (see
    /// `mod_mul_gates` in [`crate::lower`], which gives the same circuit).
    fn multiplier(&mut self, a: u64, n: u64, bits: usize, controls: usize, pos: Pos) -> W<String> {
        use crate::math::{mod_inv, mul_mod, pow_mod};
        let src = pos.line;
        let m = bits + 1;
        if bits == 4 {
            if let Some(name) = self.included(format!("{}mod_mul_{a}_{n}", "c".repeat(controls)))? {
                return Ok(name);
            }
        }
        let lines = |text: Vec<String>| text.into_iter().map(|text| Line { indent: 1, text, src }).collect::<Vec<_>>();
        let names = |x: &str, k: usize| (0..k).map(|k| format!("{x}{k}")).collect::<Vec<_>>();
        let b = names("b", m);
        let all_b = b.join(", ");

        // The Fourier transform without its final swaps, which the adder does not need.
        let fourier = self.included(format!("fourier_{m}"))?;
        let mut body = Vec::new();
        for i in (0..m).rev() {
            body.push(format!("h b{i};"));
            body.extend((0..i).rev().map(|j| format!("cp(pi/{}) b{j}, b{i};", 1u64 << (i - j))));
        }
        let note = format!("// To the Fourier space of {m} qubits, where adding is only a matter of phases.");
        let fourier = fourier.unwrap_or_else(|| self.give(&format!("fourier_{m}"), &[], &b, lines(body), vec![note], src));
        let add = self.included(format!("add_{m}"))?;

        let body = (0..m).map(|j| if j == 0 { format!("p(v) b{};", m - 1) } else { format!("p({}*v) b{};", 1u64 << j, m - 1 - j) }).collect();
        let note = format!("// b -> b + x in Fourier space, with v = 2*pi*x/{}.", 1u64 << m);
        let add = add.unwrap_or_else(|| self.give(&format!("add_{m}"), &["v".into()], &b, lines(body), vec![note], src));

        // One control more: the bit of the number being multiplied.
        let c = names("c", controls + 1);
        let ctrl = if c.len() == 1 { "ctrl @".to_string() } else { format!("ctrl({}) @", c.len()) };
        let cs = c.join(", ");
        let top = format!("b{bits}");
        let mut qubits = c.clone();
        qubits.extend(b.iter().cloned());
        qubits.push("flag".into());
        let body = vec![
            format!("{ctrl} {add}(v) {cs}, {all_b};"),
            format!("{add}(-n) {all_b};"),
            format!("inv @ {fourier} {all_b};"),
            format!("cx {top}, flag;  // below zero?"),
            format!("{fourier} {all_b};"),
            format!("ctrl @ {add}(n) flag, {all_b};  // then n is added back"),
            format!("{ctrl} {add}(-v) {cs}, {all_b};"),
            format!("inv @ {fourier} {all_b};"),
            format!("x {top};"),
            format!("cx {top}, flag;  // flag is |0> again"),
            format!("x {top};"),
            format!("{fourier} {all_b};"),
            format!("{ctrl} {add}(v) {cs}, {all_b};"),
        ];
        let note = format!("// b -> b + v mod n, when its controls are 1; v and n are angles, as in {add}.");
        let wish = format!("{}add_mod_{m}", "c".repeat(c.len()));
        let add_mod = self.included(wish.clone())?;
        let add_mod = add_mod.unwrap_or_else(|| self.give(&wish, &["v".into(), "n".into()], &qubits, lines(body), vec![note], src));

        let c = if controls == 1 { vec!["c".to_string()] } else { names("c", controls) };
        let w = names("w", bits);
        let inverse = mod_inv(a, n).ok_or_else(|| Stop::Fail("a multiplication without an inverse".into()))?;
        let turn = |i: usize, a: u64| {
            let value = mul_mod(a, pow_mod(2, i as u64, n), n);
            let size = 1u64 << m;
            let controls: Vec<String> = c.iter().cloned().chain([w[i].clone()]).collect();
            format!("{add_mod}(2*pi*{value}/{size}, 2*pi*{n}/{size}) {}, {all_b}, flag;", controls.join(", "))
        };
        let mut body = vec![format!("{fourier} {all_b};")];
        body.extend((0..bits).map(|i| turn(i, a)));
        body.push(format!("inv @ {fourier} {all_b};"));
        body.extend((0..bits).map(|i| match controls {
            0 => format!("swap w{i}, b{i};"),
            1 => format!("ctrl @ swap c, w{i}, b{i};"),
            k => format!("ctrl({k}) @ swap {}, w{i}, b{i};", c.join(", ")),
        }));
        body.push(format!("{fourier} {all_b};"));
        body.extend((0..bits).rev().map(|i| format!("inv @ {}", turn(i, inverse))));
        body.push(format!("inv @ {fourier} {all_b};"));
        let when = match controls { 0 => "", 1 => ", when c is 1", _ => ", when its controls are 1" };
        let note = vec![format!("// w -> {a}*w mod {n}{when}: b becomes {a}*w, they are swapped, and the old w is"), format!("// taken away from b with the inverse of {a}, which is {inverse}.")];
        let mut qubits = c.clone();
        qubits.extend(w.iter().cloned());
        qubits.extend(b.iter().cloned());
        qubits.push("flag".into());
        Ok(self.give(&format!("{}mod_mul_{a}_{n}", "c".repeat(controls)), &[], &qubits, lines(body), note, src))
    }

    fn compute(&mut self, compute: &[Stmt], action: &[Stmt], pos: Pos) -> W<()> {
        self.frozen.set(true);
        let (ctrls, inv) = (std::mem::take(&mut self.ctrls), std::mem::take(&mut self.inv));
        let mark = self.mark();
        // First as a gate: `U`, the action, and `inv @ U`.
        let out = std::mem::take(&mut self.out);
        let indent = std::mem::replace(&mut self.indent, 1);
        self.frames.push(Frame { kind: Kind::Compute, formals: vec![], params: vec![] });
        let result = self.scoped(pos, compute);
        self.indent = indent;
        let body = std::mem::replace(&mut self.out, out);
        let gate = match result {
            Ok(()) => {
                let frame = self.frames.pop().expect("just opened");
                let gates = body.iter().filter(|l| !l.text.is_empty() && !l.text.starts_with("//")).count();
                if gates == 0 { None } else { Some((frame, body, gates)) }
            }
            // Something in it cannot be in a gate: it is written twice.
            Err(Stop::Inline(_)) => None,
            Err(other) => return Err(other),
        };
        match gate {
            Some((frame, body, gates)) if gates > 1 => {
                let formals: Vec<String> = frame.formals.iter().map(|f| f.name.clone()).collect();
                let actual: Vec<String> = frame.formals.iter().map(|f| f.actual.clone()).collect();
                let mut name = self.give("compute_1", &frame.params, &formals, body, vec![], pos.line);
                if !frame.params.is_empty() {
                    name = format!("{name}({})", frame.params.join(", "));
                }
                self.call(&name, false, &actual, pos.line);
                (self.ctrls, self.inv) = (ctrls.clone(), inv);
                self.scoped(pos, action)?;
                self.ctrls.clear();
                self.plain(format!("inv @ {name} {};", actual.join(", ")), pos.line);
            }
            _ => {
                self.rewind(mark);
                self.scoped(pos, compute)?;
                (self.ctrls, self.inv) = (ctrls.clone(), inv);
                self.scoped(pos, action)?;
                self.ctrls.clear();
                self.inv = true;
                let silent = std::mem::replace(&mut self.silent, true);
                self.scoped(pos, compute)?;
                self.silent = silent;
            }
        }
        (self.ctrls, self.inv) = (ctrls, inv);
        Ok(())
    }

    // ------------------------------------------------------------ subroutines

    fn call_def(&mut self, name: &str, def: &Def, params: &[Expr], args: &[QArg], pos: Pos) -> W<()> {
        if params.len() != def.params.len() || args.len() != def.qargs.len() || self.calls.iter().any(|c| c == name) {
            return fail(format!("the call to `{name}`"));
        }
        let places = args.iter().map(|a| self.place(a)).collect::<W<Vec<_>>>()?;
        if places.iter().any(|p| p.len == 0) {
            return fail("a subroutine on no qubits");
        }
        if let Some(why) = self.learned.inline.get(name).cloned() {
            return self.write_out(name, def, params, places, &why, pos);
        }
        let vals = params.iter().map(|e| self.value(e).map(Val::numeric)).collect::<W<Vec<_>>>()?;
        if vals.iter().any(|v| v.runtime) {
            return fail("an argument that is only known at run time");
        }
        let sizes: Vec<usize> = places.iter().map(|p| p.len).collect();
        let modified = self.flat() || self.inv || !self.ctrls.is_empty();
        let simple = sizes.iter().all(|n| *n == 1) && vals.iter().all(|v| v.ty == Ty::Float);
        let kind = if simple || modified { Kind::Gate } else { Kind::Sub };
        let mut fixed = Vec::new();
        for (k, v) in vals.iter().enumerate() {
            let whole = v.ty == Ty::Int;
            let value = if self.learned.fixed.contains(&(name.to_string(), k)) || (whole && kind == Kind::Gate) { Some(self.need(v, "each value is another gate")?) } else { None };
            fixed.push((whole, value));
        }
        let version = Version { def: name.into(), kind, sizes, params: fixed };
        let Some((_, text, extra)) = self.written.iter().find(|(v, ..)| *v == version).cloned() else {
            // It is written where the `def` is: from the beginning again.
            self.learned.versions.push(version);
            return Err(Stop::Again);
        };
        // The inputs it uses are used here too.
        let mut list = Vec::new();
        for (k, (e, (_, value))) in params.iter().zip(&version.params).enumerate() {
            if value.is_none() {
                list.push(if kind == Kind::Gate { self.angle(e)?.text } else { vals[k].text.clone() });
            }
        }
        for name in &extra {
            for f in &mut self.frames {
                if !f.params.contains(name) {
                    f.params.push(name.clone());
                }
            }
        }
        list.extend(extra);
        if kind == Kind::Sub {
            for p in &places {
                list.push(match self.compact(p) {
                    Some(t) => t,
                    None => self.one(p, 0)?,
                });
            }
            self.line(format!("{text}({});", list.join(", ")), pos.line);
            return Ok(());
        }
        let mut qubits = Vec::new();
        for p in &places {
            qubits.extend(self.every(p)?);
        }
        let text = if list.is_empty() { text } else { format!("{text}({})", list.join(", ")) };
        self.call(&text, self.inv, &qubits, pos.line);
        Ok(())
    }

    /// The body of a `def` in the place of its call.
    fn write_out(&mut self, name: &str, def: &Def, params: &[Expr], places: Vec<Place>, why: &str, pos: Pos) -> W<()> {
        let vals = params.iter().map(|e| self.value(e)).collect::<W<Vec<_>>>()?;
        let list = params.iter().map(show).collect::<Vec<_>>().join(", ");
        if !self.flat() {
            self.line(format!("// {name}({list}), written out here because {why}"), pos.line);
        }
        let comment = self.next_comment;
        self.calls.push(name.into());
        let result = self.names_kept(|w| {
            w.names.extend(def.params.iter().cloned().zip(vals.into_iter().map(Known::Const)));
            w.places.extend(def.qargs.iter().cloned().zip(places));
            w.sequence(&def.body)
        });
        self.calls.pop();
        self.next_comment = comment;
        result
    }

    /// Every version of a `def` that the program calls, where it is declared.
    fn define(&mut self, name: &str) -> W<()> {
        let def = self.defs[name].clone();
        if let Some(why) = self.learned.inline.get(name) {
            self.plain(format!("// def {name}: written out in each call, because {why}"), def.pos.line);
            self.skip_comments(&def);
            return Ok(());
        }
        let versions: Vec<Version> = self.learned.versions.iter().filter(|v| v.def == name).cloned().collect();
        if versions.is_empty() {
            self.plain(format!("// def {name}: nothing calls it"), def.pos.line);
            self.skip_comments(&def);
            return Ok(());
        }
        let comment = self.next_comment;
        for (k, v) in versions.into_iter().enumerate() {
            if k > 0 {
                self.plain("", 0);
                self.next_comment = comment;
            }
            match self.version(name, &def, &v) {
                Ok(()) => {}
                Err(Stop::Unroll(vars, _)) => {
                    let Some(p) = def.params.iter().position(|p| vars.iter().any(|x| x.split('#').next() == Some(p))) else { return fail("a subroutine that changes shape") };
                    self.learned.fixed.insert((name.into(), p));
                    self.learned.versions.retain(|v| v.def != name);
                    return Err(Stop::Again);
                }
                Err(Stop::Inline(why)) => {
                    self.learned.inline.insert(name.into(), why);
                    return Err(Stop::Again);
                }
                Err(other) => return Err(other),
            }
        }
        Ok(())
    }
    fn skip_comments(&mut self, def: &Def) {
        let Some(last) = def.body.last() else { return };
        let (k, depth) = self.depth_at(last.pos);
        let end = self.braces[k..].iter().find(|(_, d, close)| *close && *d < depth).map_or(last.pos, |b| b.0);
        while self.comments.get(self.next_comment).is_some_and(|c| c.pos < end) {
            self.next_comment += 1;
        }
    }

    fn version(&mut self, name: &str, def: &Def, v: &Version) -> W<()> {
        // The first version keeps the name; the others say what makes them different.
        let first = !self.written.iter().any(|(w, ..)| w.def == name);
        let text = if first {
            self.declare(name)
        } else {
            let mut wish = name.to_string();
            for n in v.sizes.iter().filter(|n| **n > 1) {
                wish += &format!("_{n}");
            }
            for x in v.params.iter().filter_map(|p| p.1) {
                wish += &format!("_{}", number(x).replace('-', "m").replace(|c: char| !c.is_ascii_alphanumeric(), "_"));
            }
            self.fresh(&wish)
        };
        let level = self.frames.len() + 1;
        let flat = v.kind != Kind::Sub;
        self.frames.push(Frame { kind: v.kind, formals: vec![], params: vec![] });
        self.declared.push(HashSet::new());
        let (names, places) = (self.names.len(), self.places.len());
        let (mut angles, mut typed, mut qubits, mut operands) = (vec![], vec![], vec![], vec![]);
        for (p, (whole, value)) in def.params.iter().zip(&v.params) {
            let val = match value {
                Some(x) => Val { fold: true, ..Val::num(*x) },
                None => {
                    let shown = self.declare(p);
                    typed.push(format!("{}[64] {shown}", if *whole { "int" } else { "float" }));
                    angles.push(shown.clone());
                    let id = format!("{p}#{}", if flat { "angle" } else { "argument" });
                    let lin = whole.then(|| Lin(0.0, [(format!("{shown}#{}", place_id(def.pos)), 1.0)].into()));
                    Val { text: shown.clone(), prec: ATOM, ty: if *whole { Ty::Int } else { Ty::Float }, known: None, lin, vars: [id].into(), free: vec![(shown, level)], ..Val::num(0.0) }
                }
            };
            self.names.push((p.clone(), Known::Const(val)));
        }
        for (q, n) in def.qargs.iter().zip(&v.sizes) {
            let base = if flat || *n == 1 {
                let own: Vec<String> = if *n == 1 { vec![self.declare(q)] } else { (0..*n).map(|k| self.declare(&format!("{q}_{k}"))).collect() };
                qubits.extend(own.iter().cloned());
                if *n == 1 {
                    operands.push(format!("qubit {}", own[0]));
                }
                Base::Names(own)
            } else {
                let shown = self.declare(q);
                operands.push(format!("qubit[{n}] {shown}"));
                Base::Reg { text: shown }
            };
            self.places.push((q.clone(), Place { base, level, start: Val::num(0.0), len: *n, range: None }));
        }
        let outer = std::mem::take(&mut self.out);
        let indent = std::mem::replace(&mut self.indent, 1);
        self.calls.push(name.into());
        let result = self.sequence(&def.body);
        if result.is_ok() {
            self.tail(def.pos, &def.body);
        }
        self.calls.pop();
        self.indent = indent;
        let body = std::mem::replace(&mut self.out, outer);
        let frame = self.frames.pop().expect("just opened");
        self.names.truncate(names);
        self.places.truncate(places);
        self.declared.pop();
        result?;
        let extra = frame.params;
        // A trailing comment on the line of the `def` belongs to its first line.
        if flat {
            angles.extend(extra.iter().cloned());
            let list = if angles.is_empty() { String::new() } else { format!("({})", angles.join(", ")) };
            self.plain(format!("gate {text}{list} {} {{", qubits.join(", ")), def.pos.line);
        } else {
            typed.extend(extra.iter().map(|n| format!("float[64] {n}")));
            typed.extend(operands);
            self.plain(format!("def {text}({}) {{", typed.join(", ")), def.pos.line);
        }
        self.out.extend(body);
        self.plain("}", def.pos.line);
        self.written.push((v.clone(), text, extra));
        Ok(())
    }
}

impl Val {
    fn rounded(self, k: f64) -> Val {
        if (k - k.round()).abs() < 1e-9 { Val { ty: Ty::Int, ..Val::num(k.round()) } } else { self }
    }
}

fn place_id(pos: Pos) -> String {
    format!("{}:{}", pos.line, pos.col)
}

fn apply(op: &str, x: f64, y: f64) -> Option<f64> {
    let e = Expr::Bin(Box::new(Expr::Num(x)), crate::qasm::operator(op)?, Box::new(Expr::Num(y)), Pos { line: 1, col: 1 });
    Elab::new(crate::CompileEnv::default()).constant(&e).ok()
}

/// The circuit of a high-level operation, as the lines of a gate.
fn circuit(kind: OpKind, wires: u32, names: &[String], src: u32) -> W<Vec<Line>> {
    let op = Op { kind, line: src, group: 0, cond: None, conj: false, noise_on: None };
    let lowered = crate::lower::lower(vec![op], crate::lower::ModMulMode::Gates, false, true, wires).map_err(|d| Stop::Fail(d.msg))?;
    if lowered.ops.len() > MAX_LINES {
        return fail("the text would be too long");
    }
    Ok(lowered.ops.iter().flat_map(|op| gate_lines(&op.kind, &|q| names[q as usize].clone())).map(|text| Line { indent: 1, text, src }).collect())
}

/// `if (c) x q;`, `if (c[0] == true) x q;` and `if (c == 1) { x q; }` are the same decision
/// with different marks: here they all get the ones of the last form.
fn plain_ifs(ops: Vec<Op>) -> Vec<Op> {
    use crate::ir::{CExpr, Cond, Flow};
    let explicit = |e: &CExpr| -> CExpr {
        let compare = |op, e: &CExpr, k| CExpr::Bin(op, Box::new(e.clone()), Box::new(CExpr::Const(k)));
        match e {
            CExpr::Bits { size: 1, .. } => compare("==", e, 1),
            CExpr::Bits { .. } => compare("!=", e, 0),
            CExpr::Not(b) => match &**b {
                CExpr::Bits { .. } => compare("==", b, 0),
                _ => e.clone(),
            },
            _ => e.clone(),
        }
    };
    let mut out: Vec<Op> = Vec::with_capacity(ops.len());
    // Where the last `if` started, while only gates have come after it.
    let mut open: Option<(usize, Cond)> = None;
    for mut op in ops {
        match &mut op.kind {
            OpKind::Flow { kind: Flow::If, cond: Some(c), .. } => {
                *c = explicit(c);
                open = match &*c {
                    CExpr::Bin("==", bits, value) => match (&**bits, &**value) {
                        (CExpr::Bits { start, size }, CExpr::Const(v)) if *v >= 0 => Some((out.len(), Cond { bits: (*start..start + size).collect(), value: *v as u64 })),
                        _ => None,
                    },
                    _ => None,
                };
            }
            OpKind::Flow { kind: Flow::EndIf, .. } => {
                if let Some((at, cond)) = open.take() {
                    out.remove(at);
                    out[at..].iter_mut().for_each(|op| op.cond = Some(cond.clone()));
                    continue;
                }
            }
            OpKind::Gate { .. } | OpKind::Swap { .. } if op.cond.is_none() => {}
            _ => open = None,
        }
        out.push(op);
    }
    out
}

/// The operations with their qubits renamed and in a fixed order: between two
/// measurements or decisions, gates on different qubits may be written in any order.
fn in_layers(ops: Vec<Op>, rename: impl Fn(u32) -> u32) -> Vec<Op> {
    let mut out: Vec<Op> = Vec::with_capacity(ops.len());
    let mut run: Vec<(u32, u32, Op)> = Vec::new();
    let mut depth: HashMap<u32, u32> = HashMap::new();
    for mut op in ops {
        let touched: Vec<u32> = match &mut op.kind {
            OpKind::Gate { name, m, target, controls } => {
                *target = rename(*target);
                controls.iter_mut().for_each(|c| *c = rename(*c));
                // A controlled phase is the same one whichever of its qubits is the target.
                if !controls.is_empty() && m[0][1].abs() + m[1][0].abs() < 1e-12 {
                    if (m[0][0] - m[1][1]).abs() < 1e-12 {
                        *target = controls.pop().unwrap_or(*target);
                        (*name, m[0][0]) = ("p", crate::math::C64::ONE);
                    }
                    if (m[0][0] - crate::math::C64::ONE).abs() < 1e-12 {
                        controls.push(*target);
                        controls.sort_unstable();
                        *target = controls.pop().unwrap_or(*target);
                    }
                }
                controls.iter().copied().chain([*target]).collect()
            }
            OpKind::Swap { a, b, controls } => {
                (*a, *b) = (rename(*a), rename(*b));
                controls.iter_mut().for_each(|c| *c = rename(*c));
                controls.iter().copied().chain([*a, *b]).collect()
            }
            other => {
                if let OpKind::Measure { q, .. } = other {
                    *q = rename(*q);
                }
                run.sort_by_key(|(layer, first, _)| (*layer, *first));
                out.extend(run.drain(..).map(|(_, _, op)| op));
                depth.clear();
                out.push(op);
                continue;
            }
        };
        let layer = 1 + touched.iter().filter_map(|q| depth.get(q)).max().copied().unwrap_or(0);
        depth.extend(touched.iter().map(|q| (*q, layer)));
        run.push((layer, touched.iter().min().copied().unwrap_or(0), op));
    }
    run.sort_by_key(|(layer, first, _)| (*layer, *first));
    out.extend(run.into_iter().map(|(_, _, op)| op));
    out
}

/// The variables of an expression, as `{:?}` shows it, numbered by the order in which
/// the program uses them.
fn by_first_use(text: &str, vars: &[crate::ir::Var], seen: &mut Vec<u32>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = ["Var(", "base: "].iter().filter_map(|mark| rest.find(mark).map(|k| k + mark.len())).min() {
        let digits = rest[at..].bytes().take_while(u8::is_ascii_digit).count();
        let slot: u32 = rest[at..at + digits].parse().unwrap_or(0);
        let start = vars.iter().find(|v| slot >= v.slot && slot < v.slot + v.len).map_or(slot, |v| v.slot);
        let k = seen.iter().position(|s| *s == start).unwrap_or_else(|| {
            seen.push(start);
            seen.len() - 1
        });
        out += &format!("{}{k}.{}", &rest[..at], slot - start);
        rest = &rest[at + digits..];
    }
    out + rest
}

/// Is it the same circuit? If not, where it differs first.
pub(crate) fn difference(a: &crate::Program, b: &crate::Program, registers: &[(String, String)]) -> Option<String> {
    use crate::ir::{CExpr, Dest};
    // The qubits of `a`, with their numbers in `b`.
    let mut to_b = vec![u32::MAX; a.n_qubits];
    for r in &a.qregs {
        // The working qubits come last in `a`, whatever they are called.
        let name = if r.ancilla { registers.iter().rev().find(|(old, _)| old == "anc") } else { registers.iter().find(|(old, _)| *old == r.name) };
        let Some(other) = name.and_then(|(_, new)| b.qregs.iter().find(|q| q.name == *new)) else { return Some(format!("the register {}", r.name)) };
        for k in 0..r.size.min(other.size) {
            to_b[(r.start + k) as usize] = other.start + k;
        }
    }
    // Variables start at zero in `.qr2`, and OpenQASM has to say it.
    let ops = |p: &crate::Program| -> Vec<Op> {
        let zero = |o: &&Op| !matches!(&o.kind, OpKind::Breakpoint { .. } | OpKind::Assign { dest: Dest::Var(_), value: CExpr::Const(0) });
        // A gate that does nothing may be written or not.
        let idle = |o: &&Op| matches!(&o.kind, OpKind::Gate { name, m, controls, .. } if (*name != "id" || !controls.is_empty()) && m.iter().flatten().zip(crate::math::mat2_identity().iter().flatten()).all(|(a, b)| (*a - *b).abs() < 1e-12));
        p.ops.iter().filter(zero).filter(|o| !idle(o)).filter(|o| !matches!(&o.kind, OpKind::Assign { dest: Dest::Elem { index: CExpr::Const(_), .. }, value: CExpr::Const(0) })).cloned().collect()
    };
    let (x, y) = (in_layers(plain_ifs(ops(a)), |q| to_b[q as usize]), in_layers(plain_ifs(ops(b)), |q| q));
    if x.len() != y.len() {
        return Some(format!("{} operations, and {} in the text", x.len(), y.len()));
    }
    if a.cregs.len() != b.cregs.len() || a.cregs.iter().zip(&b.cregs).any(|(p, q)| p.size != q.size) {
        return Some("its classical registers".into());
    }
    // The remainder of a number that can be negative is written with a detour.
    let plain = |mut ops: Vec<Op>| -> Vec<Op> {
        let change = |e: &mut CExpr| *e = std::mem::replace(e, CExpr::Const(0)).with_plain_remainders();
        for op in &mut ops {
            match &mut op.kind {
                OpKind::Flow { cond: Some(e), .. } => change(e),
                OpKind::Assign { dest, value } => {
                    change(value);
                    if let Dest::Elem { index, .. } = dest {
                        change(index);
                    }
                }
                _ => {}
            }
        }
        ops
    };
    let (x, y) = (plain(x), plain(y));
    // A variable that is never assigned is a constant in the text, which moves the others.
    let (names_a, names_b) = (std::cell::RefCell::new(Vec::new()), std::cell::RefCell::new(Vec::new()));
    let in_a = |text: String| by_first_use(&text, &a.vars, &mut names_a.borrow_mut());
    let in_b = |text: String| by_first_use(&text, &b.vars, &mut names_b.borrow_mut());
    let same = |a: &Op, b: &Op| -> bool {
        let set = |v: Vec<u32>| v.into_iter().collect::<BTreeSet<u32>>();
        let close = |m: &crate::math::Mat2, n: &crate::math::Mat2| m.iter().flatten().zip(n.iter().flatten()).all(|(u, v)| (*u - *v).abs() < 1e-9);
        a.cond == b.cond
            && match (&a.kind, &b.kind) {
                (OpKind::Gate { m, target, controls, .. }, OpKind::Gate { m: n, target: t, controls: c, .. }) => close(m, n) && target == t && set(controls.clone()) == set(c.clone()),
                (OpKind::Swap { a, b, controls }, OpKind::Swap { a: x, b: y, controls: c }) => set(vec![*a, *b]) == set(vec![*x, *y]) && set(controls.clone()) == set(c.clone()),
                (OpKind::Measure { q: from, c, reset }, OpKind::Measure { q: f, c: d, reset: r }) => from == f && c == d && reset == r,
                (OpKind::Flow { kind, cond, .. }, OpKind::Flow { kind: k, cond: c, .. }) => kind == k && in_a(format!("{cond:?}")) == in_b(format!("{c:?}")),
                (OpKind::Assign { dest, value }, OpKind::Assign { dest: d, value: v }) => in_a(format!("{dest:?} {value:?}")) == in_b(format!("{d:?} {v:?}")),
                _ => false,
            }
    };
    x.iter().zip(&y).find(|(a, b)| !same(a, b)).map(|(a, _)| format!("line {}", a.line))
}
