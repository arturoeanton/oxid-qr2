//! Interoperability with **OpenQASM** (2.0 and 3.x): the common language of the
//! quantum ecosystem (Qiskit, Cirq, Braket, PennyLane…).
//!
//! * **Import** ([`parse`]): an OpenQASM program is translated to the *same AST*
//!   that the `.qr2` parser produces. From there on the normal pipeline follows
//!   (elaboration → lowering → fusion), so it runs on every backend and
//!   at the same speed as a native `.qr2`. Errors keep the
//!   line and column of the OpenQASM file.
//! * **Export** ([`export`]): the already compiled bytecode (unfused and with
//!   everything lowered to gates) is written as standard OpenQASM 3, ready to
//!   open in another tool or send to real hardware.
//!
//! ## Subset supported on import
//!
//! | Construct | Notes |
//! |---|---|
//! | `OPENQASM 2.0;` / `OPENQASM 3.0;`, `include "…";` | the version line is optional (then it is 3); `include`s are accepted: the standard gates are already built in |
//! | `qreg`/`creg`, `qubit[n] q;`, `bit[n] c;` | |
//! | `$0`, `$1`… | physical qubits, as Qiskit writes a transpiled circuit: one register as wide as the largest index |
//! | `let x = q[1:3];`, `let r = {c[0], c[2]};` | aliases (Qiskit writes them for registers that share bits), replaced where they are used |
//! | `def f(qubit q) -> bit { …; return e; }` | copied in at each call `x = f(q);`, its `return` (only at the end) becoming `x = e;` |
//! | `const`/`int`/`uint`/`float`/`angle`/`bool` with an initial value | compile-time constants |
//! | `input float theta;` | equivalent to `param` (a form can inject it) |
//! | `gate name(params) qubits { … }` | expanded at the point of use |
//! | `ctrl @`, `ctrl(n) @`, `negctrl @`, `inv @`, `pow(k) @` | any real `k` on one-qubit gates, integer `k` on the others |
//! | `q[-1]`, `q[-3:-1]` | literal negative indices count from the end |
//! | `5 / 2` | in OpenQASM 3 the quotient of two integers is an integer (2); in 2.0 it is not |
//! | gates from `stdgates.inc` and `qelib1.inc` | `U`, `u1/u2/u3`, `p`, `sx`, `cx`, `ccx`, `crz`, `cswap`, `rzz`… |
//! | `c = measure q;`, `measure q -> c;`, `reset q;`, `barrier` | |
//! | `if (c == v) … else …`, `if (c[0] == 1 && c[1] == 0)` | condition on measured bits, or static |
//! | `for i in [a:b]`, `[a:step:b]`, `{1, 2, 3}` | ranges resolved at compile time |
//! | `// @qr2 breakpoint "…"`, `// @qr2 ui name "x.html"`, `// @qr2 default theta 1.5`, `// @qr2 param n` (the `const` that follows is a `param`) | IDE extensions written as comments: any other tool skips them. Also accepted as `pragma qr2 …` |
//!
//! Also accepted: `while`, `switch`, `def` without a return value, `box`,
//! `delay` / `duration` / `durationof`, `int` variables and one-dimensional
//! `int` arrays that change at run time, bits of an integer (`n[i]`) and `~`.
//! `defcal` and `cal` blocks are skipped.
//!
//! **Outside the subset** (they give a clear error): `break` / `continue`, a
//! `return` before the end of a `def`, `extern`, joining registers (`++`),
//! giving an alias a new meaning, arrays of more than one dimension,
//! initializing bits to non-zero values and run-time variables that are not integers.

use crate::ir::{Cond, Op, OpKind, Program};
use crate::lexer::Pos;
use crate::math::{gate_h, gate_phase, gate_rx, gate_ry, gate_rz, gate_sx, gate_u, gate_x, gate_y, gate_z, mat2_dagger, mat2_identity, Mat2, C64};
use crate::parser::{Expr, QArg, Sel, Stmt, StmtKind, UiSource};
use crate::Diag;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::f64::consts::PI;

/// Is the source OpenQASM? Its first statement, skipping comments, is
/// `OPENQASM …;`, or (the version line is optional in OpenQASM 3) one that
/// `.qr2` does not have: `include "…"`, `defcalgrammar`, or a `qubit` / `bit`
/// declaration.
pub fn is_qasm(src: &str) -> bool {
    let mut s = src.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("//") {
            s = rest.split_once('\n').map_or("", |(_, r)| r).trim_start();
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map_or("", |(_, r)| r).trim_start();
        } else {
            let word = s.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("");
            return s.starts_with("OPENQASM") || matches!(word, "include" | "defcalgrammar" | "qubit" | "bit");
        }
    }
}

// ═════════════════════════════════════════════════════════════════════════
// Lexer
// ═════════════════════════════════════════════════════════════════════════

#[derive(Clone, Debug, PartialEq)]
enum T {
    Id(String),
    /// Value, and whether it was written as an integer (`2`, not `2.0`).
    Num(f64, bool),
    Str(String),
    Sym(&'static str),
    /// `pragma …` / `#pragma …`: the rest of the line, uninterpreted.
    Pragma(String),
    Eof,
}

const SYMS: &[&str] = &[
    "**", "->", "==", "!=", "<=", ">=", "&&", "||", "<<", ">>", "++", "+=", "-=", "*=", "/=", "(", ")", "[", "]", "{", "}", ";", ",", ":", "=",
    "+", "-", "*", "/", "%", "<", ">", "!", "@", "&", "|", "^", "~", "$", ".",
];

fn lex(src: &str) -> Result<Vec<(T, Pos)>, Diag> {
    let c: Vec<char> = src.chars().collect();
    let mut out: Vec<(T, Pos)> = Vec::new();
    let (mut i, mut line, mut col) = (0usize, 1u32, 1u32);
    macro_rules! adv {
        () => {{
            if c[i] == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            i += 1;
        }};
    }
    while i < c.len() {
        let pos = Pos { line, col };
        let ch = c[i];
        if ch.is_whitespace() {
            adv!();
        } else if ch == '/' && c.get(i + 1) == Some(&'/') {
            let from = i + 2;
            while i < c.len() && c[i] != '\n' {
                adv!();
            }
            // Directive comment `// @qr2 …`: an IDE extension that any other
            // tool skips because it is a comment (unlike `pragma`,
            // which some importers reject).
            let text: String = c[from..i].iter().collect();
            if let Some(directive) = text.trim().strip_prefix("@qr2").filter(|r| r.starts_with(char::is_whitespace)) {
                let mut directive = directive.trim().to_string();
                if (directive.starts_with("ui") || directive.starts_with("source")) && directive.ends_with("\"\"\"") {
                    // A form written in the program itself: one comment per line, up to the
                    // one that closes the quotes.
                    loop {
                        while i < c.len() && c[i].is_whitespace() {
                            adv!();
                        }
                        if c.get(i) != Some(&'/') || c.get(i + 1) != Some(&'/') {
                            return Err(Diag::new(pos, "the form is not closed (missing a `// \"\"\"` line)"));
                        }
                        let from = i + 2;
                        while i < c.len() && c[i] != '\n' {
                            adv!();
                        }
                        let line: String = c[from..i].iter().collect();
                        if line.trim() == "\"\"\"" {
                            break;
                        }
                        directive += line.strip_prefix(' ').unwrap_or(&line);
                        directive.push('\n');
                    }
                }
                out.push((T::Pragma(format!("qr2 {directive}")), pos));
            }
        } else if ch == '/' && c.get(i + 1) == Some(&'*') {
            while i < c.len() && !(c[i] == '*' && c.get(i + 1) == Some(&'/')) {
                adv!();
            }
            if i >= c.len() {
                return Err(Diag::new(pos, "unclosed `/*` comment"));
            }
            adv!();
            adv!();
        } else if ch == '@' && matches!(out.last(), None | Some((T::Sym(";" | "{" | "}") | T::Pragma(_), _))) {
            // Annotation (`@something …` at the start of a statement): ignored up to the end of the line.
            while i < c.len() && c[i] != '\n' {
                adv!();
            }
        } else if ch.is_ascii_digit() || (ch == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let start = i;
            let radix = match (ch, c.get(i + 1)) {
                ('0', Some('x' | 'X')) => 16,
                ('0', Some('b' | 'B')) => 2,
                ('0', Some('o')) => 8,
                _ => 10,
            };
            let value = if radix != 10 {
                adv!();
                adv!();
                let digits_at = i;
                while i < c.len() && (c[i].is_ascii_alphanumeric() || c[i] == '_') {
                    adv!();
                }
                let digits: String = c[digits_at..i].iter().filter(|d| **d != '_').collect();
                u64::from_str_radix(&digits, radix).map(|v| v as f64).ok()
            } else {
                while i < c.len() && (c[i].is_ascii_digit() || c[i] == '_' || c[i] == '.') {
                    adv!();
                }
                if i < c.len() && (c[i] == 'e' || c[i] == 'E') && c.get(i + 1).is_some_and(|d| d.is_ascii_digit() || *d == '+' || *d == '-') {
                    adv!();
                    adv!();
                    while i < c.len() && c[i].is_ascii_digit() {
                        adv!();
                    }
                }
                if i < c.len() && (c[i].is_alphabetic() || c[i] == '_') {
                    // Unit suffix: a time (`10ns`, `2.5us`, `40dt`). Accepted
                    // as a number; it only appears in `delay` / `duration`, which do not
                    // change the state in a noiseless simulation.
                    let unit_at = i;
                    while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                        adv!();
                    }
                    let unit: String = c[unit_at..i].iter().collect();
                    if !matches!(unit.as_str(), "ns" | "us" | "µs" | "μs" | "ms" | "s" | "dt") {
                        return Err(Diag::new(pos, format!("unsupported literal: `{unit}` is not a time unit (they are ns, us, ms, s and dt, as in `delay[100ns] q[0];`). Imaginary numbers such as `2im` are outside the subset: keep the real and the imaginary part apart, `const float im = 2;`")));
                    }
                    c[start..unit_at].iter().filter(|d| **d != '_').collect::<String>().parse::<f64>().ok()
                } else {
                c[start..i].iter().filter(|d| **d != '_').collect::<String>().parse::<f64>().ok()
                }
            };
            let Some(value) = value else { return Err(Diag::new(pos, "malformed number")) };
            let whole = radix != 10 || c[start..i].iter().all(|d| d.is_ascii_digit() || *d == '_');
            out.push((T::Num(value, whole), pos));
        } else if ch.is_alphabetic() || ch == '_' || ch == '#' {
            let start = i;
            adv!();
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                adv!();
            }
            let word: String = c[start..i].iter().collect();
            if word == "pragma" || word == "#pragma" {
                let from = i;
                while i < c.len() && c[i] != '\n' {
                    adv!();
                }
                out.push((T::Pragma(c[from..i].iter().collect::<String>().trim().to_string()), pos));
            } else if word.starts_with('#') {
                return Err(Diag::new(pos, format!("unknown directive `{word}`")));
            } else {
                out.push((T::Id(word), pos));
            }
        } else if ch == '"' || ch == '\'' {
            adv!();
            let start = i;
            while i < c.len() && c[i] != ch {
                if c[i] == '\n' {
                    return Err(Diag::new(pos, "unclosed string"));
                }
                adv!();
            }
            if i >= c.len() {
                return Err(Diag::new(pos, "unclosed string"));
            }
            out.push((T::Str(c[start..i].iter().collect()), pos));
            adv!();
        } else {
            let Some(sym) = SYMS.iter().find(|s| c[i..].iter().take(s.len()).copied().eq(s.chars())) else {
                return Err(Diag::new(pos, format!("unexpected character `{ch}`")));
            };
            for _ in 0..sym.chars().count() {
                adv!();
            }
            out.push((T::Sym(sym), pos));
        }
    }
    out.push((T::Eof, Pos { line, col }));
    Ok(out)
}

// ═════════════════════════════════════════════════════════════════════════
// Importer: OpenQASM → .qr2 AST
// ═════════════════════════════════════════════════════════════════════════

type PResult<T> = Result<T, Diag>;

/// `gate` definition: its body is already translated to the AST, in terms of the
/// formal names. Using it means substituting actual arguments for the formals.
#[derive(Clone)]
struct GateDef {
    params: Vec<String>,
    qubits: Vec<String>,
    body: Vec<Stmt>,
}

enum Modifier {
    Ctrl { n: usize, negated: bool },
    Inv,
    Pow(Expr),
}

struct Importer {
    nesting: crate::parser::Nesting,
    /// Statements that the calls to user gates have expanded to.
    expanded: usize,
    toks: Vec<(T, Pos)>,
    i: usize,
    /// Declared registers → size (`None` = a single qubit/bit, without brackets).
    qregs: HashMap<String, Option<Expr>>,
    cregs: HashMap<String, Option<Expr>>,
    gates: HashMap<String, GateDef>,
    /// Default values of the `input`s (`pragma qr2 default name value`).
    defaults: HashMap<String, f64>,
    /// Constants marked `// @qr2 param`: a form can change them.
    params: HashSet<String>,
    /// Formal qubits while the body of a `gate` is being translated.
    formals: Option<Vec<String>>,
    uniq: usize,
    /// How many blocks of an `if` or a loop are open, and the bits declared inside
    /// them: they are declared before the block, because registers have no scope here.
    blocks: usize,
    inner_bits: Vec<Stmt>,
    /// `reset q;` is translated to measure-and-recycle on a throwaway bit.
    needs_reset_bit: bool,
    /// Classical variables the program assigns to after declaring
    /// them: those live at run time (`int`), the rest are constants.
    mutable: HashSet<String>,
    /// Names that hold integers, to tell `n / 2` (an integer) from `x / 2`.
    ints: HashSet<String>,
    /// OpenQASM 3: dividing two integers truncates.
    whole_division: bool,
    /// In OpenQASM 2 `^` is a power, not XOR.
    caret_power: bool,
    /// Names the bodies of the gates use, and loop variables renamed so as not to capture them.
    gate_names: HashSet<String>,
    renamed: HashMap<String, String>,
    /// `def` subroutines: for each argument, whether it is a qubit.
    defs: HashMap<String, Vec<bool>>,
    /// Physical qubits (`$0`, `$1`…, as Qiskit writes a transpiled circuit):
    /// the register that holds them, and how many there are.
    physical: Option<(String, usize)>,
    /// `bool` variables (`~` on them is `!`) and arrays (`a[i]` is an element, not a bit).
    bools: HashSet<String>,
    /// `int` variables and arrays whose value is only known while the program runs.
    runtime: HashSet<String>,
    /// `qr2.inc` is included: where, and the gates that the program defines itself.
    library: bool,
    included: (usize, Pos),
    own_gates: HashSet<String>,
    /// `// @qr2 formula`: the value written, and where it comes from.
    formula: Option<(Toks, Expr)>,
    arrays: HashSet<String>,
    /// Keep gates and registers as they are written, to translate the text ([`parse_keeping`]).
    keep: Option<Keep>,
}

/// A part of the program that carries the `.qr2` it was written from.
pub(crate) struct Source {
    pub from: Pos,
    pub to: Pos,
    pub text: String,
}

/// What [`parse_keeping`] needs to know.
#[derive(Default)]
struct Keep {
    /// Gates written as `def`.
    gates: HashSet<String>,
    /// Every word of the program: names that are not free.
    words: HashSet<String>,
    how: Reading,
    open: Option<(Pos, String)>,
    sources: Vec<Source>,
}

/// Throwaway classical bit that absorbs the measurements of `reset`.
pub const RESET_BIT: &str = "_reset";

/// Gates from `qelib1.inc` that are not a standard one with controls: the
/// "relative-phase" Toffolis. They are defined in OpenQASM, just as in the original.
/// The library that exported programs include: see `tools/make_qr2_inc.py`.
pub const QR2_INC: &str = include_str!("qr2.inc");

/// The names of its gates.
pub(crate) fn library_names() -> &'static HashSet<&'static str> {
    static NAMES: OnceLock<HashSet<&str>> = OnceLock::new();
    NAMES.get_or_init(|| QR2_INC.lines().filter_map(|l| l.strip_prefix("gate ")?.split(['(', ' ']).next()).collect())
}

/// Its gates: made of standard ones only or, with `keep`, as they are written.
fn library(keep: bool) -> &'static HashMap<String, GateDef> {
    static GATES: [OnceLock<HashMap<String, GateDef>>; 2] = [OnceLock::new(), OnceLock::new()];
    GATES[usize::from(keep)].get_or_init(|| {
        let mut p = Importer::new(lex(QR2_INC).expect("the library is correct"));
        p.library = true;
        if keep {
            p.keep = Some(Keep::default());
        }
        while *p.peek() != T::Eof {
            p.gate_definition().unwrap_or_else(|e| panic!("qr2.inc, line {}: {}", e.line, e.msg));
        }
        p.gates
    })
}

const PRELUDE: &str = "
gate rccx a, b, c { u2(0, pi) c; u1(pi/4) c; cx b, c; u1(-pi/4) c; cx a, c; u1(pi/4) c; cx b, c; u1(-pi/4) c; u2(0, pi) c; }
gate rc3x a, b, c, d {
  u2(0, pi) d; u1(pi/4) d; cx c, d; u1(-pi/4) d; u2(0, pi) d;
  cx a, d; u1(pi/4) d; cx b, d; u1(-pi/4) d; cx a, d; u1(pi/4) d; cx b, d; u1(-pi/4) d;
  u2(0, pi) d; u1(pi/4) d; cx c, d; u1(-pi/4) d; u2(0, pi) d;
}";

impl Importer {
    fn new(toks: Vec<(T, Pos)>) -> Self {
        Importer { nesting: Default::default(), expanded: 0, toks, i: 0, qregs: HashMap::new(), cregs: HashMap::new(), gates: HashMap::new(), defaults: HashMap::new(), params: HashSet::new(), formals: None, uniq: 0, blocks: 0, inner_bits: Vec::new(), needs_reset_bit: false, mutable: Default::default(), ints: Default::default(), whole_division: false, caret_power: false, gate_names: HashSet::new(), renamed: HashMap::new(), defs: HashMap::new(), physical: None, bools: HashSet::new(), runtime: HashSet::new(), library: false, included: (0, Pos { line: 1, col: 1 }), own_gates: HashSet::new(), formula: None, arrays: HashSet::new(), keep: None }
    }
}

// ═════════════════════════════════════════════════════════════════════════
// Aliases and subroutines that return a value
// ═════════════════════════════════════════════════════════════════════════
//
// Neither has a `.qr2` counterpart, so both are rewritten on the tokens
// before the program is read: an alias (`let x = …;`) is replaced by what it
// names wherever it is used, and a `def … -> type` is copied in place of each
// call (`x = f(…);`), its `return e;` becoming `x = e;`.

type Toks = Vec<(T, Pos)>;

/// What a `let` names.
enum Alias {
    /// `let x = q;` or `let x = q[i];`: the same tokens.
    Same(Toks),
    /// `let x = q[a:b];`: `x[k]` is `q[a + k]`.
    Slice { reg: Toks, lo: Toks, hi: Toks },
    /// `let x = {a, b[1], …};` (as Qiskit writes registers that share bits).
    Set { items: Vec<Toks>, classical: bool },
}

struct Returning {
    /// Each argument: its name, and whether it is a qubit.
    params: Vec<(String, bool)>,
    /// The body without its final `return e;`, and `e`.
    body: Toks,
    value: Toks,
    /// Names the body declares, renamed at each call.
    locals: Vec<String>,
}

const TYPES: &[&str] = &["bit", "bool", "int", "uint", "float", "angle", "qubit", "const", "array", "creg", "qreg"];

fn sym(t: &T, s: &str) -> bool {
    matches!(t, T::Sym(x) if *x == s)
}
fn id_is(t: &T, s: &str) -> bool {
    matches!(t, T::Id(x) if x == s)
}

/// Index of the bracket that closes the one at `open`.
fn closing(toks: &[(T, Pos)], open: usize) -> Result<usize, Diag> {
    let mut depth = 0i32;
    for (k, (t, _)) in toks.iter().enumerate().skip(open) {
        match t {
            T::Sym("(" | "[" | "{") => depth += 1,
            T::Sym(")" | "]" | "}") => {
                depth -= 1;
                if depth == 0 {
                    return Ok(k);
                }
            }
            T::Eof => break,
            _ => {}
        }
    }
    Err(Diag::new(toks[open].1, "this bracket is never closed"))
}

/// The `;` that ends the statement starting at `from` (outside brackets).
fn statement_end(toks: &[(T, Pos)], from: usize) -> Result<usize, Diag> {
    let mut depth = 0i32;
    for (k, (t, _)) in toks.iter().enumerate().skip(from) {
        match t {
            T::Sym("(" | "[" | "{") => depth += 1,
            T::Sym(")" | "]" | "}") => depth -= 1,
            T::Sym(";") if depth == 0 => return Ok(k),
            T::Eof => break,
            _ => {}
        }
    }
    Err(Diag::new(toks[from].1, "missing `;` at the end of this statement: every one ends with it, as in `h q[0];`"))
}

/// The bracket that the one at `close` closes.
fn opening(toks: &[(T, Pos)], close: usize) -> Option<usize> {
    let mut depth = 0i32;
    (0..=close).rev().find(|&k| {
        match toks[k].0 {
            T::Sym(")" | "]" | "}") => depth += 1,
            T::Sym("(" | "[" | "{") => depth -= 1,
            _ => {}
        }
        depth == 0
    })
}

/// Where the statement at `at` begins once its `if (…)`, `else`, `while (…)` and `for … in …` are left out.
fn after_headers(toks: &[(T, Pos)], mut at: usize) -> usize {
    loop {
        let open = match &toks[at].0 {
            T::Id(w) if w == "else" => {
                at += 1;
                continue;
            }
            T::Id(w) if w == "if" || w == "while" => at + 1,
            T::Id(w) if w == "for" => match (at..toks.len().min(at + 12)).find(|&k| id_is(&toks[k].0, "in")) {
                Some(k) => k + 1,
                None => return at,
            },
            _ => return at,
        };
        match toks.get(open) {
            Some((T::Sym("(" | "[" | "{"), _)) => match closing(toks, open) {
                Ok(close) if close + 1 < toks.len() => at = close + 1,
                _ => return at,
            },
            _ => return at,
        }
    }
}

/// Splits on the commas that are not inside brackets.
fn split_commas(toks: &[(T, Pos)]) -> Vec<Toks> {
    let (mut parts, mut cur, mut depth) = (Vec::new(), Vec::new(), 0i32);
    for (t, p) in toks {
        match t {
            T::Sym("(" | "[" | "{") => depth += 1,
            T::Sym(")" | "]" | "}") => depth -= 1,
            T::Sym(",") if depth == 0 => {
                parts.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push((t.clone(), *p));
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

/// Splits on the colons that are not inside brackets.
fn split_on_colons(toks: &[(T, Pos)]) -> Vec<Toks> {
    let (mut parts, mut cur, mut depth) = (Vec::new(), Vec::new(), 0i32);
    for (t, p) in toks {
        match t {
            T::Sym("(" | "[" | "{") => depth += 1,
            T::Sym(")" | "]" | "}") => depth -= 1,
            T::Sym(":") if depth == 0 => {
                parts.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push((t.clone(), *p));
    }
    parts.push(cur);
    parts
}

fn paren(inner: &[(T, Pos)], pos: Pos) -> Toks {
    let mut v = vec![(T::Sym("("), pos)];
    v.extend(inner.iter().cloned());
    v.push((T::Sym(")"), pos));
    v
}

fn rewrite(mut toks: Toks) -> Result<Toks, Diag> {
    // Which names are classical bits (for an alias used as a number).
    let mut classical: HashSet<String> = HashSet::new();
    for w in toks.windows(2) {
        if let (T::Id(kw), T::Id(name)) = (&w[0].0, &w[1].0) {
            if kw == "bit" || kw == "creg" {
                classical.insert(name.clone());
            }
        }
    }
    // `bit[n] name`: the name comes after the brackets.
    for k in 0..toks.len() {
        if id_is(&toks[k].0, "bit") && k + 1 < toks.len() && sym(&toks[k + 1].0, "[") {
            if let Ok(close) = closing(&toks, k + 1) {
                if let Some((T::Id(name), _)) = toks.get(close + 1) {
                    classical.insert(name.clone());
                }
            }
        }
    }
    let mut aliases: Vec<(String, Alias, usize)> = Vec::new();
    let mut returning: HashMap<String, Returning> = HashMap::new();
    let (mut depth, mut i, mut inlined) = (0usize, 0usize, 0usize);
    while i < toks.len() {
        let pos = toks[i].1;
        match toks[i].0.clone() {
            T::Sym("{") => depth += 1,
            T::Sym("}") => {
                depth = depth.saturating_sub(1);
                aliases.retain(|(_, _, d)| *d <= depth);
            }
            // Gate and calibration bodies only see their own names: no aliases there.
            T::Id(w) if (w == "gate" || w == "defcal" || w == "cal") => {
                let open = (i..toks.len()).find(|&k| sym(&toks[k].0, "{") || toks[k].0 == T::Eof).unwrap_or(i);
                if sym(&toks[open].0, "{") {
                    i = closing(&toks, open)? + 1;
                    continue;
                }
            }
            T::Id(w) if w == "def" => {
                let Some((T::Id(name), _)) = toks.get(i + 1).cloned() else { i += 1; continue };
                if !toks.get(i + 2).is_some_and(|t| sym(&t.0, "(")) {
                    i += 1;
                    continue;
                }
                let close = closing(&toks, i + 2)?;
                let open = (close..toks.len()).find(|&k| sym(&toks[k].0, "{") || toks[k].0 == T::Eof).unwrap_or(close);
                if !sym(&toks[open].0, "{") {
                    return Err(Diag::new(pos, format!("the body of `{name}` is missing")));
                }
                let end = closing(&toks, open)?;
                if !toks.get(close + 1).is_some_and(|t| sym(&t.0, "->")) {
                    // An ordinary `def`: its body is read like any block (it may have aliases).
                    i = open;
                    continue;
                }
                let params = split_commas(&toks[i + 3..close])
                    .into_iter()
                    .filter_map(|p| match p.last() {
                        Some((T::Id(n), _)) => Some((n.clone(), id_is(&p[0].0, "qubit"))),
                        _ => None,
                    })
                    .collect();
                let mut body: Toks = toks[open + 1..end].to_vec();
                // Exactly one `return`, and it is the last statement.
                let returns: Vec<usize> = {
                    let mut d = 0i32;
                    let mut v = Vec::new();
                    for (k, (t, _)) in body.iter().enumerate() {
                        match t {
                            T::Sym("(" | "[" | "{") => d += 1,
                            T::Sym(")" | "]" | "}") => d -= 1,
                            T::Id(x) if x == "return" => v.push((k, d)),
                            _ => {}
                        }
                    }
                    if v.iter().any(|&(_, d)| d != 0) {
                        return Err(Diag::new(pos, format!("`{name}` returns from inside a block: only a `return` at the end of a `def` is supported. Keep the value in a variable and return it last: `int r = 0; if (n == 1) {{ r = 5; }} return r;`")));
                    }
                    v.into_iter().map(|(k, _)| k).collect()
                };
                let [at] = returns[..] else {
                    return Err(Diag::new(pos, format!("`{name}` returns a value, so it must end with a single `return …;`, as in `def {name}(qubit q) -> bit {{ return measure q; }}`")));
                };
                let semi = statement_end(&body, at)?;
                if semi + 1 != body.len() {
                    return Err(Diag::new(body[at].1, format!("`return` must be the last statement of `{name}`: move what comes after it before, or outside the subroutine")));
                }
                let value = body[at + 1..semi].to_vec();
                body.truncate(at);
                let mut locals = Vec::new();
                for k in 0..body.len() {
                    let starts = k == 0 || matches!(body[k - 1].0, T::Sym(";" | "{" | "}")) || id_is(&body[k - 1].0, "for");
                    if !starts || !matches!(&body[k].0, T::Id(x) if TYPES.contains(&x.as_str())) {
                        continue;
                    }
                    let mut n = k + 1;
                    if body.get(n).is_some_and(|t| sym(&t.0, "[")) {
                        n = closing(&body, n)? + 1;
                    }
                    if let Some((T::Id(x), _)) = body.get(n) {
                        locals.push(x.clone());
                    }
                }
                returning.insert(name, Returning { params, body, value, locals });
                toks.drain(i..=end);
                continue;
            }
            T::Id(w) if w == "let" => {
                let (Some((T::Id(name), _)), Some(true)) = (toks.get(i + 1).cloned(), toks.get(i + 2).map(|t| sym(&t.0, "="))) else {
                    return Err(Diag::new(pos, "expected `let name = …;`"));
                };
                if aliases.iter().any(|(n, _, _)| *n == name) {
                    return Err(Diag::new(pos, format!("`{name}` is an alias already; giving it a new meaning is outside the supported OpenQASM subset. Use another name, `let {name}_2 = …;`, or name the qubits directly, `q[2 * i]`, if it changes in each turn of a loop")));
                }
                let end = statement_end(&toks, i + 3)?;
                let rhs = unalias(&toks[i + 3..end], &aliases)?;
                if rhs.iter().any(|(t, _)| sym(t, "++")) {
                    return Err(Diag::new(pos, "joining registers with `++` is outside the supported OpenQASM subset. Declare them as one and name its parts: `qubit[5] all; let a = all[0:2]; let b = all[3:4];`"));
                }
                let alias = if rhs.first().is_some_and(|t| sym(&t.0, "{")) && closing(&rhs, 0)? + 1 == rhs.len() {
                    let items = split_commas(&rhs[1..rhs.len() - 1]);
                    let is_classical = items.iter().all(|it| matches!(it.first(), Some((T::Id(n), _)) if classical.contains(n)));
                    Alias::Set { items, classical: is_classical }
                } else if let (Some((T::Id(_), _)), Some(true)) = (rhs.first(), rhs.get(1).map(|t| sym(&t.0, "["))) {
                    let close = closing(&rhs, 1)?;
                    let inside = &rhs[2..close];
                    let colon = {
                        let mut d = 0i32;
                        inside.iter().position(|(t, _)| {
                            match t {
                                T::Sym("(" | "[" | "{") => d += 1,
                                T::Sym(")" | "]" | "}") => d -= 1,
                                _ => {}
                            }
                            d == 0 && sym(t, ":")
                        })
                    };
                    match colon {
                        _ if close + 1 != rhs.len() => Alias::Same(rhs.clone()),
                        Some(c) => Alias::Slice { reg: rhs[..1].to_vec(), lo: inside[..c].to_vec(), hi: inside[c + 1..].to_vec() },
                        None if inside.len() >= 2 && sym(&inside[0].0, "{") => {
                            let items = split_commas(&inside[1..inside.len() - 1]).into_iter().map(|e| {
                                let mut v = rhs[..1].to_vec();
                                v.push((T::Sym("["), pos));
                                v.extend(e);
                                v.push((T::Sym("]"), pos));
                                v
                            });
                            let is_classical = matches!(&rhs[0].0, T::Id(n) if classical.contains(n));
                            Alias::Set { items: items.collect(), classical: is_classical }
                        }
                        None => Alias::Same(rhs.clone()),
                    }
                } else {
                    Alias::Same(rhs.clone())
                };
                if matches!(&alias, Alias::Set { classical: true, .. }) {
                    classical.insert(name.clone());
                }
                aliases.push((name, alias, depth));
                toks.drain(i..=end);
                continue;
            }
            T::Id(name) if returning.contains_key(&name) && matches!(toks.get(i + 1), Some((T::Id(_), _))) && i > 0 && matches!(toks[i - 1].0, T::Sym(";" | "{" | "}" | "=")) => {
                return Err(Diag::new(pos, format!("`{name}` is a subroutine (`def`), not a gate: its arguments go between brackets, separated by commas, and what it returns goes to a bit, as in `c[0] = {name}(q[0]);`")));
            }
            T::Id(name) if returning.contains_key(&name) && toks.get(i + 1).is_some_and(|t| sym(&t.0, "(")) => {
                inlined += 1;
                if inlined > 10_000 || toks.len() > 4_000_000 {
                    return Err(Diag::new(pos, format!("`{name}` is copied in too many times (does it call itself?)")));
                }
                let first = (0..i).rev().find(|&k| matches!(toks[k].0, T::Sym(";" | "{" | "}"))).map_or(0, |k| k + 1);
                // The body of an `if` or a `for` without braces: the copy is several
                // statements, so it gets them.
                let after = after_headers(&toks, first);
                let after_set = first > 0 && sym(&toks[first - 1].0, "}") && opening(&toks, first - 1).is_some_and(|open| open > 0 && id_is(&toks[open - 1].0, "in"));
                let alone = after <= i && (after > first || after_set);
                let start = if after <= i { after } else { first };
                let close = closing(&toks, i + 1)?;
                if !toks.get(close + 1).is_some_and(|t| sym(&t.0, ";")) {
                    return Err(Diag::new(pos, format!("`{name}` returns a value: call it as a statement of its own, `x = {name}(…);`")));
                }
                let prefix = toks[start..i].to_vec();
                let assign = match prefix.last() {
                    None => None,
                    Some((T::Sym("="), _)) => Some(prefix[..prefix.len() - 1].to_vec()),
                    _ => return Err(Diag::new(pos, format!("`{name}` returns a value: call it as a statement of its own, `x = {name}(…);`"))),
                };
                let def = &returning[&name];
                let args = split_commas(&toks[i + 2..close]);
                if args.len() != def.params.len() {
                    return Err(Diag::new(pos, format!("`{name}` takes {} argument(s), not {}", def.params.len(), args.len())));
                }
                let mut map: HashMap<String, Toks> = HashMap::new();
                for ((param, quantum), arg) in def.params.iter().zip(&args) {
                    let indexed_arg = arg.iter().any(|(t, _)| sym(t, "["));
                    let indexed_in_body = def.body.windows(2).chain(def.value.windows(2)).any(|w| id_is(&w[0].0, param) && sym(&w[1].0, "["));
                    if *quantum && indexed_arg && indexed_in_body {
                        return Err(Diag::new(arg[0].1, format!("`{name}` indexes `{param}`: pass it a whole register, `{name}(q)`, or a name for the part of one, `let part = q[0:2];`")));
                    }
                    map.insert(param.clone(), if *quantum { arg.clone() } else { paren(arg, pos) });
                }
                for local in &def.locals {
                    map.insert(local.clone(), vec![(T::Id(format!("{local}__{name}{inlined}")), pos)]);
                }
                let put = |src: &[(T, Pos)]| -> Toks {
                    src.iter().flat_map(|(t, p)| match t {
                        T::Id(x) if map.contains_key(x) => map[x].clone(),
                        _ => vec![(t.clone(), *p)],
                    }).collect()
                };
                let mut new: Toks = Vec::new();
                if alone {
                    new.push((T::Sym("{"), pos));
                }
                let mut target = assign.clone();
                if let Some(lhs) = &assign {
                    if matches!(lhs.first(), Some((T::Id(x), _)) if TYPES.contains(&x.as_str())) {
                        // `bit b = f(q);`: declare first, assign at the end.
                        new.extend(lhs.iter().cloned());
                        new.push((T::Sym(";"), pos));
                        target = lhs.last().map(|t| vec![t.clone()]);
                    }
                }
                new.extend(put(&def.body));
                let value = put(&def.value);
                match target {
                    Some(lhs) => {
                        new.extend(lhs);
                        new.push((T::Sym("="), pos));
                        new.extend(value);
                        new.push((T::Sym(";"), pos));
                    }
                    // A bare call keeps the measurement it returns, if any.
                    None if value.first().is_some_and(|t| id_is(&t.0, "measure")) => {
                        new.extend(value);
                        new.push((T::Sym(";"), pos));
                    }
                    None => {}
                }
                if alone {
                    new.push((T::Sym("}"), pos));
                }
                // The copy's own declarations were renamed, so they cannot clash with the caller's.
                toks.splice(start..=close + 1, new);
                i = start;
                // Re-read from the start of the statement: the copy may use aliases or other calls.
                depth = toks[..start].iter().fold(0i64, |d, (t, _)| match t {
                    T::Sym("{") => d + 1,
                    T::Sym("}") => d - 1,
                    _ => d,
                }).max(0) as usize;
                continue;
            }
            T::Id(_) if !aliases.is_empty() => {
                if let Some((used, with)) = substitute_at(&toks, i, &aliases)? {
                    toks.splice(i..i + used, with.iter().cloned());
                    i += with.len();
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    Ok(toks)
}

/// The tokens with every alias replaced.
fn unalias(src: &[(T, Pos)], aliases: &[(String, Alias, usize)]) -> Result<Toks, Diag> {
    let mut v = src.to_vec();
    let mut i = 0;
    while i < v.len() {
        if let Some((used, with)) = substitute_at(&v, i, aliases)? {
            v.splice(i..i + used, with.iter().cloned());
            i += with.len();
        } else {
            i += 1;
        }
    }
    Ok(v)
}

/// If the token at `i` is an alias: how many tokens it takes (with its `[k]`) and what replaces them.
fn substitute_at(v: &[(T, Pos)], i: usize, aliases: &[(String, Alias, usize)]) -> Result<Option<(usize, Toks)>, Diag> {
    let T::Id(name) = &v[i].0 else { return Ok(None) };
    let Some((_, alias, _)) = aliases.iter().rev().find(|(n, _, _)| n == name) else { return Ok(None) };
    let pos = v[i].1;
    let indexed = v.get(i + 1).is_some_and(|t| sym(&t.0, "["));
    let (index, used) = if indexed {
        let close = closing(v, i + 1)?;
        (Some(v[i + 2..close].to_vec()), close - i + 1)
    } else {
        (None, 1)
    };
    let out = match (alias, index) {
        (Alias::Same(t), None) => t.clone(),
        (Alias::Same(t), Some(ix)) => {
            let mut w = t.clone();
            w.push((T::Sym("["), pos));
            w.extend(ix);
            w.push((T::Sym("]"), pos));
            w
        }
        (Alias::Slice { reg, lo, hi }, None) => {
            let mut w = reg.clone();
            w.push((T::Sym("["), pos));
            w.extend(lo.iter().cloned());
            w.push((T::Sym(":"), pos));
            w.extend(hi.iter().cloned());
            w.push((T::Sym("]"), pos));
            w
        }
        (Alias::Slice { reg, lo, hi }, Some(ix)) => {
            // `x[k]` is `q[lo + k]`, and `x[a:b]` is `q[lo + a : lo + b]`: the compiler
            // works it out and checks it.
            let parts = split_on_colons(&ix);
            if parts.len() > 2 {
                return Err(Diag::new(pos, format!("a range with a step on the alias `{name}` is outside the supported OpenQASM subset. Go through it with a loop: `for int i in [0:2:3] {{ x {name}[i]; }}`")));
            }
            let mut w = reg.clone();
            w.push((T::Sym("["), pos));
            for (k, part) in parts.iter().enumerate() {
                if k > 0 {
                    w.push((T::Sym(":"), pos));
                }
                w.push((T::Id(crate::elab::IN_SLICE.into()), pos));
                w.push((T::Sym("("), pos));
                for (k, piece) in [part.as_slice(), lo, hi].into_iter().enumerate() {
                    if k > 0 {
                        w.push((T::Sym(","), pos));
                    }
                    w.extend(paren(piece, pos));
                }
                w.push((T::Sym(")"), pos));
            }
            w.push((T::Sym("]"), pos));
            w
        }
        (Alias::Set { items, .. }, Some(ix)) => match ix.as_slice() {
            [(T::Num(k, true), _)] if (*k as usize) < items.len() => items[*k as usize].clone(),
            [(T::Num(_, true), _)] => return Err(Diag::new(pos, format!("index out of range: `{name}` has {} element(s)", items.len()))),
            _ => return Err(Diag::new(pos, format!("an element of the alias `{name}` must be chosen with a whole number, as in `{name}[0]`"))),
        },
        (Alias::Set { items, classical: true }, None) => {
            // As a number: the first element is the least significant bit.
            let mut w = vec![(T::Sym("("), pos)];
            for (k, item) in items.iter().enumerate() {
                if k > 0 {
                    w.push((T::Sym("+"), pos));
                    w.push((T::Num((1u64 << k.min(62)) as f64, true), pos));
                    w.push((T::Sym("*"), pos));
                }
                w.extend(paren(item, pos));
            }
            w.push((T::Sym(")"), pos));
            w
        }
        (Alias::Set { .. }, None) => {
            return Err(Diag::new(pos, format!("the alias `{name}` joins separate qubits: use them one at a time, as in `{name}[0]`")));
        }
    };
    // Errors in what the alias stands for are reported where it is used.
    Ok(Some((used, out.into_iter().map(|(t, _)| (t, pos)).collect())))
}

/// Does the expression use any of these names?
pub(crate) fn mentions(e: &Expr, found: &dyn Fn(&str) -> bool) -> bool {
    match e {
        Expr::Num(_) => false,
        Expr::Ident(n, _) => found(n),
        Expr::Neg(a) | Expr::Not(a) => mentions(a, found),
        Expr::Index(n, a, _) => found(n) || mentions(a, found),
        Expr::Bin(a, _, b, _) => mentions(a, found) || mentions(b, found),
        Expr::Call(_, args, _) => args.iter().any(|a| mentions(a, found)),
    }
}

/// Marks a name that is a word of OpenQASM, until the text is written.
pub(crate) const RESTORED: char = '\u{2}';

/// How [`parse_keeping`] reads a program.
#[derive(Clone, Copy, Default)]
pub(crate) struct Reading {
    /// A range may start or end below zero, which `.qr2` writes in a longer way.
    pub below_zero: bool,
    /// The readable export calls `s_` what the program called `s`: undo it.
    pub restore: bool,
    /// Use the `.qr2` that the text carries (somebody may have changed what follows it).
    pub sources: bool,
}

impl Reading {
    /// A name in `.qr2`: `param` or `compute` are words there, but not in OpenQASM.
    pub(crate) fn name(self, name: &str) -> String {
        let words = crate::to_qr2::WORDS;
        match name.strip_suffix('_') {
            _ if words.contains(&name) && !RESERVED.contains(&name) => format!("{name}_"),
            Some(old) if self.restore && RESERVED.contains(&old) && !matches!(old, "pi" | "tau" | "euler") => format!("{old}{RESTORED}"),
            _ => name.into(),
        }
    }
}

fn rename(e: &mut Expr, name: &dyn Fn(&str) -> String) {
    match e {
        Expr::Num(_) => {}
        Expr::Ident(n, _) => *n = name(n),
        Expr::Neg(a) | Expr::Not(a) => rename(a, name),
        Expr::Index(n, a, _) => {
            *n = name(n);
            rename(a, name);
        }
        Expr::Bin(a, _, b, _) => {
            rename(a, name);
            rename(b, name);
        }
        Expr::Call(_, args, _) => args.iter_mut().for_each(|a| rename(a, name)),
    }
}

/// Translates an OpenQASM program to the `.qr2` AST.
pub fn parse(src: &str) -> Result<Vec<Stmt>, Diag> {
    read(src, None).map(|(ast, _)| ast)
}

/// The same, for [`crate::to_qr2`]: each `gate` is a [`StmtKind::Def`] instead of being
/// copied where it is used, and gates on whole registers stay as they are.
pub(crate) fn parse_keeping(src: &str, how: Reading) -> Result<(Vec<Stmt>, Vec<Source>), Diag> {
    read(src, Some(how))
}

/// The value that a parameter was fixed at when the text was exported.
pub(crate) fn fixed_params(src: &str) -> impl Iterator<Item = (u32, &str, f64)> {
    src.lines().enumerate().filter_map(|(k, l)| {
        let (name, value) = l.strip_prefix("// @qr2 param ")?.split_once(" fixed ")?;
        Some((k as u32 + 1, name, value.trim().parse().ok()?))
    })
}

fn read(src: &str, keep: Option<Reading>) -> Result<(Vec<Stmt>, Vec<Source>), Diag> {
    let mut prelude = Importer::new(lex(PRELUDE)?);
    while *prelude.peek() != T::Eof {
        prelude.gate_definition()?;
    }
    let mut p = Importer::new(rewrite(lex(src)?)?);
    p.gates = prelude.gates;
    p.own_gates.clear();
    if let Some(how) = keep {
        for (t, _) in &mut p.toks {
            if let T::Id(w) = t {
                *w = how.name(w);
            }
        }
        let words = p.toks.iter().filter_map(|(t, _)| if let T::Id(w) = t { Some(w.clone()) } else { None }).collect();
        p.keep = Some(Keep { words, how, ..Keep::default() });
    }
    // Preliminary pass: which names are assigned to at the start of a statement?
    for (k, w) in p.toks.windows(3).enumerate() {
        let (T::Id(name), T::Sym("=" | "+=" | "-=" | "*=" | "/=" | "++" | "[")) = (&w[1].0, &w[2].0) else { continue };
        let starts = match &w[0].0 {
            T::Sym(";" | "{" | "}") | T::Pragma(_) => true,
            // The body of an `if`, `while` or `for` without braces.
            T::Id(before) => before == "else",
            T::Sym(")" | "]") => opening(&p.toks, k).is_some_and(|open| open > 0 && matches!(&p.toks[open - 1].0, T::Id(x) if matches!(x.as_str(), "if" | "while" | "in"))),
            _ => false,
        };
        if starts {
            p.mutable.insert(name.clone());
        }
    }
    let start = p.pos();
    // Physical qubits `$n` become one register as wide as the largest index
    // (those that `defcal` and `cal` blocks name are skipped with the blocks).
    let mut highest = None;
    let mut k = 0;
    while k + 1 < p.toks.len() {
        match (&p.toks[k].0, &p.toks[k + 1].0) {
            (T::Id(w), _) if w == "defcal" || w == "cal" => {
                let open = (k..p.toks.len()).find(|&j| sym(&p.toks[j].0, "{") || p.toks[j].0 == T::Eof).unwrap_or(k);
                k = if sym(&p.toks[open].0, "{") { closing(&p.toks, open)? } else { open };
            }
            (T::Sym("$"), T::Num(v, true)) => highest = highest.max(Some(*v as usize)),
            _ => {}
        }
        k += 1;
    }
    if let Some(top) = highest {
        let taken = |n: &str| p.toks.iter().any(|(t, _)| matches!(t, T::Id(x) if x == n));
        let name = ["q", "phys", "physical_qubits"].into_iter().find(|n| !taken(n)).unwrap_or("physical_qubits");
        p.physical = Some((name.to_string(), top + 1));
    }
    // The version line is optional: without it the program is OpenQASM 3.
    if p.is_id("OPENQASM") {
        p.bump();
        match p.bump() {
            T::Num(v, _) if (2.0..4.0).contains(&v) => (p.whole_division, p.caret_power) = (v >= 3.0, v < 3.0),
            _ => return Err(Diag::new(start, "expected the version: `OPENQASM 2.0;` or `OPENQASM 3.0;`")),
        }
        p.expect(";")?;
    } else {
        (p.whole_division, p.caret_power) = (true, false);
    }
    let mut out = Vec::new();
    while *p.peek() != T::Eof {
        let (before, known) = (out.len(), p.inner_bits.len());
        p.stmt(&mut out)?;
        // The bits declared inside a block go just before it.
        out.splice(before..before, p.inner_bits[known..].iter().cloned());
    }
    if p.library && p.keep.is_some() {
        // Of the library, what the program uses, each gate after those it needs.
        let gates = library(true);
        let mut used: Vec<&String> = Vec::new();
        let mut look: Vec<&Stmt> = out.iter().collect();
        while !look.is_empty() {
            let new: Vec<&String> = gates.keys().filter(|g| !p.own_gates.contains(*g) && !used.contains(g) && look.iter().any(|s| crate::to_qr2::uses(s, &|n| n == g.as_str()))).collect();
            look = new.iter().flat_map(|g| &gates[*g].body).collect();
            used.extend(new);
        }
        let order = |g: &str| QR2_INC.find(&format!("\ngate {g}{}", if gates[g].params.is_empty() { ' ' } else { '(' }));
        used.sort_by_key(|g| order(g));
        let (at, pos) = p.included;
        let defs: Vec<Stmt> = used.into_iter().map(|name| {
            let GateDef { params, qubits, body } = gates[name].clone();
            let body = body.iter().map(|s| substitute(s, &HashMap::new(), &HashMap::new(), Some(pos))).collect();
            Stmt { kind: StmtKind::Def { name: name.clone(), params, qargs: qubits, body }, pos }
        }).collect();
        out.splice(at..at, defs);
    }
    if let Some((name, n)) = p.physical.clone() {
        p.qregs.insert(name.clone(), Some(num(n as f64)));
        out.insert(0, Stmt { kind: StmtKind::QReg { name, size: num(n as f64) }, pos: start });
    }
    if p.needs_reset_bit {
        out.insert(0, Stmt { kind: StmtKind::CReg { name: RESET_BIT.into(), size: Expr::Num(1.0) }, pos: start });
    }
    let sources = p.keep.filter(|k| k.how.sources).map_or(vec![], |k| k.sources);
    Ok((out, sources))
}

/// The same expression, wherever it is written.
fn same_expr(a: &Expr, b: &Expr) -> bool {
    crate::readable::show(a) == crate::readable::show(b)
}
fn num(v: f64) -> Expr {
    Expr::Num(v)
}
fn bin(a: Expr, op: &'static str, b: Expr, pos: Pos) -> Expr {
    Expr::Bin(Box::new(a), op, Box::new(b), pos)
}
/// The value of a size or an index written with plain numbers.
fn literal(e: &Expr) -> Option<f64> {
    match e {
        Expr::Num(v) => Some(*v),
        Expr::Neg(a) => Some(-literal(a)?),
        Expr::Bin(a, "+", b, _) => Some(literal(a)? + literal(b)?),
        Expr::Bin(a, "-", b, _) => Some(literal(a)? - literal(b)?),
        _ => None,
    }
}

impl Importer {
    // ------------------------------------------------------------ utilities
    fn peek(&self) -> &T {
        &self.toks[self.i].0
    }
    fn peek_at(&self, k: usize) -> &T {
        &self.toks[(self.i + k).min(self.toks.len() - 1)].0
    }
    fn pos(&self) -> Pos {
        self.toks[self.i].1
    }
    fn bump(&mut self) -> T {
        let t = self.toks[self.i].0.clone();
        if self.i + 1 < self.toks.len() {
            self.i += 1;
        }
        t
    }
    fn is(&self, s: &str) -> bool {
        matches!(self.peek(), T::Sym(x) if *x == s)
    }
    fn is_id(&self, s: &str) -> bool {
        matches!(self.peek(), T::Id(x) if x == s)
    }
    fn eat(&mut self, s: &str) -> bool {
        let hit = self.is(s);
        if hit {
            self.bump();
        }
        hit
    }
    fn describe(&self) -> String {
        match self.peek() {
            T::Id(s) => format!("`{s}`"),
            T::Num(n, _) => format!("`{n}`"),
            T::Str(_) => "a string".into(),
            T::Sym(s) => format!("`{s}`"),
            T::Pragma(_) => "a `pragma`".into(),
            T::Eof => "end of file".into(),
        }
    }
    fn expect(&mut self, s: &str) -> PResult<()> {
        if self.eat(s) {
            Ok(())
        } else {
            Err(Diag::new(self.pos(), format!("expected `{s}` but found {}", self.describe())))
        }
    }
    fn expect_id(&mut self, s: &str) -> PResult<()> {
        if self.is_id(s) {
            self.bump();
            Ok(())
        } else {
            Err(Diag::new(self.pos(), format!("expected `{s}` but found {}", self.describe())))
        }
    }
    fn ident(&mut self, what: &str) -> PResult<String> {
        match self.peek().clone() {
            T::Id(s) => {
                self.bump();
                Ok(s)
            }
            _ => Err(Diag::new(self.pos(), format!("expected {what} but found {}", self.describe()))),
        }
    }
    fn fresh(&mut self, prefix: &str) -> String {
        if let Some(keep) = &mut self.keep {
            let first = if prefix == "values" { "values" } else { "i" };
            let name = [first, "j", "k", "m"].into_iter().map(String::from).chain((1..).map(|n| format!("{first}{n}"))).find(|n| !keep.words.contains(n)).unwrap_or_default();
            keep.words.insert(name.clone());
            return name;
        }
        self.uniq += 1;
        format!("__{prefix}{}", self.uniq)
    }
    /// `how`: a way to write it that is supported, with an example.
    fn unsupported<R>(&self, pos: Pos, what: &str, how: &str) -> PResult<R> {
        Err(Diag::new(pos, format!("{what} is outside the supported OpenQASM subset. {how}")))
    }

    // ------------------------------------------------------------ expressions
    /// An expression, and whether it is an integer.
    fn typed(&mut self) -> PResult<(Expr, bool)> {
        self.nesting.open_expr(self.pos())?;
        let e = self.binary(0)?;
        self.nesting.close_expr();
        Ok(e)
    }
    fn expr(&mut self) -> PResult<Expr> {
        Ok(self.typed()?.0)
    }
    /// Records the type of a name, for the divisions that use it.
    fn declare_int(&mut self, name: &str, whole: bool) {
        if whole { self.ints.insert(name.to_string()); } else { self.ints.remove(name); }
    }

    /// Increasing precedence, in the order of the OpenQASM 3 specification.
    fn binary(&mut self, level: usize) -> PResult<(Expr, bool)> {
        const LEVELS: &[&[&str]] = &[&["||"], &["&&"], &["|"], &["^"], &["&"], &["==", "!="], &["<", ">", "<=", ">="], &["<<", ">>"], &["+", "-"], &["*", "/", "%"]];
        if level == LEVELS.len() {
            return self.unary();
        }
        let (mut lhs, mut whole) = self.binary(level + 1)?;
        loop {
            let pos = self.pos();
            let Some(op) = LEVELS[level].iter().find(|op| self.is(op) && !(**op == "^" && self.caret_power)).copied() else { break };
            self.bump();
            self.nesting.operator(pos)?;
            let (rhs, also) = self.binary(level + 1)?;
            let both = whole && also;
            // Comparisons, logic and bits always give an integer.
            whole = both || !matches!(op, "+" | "-" | "*" | "/" | "%");
            lhs = bin(lhs, if op == "/" && both && self.whole_division { "div" } else { op }, rhs, pos);
        }
        Ok((lhs, whole))
    }

    fn unary(&mut self) -> PResult<(Expr, bool)> {
        let pos = self.pos();
        self.nesting.operator(pos)?;
        if self.eat("-") {
            let (e, whole) = self.unary()?;
            return Ok((Expr::Neg(Box::new(e)), whole));
        }
        if self.eat("+") {
            return self.unary();
        }
        if self.eat("!") {
            return Ok((Expr::Not(Box::new(self.unary()?.0)), true));
        }
        if self.eat("~") {
            // On a bit or a `bool` it is `!`; on an integer, two's complement: `-n - 1`.
            let (e, _) = self.unary()?;
            if self.bitlike(&e) {
                return Ok((Expr::Not(Box::new(e)), true));
            }
            // On a bit register, only its own bits change.
            if let Expr::Ident(n, _) = &e {
                if let Some(Some(size)) = self.cregs.get(n) {
                    if literal(size).is_some_and(|n| n > 52.0) {
                        return self.unsupported(pos, "`~` on a register of more than 52 bits", "Flip its bits one at a time: `for int i in [0:59] { c[i] = !c[i]; }`");
                    }
                    let ones = match literal(size) {
                        Some(n) => num(n.exp2() - 1.0),
                        None => bin(bin(num(2.0), "**", size.clone(), pos), "-", num(1.0), pos),
                    };
                    return Ok((bin(e, "^", ones, pos), true));
                }
            }
            return Ok((bin(Expr::Neg(Box::new(e)), "-", num(1.0), pos), true));
        }
        let (base, whole) = self.primary()?;
        if self.is("**") || (self.caret_power && self.is("^")) {
            let pos = self.pos();
            self.bump();
            // `**` is right-associative and binds tighter than the unary minus of its exponent.
            let (exponent, also) = self.unary()?;
            return Ok((bin(base, "**", exponent, pos), whole && also));
        }
        Ok((base, whole))
    }

    fn primary(&mut self) -> PResult<(Expr, bool)> {
        let pos = self.pos();
        match self.bump() {
            T::Num(v, whole) => Ok((num(v), whole)),
            T::Sym("(") => {
                let e = self.typed()?;
                self.expect(")")?;
                Ok(e)
            }
            T::Id(name) => {
                let constant = match name.as_str() {
                    "pi" | "π" => Some(Expr::Ident("pi".into(), pos)),
                    "tau" | "τ" => Some(num(2.0 * PI)),
                    "euler" | "ℇ" => Some(num(std::f64::consts::E)),
                    "true" => Some(num(1.0)),
                    "false" => Some(num(0.0)),
                    _ => None,
                };
                if let Some(e) = constant {
                    return Ok((e, matches!(name.as_str(), "true" | "false")));
                }
                // Type conversions (`int(x)`, `float[64](x)`): only the one to an integer changes the value.
                if matches!(name.as_str(), "int" | "uint" | "float" | "angle" | "bool") {
                    if self.eat("[") {
                        self.expr()?;
                        self.expect("]")?;
                    }
                    self.expect("(")?;
                    let (e, whole) = self.typed()?;
                    self.expect(")")?;
                    return Ok(match name.as_str() {
                        "int" | "uint" if !whole => (Expr::Call("trunc".into(), vec![e], pos), true),
                        "float" | "angle" => (e, false),
                        "bool" if !self.bitlike(&e) => (bin(e, "!=", num(0.0), pos), true),
                        _ => (e, true),
                    });
                }
                if self.eat("(") {
                    let (mut args, mut whole) = (Vec::new(), true);
                    while !self.is(")") {
                        let (arg, also) = self.typed()?;
                        args.push(arg);
                        whole &= also;
                        if !self.eat(",") {
                            break;
                        }
                    }
                    self.expect(")")?;
                    let native = match name.as_str() {
                        "arcsin" => "asin",
                        "arccos" => "acos",
                        "arctan" => "atan",
                        "ceiling" => "ceil",
                        "log" => "ln",
                        "mod" => {
                            let [a, b] = <[Expr; 2]>::try_from(args).map_err(|_| Diag::new(pos, "`mod` expects 2 arguments"))?;
                            return Ok((bin(a, "%", b, pos), whole));
                        }
                        other => other,
                    };
                    let whole = whole && matches!(native, "pow" | "min" | "max" | "pow_mod" | "gcd");
                    return Ok((Expr::Call(native.to_string(), args, pos), whole));
                }
                if self.eat("[") {
                    let index = self.expr()?;
                    self.expect("]")?;
                    if self.ints.contains(&name) && !self.arrays.contains(&name) && !self.cregs.contains_key(&name) {
                        // A bit of an integer: `n[i]` is `(n >> i) & 1`.
                        let name = self.renamed.get(&name).cloned().unwrap_or(name);
                        return Ok((bin(bin(Expr::Ident(name, pos), ">>", index, pos), "&", num(1.0), pos), true));
                    }
                    let whole = self.is_int(&name);
                    let index = self.from_the_end(&name, index, pos);
                    return Ok((Expr::Index(name, Box::new(index), pos), whole));
                }
                let name = self.renamed.get(&name).cloned().unwrap_or(name);
                let whole = self.is_int(&name);
                Ok((Expr::Ident(name, pos), whole))
            }
            // `"0110"`: the last digit is bit 0.
            T::Str(text) => {
                let digits: String = text.chars().filter(|c| *c != '_').collect();
                if digits.is_empty() || digits.chars().any(|c| !matches!(c, '0' | '1')) {
                    return Err(Diag::new(pos, format!("a value in quotes is made of 0 and 1, one for each bit, as in `\"0110\"`; `{text}` is not")));
                }
                if digits.trim_start_matches('0').len() > 53 {
                    return self.unsupported(pos, "a text of more than 53 bits as one value", "Write it in pieces, one register for each: `bit[32] low = \"…\"; bit[32] high = \"…\";`");
                }
                Ok((num(digits.chars().fold(0.0, |v, c| 2.0 * v + f64::from(u8::from(c == '1')))), true))
            }
            T::Sym("$") => self.unsupported(pos, "a physical qubit (`$n`) used as a number", "It can only be the qubit of a gate or of a measurement: `x $0;`, `c[0] = measure $0;`"),
            _ => Err(Diag::new(pos, "expected an expression")),
        }
    }

    /// Is `e` a single bit or a `bool`?
    fn bitlike(&self, e: &Expr) -> bool {
        match e {
            Expr::Index(n, _, _) => self.cregs.contains_key(n),
            Expr::Ident(n, _) => self.bools.contains(n) || matches!(self.cregs.get(n), Some(None)),
            _ => false,
        }
    }

    fn is_int(&self, name: &str) -> bool {
        self.ints.contains(name) || self.cregs.contains_key(name)
    }

    // ------------------------------------------------------------ operands
    /// `q[-1]` is the last one: a literal negative index counts from the end.
    fn from_the_end(&self, name: &str, index: Expr, pos: Pos) -> Expr {
        match (&index, self.qregs.get(name).or_else(|| self.cregs.get(name))) {
            (Expr::Neg(n), Some(Some(size))) if matches!(**n, Expr::Num(v) if v > 0.0) => bin(size.clone(), "+", index, pos),
            _ => index,
        }
    }

    /// `q`, `q[i]` or `q[a:b]` (**inclusive** range, as in OpenQASM).
    fn qarg(&mut self) -> PResult<QArg> {
        let pos = self.pos();
        if self.eat("$") {
            let index = match self.bump() {
                T::Num(v, true) => v,
                _ => return Err(Diag::new(pos, "a physical qubit is written `$` and a whole number, as in `$0`")),
            };
            if self.formals.is_some() {
                return Err(Diag::new(pos, "inside a `gate` only its own qubits can be used, not a physical qubit: `gate mine a { x a; }`, called with `mine $0;`"));
            }
            let name = self.physical.as_ref().map(|(n, _)| n.clone()).unwrap_or_default();
            return Ok(QArg { name, sel: Sel::Index(num(index)), pos });
        }
        let name = self.ident("a qubit or register")?;
        let sel = if self.eat("[") {
            if self.is("{") {
                return self.unsupported(pos, "a set of qubits as an operand", &format!("Go through them with a loop: `for int i in {{0, 2}} {{ x {name}[i]; }}`"));
            }
            let lo = self.expr()?;
            let lo = self.from_the_end(&name, lo, pos);
            let sel = if self.eat(":") {
                let hi = self.expr()?;
                let hi = self.from_the_end(&name, hi, pos);
                if self.is(":") {
                    return self.unsupported(pos, "a range with a step as an operand", &format!("Go through it with a loop: `for int i in [0:2:3] {{ x {name}[i]; }}`"));
                }
                Sel::Range(lo, bin(hi, "+", num(1.0), pos))
            } else {
                Sel::Index(lo)
            };
            self.expect("]")?;
            sel
        } else {
            Sel::All
        };
        if let Some(formals) = &self.formals {
            if !formals.contains(&name) {
                return Err(Diag::new(pos, format!("inside a `gate` only its own qubits can be used; `{name}` is not one of them. Add it to the first line, `gate mine a, {name} {{ … }}`, and give it a qubit in each call")));
            }
        }
        Ok(QArg { name, sel, pos })
    }

    fn qargs(&mut self) -> PResult<Vec<QArg>> {
        let mut v = Vec::new();
        while !self.is(";") {
            v.push(self.qarg()?);
            if !self.eat(",") {
                break;
            }
        }
        Ok(v)
    }

    /// If `q` is a whole register declared with a size, returns that size.
    fn whole_register(&self, q: &QArg) -> Option<Expr> {
        match (&self.formals, &q.sel) {
            (None, Sel::All) => self.qregs.get(&q.name).cloned().flatten(),
            _ => None,
        }
    }

    /// If `q` is several qubits (a register or a slice of one): where they start, and how many.
    fn several(&self, q: &QArg) -> Option<(Expr, Expr)> {
        match (&self.formals, &q.sel) {
            (None, Sel::Range(lo, hi)) => Some((lo.clone(), bin(hi.clone(), "-", lo.clone(), q.pos))),
            _ => Some((num(0.0), self.whole_register(q)?)),
        }
    }

    // ------------------------------------------------------------ statements
    fn body(&mut self) -> PResult<Vec<Stmt>> {
        self.blocks += 1;
        let body = self.block();
        self.blocks -= 1;
        body
    }
    fn block(&mut self) -> PResult<Vec<Stmt>> {
        let mut out = Vec::new();
        if self.eat("{") {
            while !self.is("}") {
                if *self.peek() == T::Eof {
                    return Err(Diag::new(self.pos(), "missing `}` to close the block"));
                }
                self.stmt(&mut out)?;
            }
            self.bump();
        } else {
            self.stmt(&mut out)?;
        }
        Ok(out)
    }

    fn stmt(&mut self, out: &mut Vec<Stmt>) -> PResult<()> {
        self.nesting.open_block(self.pos())?;
        self.stmt_inside(out)?;
        self.nesting.close_block();
        Ok(())
    }
    fn stmt_inside(&mut self, out: &mut Vec<Stmt>) -> PResult<()> {
        let pos = self.pos();
        let push = |out: &mut Vec<Stmt>, kind: StmtKind| out.push(Stmt { kind, pos });
        let word = match self.peek().clone() {
            T::Pragma(text) => {
                self.bump();
                return self.pragma(&text, pos, out);
            }
            T::Sym(";") => {
                self.bump();
                return Ok(());
            }
            T::Id(w) => w,
            _ => return Err(Diag::new(pos, format!("expected a statement but found {}", self.describe()))),
        };
        match word.as_str() {
            "include" => {
                self.bump();
                let T::Str(file) = self.bump() else {
                    return Err(Diag::new(pos, "`include` expects the file name in quotes"));
                };
                self.expect(";")?;
                if file.rsplit(['/', '\\']).next() == Some("qr2.inc") && !self.library {
                    self.library = true;
                    self.included = (out.len(), pos);
                    let gates = library(self.keep.is_some());
                    if let Some(keep) = &mut self.keep {
                        keep.gates.extend(gates.keys().cloned());
                    }
                    self.gates.extend(gates.iter().map(|(name, def)| (name.clone(), def.clone())));
                }
            }
            "qreg" | "creg" => {
                self.bump();
                let name = self.ident("the register name")?;
                self.expect("[")?;
                let size = self.expr()?;
                self.expect("]")?;
                self.expect(";")?;
                self.declare(out, pos, word == "qreg", name, Some(size))?;
            }
            "qubit" | "bit" | "output" => {
                self.bump();
                let quantum = if word == "output" {
                    let kind = self.ident("`bit`")?;
                    if kind != "bit" {
                        return self.unsupported(pos, "an output that is not of type `bit`", "Keep the result in bits: `output bit[4] result;` and, at the end, `result = measure q;`");
                    }
                    false
                } else {
                    word == "qubit"
                };
                let size = if self.eat("[") {
                    let e = self.expr()?;
                    self.expect("]")?;
                    Some(e)
                } else {
                    None
                };
                let name = self.ident("the variable name")?;
                self.declare(out, pos, quantum, name.clone(), size)?;
                if !quantum && self.eat("=") {
                    if self.is_id("measure") {
                        self.bump();
                        let q = self.qarg()?;
                        push(out, StmtKind::Measure { q, c: QArg { name, sel: Sel::All, pos }, reset: false });
                    } else {
                        let at = self.pos();
                        if let (T::Str(s), Some(size)) = (self.peek(), self.cregs.get(&name)) {
                            let (given, wanted) = (s.chars().filter(|c| *c != '_').count(), size.as_ref().map_or(Some(1.0), literal));
                            if wanted.is_some_and(|w| w != given as f64) {
                                let w = wanted.unwrap_or(1.0);
                                return Err(Diag::new(at, format!("`{name}` has {w} bit(s) and the text has {given}. One digit for each bit, the last one for `{name}[0]`: `bit[3] {name} = \"011\";`")));
                            }
                        }
                        let value = self.expr()?;
                        // They start at 0 already.
                        if self.blocks > 0 || !matches!(value, Expr::Num(v) if v == 0.0) {
                            push(out, StmtKind::Assign { name, index: None, value });
                        }
                    }
                }
                self.expect(";")?;
            }
            "const" | "int" | "uint" | "float" | "angle" | "bool" => {
                self.bump();
                let kind = if word == "const" { self.ident("the constant's type")? } else { word.clone() };
                if self.eat("[") {
                    self.expr()?;
                    self.expect("]")?;
                }
                let name = self.ident("the variable name")?;
                let from = self.i + 1;
                let mut init = if self.eat("=") { Some(self.expr()?) } else { None };
                // (if somebody changed the value, the formula is no longer about it)
                if let Some((written, formula)) = self.formula.take() {
                    let now = &self.toks[from.min(self.i)..self.i];
                    if now.len() + 1 == written.len() && now.iter().zip(&written).all(|(a, b)| a.0 == b.0) {
                        init = Some(formula);
                    }
                }
                self.declare_int(&name, matches!(kind.as_str(), "int" | "uint" | "bool"));
                if kind == "bool" { self.bools.insert(name.clone()); } else { self.bools.remove(&name); }
                self.arrays.remove(&name);
                self.expect(";")?;
                // Is it assigned to later on? Then it lives at run time.
                // So does one that starts with something measured.
                let measured = init.as_ref().is_some_and(|e| mentions(e, &|n| self.runtime.contains(n) || self.cregs.contains_key(n)));
                let runtime = word != "const" && (init.is_none() || measured || self.mutable.contains(&name));
                if runtime { self.runtime.insert(name.clone()); } else { self.runtime.remove(&name); }
                match (runtime, init) {
                    (false, Some(value)) if word == "const" && self.params.contains(&name) => push(out, StmtKind::Param { name, value }),
                    (false, Some(value)) => push(out, StmtKind::Let { name, value }),
                    (_, init) if matches!(word.as_str(), "float" | "angle") => {
                        let _ = init;
                        return self.unsupported(pos, &format!("a `{word}` variable that changes at run time (there are only integers at run time)"),
                            &format!("To turn by an angle that depends on a measurement, use `if`: `if (c[0] == 1) {{ rz(pi / 4) q[0]; }}`. To change it in each turn of a loop, work it out: `for int k in [0:3] {{ rz(pi * k / 8) q[0]; }}`. If `{name}` never changes, write `const {word} {name} = …;`"));
                    }
                    (_, init) => push(out, StmtKind::Int { name, size: None, init }),
                }
            }
            "array" => {
                // `array[int[32], n] name;` or `… = {1, 2, 3};`
                self.bump();
                self.expect("[")?;
                let kind = self.ident("the element type")?;
                if self.eat("[") {
                    self.expr()?;
                    self.expect("]")?;
                }
                self.expect(",")?;
                let size = self.expr()?;
                if self.is(",") {
                    return self.unsupported(pos, "an array with more than one dimension", "Put its rows one after another in a single one: `array[int[32], 6] a = {1, 2, 3, 4, 5, 6};` and read `a[3 * row + column]`");
                }
                self.expect("]")?;
                let name = self.ident("the array name")?;
                self.declare_int(&name, matches!(kind.as_str(), "int" | "uint" | "bool"));
                self.arrays.insert(name.clone());
                let mutable = self.mutable.contains(&name);
                if mutable { self.runtime.insert(name.clone()); } else { self.runtime.remove(&name); }
                if self.is("=") && !mutable && self.blocks == 0 {
                    // Nothing changes it: its values are known when compiling.
                    self.bump();
                    self.expect("{")?;
                    let mut items = Vec::new();
                    while !self.is("}") {
                        items.push(self.expr()?);
                        if !self.eat(",") {
                            break;
                        }
                    }
                    self.expect("}")?;
                    self.expect(";")?;
                    push(out, StmtKind::LetArray { name, items });
                    return Ok(());
                }
                push(out, StmtKind::Int { name: name.clone(), size: Some(size), init: None });
                if self.eat("=") {
                    self.expect("{")?;
                    let mut k = 0.0;
                    while !self.is("}") {
                        let value = self.expr()?;
                        // (memory starts at zero in `.qr2`)
                        if self.keep.is_none() || self.blocks > 0 || !matches!(value, Expr::Num(v) if v == 0.0) {
                            push(out, StmtKind::Assign { name: name.clone(), index: Some(num(k)), value });
                        }
                        k += 1.0;
                        if !self.eat(",") {
                            break;
                        }
                    }
                    self.expect("}")?;
                }
                self.expect(";")?;
            }
            "input" => {
                self.bump();
                let kind = self.ident("the parameter type")?;
                if self.eat("[") {
                    self.expr()?;
                    self.expect("]")?;
                }
                let name = self.ident("the parameter name")?;
                self.declare_int(&name, matches!(kind.as_str(), "int" | "uint" | "bool"));
                self.expect(";")?;
                let default = self.defaults.get(&name).copied().unwrap_or(0.0);
                push(out, StmtKind::Param { name, value: num(default) });
            }
            "gate" => {
                let name = self.gate_definition()?;
                if self.keep.as_ref().is_some_and(|k| k.gates.contains(&name)) {
                    let GateDef { params, qubits, body } = self.gates[&name].clone();
                    push(out, StmtKind::Def { name, params, qargs: qubits, body });
                }
            }
            "measure" => {
                self.bump();
                let q = self.qarg()?;
                if !self.eat("->") {
                    return Err(Diag::new(pos, "measurement without a destination: write `c = measure q;` (or `measure q -> c;`)"));
                }
                let c = self.carg()?;
                self.expect(";")?;
                push(out, StmtKind::Measure { q, c, reset: false });
            }
            "reset" => {
                self.bump();
                let q = self.qarg()?;
                self.expect(";")?;
                // `c = measure q; reset q;` is exactly the native `measure_reset`:
                // it is merged into a single operation (one measurement, not two).
                if let Some(Stmt { kind: StmtKind::Measure { q: measured, reset: reset @ false, .. }, .. }) = out.last_mut() {
                    let same = match (&measured.sel, &q.sel) {
                        (Sel::All, Sel::All) => true,
                        (Sel::Index(a), Sel::Index(b)) => same_expr(a, b),
                        (Sel::Range(a, b), Sel::Range(c, d)) => same_expr(a, c) && same_expr(b, d),
                        _ => false,
                    };
                    if measured.name == q.name && same {
                        *reset = true;
                        return Ok(());
                    }
                }
                self.needs_reset_bit = true;
                let sink = QArg { name: RESET_BIT.into(), sel: Sel::Index(num(0.0)), pos };
                match self.whole_register(&q) {
                    // (the compiler leaves them all in the same bit)
                    Some(_) if self.keep.is_some() => push(out, StmtKind::Measure { q, c: QArg { sel: Sel::All, ..sink }, reset: true }),
                    Some(size) => {
                        let var = self.fresh("r");
                        let one = QArg { sel: Sel::Index(Expr::Ident(var.clone(), pos)), ..q };
                        let body = vec![Stmt { kind: StmtKind::Measure { q: one, c: sink, reset: true }, pos }];
                        push(out, StmtKind::For { var, lo: num(0.0), hi: size, body });
                    }
                    None => push(out, StmtKind::Measure { q, c: sink, reset: true }),
                }
            }
            "barrier" => {
                self.bump();
                self.qargs()?;
                self.expect(";")?;
            }
            "if" => self.if_stmt(out)?,
            "for" => self.for_stmt(out)?,
            "while" => {
                self.bump();
                self.expect("(")?;
                let cond = self.cond_term()?;
                self.expect(")")?;
                let body = self.body()?;
                push(out, StmtKind::While { cond, body });
            }
            "switch" => {
                self.bump();
                self.expect("(")?;
                let value = self.expr()?;
                self.expect(")")?;
                self.expect("{")?;
                let (mut cases, mut default) = (Vec::new(), None);
                while !self.eat("}") {
                    let at = self.pos();
                    match self.ident("`case` or `default`")?.as_str() {
                        "case" => {
                            let mut values = vec![self.expr()?];
                            while self.eat(",") {
                                values.push(self.expr()?);
                            }
                            cases.push((values, self.body()?));
                        }
                        "default" if default.is_none() => default = Some(self.body()?),
                        other => return Err(Diag::new(at, format!("inside `switch` expected `case` or a single `default`, not `{other}`"))),
                    }
                }
                push(out, StmtKind::Switch { value, cases, default });
            }
            "def" => self.def_definition(out)?,
            // Timing and calibrations: they describe HOW it runs on a chip, not
            // WHAT the circuit does. In a noiseless simulation they do not change the
            // state, so they are accepted and skipped.
            "delay" | "duration" | "stretch" | "defcalgrammar" => {
                // Up to the `;` that ends it, not one inside `durationof({ x $0; })`.
                let mut depth = 0i32;
                while (depth > 0 || !self.is(";")) && *self.peek() != T::Eof {
                    match self.bump() {
                        T::Sym("{" | "(") => depth += 1,
                        T::Sym("}" | ")") => depth -= 1,
                        _ => {}
                    }
                }
                self.expect(";")?;
            }
            "defcal" | "cal" => {
                while !self.is("{") && *self.peek() != T::Eof {
                    self.bump();
                }
                self.expect("{")?;
                let mut depth = 1;
                while depth > 0 {
                    match self.bump() {
                        T::Sym("{") => depth += 1,
                        T::Sym("}") => depth -= 1,
                        T::Eof => return Err(Diag::new(pos, format!("missing `}}` to close the `{word}` block"))),
                        _ => {}
                    }
                }
            }
            "box" => {
                // A box only groups things for the timing scheduler: its contents are what count.
                self.bump();
                if self.eat("[") {
                    self.expr()?;
                    self.expect("]")?;
                }
                let body = self.body()?;
                out.extend(body);
            }
            "extern" => return self.unsupported(pos, "`extern` (a function that runs outside the program)", "Write it here as a subroutine, `def f(int[32] n) -> int[32] { return n + 1; }`, or do that part after the run, with its results"),
            "return" => return self.unsupported(pos, "`return` outside the end of a `def … -> type`", "Leave a single one, as the last statement: `def flip(qubit q) -> bit { x q; return measure q; }`"),
            "break" | "continue" | "end" | "let" | "opaque" | "complex" => {
                let how = match word.as_str() {
                    "break" => "Put the reason to stop in the condition: `bool more = true; while (more) { … if (c == 1) { more = false; } }`",
                    "continue" => "Put the rest of the turn inside an `if`: `for int i in [0:3] { if (i != 2) { … } }`",
                    "end" => "Put what comes after it inside an `if`: `if (c == 0) { … }`",
                    "let" => "Declare the alias outside the gate or the block, `let pair = q[0:1];`",
                    "opaque" => "Say what the gate does, in terms of others: `gate mine(t) a, b { cx a, b; rz(t) b; }`",
                    _ => "Keep the real and the imaginary part apart: `const float re = 0.6; const float im = 0.8;`",
                };
                return self.unsupported(pos, &format!("`{word}`"), how);
            }
            _ if self.defs.contains_key(&word) => {
                // Subroutine call: `name(arg, arg, …);`, classical arguments and qubits mixed.
                self.bump();
                let signature = self.defs[&word].clone();
                if !self.is("(") {
                    let mut qubits = 0..;
                    let args: Vec<String> = signature.iter().map(|quantum| if *quantum { format!("q[{}]", qubits.next().unwrap_or(0)) } else { "1".into() }).collect();
                    return Err(Diag::new(pos, format!("`{word}` is a subroutine (`def`), not a gate: its arguments go between brackets, separated by commas, as in `{word}({});`", args.join(", "))));
                }
                self.expect("(")?;
                let (mut params, mut args) = (Vec::new(), Vec::new());
                for (k, is_qubit) in signature.iter().enumerate() {
                    if k > 0 {
                        self.expect(",")?;
                    }
                    if *is_qubit {
                        args.push(self.qarg()?);
                    } else {
                        params.push(self.expr()?);
                    }
                }
                self.expect(")")?;
                self.expect(";")?;
                push(out, StmtKind::Gate { name: word, params, args });
            }
            _ if self.cregs.contains_key(&word) && self.formals.is_none() => {
                // `c = measure q;` or `c[i] = measure q[j];`
                let c = self.carg()?;
                self.expect("=")?;
                if !self.is_id("measure") {
                    // `c = 5;` / `c[0] = 1;`: run-time classical assignment.
                    let index = match &c.sel {
                        Sel::All => None,
                        Sel::Index(i) => Some(i.clone()),
                        Sel::Range(..) => return self.unsupported(pos, "assigning to a range of bits", "Assign them one at a time, `c[0] = 1; c[1] = 0;`, or the whole register, `c = \"01\";`"),
                    };
                    let value = self.expr()?;
                    self.expect(";")?;
                    push(out, StmtKind::Assign { name: c.name, index, value });
                    return Ok(());
                }
                self.bump();
                let q = self.qarg()?;
                self.expect(";")?;
                push(out, StmtKind::Measure { q, c, reset: false });
            }
            _ if self.mutable.contains(&word) && matches!(self.peek_at(1), T::Sym("=" | "+=" | "-=" | "*=" | "/=" | "++" | "[")) => {
                // `i = i + 1;`, `i += 2;`, `i++;`, `a[k] = 0;`
                self.bump();
                let index = if self.eat("[") {
                    let index = self.expr()?;
                    self.expect("]")?;
                    Some(index)
                } else {
                    None
                };
                let current = match &index {
                    Some(i) => Expr::Index(word.clone(), Box::new(i.clone()), pos),
                    None => Expr::Ident(word.clone(), pos),
                };
                let value = match self.bump() {
                    T::Sym("=") => self.expr()?,
                    T::Sym("++") => bin(current, "+", num(1.0), pos),
                    T::Sym(op @ ("+=" | "-=" | "*=" | "/=")) => {
                        let rhs = self.expr()?;
                        bin(current, &op[..1], rhs, pos)
                    }
                    _ => return Err(Diag::new(pos, format!("expected an assignment after `{word}`"))),
                };
                self.expect(";")?;
                push(out, StmtKind::Assign { name: word, index, value });
            }
            _ => self.gate_call(out)?,
        }
        Ok(())
    }

    fn declare(&mut self, out: &mut Vec<Stmt>, pos: Pos, quantum: bool, name: String, size: Option<Expr>) -> PResult<()> {
        if quantum && self.physical.is_some() {
            return Err(Diag::new(pos, "a program that uses physical qubits (`$0`, `$1`…) cannot also declare qubits"));
        }
        let one = size.clone().unwrap_or(num(1.0));
        if !quantum && self.blocks > 0 && literal(&one).is_some() {
            let known = self.inner_bits.iter().any(|s| matches!(&s.kind, StmtKind::CReg { name: n, size } if *n == name && literal(size) == literal(&one)));
            if known || !self.cregs.contains_key(&name) {
                if !known {
                    self.inner_bits.push(Stmt { kind: StmtKind::CReg { name: name.clone(), size: one }, pos });
                }
                self.cregs.insert(name, size);
                return Ok(());
            }
        }
        let kind = if quantum {
            self.qregs.insert(name.clone(), size);
            StmtKind::QReg { name, size: one }
        } else {
            self.cregs.insert(name.clone(), size);
            StmtKind::CReg { name, size: one }
        };
        out.push(Stmt { kind, pos });
        Ok(())
    }

    /// Reference to a classical bit or register (same form as a quantum operand).
    fn carg(&mut self) -> PResult<QArg> {
        let formals = self.formals.take();
        let c = self.qarg();
        self.formals = formals;
        c
    }

    /// IDE extensions. Foreign pragmas are ignored, as the standard requires.
    fn pragma(&mut self, text: &str, pos: Pos, out: &mut Vec<Stmt>) -> PResult<()> {
        let Some(rest) = text.strip_prefix("qr2").filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)) else { return Ok(()) };
        let rest = rest.trim();
        let (command, arg) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(c, a)| (c, a.trim()));
        let quoted = |s: &str| -> PResult<String> {
            let inner = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).ok_or_else(|| Diag::new(pos, "expected a quoted string"))?;
            Ok(inner.replace("\\n", "\n").replace("\\\"", "\"").replace("\\\\", "\\"))
        };
        match command {
            "breakpoint" => out.push(Stmt { kind: StmtKind::Breakpoint(quoted(arg)?), pos }),
            "ui" => {
                let (name, file) = arg.split_once(char::is_whitespace).ok_or_else(|| Diag::new(pos, "usage: `// @qr2 ui name \"file.html\"`"))?;
                if let Some(html) = file.trim_start().strip_prefix("\"\"\"") {
                    out.push(Stmt { kind: StmtKind::Ui { name: name.to_string(), source: UiSource::Inline(html.into()), source_pos: pos }, pos });
                    return Ok(());
                }
                out.push(Stmt { kind: StmtKind::Ui { name: name.to_string(), source: UiSource::File(quoted(file.trim())?), source_pos: pos }, pos });
            }
            "default" => {
                let parsed = arg.split_once(char::is_whitespace).and_then(|(name, v)| Some((name, v.trim().parse::<f64>().ok()?)));
                let (name, value) = parsed.ok_or_else(|| Diag::new(pos, "usage: `// @qr2 default name 1.5` (before the corresponding `input`)"))?;
                self.defaults.insert(name.to_string(), value);
            }
            "param" => {
                self.params.insert(arg.split_whitespace().next().unwrap_or("").to_string());
            }
            // The `.qr2` of what follows, up to `end`: only for the way back.
            "source" => {
                if let Some(keep) = &mut self.keep {
                    keep.open = Some((pos, arg.trim_start_matches("\"\"\"").to_string()));
                }
            }
            "end" => {
                if let Some(keep) = &mut self.keep {
                    keep.sources.extend(keep.open.take().map(|(from, text)| Source { from, to: pos, text }));
                }
            }
            // `formula <value> <- <.qr2 expression>`: how the next constant was worked out.
            "formula" => {
                let (written, formula) = arg.split_once(" <- ").ok_or_else(|| Diag::new(pos, "usage: `// @qr2 formula 8 <- max(steps, 1)` (before the constant that is worth 8)"))?;
                let toks = crate::lexer::lex(formula).map_err(|e| Diag::new(pos, e.msg))?;
                let mut e = crate::parser::Parser::new(toks).expr().map_err(|e| Diag::new(pos, e.msg))?;
                if let Some(keep) = &self.keep {
                    rename(&mut e, &|n| keep.how.name(n));
                }
                self.formula = Some((lex(written)?, e));
            }
            other => return Err(Diag::new(pos, format!("unknown directive `@qr2 {other}` (available: breakpoint, ui, default, param, formula, source, end)"))),
        }
        Ok(())
    }

    // ------------------------------------------------------------ control
    fn if_stmt(&mut self, out: &mut Vec<Stmt>) -> PResult<()> {
        let pos = self.pos();
        self.bump();
        self.expect("(")?;
        let cond = self.cond_term()?;
        self.expect(")")?;
        let body = self.body()?;
        let otherwise = if self.is_id("else") {
            self.bump();
            Some(self.body()?)
        } else {
            None
        };
        // The elaborator decides: if the condition is known at compile time it picks a
        // branch; if it depends on a measurement, it is a run-time jump.
        out.push(Stmt { kind: StmtKind::If { cond, body, otherwise }, pos });
        Ok(())
    }

    /// A condition: a lone bit (`c[0]`) is equivalent to `c[0] == 1`, and a register to `c != 0`.
    fn cond_term(&mut self) -> PResult<Expr> {
        let pos = self.pos();
        let e = self.expr()?;
        Ok(match &e {
            _ if !self.classical_ref(&e) => e,
            Expr::Ident(name, _) if self.cregs[name].as_ref().is_some_and(|n| literal(n) != Some(1.0)) => bin(e, "!=", num(0.0), pos),
            _ => bin(e, "==", num(1.0), pos),
        })
    }

    /// Does `e` name a classical bit or register?
    fn classical_ref(&self, e: &Expr) -> bool {
        match e {
            Expr::Ident(name, _) | Expr::Index(name, _, _) => self.cregs.contains_key(name),
            _ => false,
        }
    }

    /// `def name(qubit a, qubit[n] r, int k) { … }`
    fn def_definition(&mut self, out: &mut Vec<Stmt>) -> PResult<()> {
        let pos = self.pos();
        self.bump();
        let name = self.ident("the subroutine name")?;
        self.expect("(")?;
        let (mut params, mut qargs, mut signature) = (Vec::new(), Vec::new(), Vec::new());
        // Inside, an argument hides the register or variable of the same name.
        let (qregs, cregs, ints, mut outer_names) = (self.qregs.clone(), self.cregs.clone(), self.ints.clone(), Vec::new());
        while !self.is(")") {
            let kind = self.ident("the argument type")?;
            let mut size = None;
            if self.eat("[") {
                size = Some(self.expr()?);
                self.expect("]")?;
            }
            let mut arg = self.ident("the argument name")?;
            match kind.as_str() {
                "qubit" => {
                    self.qregs.insert(arg.clone(), size);
                    self.cregs.remove(&arg);
                    qargs.push(arg);
                    signature.push(true);
                }
                "int" | "uint" | "float" | "angle" | "bool" | "const" => {
                    self.cregs.remove(&arg);
                    arg = self.own_name(arg, &mut outer_names);
                    self.declare_int(&arg, matches!(kind.as_str(), "int" | "uint" | "bool"));
                    params.push(arg);
                    signature.push(false);
                }
                other => return self.unsupported(pos, &format!("an argument of type `{other}` in a `def`"), match other {
                    "bit" | "creg" => "Look at the bit outside, and call the subroutine if it is needed: `if (c[0] == 1) { f(q[0]); }`",
                    "qreg" => "Write `qubit[4] r` for a register of qubits",
                    _ => "The arguments can be `qubit`, `int`, `uint`, `float`, `angle` and `bool`: `def f(float t, qubit[2] r) { rx(t) r; }`",
                }),
            }
            if !self.eat(",") {
                break;
            }
        }
        self.expect(")")?;
        if self.is("->") {
            return self.unsupported(pos, "a `def` that returns a value here", "Define it outside any block, and end it with its `return`: `def look(qubit q) -> bit { return measure q; }`");
        }
        // Registered before reading the body: that way the recursion error comes from
        // the compiler, with a clear message.
        self.defs.insert(name.clone(), signature);
        let blocks = std::mem::take(&mut self.blocks);
        let body = self.block()?;
        self.blocks = blocks;
        (self.qregs, self.cregs, self.ints) = (qregs, cregs, ints);
        self.restore_names(outer_names);
        out.push(Stmt { kind: StmtKind::Def { name, params, qargs, body }, pos });
        Ok(())
    }

    fn for_stmt(&mut self, out: &mut Vec<Stmt>) -> PResult<()> {
        let pos = self.pos();
        self.bump();
        // `for uint i in …` or `for uint[8] i in …`: the type is optional for us.
        let mut whole = true;
        if matches!(self.peek_at(1), T::Id(_) | T::Sym("[")) && !matches!(self.peek_at(1), T::Id(w) if w == "in") {
            whole = !(self.is_id("float") || self.is_id("angle"));
            self.bump();
            if self.eat("[") {
                self.expr()?;
                self.expect("]")?;
            }
        }
        let var = self.ident("the `for` variable")?;
        self.expect_id("in")?;
        if self.eat("{") {
            // Discrete set: one copy of the body per value.
            let mut values = Vec::new();
            while !self.is("}") {
                values.push(self.expr()?);
                if !self.eat(",") {
                    break;
                }
            }
            self.expect("}")?;
            let (var, body) = self.loop_body(var, whole)?;
            if self.keep.is_some() && values.iter().all(|v| literal(v).is_some()) {
                let (list, k) = (self.fresh("values"), self.fresh("k"));
                let value = Expr::Index(list.clone(), Box::new(Expr::Ident(k.clone(), pos)), pos);
                let mut scoped = vec![Stmt { kind: StmtKind::Let { name: var, value }, pos }];
                scoped.extend(body);
                let hi = Expr::Call("len".into(), vec![Expr::Ident(list.clone(), pos)], pos);
                out.push(Stmt { kind: StmtKind::LetArray { name: list, items: values }, pos });
                out.push(Stmt { kind: StmtKind::For { var: k, lo: num(0.0), hi, body: scoped }, pos });
                return Ok(());
            }
            self.grow(Size::of(&body).nodes.saturating_mul(values.len()), pos)?;
            for value in values {
                let mut scoped = vec![Stmt { kind: StmtKind::Let { name: var.clone(), value }, pos }];
                scoped.extend(body.iter().cloned());
                out.push(Stmt { kind: StmtKind::If { cond: num(1.0), body: scoped, otherwise: None }, pos });
            }
            return Ok(());
        }
        self.expect("[")?;
        let lo = self.expr()?;
        self.expect(":")?;
        let second = self.expr()?;
        let third = if self.eat(":") { Some(self.expr()?) } else { None };
        self.expect("]")?;
        let (var, body) = self.loop_body(var, whole)?;
        // A range that may start or end below zero goes the general way.
        let plain = matches!(lo, Expr::Num(v) if v >= 0.0) && !matches!(second, Expr::Neg(_)) || self.keep.as_ref().is_some_and(|k| !k.how.below_zero);
        let (second, third) = if third.is_none() && !plain { (num(1.0), Some(second)) } else { (second, third) };
        let kind = match third {
            // [lo:hi] inclusive → lo..hi+1
            None => StmtKind::For { var, lo, hi: bin(second, "+", num(1.0), pos), body },
            // [lo:step:hi] → k in 0..count, with i = lo + k·step
            // Backwards: `.qr2` counts up.
            Some(hi) if self.keep.as_ref().is_some_and(|k| !k.how.below_zero) && literal(&second) == Some(-1.0) => {
                let k = self.fresh("k");
                let count = match &hi {
                    Expr::Num(v) if *v == 0.0 => bin(lo.clone(), "+", num(1.0), pos),
                    hi => bin(bin(lo.clone(), "-", hi.clone(), pos), "+", num(1.0), pos),
                };
                let value = bin(lo, "-", Expr::Ident(k.clone(), pos), pos);
                let mut scoped = vec![Stmt { kind: StmtKind::Let { name: var, value }, pos }];
                scoped.extend(body);
                StmtKind::For { var: k, lo: num(0.0), hi: count, body: scoped }
            }
            Some(hi) => {
                let k = self.fresh("k");
                let steps = bin(bin(hi, "-", lo.clone(), pos), "/", second.clone(), pos);
                let count = Expr::Call("max".into(), vec![bin(Expr::Call("floor".into(), vec![steps], pos), "+", num(1.0), pos), num(0.0)], pos);
                let value = bin(lo, "+", bin(Expr::Ident(k.clone(), pos), "*", second, pos), pos);
                let mut scoped = vec![Stmt { kind: StmtKind::Let { name: var, value }, pos }];
                scoped.extend(body);
                StmtKind::For { var: k, lo: num(0.0), hi: count, body: scoped }
            }
        };
        out.push(Stmt { kind, pos });
        Ok(())
    }

    /// The name an inner variable gets. It changes when the body of a gate could
    /// confuse it with another variable: gates are expanded in the place of the call.
    fn own_name(&mut self, name: String, outer: &mut Vec<(String, Option<String>)>) -> String {
        let new = if self.keep.is_none() && (self.formals.is_some() || self.gate_names.contains(&name)) { self.fresh(&name) } else { name.clone() };
        outer.push((name.clone(), self.renamed.insert(name, new.clone())));
        new
    }
    fn restore_names(&mut self, outer: Vec<(String, Option<String>)>) {
        for (name, before) in outer.into_iter().rev() {
            match before {
                Some(b) => self.renamed.insert(name, b),
                None => self.renamed.remove(&name),
            };
        }
    }
    /// The body of a `for`, with its variable: it hides a register of the same name.
    fn loop_body(&mut self, var: String, whole: bool) -> PResult<(String, Vec<Stmt>)> {
        let (mut outer, cregs, ints, bools) = (Vec::new(), self.cregs.clone(), self.ints.clone(), self.bools.clone());
        let runtime = self.runtime.clone();
        self.runtime.remove(&var);
        self.cregs.remove(&var);
        self.bools.remove(&var);
        let var = self.own_name(var, &mut outer);
        self.declare_int(&var, whole);
        let body = self.body()?;
        self.restore_names(outer);
        (self.cregs, self.ints, self.bools, self.runtime) = (cregs, ints, bools, runtime);
        Ok((var, body))
    }

    /// Counts what expanding gates and sets adds to the program.
    fn grow(&mut self, nodes: usize, pos: Pos) -> PResult<()> {
        self.expanded = self.expanded.saturating_add(nodes);
        if self.expanded > MAX_EXPANDED {
            return Err(Diag::new(pos, "the program is too large once its gates are expanded"));
        }
        Ok(())
    }

    // ------------------------------------------------------------ gates
    fn gate_definition(&mut self) -> PResult<String> {
        let pos = self.pos();
        self.bump();
        let name = self.ident("the gate name")?;
        let mut params = Vec::new();
        if self.eat("(") {
            while !self.is(")") {
                params.push(self.ident("a parameter")?);
                if !self.eat(",") {
                    break;
                }
            }
            self.expect(")")?;
        }
        let mut qubits = Vec::new();
        while !self.is("{") {
            qubits.push(self.ident("a formal qubit")?);
            if !self.eat(",") {
                break;
            }
        }
        if qubits.is_empty() {
            return Err(Diag::new(pos, format!("gate `{name}` declares no qubits: name them after it, as in `gate {name} a, b {{ cx a, b; }}`")));
        }
        // The parameters of a gate are angles, whatever a variable of that name is.
        // Each gets a name of its own: another gate that this one calls may use
        // a constant with the same name.
        let (outside, mut outer) = (self.ints.clone(), Vec::new());
        self.formals = Some(qubits.clone());
        for p in &mut params {
            *p = self.own_name(std::mem::take(p), &mut outer);
            self.declare_int(p, false);
        }
        let body = self.body();
        self.formals = None;
        self.restore_names(outer);
        self.ints = outside;
        let body = body?;
        names_in(&body, &mut self.gate_names);
        if let Some(keep) = self.keep.as_mut().filter(|_| !crate::elab::KNOWN_GATES.contains(&name.as_str())) {
            keep.gates.insert(name.clone());
        }
        self.gates.insert(name.clone(), GateDef { params, qubits, body });
        self.own_gates.insert(name.clone());
        Ok(name)
    }

    fn modifiers(&mut self) -> PResult<Vec<Modifier>> {
        let mut mods = Vec::new();
        loop {
            let pos = self.pos();
            let word = match self.peek() {
                T::Id(w) if matches!(w.as_str(), "ctrl" | "negctrl" | "inv" | "pow") => w.clone(),
                _ => return Ok(mods),
            };
            self.bump();
            let arg = if self.eat("(") {
                // `pow(1/2) @ x` is how the standard defines `sx`: a real quotient.
                let whole_division = std::mem::replace(&mut self.whole_division, false);
                let e = self.expr()?;
                self.whole_division = whole_division;
                self.expect(")")?;
                Some(e)
            } else {
                None
            };
            if !self.eat("@") {
                return Err(misused(&word, pos));
            }
            mods.push(match (word.as_str(), arg) {
                ("inv", None) => Modifier::Inv,
                ("pow", Some(k)) => Modifier::Pow(k),
                ("ctrl" | "negctrl", arg) => {
                    let n = match arg {
                        None => 1,
                        Some(Expr::Num(v)) if v >= 1.0 && v.fract() == 0.0 => v as usize,
                        Some(_) => return Err(Diag::new(pos, format!("`{word}(n)` expects a literal integer >= 1, as in `{word}(2) @ x q[0], q[1], q[2];`"))),
                    };
                    Modifier::Ctrl { n, negated: word == "negctrl" }
                }
                _ => return Err(misused(&word, pos)),
            });
        }
    }

    /// `[modifiers @] name[(params)] operands;`
    fn gate_call(&mut self, out: &mut Vec<Stmt>) -> PResult<()> {
        let pos = self.pos();
        let mut mods = self.modifiers()?;
        let name = self.ident("a gate")?;
        let mut params = Vec::new();
        if self.eat("(") {
            while !self.is(")") {
                params.push(self.expr()?);
                if !self.eat(",") {
                    break;
                }
            }
            self.expect(")")?;
        }
        let mut args = self.qargs()?;
        self.expect(";")?;

        // Broadcast: `h q;` or `cx a, b;` with whole registers = one application per index.
        let mut broadcast: Option<(String, Expr)> = None;
        // `.qr2` does the same with its own gates, when all of them are whole or only the target is.
        let several: Vec<bool> = args.iter().map(|q| self.several(q).is_some()).collect();
        let as_is = self.keep.as_ref().is_some_and(|k| !k.gates.contains(&name))
            && matches!(name.as_str(), "x" | "y" | "z" | "h" | "s" | "sdg" | "t" | "tdg" | "sx" | "rx" | "ry" | "rz" | "p" | "phase" | "cx" | "cy" | "cz" | "cp" | "id")
            && match several.split_last() {
                Some((last, rest)) if !mods.is_empty() || rest.is_empty() => *last && !rest.contains(&true),
                _ => !several.contains(&false),
            };
        for i in if as_is { 0..0 } else { 0..args.len() } {
            if let Some((first, size)) = self.several(&args[i]) {
                let var = match &broadcast {
                    Some((var, other)) => {
                        if let (Some(a), Some(b)) = (literal(other), literal(&size)) {
                            if a != b {
                                return Err(Diag::new(args[i].pos, format!("registers of different sizes ({a} and {b}): `{name}` is applied qubit by qubit, so they must match")));
                            }
                        }
                        var.clone()
                    }
                    None => {
                        let var = self.fresh("b");
                        broadcast = Some((var.clone(), size));
                        var
                    }
                };
                let k = Expr::Ident(var, pos);
                args[i].sel = Sel::Index(if literal(&first) == Some(0.0) { k } else { bin(first, "+", k, pos) });
            }
        }

        // Each `ctrl(n) @` takes the first n remaining operands.
        let wanted: usize = mods.iter().map(|m| if let Modifier::Ctrl { n, .. } = m { *n } else { 0 }).fold(0, usize::saturating_add);
        if wanted > args.len() {
            return Err(Diag::new(pos, format!("the modifiers require {wanted} control qubit(s) and there are only {} operand(s): the controls go first and the qubits of the gate after them, as in `ctrl(2) @ x q[0], q[1], q[2];`", args.len())));
        }
        let rest = args.split_off(wanted);
        if rest.is_empty() && name != "gphase" {
            return Err(Diag::new(pos, format!("`{name}` was left without qubits: check the operands and the control qubits the modifiers require. The controls go first and the qubits of the gate after them, as in `ctrl(2) @ x q[0], q[1], q[2];`")));
        }
        // Modifiers are applied from the inside out (the rightmost one first);
        // controls are handed out from left to right.
        let mut controls = args.into_iter();
        let mut groups: Vec<Vec<QArg>> = mods.iter().map(|m| if let Modifier::Ctrl { n, .. } = m { controls.by_ref().take(*n).collect() } else { Vec::new() }).collect();

        let mut stmts = {
            let base = if name == "gphase" {
                self.global_phase(params, &rest, &mut mods, &mut groups, pos)?
            } else {
                self.apply(&name, params, rest, pos)?
            };
            let mut stmts = base;
            for m in mods.iter().rev() {
                let group = groups.pop().unwrap_or_default();
                let size = Size::of(&stmts);
                size.check(pos)?;
                self.grow(size.nodes, pos)?;
                stmts = match m {
                    Modifier::Inv => vec![Stmt { kind: StmtKind::Inv { body: stmts }, pos }],
                    Modifier::Pow(k) => vec![Stmt { kind: StmtKind::Power { k: k.clone(), body: stmts }, pos }],
                    Modifier::Ctrl { negated, .. } => {
                        controlled(group, *negated, stmts, pos)
                    }
                };
            }
            stmts
        };

        match broadcast {
            Some((var, size)) => out.push(Stmt { kind: StmtKind::For { var, lo: num(0.0), hi: size, body: std::mem::take(&mut stmts) }, pos }),
            None => out.append(&mut stmts),
        }
        Ok(())
    }

    /// `gphase(γ)`: unobservable without controls. Its innermost control turns it
    /// into a phase on that control, which is a gate like any other for the
    /// modifiers left in `mods`.
    fn global_phase(&mut self, params: Vec<Expr>, rest: &[QArg], mods: &mut Vec<Modifier>, groups: &mut Vec<Vec<QArg>>, pos: Pos) -> PResult<Vec<Stmt>> {
        let Ok([mut angle]) = <[Expr; 1]>::try_from(params) else { return Err(Diag::new(pos, "`gphase(γ)` expects one parameter and no qubits, as in `gphase(pi / 4);`")) };
        if !rest.is_empty() {
            return Err(Diag::new(pos, "`gphase(γ)` expects one parameter and no qubits, as in `gphase(pi / 4);`"));
        }
        while let Some(m) = mods.pop() {
            let mut group = groups.pop().unwrap_or_default();
            match m {
                Modifier::Inv => angle = Expr::Neg(Box::new(angle)),
                Modifier::Pow(k) => angle = bin(angle, "*", k, pos),
                Modifier::Ctrl { negated, .. } => {
                    let all = group.clone();
                    let Some(target) = group.pop() else { break };
                    let phase = vec![Stmt { kind: StmtKind::Gate { name: "p".into(), params: vec![angle], args: vec![target] }, pos }];
                    let phase = if group.is_empty() { phase } else { controlled(group, false, phase, pos) };
                    return Ok(if negated { between_flips(all, phase, pos) } else { phase });
                }
            }
        }
        // Inside a `gate` it is tied to its first qubit, so that an outer
        // `ctrl @` turns it into a relative phase (as it should be).
        let Some(first) = self.formals.as_ref().and_then(|f| f.first()).cloned() else { return Ok(Vec::new()) };
        Ok(vec![Stmt { kind: StmtKind::Gate { name: "gphase".into(), params: vec![angle], args: vec![QArg { name: first, sel: Sel::All, pos }] }, pos }])
    }

    /// One gate application without modifiers → AST statements.
    fn apply(&mut self, name: &str, params: Vec<Expr>, args: Vec<QArg>, pos: Pos) -> PResult<Vec<Stmt>> {
        let gate = |name: &str, params: Vec<Expr>, args: Vec<QArg>| Stmt { kind: StmtKind::Gate { name: name.to_string(), params, args }, pos };
        let ctrl = |controls: Vec<QArg>, body: Vec<Stmt>| Stmt { kind: StmtKind::Ctrl { controls, body }, pos };
        let shape = |np: usize, nq: usize| -> PResult<()> {
            if params.len() == np && args.len() == nq {
                Ok(())
            } else {
                Err(Diag::new(pos, format!("`{name}` expects {np} parameter(s) and {nq} qubit(s); got {} and {}{}", params.len(), args.len(), example(name, np, nq))))
            }
        };
        // User definitions take priority over the built-in ones
        // (Qiskit usually redefines the non-standard ones in the file).
        // The Fourier transform of `qr2.inc` is the one of the language.
        if self.library && !self.own_gates.contains(name) && name.starts_with("qft_") && library_names().contains(name) {
            shape(0, name[4..].parse().unwrap_or(0))?;
            return Ok(vec![gate("qft", params, args)]);
        }
        if let Some(def) = self.gates.get(name).cloned() {
            if def.params.len() != params.len() || def.qubits.len() != args.len() {
                return Err(Diag::new(
                    pos,
                    format!("`{name}` expects {} parameter(s) and {} qubit(s); got {} and {}{}", def.params.len(), def.qubits.len(), params.len(), args.len(), example(name, def.params.len(), def.qubits.len())),
                ));
            }
            if self.keep.as_ref().is_some_and(|k| k.gates.contains(name)) {
                return Ok(vec![gate(name, params, args)]);
            }
            // Checked before copying: gates that call each other twice would
            // otherwise double the program at every level.
            let largest = params.iter().map(|p| Size::of_expr(p).nodes).max().unwrap_or(1);
            self.grow(Size::of(&def.body).nodes.saturating_mul(largest), pos)?;
            let pmap: HashMap<&str, &Expr> = def.params.iter().map(String::as_str).zip(&params).collect();
            let qmap: HashMap<&str, &QArg> = def.qubits.iter().map(String::as_str).zip(&args).collect();
            let body: Vec<Stmt> = def.body.iter().map(|s| substitute(s, &pmap, &qmap, Some(pos))).collect();
            Size::of(&body).check(pos)?;
            return Ok(body);
        }
        let form = match name {
            "x" | "y" | "z" | "h" | "s" | "sdg" | "t" | "tdg" | "sx" | "sxdg" => Some((0, 1)),
            "rx" | "ry" | "rz" | "p" | "phase" | "u1" => Some((1, 1)),
            "cx" | "cy" | "cz" | "swap" | "CX" | "cnot" => Some((0, 2)),
            "cp" | "cphase" | "cu1" => Some((1, 2)),
            "ccx" | "toffoli" => Some((0, 3)),
            "U" | "u" | "u3" => Some((3, 1)),
            _ => None,
        };
        if let Some((np, nq)) = form {
            shape(np, nq)?;
        }
        let q = |i: usize| args[i].clone();
        Ok(match name {
            // Native to the language: passed through as is (the elaborator validates their form).
            "x" | "y" | "z" | "h" | "s" | "sdg" | "t" | "tdg" | "sx" | "sxdg" | "rx" | "ry" | "rz" | "p" | "phase" | "cx" | "cy" | "cz" | "cp" | "swap" | "ccx" => {
                vec![gate(name, params, args)]
            }
            "CX" | "cnot" => vec![gate("cx", params, args)],
            "toffoli" => vec![gate("ccx", params, args)],
            "cphase" | "cu1" => vec![gate("cp", params, args)],
            "u1" => vec![gate("p", params, args)],
            "U" | "u" | "u3" => vec![gate("u", params, args)],
            "u2" => {
                shape(2, 1)?;
                let half_pi = bin(Expr::Ident("pi".into(), pos), "/", num(2.0), pos);
                vec![gate("u", vec![half_pi, params[0].clone(), params[1].clone()], args)]
            }
            "id" | "i" | "u0" => {
                if args.len() != 1 {
                    return Err(Diag::new(pos, format!("`{name}` expects 1 qubit")));
                }
                // It does nothing to the state, but on a device it takes time and makes errors.
                vec![gate("id", vec![], args)]
            }
            "ch" | "csx" | "crx" | "cry" | "crz" | "cu3" => {
                shape(usize::from(name.starts_with("cr")) + 3 * usize::from(name == "cu3"), 2)?;
                let inner = if name == "cu3" { "u" } else { &name[1..] };
                vec![ctrl(vec![q(0)], vec![gate(inner, params, vec![q(1)])])]
            }
            "cu" => {
                // cu(θ, φ, λ, γ): controlled U plus a phase γ on the control.
                shape(4, 2)?;
                vec![gate("p", vec![params[3].clone()], vec![q(0)]), ctrl(vec![q(0)], vec![gate("u", params[..3].to_vec(), vec![q(1)])])]
            }
            "cswap" | "fredkin" => {
                shape(0, 3)?;
                vec![ctrl(vec![q(0)], vec![gate("swap", vec![], vec![q(1), q(2)])])]
            }
            "c3x" | "c4x" | "c3sqrtx" => {
                let n = if name == "c4x" { 4 } else { 3 };
                shape(0, n + 1)?;
                vec![ctrl(args[..n].to_vec(), vec![gate(if name == "c3sqrtx" { "sx" } else { "x" }, vec![], vec![q(n)])])]
            }
            "rzz" | "rxx" | "ryy" => {
                shape(1, 2)?;
                let core = vec![gate("cx", vec![], vec![q(0), q(1)]), gate("rz", params, vec![q(1)]), gate("cx", vec![], vec![q(0), q(1)])];
                if name == "rxx" {
                    // XX = (H⊗H) · ZZ · (H⊗H)
                    let hh = [gate("h", vec![], vec![q(0)]), gate("h", vec![], vec![q(1)])];
                    hh.iter().cloned().chain(core).chain(hh.iter().cloned()).collect()
                } else if name == "ryy" {
                    // YY = (Rx(-π/2)⊗Rx(-π/2)) · ZZ · (Rx(π/2)⊗Rx(π/2))
                    let turn = |by: f64| [0, 1].map(|i| gate("rx", vec![num(by * PI / 2.0)], vec![q(i)]));
                    turn(1.0).into_iter().chain(core).chain(turn(-1.0)).collect()
                } else {
                    core
                }
            }
            _ => return Err(Diag::new(pos, format!("undefined gate `{name}`: it is not standard and there is no `gate {name} …` before its use.{}", instead(name, &self.gates, self.library)))),
        })
    }
}

fn misused(modifier: &str, pos: Pos) -> Diag {
    Diag::new(pos, format!("incorrect use of modifier `{modifier}`: the modifiers go before the gate, each with its `@`, as in `ctrl @ inv @ s q[0], q[1];` or `pow(2) @ x q[0];`"))
}

/// How a gate is used, to end the error of one that is used in another way.
fn example(name: &str, np: usize, nq: usize) -> String {
    let angles = if np == 0 { String::new() } else { format!("({})", vec!["pi / 2"; np].join(", ")) };
    let qubits: Vec<String> = (0..nq).map(|k| format!("q[{k}]")).collect();
    if nq > 8 { String::new() } else { format!(". Write `{name}{angles} {};`", qubits.join(", ")) }
}

/// What to write in place of a gate that does not exist.
fn instead(name: &str, gates: &HashMap<String, GateDef>, library: bool) -> String {
    const STANDARD: &[&str] = &[
        "x", "y", "z", "h", "s", "sdg", "t", "tdg", "sx", "sxdg", "rx", "ry", "rz", "p", "phase", "cx", "cy", "cz", "cp", "swap", "ccx", "cu", "ch", "crx", "cry", "crz", "cswap", "id", "u1", "u2", "u3", "rxx", "ryy", "rzz",
    ];
    if !library && library_names().contains(name) {
        return " It is one of the gates of oxid-qr2: add `include \"qr2.inc\";` after `include \"stdgates.inc\";`".into();
    }
    let other = match name {
        "iqft" | "qft" | "aqft" => return format!(" It belongs to `.qr2`. In OpenQASM, add `include \"qr2.inc\";` and write `{}qft_3 q[0], q[1], q[2];`", if name == "iqft" { "inv @ " } else { "" }),
        "measure_reset" => return " It belongs to `.qr2`. In OpenQASM they are two: `c[0] = measure q[0]; reset q[0];`".into(),
        "breakpoint" => return " It belongs to `.qr2`. In OpenQASM it is a comment: `// @qr2 breakpoint \"What to look at\"`".into(),
        "param" => return " It belongs to `.qr2`. In OpenQASM: `input float theta;`, with its value in a comment before it, `// @qr2 default theta 0.5`".into(),
        "print" | "println" => return " A program shows what it leaves in its bits: `c = measure q;`".into(),
        "iswap" => return " Define it first: `gate iswap a, b { s a; s b; h a; cx a, b; cx b, a; h b; }`".into(),
        "mct" | "mcx" => return " Any number of controls is a modifier: `ctrl(3) @ x q[0], q[1], q[2], q[3];`".into(),
        "cs" | "ct" | "csdg" | "ctdg" | "cccx" | "ccz" => {
            let (controls, base) = (name.len() - name.trim_start_matches('c').len(), name.trim_start_matches('c'));
            let qubits: Vec<String> = (0..=controls).map(|k| format!("q[{k}]")).collect();
            return format!(" Write it with a modifier: `ctrl{} @ {base} {};`", if controls > 1 { format!("({controls})") } else { String::new() }, qubits.join(", "));
        }
        _ => STANDARD.iter().map(|s| s.to_string()).chain(gates.keys().filter(|g| !library || !library_names().contains(g.as_str())).cloned()).filter(|s| name.len() > 1 && near(name, s)).min(),
    };
    match other {
        Some(other) => format!(" Did you mean `{other}`?"),
        None => format!(" Define it first, in terms of others: `gate {name} a, b {{ h a; cx a, b; }}`"),
    }
}
/// The same but for one letter: another case, one more, one less, another one, or two swapped.
fn near(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.to_lowercase().chars().collect(), b.to_lowercase().chars().collect());
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[start..], &b[start..]);
    let end = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[..a.len() - end], &b[..b.len() - end]);
    a.len() <= 1 && b.len() <= 1 || matches!((a, b), ([x, y], [z, w]) if x == w && y == z)
}

/// `body` under `controls`; a negated control acts on |0>.
fn controlled(controls: Vec<QArg>, negated: bool, body: Vec<Stmt>, pos: Pos) -> Vec<Stmt> {
    let inside = vec![Stmt { kind: StmtKind::Ctrl { controls: controls.clone(), body }, pos }];
    if negated { between_flips(controls, inside, pos) } else { inside }
}
/// X on each of `qubits`, before and after.
fn between_flips(qubits: Vec<QArg>, mut body: Vec<Stmt>, pos: Pos) -> Vec<Stmt> {
    let flip = Stmt { kind: StmtKind::Gate { name: "x".into(), params: vec![], args: qubits }, pos };
    body.insert(0, flip.clone());
    body.push(flip);
    body
}

/// Nodes of the syntax tree that the expansion of gates may create.
const MAX_EXPANDED: usize = 4_000_000;

/// How big a piece of program is, and how deep.
#[derive(Clone, Copy, Default)]
struct Size {
    nodes: usize,
    blocks: usize,
    exprs: usize,
}

impl Size {
    fn beside(self, o: Size) -> Size {
        Size { nodes: self.nodes + o.nodes, blocks: self.blocks.max(o.blocks), exprs: self.exprs.max(o.exprs) }
    }
    fn of_expr(e: &Expr) -> Size {
        let inside = match e {
            Expr::Num(_) | Expr::Ident(..) => Size::default(),
            Expr::Index(_, a, _) | Expr::Neg(a) | Expr::Not(a) => Size::of_expr(a),
            Expr::Bin(a, _, b, _) => Size::of_expr(a).beside(Size::of_expr(b)),
            Expr::Call(_, args, _) => args.iter().map(Size::of_expr).fold(Size::default(), Size::beside),
        };
        Size { nodes: inside.nodes + 1, exprs: inside.exprs + 1, ..inside }
    }
    fn of(stmts: &[Stmt]) -> Size {
        let inside = stmts.iter().map(|s| match &s.kind {
            StmtKind::Gate { params, args, .. } => {
                let own = params.iter().map(Size::of_expr).fold(Size::default(), Size::beside);
                Size { nodes: own.nodes + args.len(), ..own }
            }
            StmtKind::Ctrl { body, .. } | StmtKind::Inv { body } => Size::of(body),
            StmtKind::For { lo, hi, body, .. } => Size::of(body).beside(Size::of_expr(lo)).beside(Size::of_expr(hi)),
            StmtKind::If { cond, body, otherwise } => Size::of(body).beside(Size::of_expr(cond)).beside(Size::of(otherwise.as_deref().unwrap_or_default())),
            StmtKind::Power { k, body } => Size::of(body).beside(Size::of_expr(k)),
            StmtKind::Let { value, .. } => Size::of_expr(value),
            _ => Size::default(),
        });
        let all = inside.fold(Size::default(), Size::beside);
        Size { nodes: all.nodes + stmts.len(), blocks: all.blocks + 1, ..all }
    }
    fn check(self, pos: Pos) -> PResult<()> {
        if self.blocks > 128 || self.exprs > 1000 {
            return Err(Diag::new(pos, "too many gates defined one in terms of another"));
        }
        Ok(())
    }
}

/// Every name the expressions of `stmts` mention.
fn names_in(stmts: &[Stmt], names: &mut HashSet<String>) {
    fn expr(e: &Expr, names: &mut HashSet<String>) {
        match e {
            Expr::Num(_) => {}
            Expr::Ident(name, _) => drop(names.insert(name.clone())),
            Expr::Index(name, i, _) => {
                names.insert(name.clone());
                expr(i, names);
            }
            Expr::Neg(a) | Expr::Not(a) => expr(a, names),
            Expr::Bin(a, _, b, _) => {
                expr(a, names);
                expr(b, names);
            }
            Expr::Call(_, args, _) => args.iter().for_each(|a| expr(a, names)),
        }
    }
    for s in stmts {
        match &s.kind {
            StmtKind::Gate { params, .. } => params.iter().for_each(|p| expr(p, names)),
            StmtKind::Ctrl { body, .. } | StmtKind::Inv { body } => names_in(body, names),
            StmtKind::Power { k, body } => {
                expr(k, names);
                names_in(body, names);
            }
            StmtKind::For { lo, hi, body, .. } => {
                expr(lo, names);
                expr(hi, names);
                names_in(body, names);
            }
            StmtKind::If { cond, body, otherwise } => {
                expr(cond, names);
                names_in(body, names);
                names_in(otherwise.as_deref().unwrap_or_default(), names);
            }
            StmtKind::Let { value, .. } => expr(value, names),
            _ => {}
        }
    }
}

/// Copies `s` replacing formal parameters and qubits with the actual ones.
pub(crate) fn substitute(s: &Stmt, pmap: &HashMap<&str, &Expr>, qmap: &HashMap<&str, &QArg>, pos: Option<Pos>) -> Stmt {
    let e = |x: &Expr| subst_expr(x, pmap);
    let q = |a: &QArg| match (qmap.get(a.name.as_str()), &a.sel) {
        (Some(actual), Sel::All) => (*actual).clone(),
        _ => QArg { name: a.name.clone(), sel: a.sel.clone(), pos: a.pos },
    };
    let block = |b: &[Stmt]| b.iter().map(|s| substitute(s, pmap, qmap, pos)).collect::<Vec<_>>();
    let kind = match &s.kind {
        StmtKind::Gate { name, params, args } => StmtKind::Gate { name: name.clone(), params: params.iter().map(e).collect(), args: args.iter().map(q).collect() },
        StmtKind::Ctrl { controls, body } => StmtKind::Ctrl { controls: controls.iter().map(q).collect(), body: block(body) },
        StmtKind::Inv { body } => StmtKind::Inv { body: block(body) },
        StmtKind::Power { k, body } => StmtKind::Power { k: e(k), body: block(body) },
        StmtKind::For { var, lo, hi, body } => StmtKind::For { var: var.clone(), lo: e(lo), hi: e(hi), body: block(body) },
        StmtKind::If { cond, body, otherwise } => StmtKind::If { cond: e(cond), body: block(body), otherwise: otherwise.as_deref().map(block) },
        StmtKind::Let { name, value } => StmtKind::Let { name: name.clone(), value: e(value) },
        other => other.clone(),
    };
    // The position is that of the *use*: errors and highlighting point to the call.
    Stmt { kind, pos: pos.unwrap_or(s.pos) }
}

fn subst_expr(x: &Expr, pmap: &HashMap<&str, &Expr>) -> Expr {
    let e = |x: &Expr| Box::new(subst_expr(x, pmap));
    match x {
        Expr::Ident(name, _) => pmap.get(name.as_str()).map_or_else(|| x.clone(), |actual| (*actual).clone()),
        Expr::Index(name, i, p) => Expr::Index(name.clone(), e(i), *p),
        Expr::Neg(a) => Expr::Neg(e(a)),
        Expr::Not(a) => Expr::Not(e(a)),
        Expr::Bin(a, op, b, p) => Expr::Bin(e(a), op, e(b), *p),
        Expr::Call(name, args, p) => Expr::Call(name.clone(), args.iter().map(|a| subst_expr(a, pmap)).collect(), *p),
        Expr::Num(_) => x.clone(),
    }
}

// ═════════════════════════════════════════════════════════════════════════
// Exporter: Program → OpenQASM 3
// ═════════════════════════════════════════════════════════════════════════

pub(crate) const RESERVED: &[&str] = &[
    "input", "output", "bit", "qubit", "gate", "measure", "reset", "if", "else", "for", "while", "in", "int", "uint", "float", "angle", "bool", "const", "let",
    "def", "pi", "tau", "euler", "ctrl", "negctrl", "inv", "pow", "barrier", "delay", "box", "end", "U", "gphase", "include", "pragma", "true", "false",
    // Gates from stdgates.inc: they share a namespace with variables.
    "p", "x", "y", "z", "h", "s", "sdg", "t", "tdg", "sx", "rx", "ry", "rz", "cx", "cy", "cz", "cp", "crx", "cry", "crz", "ch", "swap", "ccx", "cswap", "cu",
    "CX", "phase", "cphase", "id", "u1", "u2", "u3",
    "return", "array", "switch", "case", "default", "break", "continue", "extern", "void", "duration", "stretch", "durationof", "sizeof", "complex", "cal", "defcal",
    "defcalgrammar", "readonly", "mutable", "creg", "qreg", "opaque", "reset", "OPENQASM", "im", "nop",
];

/// Readable angle: rational multiples of π when it is one, exact decimal otherwise.
pub(crate) fn angle(x: f64) -> String {
    if x.abs() < 1e-15 {
        return "0".into();
    }
    let dens = (0..=40).map(|k| 1u64 << k).chain([3, 6, 12, 5, 10]);
    for den in dens {
        let n = x * den as f64 / PI;
        let r = n.round();
        if (n - r).abs() < 1e-9 * r.abs().max(1.0) && r != 0.0 && r.abs() < 4096.0 {
            let num = match r as i64 {
                1 => "pi".to_string(),
                -1 => "-pi".to_string(),
                k => format!("{k}*pi"),
            };
            return if den == 1 { num } else { format!("{num}/{den}") };
        }
    }
    format!("{x:?}")
}

fn close(a: &Mat2, b: &Mat2) -> bool {
    (0..2).all(|i| (0..2).all(|j| (a[i][j] - b[i][j]).abs() < 1e-12))
}

/// Writes a 2×2 matrix as a standard gate. Returns the text (`None`
/// if it is the identity up to phase) and the global phase `γ` left out, which
/// only matters if the gate is controlled.
fn gate_text(m: &Mat2) -> (Option<String>, f64) {
    let named: [(&str, Mat2); 11] = [
        ("id", mat2_identity()),
        ("h", gate_h()),
        ("x", gate_x()),
        ("y", gate_y()),
        ("z", gate_z()),
        ("s", gate_phase(PI / 2.0)),
        ("sdg", gate_phase(-PI / 2.0)),
        ("t", gate_phase(PI / 4.0)),
        ("tdg", gate_phase(-PI / 4.0)),
        ("sx", gate_sx()),
        // `sxdg` is not in stdgates.inc: it is written with the standard modifier.
        ("inv @ sx", mat2_dagger(&gate_sx())),
    ];
    if let Some((name, _)) = named.iter().find(|(_, g)| close(m, g)) {
        return (Some(name.to_string()), 0.0);
    }
    let rotations = [
        ("p", m[1][1].arg(), gate_phase(m[1][1].arg())),
        ("rz", 2.0 * m[1][1].arg(), gate_rz(2.0 * m[1][1].arg())),
        ("rx", 2.0 * (-m[0][1].im).atan2(m[0][0].re), gate_rx(2.0 * (-m[0][1].im).atan2(m[0][0].re))),
        ("ry", 2.0 * m[1][0].re.atan2(m[0][0].re), gate_ry(2.0 * m[1][0].re.atan2(m[0][0].re))),
    ];
    if let Some((name, theta, _)) = rotations.iter().find(|(_, _, g)| close(m, g)) {
        return (Some(format!("{name}({})", angle(*theta))), 0.0);
    }
    // General case: m = e^{iγ} · U(θ, φ, λ).
    let (c, s) = (m[0][0].abs(), m[1][0].abs());
    let theta = 2.0 * s.atan2(c);
    let (gamma, phi, lambda) = if c < 1e-12 {
        (0.0, m[1][0].arg(), (-m[0][1]).arg())
    } else if s < 1e-12 {
        (m[0][0].arg(), 0.0, m[1][1].arg() - m[0][0].arg())
    } else {
        let g = m[0][0].arg();
        (g, m[1][0].arg() - g, (-m[0][1]).arg() - g)
    };
    let wrap = |a: f64| (a + PI).rem_euclid(2.0 * PI) - PI;
    let (gamma, phi, lambda) = (wrap(gamma), wrap(phi), wrap(lambda));
    debug_assert!(close(m, &gate_u(theta, phi, lambda).map(|row| row.map(|z| z * C64::from_polar(1.0, gamma)))));
    let identity = theta.abs() < 1e-12 && wrap(phi + lambda).abs() < 1e-12;
    ((!identity).then(|| format!("U({}, {}, {})", angle(theta), angle(phi), angle(lambda))), gamma)
}

/// A gate as OpenQASM statements: none if it does nothing, two if it leaves a
/// phase on its controls.
pub(crate) fn gate_lines(kind: &OpKind, q: &dyn Fn(u32) -> String) -> Vec<String> {
    let list = |qs: &[u32]| qs.iter().map(|&i| q(i)).collect::<Vec<_>>().join(", ");
    let mut lines = Vec::new();
    // `ctrl @` / `ctrl(k) @` depending on the number of controls.
    let ctrl = |k: usize| match k {
        0 => String::new(),
        1 => "ctrl @ ".into(),
        k => format!("ctrl({k}) @ "),
    };
    match kind {
        OpKind::Gate { m, target, controls, .. } => {
            let (text, gamma) = gate_text(m);
            if let Some(text) = text {
                let short = match (text.as_str(), controls.len()) {
                    ("x", 1) => Some("cx".to_string()),
                    ("x", 2) => Some("ccx".to_string()),
                    ("y", 1) => Some("cy".to_string()),
                    ("z", 1) => Some("cz".to_string()),
                    ("h", 1) => Some("ch".to_string()),
                    ("s", 1) => Some("cp(pi/2)".to_string()),
                    ("sdg", 1) => Some("cp(-pi/2)".to_string()),
                    ("t", 1) => Some("cp(pi/4)".to_string()),
                    ("tdg", 1) => Some("cp(-pi/4)".to_string()),
                    (t, 1) if t.starts_with("p(") => Some(format!("c{t}")),
                    _ => None,
                };
                let all: Vec<u32> = controls.iter().copied().chain([*target]).collect();
                lines.push(match short {
                    Some(short) => format!("{short} {};", list(&all)),
                    None => format!("{}{text} {};", ctrl(controls.len()), list(&all)),
                });
            }
            // Global phase of a controlled gate = relative phase on its controls.
            if gamma.abs() > 1e-12 && !controls.is_empty() {
                lines.push(format!("{}p({}) {};", ctrl(controls.len() - 1), angle(gamma), list(controls)));
            }
        }
        OpKind::Swap { a, b, controls } => {
            let all: Vec<u32> = controls.iter().copied().chain([*a, *b]).collect();
            lines.push(format!("{}swap {};", ctrl(controls.len()), list(&all)));
        }
        _ => {}
    }
    lines
}

/// An operator of the language, by its text.
pub(crate) fn operator(op: &str) -> Option<&'static str> {
    ["+", "-", "*", "/", "div", "%", "**", "<<", ">>", "&", "|", "^", "==", "!=", "<", ">", "<=", ">=", "&&", "||"].into_iter().find(|o| *o == op)
}

/// Writes `program` as OpenQASM 3. The program must be compiled **without
/// fusion and with everything lowered to gates** (see [`crate::export_qasm`]).
pub fn export(program: &Program) -> Result<String, String> {
    // A reserved word gets a `_`, or as many as it takes to be a name of its own.
    let mut names: HashMap<&str, String> = HashMap::new();
    let all: Vec<&str> = program.qregs.iter().chain(&program.cregs).map(|r| r.name.as_str()).chain(program.vars.iter().map(|v| v.name.as_str())).collect();
    for &name in all.iter().filter(|n| RESERVED.contains(n)) {
        let mut new = format!("{name}_");
        while all.contains(&new.as_str()) {
            new.push('_');
        }
        names.insert(name, new);
    }
    let rename = |name: &str| names.get(name).cloned().unwrap_or_else(|| name.to_string());
    let label = |regs: &[crate::ir::Reg], i: u32| -> String {
        let r = regs.iter().find(|r| (r.start..r.start + r.size).contains(&i)).expect("index inside some register");
        format!("{}[{}]", rename(&r.name), i - r.start)
    };
    let q = |i: u32| label(&program.qregs, i);

    let mut out = String::from("OPENQASM 3.0;\ninclude \"stdgates.inc\";\n\n// Exported from oxid-qr2: circuit lowered to elementary gates.\n");
    for p in &program.params {
        out += &format!("// param {} = {} (value used at export)\n", p.name, p.value);
    }
    for u in &program.ui {
        if let Some(file) = &u.file {
            out += &format!("// @qr2 ui {} \"{file}\"\n", u.name);
        }
    }
    out.push('\n');
    for r in &program.qregs {
        out += &format!("qubit[{}] {};{}\n", r.size, rename(&r.name), if r.ancilla { "  // compiler ancillas" } else { "" });
    }
    for r in &program.cregs {
        out += &format!("bit[{}] {};\n", r.size, rename(&r.name));
    }
    for v in &program.vars {
        out += &if v.array { format!("array[int[64], {}] {};\n", v.len, rename(&v.name)) } else { format!("int[64] {};\n", rename(&v.name)) };
    }
    out.push('\n');
    // Run-time expressions are written with the already sanitized names.
    let vars: Vec<crate::ir::Var> = program.vars.iter().map(|v| crate::ir::Var { name: rename(&v.name), ..v.clone() }).collect();
    let cregs: Vec<crate::ir::Reg> = program.cregs.iter().map(|r| crate::ir::Reg { name: rename(&r.name), ..r.clone() }).collect();
    let signed = crate::ir::signed_vars(&program.ops);
    let text_of = |e: &crate::ir::CExpr| e.clone().without_signed_remainders(&signed).text(&vars, &cregs);
    // Indentation of the open `while` / `if` blocks.
    let mut nest = 0usize;

    // Classical condition → one or more comparisons (nested `if`s).
    let conditions = |c: &Cond| -> Vec<String> {
        let whole = program.cregs.iter().find(|r| c.bits.iter().copied().eq(r.start..r.start + r.size));
        match whole {
            Some(r) if r.size > 1 => vec![format!("{} == {}", rename(&r.name), c.value)],
            // A bit is compared with a boolean (as the specification requires).
            _ => c.bits.iter().enumerate().map(|(k, &b)| format!("{} == {}", label(&program.cregs, b), (c.value >> k) & 1 == 1)).collect(),
        }
    };

    let mut open: Option<&Cond> = None;
    let mut depth = 0usize;
    for Op { kind, cond, .. } in &program.ops {
        if cond.as_ref() != open {
            for d in (0..depth).rev() {
                out += &format!("{}}}\n", "  ".repeat(nest + d));
            }
            depth = 0;
            if let Some(c) = cond {
                for text in conditions(c) {
                    out += &format!("{}if ({text}) {{\n", "  ".repeat(nest + depth));
                    depth += 1;
                }
            }
            open = cond.as_ref();
        }
        let pad = "  ".repeat(nest + depth);
        match kind {
            OpKind::Gate { .. } | OpKind::Swap { .. } => {
                for text in gate_lines(kind, &q) {
                    out += &format!("{pad}{text}\n");
                }
            }
            OpKind::Measure { q: qubit, c, reset } => {
                out += &format!("{pad}{} = measure {};\n", label(&program.cregs, *c), q(*qubit));
                if *reset {
                    out += &format!("{pad}reset {};\n", q(*qubit));
                }
            }
            OpKind::Breakpoint { msg } => {
                let escaped = msg.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
                out += &format!("{pad}// @qr2 breakpoint \"{escaped}\"\n");
            }
            OpKind::Flow { kind, cond, .. } => {
                let test = cond.as_ref().map(text_of).unwrap_or_default();
                let outer = "  ".repeat(nest.saturating_sub(1));
                match kind {
                    crate::ir::Flow::While => out += &format!("{pad}while ({test}) {{\n"),
                    crate::ir::Flow::If => out += &format!("{pad}if ({test}) {{\n"),
                    crate::ir::Flow::Else => out += &format!("{outer}}} else {{\n"),
                    crate::ir::Flow::EndWhile | crate::ir::Flow::EndIf => out += &format!("{outer}}}\n"),
                }
                match kind {
                    crate::ir::Flow::While | crate::ir::Flow::If => nest += 1,
                    crate::ir::Flow::EndWhile | crate::ir::Flow::EndIf => nest = nest.saturating_sub(1),
                    crate::ir::Flow::Else => {}
                }
            }
            OpKind::Assign { dest, value } => {
                let dest = match dest {
                    crate::ir::Dest::Elem { base, len, index } => crate::ir::Dest::Elem { base: *base, len: *len, index: index.clone().without_signed_remainders(&signed) },
                    other => other.clone(),
                };
                out += &format!("{pad}{} = {};\n", crate::ir::dest_text(&dest, &vars, &cregs), text_of(value));
            }
            OpKind::Gate2 { .. } | OpKind::GateK { .. } | OpKind::Qft { .. } | OpKind::ModMul { .. } => {
                return Err("the program to export must be unfused and lowered to elementary gates".into());
            }
        }
    }
    for d in (0..depth).rev() {
        out += &format!("{}}}\n", "  ".repeat(nest + d));
    }
    Ok(out)
}
