//! AST and recursive descent parser for `.qr2`.
//!
//! Grammar (informal):
//! ```text
//! program   := statement*
//! statement :=
//!     'qreg' ID '[' expr ']' ';'            | 'creg' ID '[' expr ']' ';'
//!   | 'let' ID '=' expr ';'
//!   | 'for' ID 'in' expr '..' expr block
//!   | 'let' ID '=' '[' exprs ']' ';'        // constant array
//!   | 'int' ID ['[' expr ']'] ['=' expr] ';' // RUNTIME variable (or array)
//!   | ID ['[' expr ']'] '=' expr ';'        // run time assignment
//!   | 'if' '(' expr ')' body ['else' body]  // static if the condition is known at compile time; otherwise, at run time
//!   | 'while' '(' expr ')' block            // always at run time
//!   | 'switch' '(' expr ')' '{' ('case' exprs block)* ['default' block] '}'
//!   | 'def' ID ['(' ids ')'] ids block      // subroutine: numeric parameters and quantum operands
//!   | 'ctrl' '(' qargs ')' body             // modifier: adds controls
//!   | 'inv' body                            // modifier: adjoint (inverse)
//!   | 'compute' block 'action' block 'uncompute' ';'
//!   | ('measure' | 'measure_reset') qarg '->' qarg ';'
//!   | 'breakpoint' STRING ';'
//!   | ID ['(' exprs ')'] qargs ';'          // gate
//! body   := block | statement
//! qarg   := ID | ID '[' expr ']' | ID '[' expr '..' expr ']'
//! ```

use crate::lexer::{Pos, Tok, Token};
use crate::Diag;

#[derive(Clone, Debug)]
pub enum Expr {
    Num(f64),
    Ident(String, Pos),
    /// `name[expr]` — only makes sense as a classical bit inside an `if`.
    Index(String, Box<Expr>, Pos),
    Neg(Box<Expr>),
    /// `!expr`: logical negation.
    Not(Box<Expr>),
    /// The operator `div` (division of integers) is only written by the OpenQASM importer.
    Bin(Box<Expr>, &'static str, Box<Expr>, Pos),
    Call(String, Vec<Expr>, Pos),
}

#[derive(Clone, Debug)]
pub enum Sel {
    All,
    Index(Expr),
    Range(Expr, Expr),
}

/// Reference to (part of) a register: `q`, `q[3]`, `q[0..4]`.
#[derive(Clone, Debug)]
pub struct QArg {
    pub name: String,
    pub sel: Sel,
    pub pos: Pos,
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub pos: Pos,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    QReg { name: String, size: Expr },
    CReg { name: String, size: Expr },
    Let { name: String, value: Expr },
    /// `param N = 15;` — constant that a form can override.
    Param { name: String, value: Expr },
    /// `ui panel = html "file.html";` or `ui panel = html """…""";`
    Ui { name: String, source: UiSource, source_pos: Pos },
    For { var: String, lo: Expr, hi: Expr, body: Vec<Stmt> },
    /// `let xs = [1, 2, 3];` — constant array (indexed with `xs[i]`).
    LetArray { name: String, items: Vec<Expr> },
    /// `int i = 0;` / `int a[4];` — classical memory that lives at run time.
    Int { name: String, size: Option<Expr>, init: Option<Expr> },
    /// `i = i + 1;`, `a[k] = 0;`, `c = 5;` — run time assignment.
    Assign { name: String, index: Option<Expr>, value: Expr },
    If { cond: Expr, body: Vec<Stmt>, otherwise: Option<Vec<Stmt>> },
    While { cond: Expr, body: Vec<Stmt> },
    Switch { value: Expr, cases: Vec<(Vec<Expr>, Vec<Stmt>)>, default: Option<Vec<Stmt>> },
    /// `def name(p1, p2) a, b { … }` — subroutine expanded at each call.
    Def { name: String, params: Vec<String>, qargs: Vec<String>, body: Vec<Stmt> },
    Ctrl { controls: Vec<QArg>, body: Vec<Stmt> },
    Inv { body: Vec<Stmt> },
    /// The body `k` times (its inverse if `k < 0`), or a fractional power of a
    /// one-qubit gate. Only OpenQASM writes it: `pow(k) @`.
    Power { k: Expr, body: Vec<Stmt> },
    Compute { compute: Vec<Stmt>, action: Vec<Stmt> },
    Measure { q: QArg, c: QArg, reset: bool },
    Breakpoint(String),
    Gate { name: String, params: Vec<Expr>, args: Vec<QArg> },
}

/// Where the HTML of a `ui` panel comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum UiSource {
    /// Relative path to an `.html` file.
    File(String),
    /// HTML written in the `.qr2` itself between triple quotes.
    Inline(String),
}

/// How deep a program may nest. Parsing and elaborating are recursive, so
/// without a limit a hostile file could exhaust the stack, and that ends the
/// whole server, not just the compilation. No real program comes close.
#[derive(Default)]
pub(crate) struct Nesting {
    blocks: usize,
    /// Expressions being parsed, one inside another.
    exprs: usize,
    /// Operators and parentheses of the outermost one: a bound of its depth.
    size: usize,
}

impl Nesting {
    const BLOCKS: usize = 64;
    const SIZE: usize = 1000;
    /// Levels of precedence are crossed again inside each parenthesis.
    const PARENTHESIS: usize = 10;

    pub(crate) fn open_block(&mut self, pos: Pos) -> Result<(), Diag> {
        self.blocks += 1;
        if self.blocks > Self::BLOCKS {
            return Err(Diag::new(pos, format!("too many blocks one inside another (the limit is {})", Self::BLOCKS)));
        }
        Ok(())
    }
    pub(crate) fn close_block(&mut self) {
        self.blocks -= 1;
    }
    pub(crate) fn open_expr(&mut self, pos: Pos) -> Result<(), Diag> {
        if self.exprs == 0 {
            self.size = 0;
        }
        self.exprs += 1;
        self.grow(Self::PARENTHESIS, pos)
    }
    pub(crate) fn close_expr(&mut self) {
        self.exprs -= 1;
    }
    pub(crate) fn operator(&mut self, pos: Pos) -> Result<(), Diag> {
        self.grow(1, pos)
    }
    fn grow(&mut self, by: usize, pos: Pos) -> Result<(), Diag> {
        self.size += by;
        if self.size > Self::SIZE {
            return Err(Diag::new(pos, "this expression is too long or too nested: split it with `let`"));
        }
        Ok(())
    }
}

pub struct Parser {
    toks: Vec<Token>,
    i: usize,
    nesting: Nesting,
}

type PResult<T> = Result<T, Diag>;

impl Parser {
    pub fn new(toks: Vec<Token>) -> Self {
        Parser { toks, i: 0, nesting: Nesting::default() }
    }

    fn peek(&self) -> &Tok {
        &self.toks[self.i].tok
    }
    fn pos(&self) -> Pos {
        self.toks[self.i].pos
    }
    fn bump(&mut self) -> Token {
        let t = self.toks[self.i].clone();
        if self.i + 1 < self.toks.len() {
            self.i += 1;
        }
        t
    }
    fn is_sym(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Sym(x) if *x == s)
    }
    fn is_kw(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Ident(x) if x == s)
    }
    fn eat_sym(&mut self, s: &str) -> bool {
        if self.is_sym(s) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn describe(&self) -> String {
        match self.peek() {
            Tok::Ident(s) => format!("`{s}`"),
            Tok::Num(n) => format!("`{n}`"),
            Tok::Str(_) | Tok::RawStr(_) => "a string".into(),
            Tok::Sym(s) => format!("`{s}`"),
            Tok::Eof => "end of file".into(),
        }
    }
    fn expect_sym(&mut self, s: &str) -> PResult<()> {
        if self.eat_sym(s) {
            Ok(())
        } else {
            Err(Diag::new(self.pos(), format!("expected `{s}` but found {}", self.describe())))
        }
    }
    fn expect_kw(&mut self, s: &str) -> PResult<()> {
        if self.is_kw(s) {
            self.bump();
            Ok(())
        } else {
            Err(Diag::new(self.pos(), format!("expected `{s}` but found {}", self.describe())))
        }
    }
    fn ident(&mut self, what: &str) -> PResult<String> {
        match self.peek().clone() {
            Tok::Ident(s) => {
                self.bump();
                Ok(s)
            }
            _ => Err(Diag::new(self.pos(), format!("expected {what} but found {}", self.describe()))),
        }
    }

    pub fn program(&mut self) -> PResult<Vec<Stmt>> {
        let mut out = Vec::new();
        while *self.peek() != Tok::Eof {
            out.push(self.stmt()?);
        }
        Ok(out)
    }

    fn block(&mut self) -> PResult<Vec<Stmt>> {
        self.expect_sym("{")?;
        let mut out = Vec::new();
        while !self.is_sym("}") {
            if *self.peek() == Tok::Eof {
                return Err(Diag::new(self.pos(), "unclosed block: missing `}`"));
            }
            out.push(self.stmt()?);
        }
        self.bump();
        Ok(out)
    }

    /// A block `{ ... }` or a single statement (for `ctrl(c) x t;`).
    fn body(&mut self) -> PResult<Vec<Stmt>> {
        if self.is_sym("{") {
            self.block()
        } else {
            Ok(vec![self.stmt()?])
        }
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        self.nesting.open_block(self.pos())?;
        let stmt = self.stmt_inside()?;
        self.nesting.close_block();
        Ok(stmt)
    }
    fn stmt_inside(&mut self) -> PResult<Stmt> {
        let pos = self.pos();
        let name = self.ident("a statement")?;
        let kind = match name.as_str() {
            "qreg" | "creg" => {
                let reg = self.ident("the register name")?;
                self.expect_sym("[")?;
                let size = self.expr()?;
                self.expect_sym("]")?;
                self.expect_sym(";")?;
                if name == "qreg" {
                    StmtKind::QReg { name: reg, size }
                } else {
                    StmtKind::CReg { name: reg, size }
                }
            }
            "let" => {
                let var = self.ident("the constant name")?;
                self.expect_sym("=")?;
                if self.eat_sym("[") {
                    let mut items = Vec::new();
                    while !self.is_sym("]") {
                        items.push(self.expr()?);
                        if !self.eat_sym(",") {
                            break;
                        }
                    }
                    self.expect_sym("]")?;
                    self.expect_sym(";")?;
                    StmtKind::LetArray { name: var, items }
                } else {
                    let value = self.expr()?;
                    self.expect_sym(";")?;
                    StmtKind::Let { name: var, value }
                }
            }
            "int" => {
                let var = self.ident("the variable name")?;
                let size = if self.eat_sym("[") {
                    let size = self.expr()?;
                    self.expect_sym("]")?;
                    Some(size)
                } else {
                    None
                };
                let init = if self.eat_sym("=") { Some(self.expr()?) } else { None };
                self.expect_sym(";")?;
                StmtKind::Int { name: var, size, init }
            }
            "while" => {
                self.expect_sym("(")?;
                let cond = self.expr()?;
                self.expect_sym(")")?;
                StmtKind::While { cond, body: self.block()? }
            }
            "switch" => {
                self.expect_sym("(")?;
                let value = self.expr()?;
                self.expect_sym(")")?;
                self.expect_sym("{")?;
                let (mut cases, mut default) = (Vec::new(), None);
                while !self.eat_sym("}") {
                    let at = self.pos();
                    match self.ident("`case` or `default`")?.as_str() {
                        "case" => {
                            let mut values = vec![self.expr()?];
                            while self.eat_sym(",") {
                                values.push(self.expr()?);
                            }
                            cases.push((values, self.block()?));
                        }
                        "default" if default.is_none() => default = Some(self.block()?),
                        other => return Err(Diag::new(at, format!("expected `case` or a single `default` inside `switch`, not `{other}`"))),
                    }
                }
                StmtKind::Switch { value, cases, default }
            }
            "def" => {
                let def = self.ident("the subroutine name")?;
                let mut params = Vec::new();
                if self.eat_sym("(") {
                    while !self.is_sym(")") {
                        params.push(self.ident("a parameter name")?);
                        if !self.eat_sym(",") {
                            break;
                        }
                    }
                    self.expect_sym(")")?;
                }
                let mut qargs = Vec::new();
                while !self.is_sym("{") {
                    qargs.push(self.ident("a quantum operand name")?);
                    if !self.eat_sym(",") {
                        break;
                    }
                }
                StmtKind::Def { name: def, params, qargs, body: self.block()? }
            }
            "param" => {
                let var = self.ident("the parameter name")?;
                self.expect_sym("=")?;
                let value = self.expr()?;
                self.expect_sym(";")?;
                StmtKind::Param { name: var, value }
            }
            "ui" => {
                let panel = self.ident("the panel name")?;
                self.expect_sym("=")?;
                self.expect_kw("html")?;
                let source_pos = self.pos();
                let source = match self.bump().tok {
                    Tok::Str(path) => UiSource::File(path),
                    Tok::RawStr(html) => UiSource::Inline(html),
                    _ => {
                        return Err(Diag::new(
                            source_pos,
                            "`html` must be followed by a quoted path (\"panel.html\") or HTML in triple quotes (\"\"\" … \"\"\")",
                        ))
                    }
                };
                self.expect_sym(";")?;
                StmtKind::Ui { name: panel, source, source_pos }
            }
            "for" => {
                let var = self.ident("the `for` variable")?;
                self.expect_kw("in")?;
                let lo = self.expr()?;
                self.expect_sym("..")?;
                let hi = self.expr()?;
                let body = self.block()?;
                StmtKind::For { var, lo, hi, body }
            }
            "if" => {
                self.expect_sym("(")?;
                let cond = self.expr()?;
                self.expect_sym(")")?;
                let body = self.body()?;
                let otherwise = if self.is_kw("else") {
                    self.bump();
                    Some(self.body()?)
                } else {
                    None
                };
                StmtKind::If { cond, body, otherwise }
            }
            "ctrl" => {
                self.expect_sym("(")?;
                let controls = self.qargs()?;
                self.expect_sym(")")?;
                let body = self.body()?;
                StmtKind::Ctrl { controls, body }
            }
            "inv" => StmtKind::Inv { body: self.body()? },
            "compute" => {
                let compute = self.block()?;
                self.expect_kw("action")?;
                let action = self.block()?;
                self.expect_kw("uncompute")?;
                self.expect_sym(";")?;
                StmtKind::Compute { compute, action }
            }
            "measure" | "measure_reset" => {
                let q = self.qarg()?;
                self.expect_sym("->")?;
                let c = self.qarg()?;
                self.expect_sym(";")?;
                StmtKind::Measure { q, c, reset: name == "measure_reset" }
            }
            "breakpoint" => {
                let msg = match self.peek().clone() {
                    Tok::Str(s) => {
                        self.bump();
                        s
                    }
                    _ => String::new(),
                };
                self.expect_sym(";")?;
                StmtKind::Breakpoint(msg)
            }
            "action" | "uncompute" => {
                return Err(Diag::new(pos, format!("`{name}` can only appear after a `compute {{ ... }}` block")));
            }
            "else" | "case" | "default" => {
                return Err(Diag::new(pos, format!("stray `{name}`: it can only appear as part of an `if` or a `switch`")));
            }
            // `i = …;` or `a[k] = …;`: assignment (a gate is never followed by `=` or `[`).
            _ if self.is_sym("=") || self.is_sym("[") => {
                let index = if self.eat_sym("[") {
                    let index = self.expr()?;
                    self.expect_sym("]")?;
                    Some(index)
                } else {
                    None
                };
                self.expect_sym("=")?;
                let value = self.expr()?;
                self.expect_sym(";")?;
                StmtKind::Assign { name, index, value }
            }
            _ => {
                let mut params = Vec::new();
                if self.eat_sym("(") {
                    if !self.is_sym(")") {
                        loop {
                            params.push(self.expr()?);
                            if !self.eat_sym(",") {
                                break;
                            }
                        }
                    }
                    self.expect_sym(")")?;
                }
                let args = self.qargs().and_then(|args| self.expect_sym(";").map(|_| args));
                let args = match args {
                    Ok(args) => args,
                    // A misspelled keyword (`mesure q -> c;`) is read as a gate and
                    // fails later on: the useful error is the one about the name.
                    Err(mut e) => {
                        const KEYWORDS: &[&str] = &["measure", "reset", "breakpoint", "qreg", "creg", "let", "param", "def", "ctrl", "while", "switch", "int"];
                        if !crate::elab::KNOWN_GATES.contains(&name.as_str()) {
                            let hint = crate::elab::did_you_mean(&name, KEYWORDS.iter().copied());
                            if !hint.is_empty() {
                                e = Diag::new(pos, format!("`{name}` is not a known statement{hint}"));
                            }
                        }
                        return Err(e);
                    }
                };
                StmtKind::Gate { name, params, args }
            }
        };
        Ok(Stmt { kind, pos })
    }

    fn qargs(&mut self) -> PResult<Vec<QArg>> {
        let mut v = vec![self.qarg()?];
        while self.eat_sym(",") {
            v.push(self.qarg()?);
        }
        Ok(v)
    }

    fn qarg(&mut self) -> PResult<QArg> {
        let pos = self.pos();
        let name = self.ident("a register (e.g. `q` or `q[0]`)")?;
        let sel = if self.eat_sym("[") {
            let a = self.expr()?;
            let sel = if self.eat_sym("..") { Sel::Range(a, self.expr()?) } else { Sel::Index(a) };
            self.expect_sym("]")?;
            sel
        } else {
            Sel::All
        };
        Ok(QArg { name, sel, pos })
    }

    // --- Classical expressions (evaluated 100% at compile time) ------------
    // (or at run time, if they mention a `creg` or an `int` variable).
    // Precedence, lowest to highest: ||, &&, comparison, | ^, &, << >>, + -, * / %, unary - !, **

    pub fn expr(&mut self) -> PResult<Expr> {
        self.nesting.open_expr(self.pos())?;
        let e = self.binary_level(&["||"], Self::logic_and)?;
        self.nesting.close_expr();
        Ok(e)
    }
    fn logic_and(&mut self) -> PResult<Expr> {
        self.binary_level(&["&&"], Self::comparison)
    }
    fn comparison(&mut self) -> PResult<Expr> {
        let lhs = self.bitor()?;
        for op in ["==", "!=", "<=", ">=", "<", ">"] {
            if self.is_sym(op) {
                let pos = self.pos();
                self.bump();
                let rhs = self.bitor()?;
                return Ok(Expr::Bin(Box::new(lhs), op, Box::new(rhs), pos));
            }
        }
        Ok(lhs)
    }

    fn binary_level(&mut self, ops: &[&'static str], next: fn(&mut Self) -> PResult<Expr>) -> PResult<Expr> {
        let mut lhs = next(self)?;
        'outer: loop {
            for op in ops {
                if self.is_sym(op) {
                    let pos = self.pos();
                    self.bump();
                    self.nesting.operator(pos)?;
                    let rhs = next(self)?;
                    lhs = Expr::Bin(Box::new(lhs), op, Box::new(rhs), pos);
                    continue 'outer;
                }
            }
            return Ok(lhs);
        }
    }
    fn bitor(&mut self) -> PResult<Expr> {
        self.binary_level(&["|"], Self::bitxor)
    }
    fn bitxor(&mut self) -> PResult<Expr> {
        self.binary_level(&["^"], Self::bitand)
    }
    fn bitand(&mut self) -> PResult<Expr> {
        self.binary_level(&["&"], Self::shift)
    }
    fn shift(&mut self) -> PResult<Expr> {
        self.binary_level(&["<<", ">>"], Self::additive)
    }
    fn additive(&mut self) -> PResult<Expr> {
        self.binary_level(&["+", "-"], Self::multiplicative)
    }
    fn multiplicative(&mut self) -> PResult<Expr> {
        self.binary_level(&["*", "/", "%"], Self::unary)
    }
    fn unary(&mut self) -> PResult<Expr> {
        self.nesting.operator(self.pos())?;
        if self.eat_sym("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        if self.eat_sym("!") {
            return Ok(Expr::Not(Box::new(self.unary()?)));
        }
        self.power()
    }
    fn power(&mut self) -> PResult<Expr> {
        let base = self.primary()?;
        if self.is_sym("**") {
            let pos = self.pos();
            self.bump();
            let exp = self.unary()?; // right-associative: 2**3**2 = 2**9
            return Ok(Expr::Bin(Box::new(base), "**", Box::new(exp), pos));
        }
        Ok(base)
    }
    fn primary(&mut self) -> PResult<Expr> {
        let pos = self.pos();
        match self.peek().clone() {
            Tok::Num(n) => {
                self.bump();
                Ok(Expr::Num(n))
            }
            Tok::Ident(name) => {
                self.bump();
                if self.eat_sym("(") {
                    let mut args = Vec::new();
                    if !self.is_sym(")") {
                        loop {
                            args.push(self.expr()?);
                            if !self.eat_sym(",") {
                                break;
                            }
                        }
                    }
                    self.expect_sym(")")?;
                    Ok(Expr::Call(name, args, pos))
                } else if self.eat_sym("[") {
                    let idx = self.expr()?;
                    self.expect_sym("]")?;
                    Ok(Expr::Index(name, Box::new(idx), pos))
                } else {
                    Ok(Expr::Ident(name, pos))
                }
            }
            Tok::Sym("(") => {
                self.bump();
                let e = self.expr()?;
                self.expect_sym(")")?;
                Ok(e)
            }
            _ => Err(Diag::new(pos, format!("expected an expression but found {}", self.describe()))),
        }
    }
}
