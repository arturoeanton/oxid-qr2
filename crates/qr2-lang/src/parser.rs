//! AST y parser recursivo descendente de `.qr2`.
//!
//! Gramática (informal):
//! ```text
//! programa := sentencia*
//! sentencia :=
//!     'qreg' ID '[' expr ']' ';'            | 'creg' ID '[' expr ']' ';'
//!   | 'let' ID '=' expr ';'
//!   | 'for' ID 'in' expr '..' expr bloque
//!   | 'if' '(' expr ')' cuerpo              // estático si no menciona un creg; clásico-condicional si `creg == valor`
//!   | 'ctrl' '(' qargs ')' cuerpo           // modificador: agrega controles
//!   | 'inv' cuerpo                          // modificador: adjunta (inversa)
//!   | 'compute' bloque 'action' bloque 'uncompute' ';'
//!   | ('measure' | 'measure_reset') qarg '->' qarg ';'
//!   | 'breakpoint' STRING ';'
//!   | ID ['(' exprs ')'] qargs ';'          // compuerta
//! cuerpo := bloque | sentencia
//! qarg   := ID | ID '[' expr ']' | ID '[' expr '..' expr ']'
//! ```

use crate::lexer::{Pos, Tok, Token};
use crate::Diag;

#[derive(Clone, Debug)]
pub enum Expr {
    Num(f64),
    Ident(String, Pos),
    /// `nombre[expr]` — sólo tiene sentido como bit clásico dentro de un `if`.
    Index(String, Box<Expr>, Pos),
    Neg(Box<Expr>),
    Bin(Box<Expr>, &'static str, Box<Expr>, Pos),
    Call(String, Vec<Expr>, Pos),
}

#[derive(Clone, Debug)]
pub enum Sel {
    All,
    Index(Expr),
    Range(Expr, Expr),
}

/// Referencia a (parte de) un registro: `q`, `q[3]`, `q[0..4]`.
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
    /// `param N = 15;` — constante que un formulario puede sobreescribir.
    Param { name: String, value: Expr },
    /// `ui panel = html "archivo.html";` o `ui panel = html """…""";`
    Ui { name: String, source: UiSource, source_pos: Pos },
    For { var: String, lo: Expr, hi: Expr, body: Vec<Stmt> },
    If { cond: Expr, body: Vec<Stmt> },
    Ctrl { controls: Vec<QArg>, body: Vec<Stmt> },
    Inv { body: Vec<Stmt> },
    Compute { compute: Vec<Stmt>, action: Vec<Stmt> },
    Measure { q: QArg, c: QArg, reset: bool },
    Breakpoint(String),
    Gate { name: String, params: Vec<Expr>, args: Vec<QArg> },
}

/// De dónde sale el HTML de un panel `ui`.
#[derive(Clone, Debug, PartialEq)]
pub enum UiSource {
    /// Ruta relativa a un archivo `.html`.
    File(String),
    /// HTML escrito en el propio `.qr2` entre comillas triples.
    Inline(String),
}

pub struct Parser {
    toks: Vec<Token>,
    i: usize,
}

type PResult<T> = Result<T, Diag>;

impl Parser {
    pub fn new(toks: Vec<Token>) -> Self {
        Parser { toks, i: 0 }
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
            Tok::Str(_) | Tok::RawStr(_) => "una cadena".into(),
            Tok::Sym(s) => format!("`{s}`"),
            Tok::Eof => "fin de archivo".into(),
        }
    }
    fn expect_sym(&mut self, s: &str) -> PResult<()> {
        if self.eat_sym(s) {
            Ok(())
        } else {
            Err(Diag::new(self.pos(), format!("se esperaba `{s}` pero se encontró {}", self.describe())))
        }
    }
    fn expect_kw(&mut self, s: &str) -> PResult<()> {
        if self.is_kw(s) {
            self.bump();
            Ok(())
        } else {
            Err(Diag::new(self.pos(), format!("se esperaba `{s}` pero se encontró {}", self.describe())))
        }
    }
    fn ident(&mut self, what: &str) -> PResult<String> {
        match self.peek().clone() {
            Tok::Ident(s) => {
                self.bump();
                Ok(s)
            }
            _ => Err(Diag::new(self.pos(), format!("se esperaba {what} pero se encontró {}", self.describe()))),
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
                return Err(Diag::new(self.pos(), "bloque sin cerrar: falta `}`"));
            }
            out.push(self.stmt()?);
        }
        self.bump();
        Ok(out)
    }

    /// Un bloque `{ ... }` o una única sentencia (para `ctrl(c) x t;`).
    fn body(&mut self) -> PResult<Vec<Stmt>> {
        if self.is_sym("{") {
            self.block()
        } else {
            Ok(vec![self.stmt()?])
        }
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        let pos = self.pos();
        let name = self.ident("una sentencia")?;
        let kind = match name.as_str() {
            "qreg" | "creg" => {
                let reg = self.ident("el nombre del registro")?;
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
                let var = self.ident("el nombre de la constante")?;
                self.expect_sym("=")?;
                let value = self.expr()?;
                self.expect_sym(";")?;
                StmtKind::Let { name: var, value }
            }
            "param" => {
                let var = self.ident("el nombre del parámetro")?;
                self.expect_sym("=")?;
                let value = self.expr()?;
                self.expect_sym(";")?;
                StmtKind::Param { name: var, value }
            }
            "ui" => {
                let panel = self.ident("el nombre del panel")?;
                self.expect_sym("=")?;
                self.expect_kw("html")?;
                let source_pos = self.pos();
                let source = match self.bump().tok {
                    Tok::Str(path) => UiSource::File(path),
                    Tok::RawStr(html) => UiSource::Inline(html),
                    _ => {
                        return Err(Diag::new(
                            source_pos,
                            "después de `html` va una ruta entre comillas (\"panel.html\") o HTML entre comillas triples (\"\"\" … \"\"\")",
                        ))
                    }
                };
                self.expect_sym(";")?;
                StmtKind::Ui { name: panel, source, source_pos }
            }
            "for" => {
                let var = self.ident("la variable del `for`")?;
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
                StmtKind::If { cond, body }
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
                return Err(Diag::new(pos, format!("`{name}` sólo puede aparecer después de un bloque `compute {{ ... }}`")));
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
                let args = self.qargs()?;
                self.expect_sym(";")?;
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
        let name = self.ident("un registro (p. ej. `q` o `q[0]`)")?;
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

    // --- Expresiones clásicas (se evalúan 100% en compilación) -------------
    // Precedencia, de menor a mayor: comparación, &, << >>, + -, * / %, unario -, **

    pub fn expr(&mut self) -> PResult<Expr> {
        let lhs = self.bitand()?;
        for op in ["==", "!=", "<=", ">=", "<", ">"] {
            if self.is_sym(op) {
                let pos = self.pos();
                self.bump();
                let rhs = self.bitand()?;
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
                    let rhs = next(self)?;
                    lhs = Expr::Bin(Box::new(lhs), op, Box::new(rhs), pos);
                    continue 'outer;
                }
            }
            return Ok(lhs);
        }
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
        if self.eat_sym("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        self.power()
    }
    fn power(&mut self) -> PResult<Expr> {
        let base = self.primary()?;
        if self.is_sym("**") {
            let pos = self.pos();
            self.bump();
            let exp = self.unary()?; // asociativa a derecha: 2**3**2 = 2**9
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
            _ => Err(Diag::new(pos, format!("se esperaba una expresión pero se encontró {}", self.describe()))),
        }
    }
}
