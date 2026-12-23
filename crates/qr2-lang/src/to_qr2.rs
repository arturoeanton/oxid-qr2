//! **OpenQASM 3 → `.qr2`**, as a person would write it: the way back of the
//! [readable export](crate::readable).
//!
//! The importer normally copies each `gate` into the place where it is used and
//! turns `cx a, b;` on two registers into a loop. Here it keeps them
//! ([`crate::qasm::parse_keeping`]) and this module writes the resulting tree:
//!
//! | OpenQASM 3 | `.qr2` |
//! |---|---|
//! | `gate`, `def` | `def` |
//! | `compute_1 q; … inv @ compute_1 q;`, as the export writes it | `compute { … } action { … } uncompute;` |
//! | `for int i in [a:b]` | `for i in a..b+1` |
//! | `c = measure q;`, followed or not by `reset q;` | `measure`, `measure_reset` |
//! | `// @qr2 breakpoint`, `ui`, `default`, `param` | `breakpoint`, `ui`, `param` |
//!
//! As in the other direction, the result is compiled and compared with the
//! original before handing it over.

use crate::elab::IN_SLICE;
use crate::lexer::Pos;
use crate::parser::{Expr, QArg, Sel, Stmt, StmtKind, UiSource};
use crate::qasm::{mentions, substitute, Source, RESET_BIT, RESTORED};
use crate::readable::{align_notes, layout, show, Comment, Line, Readable, NOTE};
use std::collections::{HashMap, HashSet};

/// Words that no variable, register or subroutine can be called in `.qr2`.
pub(crate) const WORDS: &[&str] = &[
    "qreg", "creg", "let", "param", "ui", "for", "in", "int", "if", "else", "while", "switch", "case", "default", "def", "ctrl", "inv", "compute", "action",
    "uncompute", "measure", "measure_reset", "breakpoint",
];

struct Gate {
    params: Vec<String>,
    qargs: Vec<String>,
    body: Vec<Stmt>,
}

struct Writer {
    comments: Vec<Comment>,
    next: usize,
    blank: HashSet<u32>,
    hidden: HashSet<u32>,
    /// Closing braces: where they are, and the depth outside them.
    braces: Vec<(Pos, i32, bool)>,
    out: Vec<Line>,
    indent: usize,
    /// The gates that were a `compute` block, with the first comment of each.
    computes: HashMap<String, (Gate, usize)>,
    /// Names whose value is only known while the program runs.
    runtime: HashSet<String>,
    /// How many qubits each register has.
    sizes: HashMap<String, usize>,
}

/// A program with `mod_mul` where it called the gates that the export writes for it.
pub(crate) struct Native {
    pub ast: Vec<Stmt>,
    /// The calls that were replaced, and the working register that only they used.
    pub gone: Vec<Stmt>,
    pub anc: String,
}

/// `cmod_mul_7_15 c, w0…w3, anc0…anc5` is `ctrl(c) mod_mul(7, 15) w0…w3`: the
/// compiler brings its own working qubits.
pub(crate) fn native(ast: &[Stmt]) -> Option<Native> {
    fn walk(body: &mut [Stmt], found: &mut Native) {
        for s in body {
            match &mut s.kind {
                StmtKind::Def { .. } => {}
                StmtKind::Gate { name, params, args } if params.is_empty() => {
                    let controls = name.bytes().take_while(|b| *b == b'c').count();
                    let mut numbers = name[controls..].strip_prefix("mod_mul_").unwrap_or("").split('_').map_while(|n| n.parse::<f64>().ok());
                    let (Some(a), Some(n), Some(rest)) = (numbers.next(), numbers.next(), args.len().checked_sub(controls + 2)) else { continue };
                    let anc = &args[args.len() - 1].name;
                    if rest < 2 || rest % 2 != 0 || args[controls + rest / 2..].iter().any(|q| q.name != *anc) || (!found.anc.is_empty() && found.anc != *anc) {
                        continue;
                    }
                    found.anc = anc.clone();
                    let (head, w) = (args[..controls].to_vec(), args[controls..controls + rest / 2].to_vec());
                    let mul = StmtKind::Gate { name: "mod_mul".into(), params: vec![Expr::Num(a), Expr::Num(n)], args: w };
                    let new = if controls == 0 { mul } else { StmtKind::Ctrl { controls: head, body: vec![Stmt { kind: mul, pos: s.pos }] } };
                    found.gone.push(Stmt { kind: std::mem::replace(&mut s.kind, new), pos: s.pos });
                }
                StmtKind::For { body, .. } | StmtKind::While { body, .. } | StmtKind::Ctrl { body, .. } | StmtKind::Inv { body } | StmtKind::Power { body, .. } => walk(body, found),
                StmtKind::If { body, otherwise, .. } => {
                    walk(body, found);
                    walk(otherwise.as_deref_mut().unwrap_or(&mut []), found);
                }
                StmtKind::Switch { cases, default, .. } => {
                    cases.iter_mut().for_each(|(_, b)| walk(b, found));
                    walk(default.as_deref_mut().unwrap_or(&mut []), found);
                }
                _ => {}
            }
        }
    }
    let mut found = Native { ast: vec![], gone: vec![], anc: String::new() };
    let mut body = ast.to_vec();
    walk(&mut body, &mut found);
    if found.gone.is_empty() || body.iter().any(|s| uses(s, &|n| n == found.anc)) {
        return None;
    }
    found.ast = body;
    Some(found)
}

/// Writes the program; `ast` is what [`crate::qasm::parse_keeping`] read from `src`.
/// What only the statements in `gone` used goes with them.
pub(crate) fn write(src: &str, ast: &[Stmt], sources: &[Source], mut gone: Vec<Stmt>, sizes: HashMap<String, usize>) -> Result<Readable, String> {
    let (comments, blank, braces, _) = layout(src);
    // A directive that belongs to the declaration below it is no line of its own.
    let attached = |t: &str| ["// @qr2 param ", "// @qr2 default "].iter().any(|d| t.starts_with(d)) || t == crate::readable::PARAM_NOTE;
    let hidden = comments.iter().filter(|c| c.text.first().is_some_and(|t| attached(t))).map(|c| c.pos.line).collect();
    let comments = own_comments(comments);
    let mut w = Writer { comments, next: 0, blank, hidden, braces, out: vec![], indent: 0, computes: HashMap::new(), runtime: HashSet::new(), sizes };
    let mut kept: Vec<Stmt> = ast.to_vec();
    if !sources.is_empty() || !gone.is_empty() {
        kept.retain(|s| !sources.iter().any(|x| s.pos > x.from && s.pos < x.to));
        // What only those parts used goes with them: gates and working qubits.
        // (the native calls are searched only outside them)
        gone.retain(|s| !sources.iter().any(|x| s.pos > x.from && s.pos < x.to));
        let words: HashSet<String> = sources.iter().flat_map(|x| layout(&x.text).3).collect();
        gone.extend(ast.iter().filter(|s| sources.iter().any(|x| s.pos > x.from && s.pos < x.to)).cloned());
        loop {
            let unused = kept.iter().position(|s| match &s.kind {
                StmtKind::Def { name, .. } | StmtKind::QReg { name, .. } => !words.contains(name.trim_end_matches(RESTORED)) && gone.iter().any(|g| uses(g, &|n| n == name)) && !kept.iter().any(|k| uses(k, &|n| n == name)),
                _ => false,
            });
            match unused {
                Some(k) => gone.push(kept.remove(k)),
                None => break,
            }
        }
        // Their comments too.
        for s in gone.iter().filter(|s| matches!(s.kind, StmtKind::Def { .. } | StmtKind::QReg { .. })) {
            w.forget(s, src);
        }
    }
    let mut calls = HashMap::new();
    count_uses(&kept, &mut calls);
    let mut rest = kept.as_slice();
    for x in sources {
        let (before, after) = rest.split_at(rest.iter().position(|s| s.pos > x.from).unwrap_or(rest.len()));
        w.statements(before, &calls)?;
        w.lead(x.from);
        for (k, l) in x.text.trim_end().lines().enumerate() {
            w.out.push(Line { indent: 0, text: l.trim_end().into(), src: x.from.line + 1 + k as u32 });
        }
        while w.comments.get(w.next).is_some_and(|c| c.pos < x.to) {
            w.next += 1;
        }
        rest = after;
    }
    w.statements(rest, &calls)?;
    w.lead(Pos { line: u32::MAX, col: 1 });
    while w.out.last().is_some_and(|l| l.text.is_empty()) {
        w.out.pop();
    }
    let mut done = Readable::default();
    for l in &w.out {
        if !l.text.is_empty() {
            done.text += &"  ".repeat(l.indent);
            done.text += &l.text;
        }
        done.text.push('\n');
        done.lines.push(l.src);
    }
    // Nothing above the first line, now that the `OPENQASM` one is gone.
    let empty = done.text.len() - done.text.trim_start_matches('\n').len();
    done.text.drain(..empty);
    done.lines.drain(..empty);
    done.text = align_notes(&done.text.replace(RESTORED, ""));
    Ok(done)
}

/// Without the directives (which are statements here) nor the note that the export adds.
fn own_comments(all: Vec<Comment>) -> Vec<Comment> {
    let mut inside = false;
    all.into_iter()
        .filter(|c| {
            let first = c.text.first().map_or("", String::as_str);
            if inside {
                inside = first != "// \"\"\"";
                return false;
            }
            if first == crate::readable::LIBRARY_NOTE {
                return false;
            }
            let directive = first.strip_prefix("//").map(str::trim_start).and_then(|t| t.strip_prefix("@qr2"));
            inside = directive.is_some_and(|d| ["ui ", "source "].iter().any(|w| d.trim_start().starts_with(w)) && d.ends_with("\"\"\""));
            directive.is_none() && first != crate::readable::PARAM_NOTE
        })
        .collect()
}

/// Does the statement use any of these names?
pub(crate) fn uses(s: &Stmt, found: &dyn Fn(&str) -> bool) -> bool {
    let e = |x: &Expr| mentions(x, found);
    let q = |a: &QArg| {
        found(&a.name)
            || match &a.sel {
                Sel::All => false,
                Sel::Index(i) => e(i),
                Sel::Range(a, b) => e(a) || e(b),
            }
    };
    let own = match &s.kind {
        StmtKind::QReg { size, .. } | StmtKind::CReg { size, .. } => e(size),
        StmtKind::Let { value, .. } | StmtKind::Param { value, .. } => e(value),
        StmtKind::LetArray { items, .. } => items.iter().any(e),
        StmtKind::Int { size, init, .. } => size.iter().chain(init).any(e),
        StmtKind::Assign { name, index, value } => found(name) || index.iter().any(e) || e(value),
        StmtKind::For { lo, hi, .. } => e(lo) || e(hi),
        StmtKind::If { cond, .. } | StmtKind::While { cond, .. } => e(cond),
        StmtKind::Switch { value, cases, .. } => e(value) || cases.iter().any(|(v, _)| v.iter().any(e)),
        StmtKind::Ctrl { controls, .. } => controls.iter().any(q),
        StmtKind::Power { k, .. } => e(k),
        StmtKind::Measure { q: a, c, .. } => q(a) || q(c),
        StmtKind::Gate { name, params, args } => found(name) || params.iter().any(e) || args.iter().any(q),
        StmtKind::Def { .. } | StmtKind::Inv { .. } | StmtKind::Compute { .. } | StmtKind::Breakpoint(_) | StmtKind::Ui { .. } => false,
    };
    own || blocks(s).into_iter().flatten().any(|s| uses(s, found))
}

/// How many times each gate is called.
fn count_uses(body: &[Stmt], uses: &mut HashMap<String, usize>) {
    for s in body {
        if let StmtKind::Gate { name, .. } = &s.kind {
            *uses.entry(name.clone()).or_default() += 1;
        }
        for inner in blocks(s) {
            count_uses(inner, uses);
        }
    }
}
fn blocks(s: &Stmt) -> Vec<&[Stmt]> {
    match &s.kind {
        StmtKind::For { body, .. } | StmtKind::While { body, .. } | StmtKind::Def { body, .. } | StmtKind::Ctrl { body, .. } | StmtKind::Inv { body } | StmtKind::Power { body, .. } => vec![body],
        StmtKind::If { body, otherwise, .. } => [Some(body.as_slice()), otherwise.as_deref()].into_iter().flatten().collect(),
        StmtKind::Switch { cases, default, .. } => cases.iter().map(|(_, b)| b.as_slice()).chain(default.as_deref()).collect(),
        StmtKind::Compute { compute, action } => vec![compute, action],
        _ => vec![],
    }
}

/// `e + 1`, simplified when it is easy.
fn plus_one(e: &Expr) -> Option<Expr> {
    let with = |a: &Expr, op, k: f64, p: Pos| if k == 0.0 { a.clone() } else { Expr::Bin(Box::new(a.clone()), op, Box::new(Expr::Num(k)), p) };
    match e {
        Expr::Num(v) => Some(Expr::Num(v + 1.0)),
        Expr::Bin(a, "-", b, p) => match **b {
            Expr::Num(v) if v >= 1.0 => Some(with(a, "-", v - 1.0, *p)),
            _ => None,
        },
        Expr::Bin(a, "+", b, p) => match **b {
            Expr::Num(v) => Some(with(a, "+", v + 1.0, *p)),
            _ => None,
        },
        _ => None,
    }
}

fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\t', "\\t"))
}

impl Writer {
    // ------------------------------------------------------------ text
    /// Leaves out the comments of a declaration that is not written: those above it,
    /// with no blank line in between, and those inside.
    fn forget(&mut self, s: &Stmt, src: &str) {
        let k = self.braces.partition_point(|(p, ..)| *p < s.pos);
        let depth = self.braces.get(k).map_or(0, |b| b.1);
        let end = match &s.kind {
            StmtKind::Def { .. } => self.braces[k..].iter().find(|(_, d, close)| *close && *d == depth).map_or(s.pos.line, |b| b.0.line),
            _ => s.pos.line,
        };
        let lines: Vec<&str> = src.lines().collect();
        let mut first = s.pos.line;
        while first > 1 && lines.get(first as usize - 2).is_some_and(|l| l.starts_with("//")) {
            first -= 1;
        }
        self.comments.retain(|c| c.pos.line < first || c.pos.line > end);
    }
    fn line(&mut self, text: impl Into<String>, src: u32) {
        let mut text = text.into();
        if let Some(c) = self.comments.get(self.next).filter(|c| c.trailing && c.pos.line == src && c.text.len() == 1) {
            text = format!("{text}{NOTE}{}", c.text[0]);
            self.next += 1;
        }
        self.out.push(Line { indent: self.indent, text, src });
    }
    /// The comments and the blank line before `pos`.
    fn lead(&mut self, pos: Pos) {
        while let Some(c) = self.comments.get(self.next).filter(|c| c.pos < pos) {
            let (at, text) = (c.pos.line, c.text.clone());
            self.next += 1;
            self.gap(at);
            for (k, t) in text.into_iter().enumerate() {
                self.out.push(Line { indent: self.indent, text: t, src: at + k as u32 });
            }
        }
        self.gap(pos.line);
    }
    fn gap(&mut self, mut line: u32) {
        while line > 1 && self.hidden.contains(&(line - 1)) {
            line -= 1;
        }
        let first = self.out.last().is_none_or(|l| l.text.is_empty() || (l.text.ends_with('{') && l.indent < self.indent));
        if line > 1 && self.blank.contains(&(line - 1)) && !first {
            self.out.push(Line { indent: 0, text: String::new(), src: 0 });
        }
    }
    /// The comments between the last statement of a block and its `}`.
    fn tail(&mut self, body: &[Stmt]) {
        let Some(last) = body.last() else { return };
        let k = self.braces.partition_point(|(p, ..)| *p < last.pos);
        let depth = self.braces.get(k).map_or(0, |b| b.1);
        if let Some((end, ..)) = self.braces[k.min(self.braces.len())..].iter().find(|(_, d, close)| *close && *d < depth).copied() {
            if self.comments.get(self.next).is_some_and(|c| c.pos < end) {
                self.lead(end);
            }
        }
    }

    // ------------------------------------------------------------ expressions
    fn moves(&self, e: &Expr) -> bool {
        match e {
            Expr::Num(_) => false,
            Expr::Ident(n, _) => self.runtime.contains(n),
            Expr::Neg(a) | Expr::Not(a) => self.moves(a),
            Expr::Index(n, a, _) => self.runtime.contains(n) || self.moves(a),
            Expr::Bin(a, _, b, _) => self.moves(a) || self.moves(b),
            Expr::Call(_, args, _) => args.iter().any(|a| self.moves(a)),
        }
    }
    /// What only the importer writes, said in `.qr2`.
    fn plain(&self, e: &Expr) -> Expr {
        let go = |e: &Expr| Box::new(self.plain(e));
        match e {
            Expr::Num(_) | Expr::Ident(..) => e.clone(),
            Expr::Index(n, i, p) => Expr::Index(n.clone(), go(i), *p),
            Expr::Neg(a) => Expr::Neg(go(a)),
            Expr::Not(a) => Expr::Not(go(a)),
            // The quotient of two integers: that is what `/` does while the program runs.
            Expr::Bin(a, "div", b, p) => {
                let quotient = Expr::Bin(go(a), "/", go(b), *p);
                let exact = matches!((&**a, &**b), (Expr::Num(a), Expr::Num(b)) if a % b == 0.0);
                if exact || self.moves(e) { quotient } else { Expr::Call("trunc".into(), vec![quotient], *p) }
            }
            Expr::Bin(a, op, b, p) => Expr::Bin(go(a), op, go(b), *p),
            // `x[k]` of an alias of `q[lo:hi]`.
            Expr::Call(name, args, p) if name == IN_SLICE && args.len() == 3 => match &args[0] {
                Expr::Neg(k) => Expr::Bin(Box::new(Expr::Bin(go(&args[2]), "+", Box::new(Expr::Num(1.0)), *p)), "-", go(k), *p),
                k => Expr::Bin(go(&args[1]), "+", go(k), *p),
            },
            Expr::Call(name, args, p) => Expr::Call(name.clone(), args.iter().map(|a| self.plain(a)).collect(), *p),
        }
    }
    fn expr(&self, e: &Expr) -> String {
        show(&self.plain(e))
    }
    /// The end of a range, which `.qr2` leaves out.
    fn end(&self, hi: &Expr) -> String {
        if let Expr::Bin(last, "+", one, _) = hi {
            if matches!(**one, Expr::Num(1.0)) {
                if let Some(e) = plus_one(last) {
                    return self.expr(&e);
                }
            }
        }
        self.expr(hi)
    }
    fn qarg(&self, q: &QArg) -> String {
        match &q.sel {
            Sel::All => q.name.clone(),
            Sel::Index(i) => format!("{}[{}]", q.name, self.expr(i)),
            Sel::Range(a, b) => format!("{}[{}..{}]", q.name, self.expr(a), self.end(b)),
        }
    }
    /// `q[0], q[1], q[2]` is `q[0..3]`, for controls.
    fn controls(&self, args: &[QArg]) -> String {
        let run = args.iter().enumerate().take_while(|(k, q)| q.name == args[0].name && index(q).is_some_and(|i| Some(i) == index(&args[0]).map(|a| a + *k as f64))).count();
        if run < 3 {
            return self.qargs(args);
        }
        let first = index(&args[0]).unwrap_or(0.0);
        let range = format!("{}[{first}..{}]", args[0].name, first + run as f64);
        if run == args.len() { range } else { format!("{range}, {}", self.controls(&args[run..])) }
    }
    /// The name of the register, if these are all its qubits in order.
    fn whole(&self, args: &[QArg]) -> Option<String> {
        let name = &args.first()?.name;
        let size = *self.sizes.get(name.trim_end_matches(RESTORED))?;
        (size == args.len() && args.iter().enumerate().all(|(k, q)| q.name == *name && index(q) == Some(k as f64))).then(|| name.clone())
    }
    fn qargs(&self, args: &[QArg]) -> String {
        args.iter().map(|q| self.qarg(q)).collect::<Vec<_>>().join(", ")
    }
    fn exprs(&self, list: &[Expr]) -> String {
        list.iter().map(|e| self.expr(e)).collect::<Vec<_>>().join(", ")
    }
    /// A gate, with the names that the lessons use.
    fn gate(&self, name: &str, params: &[Expr], args: &[QArg]) -> String {
        let name = match name {
            "cx" => "cnot",
            "p" => "phase",
            "cp" => "cphase",
            other => other,
        };
        let params = if params.is_empty() { String::new() } else { format!("({})", self.exprs(params)) };
        // Those that take a register, whatever its size.
        let args = if matches!(name, "qft" | "iqft" | "aqft" | "mod_mul") { self.whole(args).unwrap_or_else(|| self.controls(args)) } else { self.qargs(args) };
        format!("{name}{params} {args};")
    }

    // ------------------------------------------------------------ statements
    fn statements(&mut self, body: &[Stmt], calls: &HashMap<String, usize>) -> Result<(), String> {
        let mut k = 0;
        while k < body.len() {
            // `h q[0]; h q[1]; h q[2];` is `h q[0..3];`.
            let run = self.same_gate(&body[k..]);
            if run >= 3 {
                if let StmtKind::Gate { name, params, args } = &body[k].kind {
                    let first = index(&args[0]).unwrap_or(0.0);
                    let all = first == 0.0 && self.sizes.get(args[0].name.trim_end_matches(RESTORED)) == Some(&run);
                    let sel = if all { Sel::All } else { Sel::Range(Expr::Num(first), Expr::Num(first + run as f64)) };
                    self.lead(body[k].pos);
                    let text = self.gate(name, params, &[QArg { sel, ..args[0].clone() }]);
                    self.line(text, body[k].pos.line);
                    k += run;
                    continue;
                }
            }
            k += match self.compute(&body[k..], calls)? {
                0 => {
                    self.statement(&body[k], calls)?;
                    1
                }
                taken => taken,
            };
        }
        Ok(())
    }

    /// How many statements from the first are the same gate on one qubit after another.
    fn same_gate(&self, body: &[Stmt]) -> usize {
        let StmtKind::Gate { name, params, args } = &body[0].kind else { return 0 };
        let (Some(first), true) = (args.first().and_then(index), args.len() == 1) else { return 0 };
        if !matches!(name.as_str(), "x" | "y" | "z" | "h" | "s" | "sdg" | "t" | "tdg" | "sx" | "sxdg" | "rx" | "ry" | "rz" | "p" | "id" | "u") {
            return 0;
        }
        let same = |k: usize, s: &Stmt| match &s.kind {
            StmtKind::Gate { name: n, params: p, args: a } => n == name && a.len() == 1 && a[0].name == args[0].name && index(&a[0]) == Some(first + k as f64) && self.exprs(p) == self.exprs(params),
            _ => false,
        };
        let run = body.iter().enumerate().take_while(|(k, s)| same(*k, s)).count();
        // Comments between them stay where they are.
        let clear = self.comments.get(self.next).is_none_or(|c| c.pos > body[run - 1].pos);
        if clear { run } else { 0 }
    }

    /// `compute_1 q; … inv @ compute_1 q;` was a `compute` block. Returns how many
    /// statements it took, or 0 if this is something else.
    fn compute(&mut self, body: &[Stmt], calls: &HashMap<String, usize>) -> Result<usize, String> {
        let StmtKind::Gate { name, params, args } = &body[0].kind else { return Ok(0) };
        if !self.computes.contains_key(name) {
            return Ok(0);
        }
        let same = |s: &Stmt| match &s.kind {
            StmtKind::Inv { body } => matches!(body.as_slice(), [Stmt { kind: StmtKind::Gate { name: n, params: p, args: a }, .. }] if n == name && self.exprs(p) == self.exprs(params) && self.qargs(a) == self.qargs(args)),
            _ => false,
        };
        let last = body.iter().position(same).ok_or_else(|| format!("`{name}` is never undone"))?;
        self.lead(body[0].pos);
        let (gate, first) = &self.computes[name];
        let pmap = gate.params.iter().map(String::as_str).zip(params).collect();
        let qmap = gate.qargs.iter().map(String::as_str).zip(args).collect();
        let inside: Vec<Stmt> = gate.body.iter().map(|s| substitute(s, &pmap, &qmap, None)).collect();
        // The comments of the block are those of the gate.
        let here = std::mem::replace(&mut self.next, *first);
        self.out.push(Line { indent: self.indent, text: "compute {".into(), src: body[0].pos.line });
        self.indented(&inside, calls)?;
        self.next = here;
        self.out.push(Line { indent: self.indent, text: "}".into(), src: 0 });
        self.out.push(Line { indent: self.indent, text: "action {".into(), src: body[1].pos.line });
        self.indent += 1;
        self.statements(&body[1..last], calls)?;
        self.lead(body[last].pos);
        self.indent -= 1;
        self.out.push(Line { indent: self.indent, text: "}".into(), src: 0 });
        self.line("uncompute;", body[last].pos.line);
        Ok(last + 1)
    }

    fn indented(&mut self, body: &[Stmt], calls: &HashMap<String, usize>) -> Result<(), String> {
        self.indent += 1;
        self.statements(body, calls)?;
        self.tail(body);
        self.indent -= 1;
        Ok(())
    }
    fn block(&mut self, head: String, body: &[Stmt], src: u32, calls: &HashMap<String, usize>) -> Result<(), String> {
        self.line(format!("{head} {{"), src);
        self.indented(body, calls)?;
        self.line("}", 0);
        Ok(())
    }

    /// A block that fits next to its condition: one gate, without comments.
    fn one_line(&self, body: &[Stmt]) -> Option<String> {
        let [one] = body else { return None };
        let inside = self.comments.get(self.next).is_some_and(|c| c.pos.line <= one.pos.line + 1);
        if inside { None } else { self.short(one) }
    }

    /// A gate under `ctrl` and `inv`, in one line if it is only one.
    fn short(&self, s: &Stmt) -> Option<String> {
        match &s.kind {
            StmtKind::Gate { name, params, args } => Some(self.gate(name, params, args)),
            StmtKind::Ctrl { controls, body } => match body.as_slice() {
                [one] => Some(format!("ctrl({}) {}", self.controls(controls), self.short(one)?)),
                _ => None,
            },
            StmtKind::Inv { body } => match body.as_slice() {
                [Stmt { kind: StmtKind::Gate { name, params, args }, .. }] => {
                    let back = match name.as_str() {
                        "s" => "sdg",
                        "sdg" => "s",
                        "t" => "tdg",
                        "tdg" => "t",
                        "sx" => "sxdg",
                        "sxdg" => "sx",
                        "x" | "y" | "z" | "h" | "id" | "cx" | "cy" | "cz" | "ccx" | "swap" => name,
                        _ => return Some(format!("inv {}", self.gate(name, params, args))),
                    };
                    Some(self.gate(back, params, args))
                }
                [one] => Some(format!("inv {}", self.short(one)?)),
                _ => None,
            },
            _ => None,
        }
    }

    fn statement(&mut self, s: &Stmt, calls: &HashMap<String, usize>) -> Result<(), String> {
        let at = s.pos.line;
        if let StmtKind::Def { name, params, qargs, body } = &s.kind {
            // Called in pairs, a gate and its inverse, it is a `compute` block.
            if name.starts_with("compute_") && calls.get(name).is_some_and(|n| n % 2 == 0) {
                self.lead(s.pos);
                let gate = Gate { params: params.clone(), qargs: qargs.clone(), body: body.clone() };
                self.computes.insert(name.clone(), (gate, self.next));
                let k = self.braces.partition_point(|(p, ..)| *p < s.pos);
                let depth = self.braces.get(k).map_or(0, |b| b.1);
                let end = self.braces[k..].iter().find(|(_, d, close)| *close && *d == depth).map_or(s.pos, |b| b.0);
                while self.comments.get(self.next).is_some_and(|c| c.pos < end) {
                    self.next += 1;
                }
                return Ok(());
            }
        }
        // The bit that `reset` needs has no place in the text it comes from.
        if !matches!(&s.kind, StmtKind::CReg { name, .. } if name == RESET_BIT) {
            self.lead(s.pos);
        }
        match &s.kind {
            StmtKind::QReg { name, size } => self.line(format!("qreg {name}[{}];", self.expr(size)), at),
            StmtKind::CReg { name, size } => {
                self.runtime.insert(name.clone());
                if name == RESET_BIT {
                    self.out.push(Line { indent: self.indent, text: format!("creg {name}[1];  // where `reset` leaves what it measures"), src: 0 });
                } else {
                    self.line(format!("creg {name}[{}];", self.expr(size)), at);
                }
            }
            StmtKind::Let { name, value } => {
                self.runtime.remove(name);
                self.line(format!("let {name} = {};", self.expr(value)), at);
            }
            StmtKind::LetArray { name, items } => {
                self.runtime.remove(name);
                self.line(format!("let {name} = [{}];", self.exprs(items)), at);
            }
            StmtKind::Param { name, value } => self.line(format!("param {name} = {};", self.expr(value)), at),
            StmtKind::Ui { name, source: UiSource::File(file), .. } => self.line(format!("ui {name} = html {};", quoted(file)), at),
            StmtKind::Ui { name, source: UiSource::Inline(html), .. } => {
                let text = format!("ui {name} = html \"\"\"\n{}\n\"\"\";", html.trim_matches('\n'));
                for (k, t) in text.split('\n').enumerate() {
                    self.out.push(Line { indent: 0, text: t.into(), src: at + k as u32 });
                }
            }
            StmtKind::Int { name, size, init } => {
                self.runtime.insert(name.clone());
                let size = size.as_ref().map_or(String::new(), |n| format!("[{}]", self.expr(n)));
                let init = init.as_ref().map_or(String::new(), |e| format!(" = {}", self.expr(e)));
                self.line(format!("int {name}{size}{init};"), at);
            }
            StmtKind::Assign { name, index, value } => {
                let index = index.as_ref().map_or(String::new(), |i| format!("[{}]", self.expr(i)));
                self.line(format!("{name}{index} = {};", self.expr(value)), at);
            }
            StmtKind::For { var, lo, hi, body } => {
                let hidden = self.runtime.remove(var);
                self.block(format!("for {var} in {}..{}", self.expr(lo), self.end(hi)), body, at, calls)?;
                if hidden {
                    self.runtime.insert(var.clone());
                }
            }
            StmtKind::While { cond, body } => self.block(format!("while ({})", self.expr(cond)), body, at, calls)?,
            StmtKind::If { cond, body, otherwise: None } if self.one_line(body).is_some_and(|b| b.len() < 60) => {
                let text = format!("if ({}) {{ {} }}", self.expr(cond), self.one_line(body).unwrap_or_default());
                self.line(text, at);
            }
            StmtKind::If { cond, body, otherwise } => {
                self.line(format!("if ({}) {{", self.expr(cond)), at);
                self.indented(body, calls)?;
                if let Some(other) = otherwise {
                    self.line("} else {", 0);
                    self.indented(other, calls)?;
                }
                self.line("}", 0);
            }
            StmtKind::Switch { value, cases, default } => {
                self.line(format!("switch ({}) {{", self.expr(value)), at);
                self.indent += 1;
                for (values, body) in cases {
                    self.block(format!("case {}", self.exprs(values)), body, values.first().and_then(place).unwrap_or(0), calls)?;
                }
                if let Some(body) = default {
                    self.block("default".into(), body, 0, calls)?;
                }
                self.indent -= 1;
                self.line("}", 0);
            }
            StmtKind::Def { name, params, qargs, body } => {
                let params = if params.is_empty() { String::new() } else { format!("({})", params.join(", ")) };
                self.block(format!("def {name}{params} {}", qargs.join(", ")), body, at, calls)?;
            }
            StmtKind::Gate { .. } | StmtKind::Ctrl { .. } | StmtKind::Inv { .. } => match (&s.kind, self.short(s)) {
                (_, Some(text)) => self.line(text, at),
                (StmtKind::Ctrl { controls, body }, None) => self.block(format!("ctrl({})", self.controls(controls)), body, at, calls)?,
                (StmtKind::Inv { body }, None) => self.block("inv".into(), body, at, calls)?,
                _ => {}
            },
            StmtKind::Power { k: Expr::Num(k), body } if k.fract() == 0.0 => {
                let body = if *k < 0.0 { vec![Stmt { kind: StmtKind::Inv { body: body.clone() }, pos: s.pos }] } else { body.clone() };
                match (k.abs(), body.as_slice()) {
                    (1.0, body) => self.statements(body, calls)?,
                    (times, body) => self.block(format!("for turn in 0..{times}"), body, at, calls)?,
                }
            }
            StmtKind::Power { .. } => return Err(format!("line {at}: `.qr2` has no powers of a gate that are not whole numbers")),
            StmtKind::Compute { .. } => return Err("a `compute` block in OpenQASM".into()),
            StmtKind::Measure { q, c, reset } => self.line(format!("measure{} {} -> {};", if *reset { "_reset" } else { "" }, self.qarg(q), self.qarg(c)), at),
            StmtKind::Breakpoint(text) => self.line(format!("breakpoint {};", quoted(text)), at),
        }
        Ok(())
    }
}

/// The index of an operand, if it is a plain number.
fn index(q: &QArg) -> Option<f64> {
    match q.sel {
        Sel::Index(Expr::Num(v)) => Some(v),
        _ => None,
    }
}

/// Where an expression is written.
fn place(e: &Expr) -> Option<u32> {
    match e {
        Expr::Num(_) => None,
        Expr::Ident(_, p) | Expr::Index(_, _, p) | Expr::Bin(_, _, _, p) | Expr::Call(_, _, p) => Some(p.line),
        Expr::Neg(a) | Expr::Not(a) => place(a),
    }
}
