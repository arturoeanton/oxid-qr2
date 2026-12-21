//! Interoperabilidad con **OpenQASM** (2.0 y 3.x): el idioma común del
//! ecosistema cuántico (Qiskit, Cirq, Braket, PennyLane…).
//!
//! * **Importar** ([`parse`]): un programa OpenQASM se traduce al *mismo AST*
//!   que produce el parser de `.qr2`. De ahí en más sigue el pipeline normal
//!   (elaboración → lowering → fusión), así que corre en todos los backends y
//!   con la misma velocidad que un `.qr2` nativo. Los errores conservan la
//!   línea y columna del archivo OpenQASM.
//! * **Exportar** ([`export`]): el bytecode ya compilado (sin fusionar y con
//!   todo bajado a compuertas) se escribe como OpenQASM 3 estándar, listo para
//!   abrir en otra herramienta o mandar a hardware real.
//!
//! ## Subconjunto soportado al importar
//!
//! | Construcción | Notas |
//! |---|---|
//! | `OPENQASM 2.0;` / `OPENQASM 3.0;`, `include "…";` | los `include` se aceptan: las compuertas estándar ya vienen incorporadas |
//! | `qreg`/`creg`, `qubit[n] q;`, `bit[n] c;` | |
//! | `const`/`int`/`uint`/`float`/`angle`/`bool` con valor inicial | constantes de compilación |
//! | `input float theta;` | equivale a `param` (lo puede inyectar un formulario) |
//! | `gate nombre(params) qubits { … }` | se expanden en el lugar de uso |
//! | `ctrl @`, `ctrl(n) @`, `negctrl @`, `inv @`, `pow(k) @` | `k` entero |
//! | compuertas de `stdgates.inc` y `qelib1.inc` | `U`, `u1/u2/u3`, `p`, `sx`, `cx`, `ccx`, `crz`, `cswap`, `rzz`… |
//! | `c = measure q;`, `measure q -> c;`, `reset q;`, `barrier` | |
//! | `if (c == v) … else …`, `if (c[0] == 1 && c[1] == 0)` | condición sobre bits medidos, o estática |
//! | `for i in [a:b]`, `[a:paso:b]`, `{1, 2, 3}` | rangos resueltos al compilar |
//! | `// @qr2 breakpoint "…"`, `// @qr2 ui nombre "x.html"`, `// @qr2 default theta 1.5` | extensiones del IDE escritas como comentario: cualquier otra herramienta las saltea. También se aceptan como `pragma qr2 …` |
//!
//! **Fuera del subconjunto** (dan un error claro): `while`, `def`, `defcal`,
//! `cal`, pulsos y tiempos (`delay`, `duration`, `stretch`, `box`), `extern`,
//! `switch`, arreglos, alias (`let`), qubits físicos (`$0`) y asignaciones
//! clásicas en ejecución. Todo eso necesita un intérprete dinámico; acá el
//! circuito se resuelve entero al compilar.

use crate::ir::{Cond, Op, OpKind, Program};
use crate::lexer::Pos;
use crate::math::{gate_h, gate_phase, gate_rx, gate_ry, gate_rz, gate_sx, gate_u, gate_x, gate_y, gate_z, mat2_dagger, mat2_identity, Mat2, C64};
use crate::parser::{Expr, QArg, Sel, Stmt, StmtKind, UiSource};
use crate::Diag;
use std::collections::HashMap;
use std::f64::consts::PI;

/// ¿El fuente es OpenQASM? (Su primera sentencia, salteando comentarios, es `OPENQASM …;`.)
pub fn is_qasm(src: &str) -> bool {
    let mut s = src.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("//") {
            s = rest.split_once('\n').map_or("", |(_, r)| r).trim_start();
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map_or("", |(_, r)| r).trim_start();
        } else {
            return s.starts_with("OPENQASM");
        }
    }
}

// ═════════════════════════════════════════════════════════════════════════
// Lexer
// ═════════════════════════════════════════════════════════════════════════

#[derive(Clone, Debug, PartialEq)]
enum T {
    Id(String),
    Num(f64),
    Str(String),
    Sym(&'static str),
    /// `pragma …` / `#pragma …`: el resto de la línea, sin interpretar.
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
            // Comentario-directiva `// @qr2 …`: extensión del IDE que cualquier otra
            // herramienta saltea por ser un comentario (a diferencia de `pragma`,
            // que algunos importadores rechazan).
            let text: String = c[from..i].iter().collect();
            if let Some(directive) = text.trim().strip_prefix("@qr2").filter(|r| r.starts_with(char::is_whitespace)) {
                out.push((T::Pragma(format!("qr2 {}", directive.trim())), pos));
            }
        } else if ch == '/' && c.get(i + 1) == Some(&'*') {
            while i < c.len() && !(c[i] == '*' && c.get(i + 1) == Some(&'/')) {
                adv!();
            }
            if i >= c.len() {
                return Err(Diag::new(pos, "comentario `/*` sin cerrar"));
            }
            adv!();
            adv!();
        } else if ch == '@' && matches!(out.last(), None | Some((T::Sym(";" | "{" | "}") | T::Pragma(_), _))) {
            // Anotación (`@algo …` al inicio de una sentencia): se ignora hasta fin de línea.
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
                    // Sufijo de unidad: un tiempo (`10ns`, `2.5us`, `40dt`). Se acepta
                    // como número; sólo aparece en `delay` / `duration`, que no
                    // cambian el estado en una simulación sin ruido.
                    let unit_at = i;
                    while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                        adv!();
                    }
                    let unit: String = c[unit_at..i].iter().collect();
                    if !matches!(unit.as_str(), "ns" | "us" | "µs" | "μs" | "ms" | "s" | "dt") {
                        return Err(Diag::new(pos, format!("literal no soportado: `{unit}` no es una unidad de tiempo (los imaginarios como `2im` están fuera del subconjunto)")));
                    }
                    c[start..unit_at].iter().filter(|d| **d != '_').collect::<String>().parse::<f64>().ok()
                } else {
                c[start..i].iter().filter(|d| **d != '_').collect::<String>().parse::<f64>().ok()
                }
            };
            let Some(value) = value else { return Err(Diag::new(pos, "número mal formado")) };
            out.push((T::Num(value), pos));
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
                return Err(Diag::new(pos, format!("directiva `{word}` desconocida")));
            } else {
                out.push((T::Id(word), pos));
            }
        } else if ch == '"' || ch == '\'' {
            adv!();
            let start = i;
            while i < c.len() && c[i] != ch {
                if c[i] == '\n' {
                    return Err(Diag::new(pos, "cadena sin cerrar"));
                }
                adv!();
            }
            if i >= c.len() {
                return Err(Diag::new(pos, "cadena sin cerrar"));
            }
            out.push((T::Str(c[start..i].iter().collect()), pos));
            adv!();
        } else {
            let Some(sym) = SYMS.iter().find(|s| c[i..].iter().take(s.len()).copied().eq(s.chars())) else {
                return Err(Diag::new(pos, format!("carácter inesperado `{ch}`")));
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
// Importador: OpenQASM → AST de .qr2
// ═════════════════════════════════════════════════════════════════════════

type PResult<T> = Result<T, Diag>;

/// Definición `gate`: su cuerpo ya está traducido al AST, en términos de los
/// nombres formales. Usarla es sustituir formales por argumentos reales.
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
    toks: Vec<(T, Pos)>,
    i: usize,
    /// Registros declarados → tamaño (`None` = un solo qubit/bit, sin corchetes).
    qregs: HashMap<String, Option<Expr>>,
    cregs: HashMap<String, Option<Expr>>,
    gates: HashMap<String, GateDef>,
    /// Valores por defecto de los `input` (`pragma qr2 default nombre valor`).
    defaults: HashMap<String, f64>,
    /// Qubits formales mientras se traduce el cuerpo de un `gate`.
    formals: Option<Vec<String>>,
    uniq: usize,
    /// `reset q;` se traduce a medir-y-reciclar sobre un bit descartable.
    needs_reset_bit: bool,
    /// Variables clásicas a las que el programa les asigna después de
    /// declararlas: ésas viven en ejecución (`int`), el resto son constantes.
    mutable: std::collections::HashSet<String>,
    /// Subrutinas `def`: por cada argumento, si es un qubit.
    defs: HashMap<String, Vec<bool>>,
}

/// Bit clásico descartable que absorbe las mediciones de `reset`.
const RESET_BIT: &str = "_reset";

/// Compuertas de `qelib1.inc` que no son una estándar con controles: los
/// Toffoli "de fase relativa". Se definen en OpenQASM, tal como en el original.
const PRELUDE: &str = "
gate rccx a, b, c { u2(0, pi) c; u1(pi/4) c; cx b, c; u1(-pi/4) c; cx a, c; u1(pi/4) c; cx b, c; u1(-pi/4) c; u2(0, pi) c; }
gate rc3x a, b, c, d {
  u2(0, pi) d; u1(pi/4) d; cx c, d; u1(-pi/4) d; u2(0, pi) d;
  cx a, d; u1(pi/4) d; cx b, d; u1(-pi/4) d; cx a, d; u1(pi/4) d; cx b, d; u1(-pi/4) d;
  u2(0, pi) d; u1(pi/4) d; cx c, d; u1(-pi/4) d; u2(0, pi) d;
}";

impl Importer {
    fn new(toks: Vec<(T, Pos)>) -> Self {
        Importer { toks, i: 0, qregs: HashMap::new(), cregs: HashMap::new(), gates: HashMap::new(), defaults: HashMap::new(), formals: None, uniq: 0, needs_reset_bit: false, mutable: Default::default(), defs: HashMap::new() }
    }
}

/// Traduce un programa OpenQASM al AST de `.qr2`.
pub fn parse(src: &str) -> Result<Vec<Stmt>, Diag> {
    let mut prelude = Importer::new(lex(PRELUDE)?);
    while *prelude.peek() != T::Eof {
        prelude.gate_definition()?;
    }
    let mut p = Importer::new(lex(src)?);
    p.gates = prelude.gates;
    // Pasada previa: ¿a qué nombres se les asigna al comienzo de una sentencia?
    for w in p.toks.windows(3) {
        if let (T::Sym(";" | "{" | "}") | T::Pragma(_), T::Id(name), T::Sym("=" | "+=" | "-=" | "*=" | "/=" | "++" | "[")) = (&w[0].0, &w[1].0, &w[2].0) {
            p.mutable.insert(name.clone());
        }
    }
    let start = p.pos();
    p.expect_id("OPENQASM")?;
    match p.bump() {
        T::Num(v) if (2.0..4.0).contains(&v) => {}
        _ => return Err(Diag::new(start, "se esperaba la versión: `OPENQASM 2.0;` u `OPENQASM 3.0;`")),
    }
    p.expect(";")?;
    let mut out = Vec::new();
    while *p.peek() != T::Eof {
        p.stmt(&mut out)?;
    }
    if p.needs_reset_bit {
        out.insert(0, Stmt { kind: StmtKind::CReg { name: RESET_BIT.into(), size: Expr::Num(1.0) }, pos: start });
    }
    Ok(out)
}

fn num(v: f64) -> Expr {
    Expr::Num(v)
}
fn bin(a: Expr, op: &'static str, b: Expr, pos: Pos) -> Expr {
    Expr::Bin(Box::new(a), op, Box::new(b), pos)
}

impl Importer {
    // ------------------------------------------------------------ utilidades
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
            T::Num(n) => format!("`{n}`"),
            T::Str(_) => "una cadena".into(),
            T::Sym(s) => format!("`{s}`"),
            T::Pragma(_) => "un `pragma`".into(),
            T::Eof => "fin de archivo".into(),
        }
    }
    fn expect(&mut self, s: &str) -> PResult<()> {
        if self.eat(s) {
            Ok(())
        } else {
            Err(Diag::new(self.pos(), format!("se esperaba `{s}` pero se encontró {}", self.describe())))
        }
    }
    fn expect_id(&mut self, s: &str) -> PResult<()> {
        if self.is_id(s) {
            self.bump();
            Ok(())
        } else {
            Err(Diag::new(self.pos(), format!("se esperaba `{s}` pero se encontró {}", self.describe())))
        }
    }
    fn ident(&mut self, what: &str) -> PResult<String> {
        match self.peek().clone() {
            T::Id(s) => {
                self.bump();
                Ok(s)
            }
            _ => Err(Diag::new(self.pos(), format!("se esperaba {what} pero se encontró {}", self.describe()))),
        }
    }
    fn fresh(&mut self, prefix: &str) -> String {
        self.uniq += 1;
        format!("__{prefix}{}", self.uniq)
    }
    fn unsupported<R>(&self, pos: Pos, what: &str) -> PResult<R> {
        Err(Diag::new(pos, format!("{what} está fuera del subconjunto de OpenQASM soportado")))
    }

    // ------------------------------------------------------------ expresiones
    fn expr(&mut self) -> PResult<Expr> {
        self.binary(0)
    }

    /// Precedencia creciente: || < && < comparación < bits < desplazamiento < suma < producto.
    fn binary(&mut self, level: usize) -> PResult<Expr> {
        const LEVELS: &[&[&str]] = &[&["||"], &["&&"], &["==", "!="], &["<", ">", "<=", ">="], &["|", "^"], &["&"], &["<<", ">>"], &["+", "-"], &["*", "/", "%"]];
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut lhs = self.binary(level + 1)?;
        loop {
            let pos = self.pos();
            let Some(op) = LEVELS[level].iter().find(|op| self.is(op)).copied() else { break };
            self.bump();
            lhs = bin(lhs, op, self.binary(level + 1)?, pos);
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> PResult<Expr> {
        let pos = self.pos();
        if self.eat("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        if self.eat("+") {
            return self.unary();
        }
        if self.eat("!") {
            let _ = pos;
            return Ok(Expr::Not(Box::new(self.unary()?)));
        }
        let base = self.primary()?;
        if self.is("**") {
            let pos = self.pos();
            self.bump();
            // `**` asocia a derecha y liga más fuerte que el menos unario de su exponente.
            return Ok(bin(base, "**", self.unary()?, pos));
        }
        Ok(base)
    }

    fn primary(&mut self) -> PResult<Expr> {
        let pos = self.pos();
        match self.bump() {
            T::Num(v) => Ok(num(v)),
            T::Sym("(") => {
                let e = self.expr()?;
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
                    return Ok(e);
                }
                // Conversiones de tipo (`int(x)`, `float[64](x)`): el valor pasa tal cual.
                if matches!(name.as_str(), "int" | "uint" | "float" | "angle" | "bool") {
                    if self.eat("[") {
                        self.expr()?;
                        self.expect("]")?;
                    }
                    self.expect("(")?;
                    let e = self.expr()?;
                    self.expect(")")?;
                    return Ok(e);
                }
                if self.eat("(") {
                    let mut args = Vec::new();
                    while !self.is(")") {
                        args.push(self.expr()?);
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
                        "mod" => {
                            let [a, b] = <[Expr; 2]>::try_from(args).map_err(|_| Diag::new(pos, "`mod` espera 2 argumentos"))?;
                            return Ok(bin(a, "%", b, pos));
                        }
                        other => other,
                    };
                    return Ok(Expr::Call(native.to_string(), args, pos));
                }
                if self.eat("[") {
                    let index = self.expr()?;
                    self.expect("]")?;
                    return Ok(Expr::Index(name, Box::new(index), pos));
                }
                Ok(Expr::Ident(name, pos))
            }
            T::Sym("$") => self.unsupported(pos, "un qubit físico (`$n`)"),
            _ => Err(Diag::new(pos, "se esperaba una expresión")),
        }
    }

    // ------------------------------------------------------------ operandos
    /// `q`, `q[i]` o `q[a:b]` (rango **inclusivo**, como en OpenQASM).
    fn qarg(&mut self) -> PResult<QArg> {
        let pos = self.pos();
        if self.is("$") {
            return self.unsupported(pos, "un qubit físico (`$n`)");
        }
        let name = self.ident("un qubit o registro")?;
        let sel = if self.eat("[") {
            let lo = self.expr()?;
            let sel = if self.eat(":") {
                let hi = self.expr()?;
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
                return Err(Diag::new(pos, format!("dentro de un `gate` sólo se pueden usar sus propios qubits; `{name}` no es uno de ellos")));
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

    /// Si `q` es un registro entero declarado con tamaño, devuelve ese tamaño.
    fn whole_register(&self, q: &QArg) -> Option<Expr> {
        match (&self.formals, &q.sel) {
            (None, Sel::All) => self.qregs.get(&q.name).cloned().flatten(),
            _ => None,
        }
    }

    // ------------------------------------------------------------ sentencias
    fn body(&mut self) -> PResult<Vec<Stmt>> {
        let mut out = Vec::new();
        if self.eat("{") {
            while !self.is("}") {
                if *self.peek() == T::Eof {
                    return Err(Diag::new(self.pos(), "falta `}` para cerrar el bloque"));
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
            _ => return Err(Diag::new(pos, format!("se esperaba una sentencia pero se encontró {}", self.describe()))),
        };
        match word.as_str() {
            "include" => {
                self.bump();
                if !matches!(self.bump(), T::Str(_)) {
                    return Err(Diag::new(pos, "`include` espera el nombre del archivo entre comillas"));
                }
                self.expect(";")?;
            }
            "qreg" | "creg" => {
                self.bump();
                let name = self.ident("el nombre del registro")?;
                self.expect("[")?;
                let size = self.expr()?;
                self.expect("]")?;
                self.expect(";")?;
                self.declare(out, pos, word == "qreg", name, Some(size));
            }
            "qubit" | "bit" | "output" => {
                self.bump();
                let quantum = if word == "output" {
                    let kind = self.ident("`bit`")?;
                    if kind != "bit" {
                        return self.unsupported(pos, "una salida que no es de tipo `bit`");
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
                let name = self.ident("el nombre de la variable")?;
                self.declare(out, pos, quantum, name.clone(), size);
                if !quantum && self.eat("=") {
                    if self.is_id("measure") {
                        self.bump();
                        let q = self.qarg()?;
                        push(out, StmtKind::Measure { q, c: QArg { name, sel: Sel::All, pos }, reset: false });
                    } else {
                        // Valor inicial: sólo tiene sentido el cero (los bits arrancan en 0).
                        let zero = match self.bump() {
                            T::Str(s) => s.chars().all(|c| c == '0'),
                            T::Num(v) => v == 0.0,
                            T::Id(w) => w == "false",
                            _ => false,
                        };
                        if !zero {
                            return self.unsupported(pos, "inicializar bits clásicos con un valor distinto de cero");
                        }
                    }
                }
                self.expect(";")?;
            }
            "const" | "int" | "uint" | "float" | "angle" | "bool" => {
                self.bump();
                if word == "const" {
                    self.ident("el tipo de la constante")?;
                }
                if self.eat("[") {
                    self.expr()?;
                    self.expect("]")?;
                }
                let name = self.ident("el nombre de la variable")?;
                let init = if self.eat("=") { Some(self.expr()?) } else { None };
                self.expect(";")?;
                // ¿Se le asigna más adelante? Entonces vive en ejecución.
                let runtime = word != "const" && (init.is_none() || self.mutable.contains(&name));
                match (runtime, init) {
                    (false, Some(value)) => push(out, StmtKind::Let { name, value }),
                    (_, init) if matches!(word.as_str(), "float" | "angle") => {
                        let _ = init;
                        return self.unsupported(pos, &format!("una variable `{word}` que cambia en ejecución (en ejecución sólo hay enteros)"));
                    }
                    (_, init) => push(out, StmtKind::Int { name, size: None, init }),
                }
            }
            "array" => {
                // `array[int[32], n] nombre;` o `… = {1, 2, 3};`
                self.bump();
                self.expect("[")?;
                self.ident("el tipo de los elementos")?;
                if self.eat("[") {
                    self.expr()?;
                    self.expect("]")?;
                }
                self.expect(",")?;
                let size = self.expr()?;
                if self.is(",") {
                    return self.unsupported(pos, "un arreglo de más de una dimensión");
                }
                self.expect("]")?;
                let name = self.ident("el nombre del arreglo")?;
                push(out, StmtKind::Int { name: name.clone(), size: Some(size), init: None });
                if self.eat("=") {
                    self.expect("{")?;
                    let mut k = 0.0;
                    while !self.is("}") {
                        let value = self.expr()?;
                        push(out, StmtKind::Assign { name: name.clone(), index: Some(num(k)), value });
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
                self.ident("el tipo del parámetro")?;
                if self.eat("[") {
                    self.expr()?;
                    self.expect("]")?;
                }
                let name = self.ident("el nombre del parámetro")?;
                self.expect(";")?;
                let default = self.defaults.get(&name).copied().unwrap_or(0.0);
                push(out, StmtKind::Param { name, value: num(default) });
            }
            "gate" => self.gate_definition()?,
            "measure" => {
                self.bump();
                let q = self.qarg()?;
                if !self.eat("->") {
                    return Err(Diag::new(pos, "medición sin destino: escribí `c = measure q;` (o `measure q -> c;`)"));
                }
                let c = self.carg()?;
                self.expect(";")?;
                push(out, StmtKind::Measure { q, c, reset: false });
            }
            "reset" => {
                self.bump();
                let q = self.qarg()?;
                self.expect(";")?;
                // `c = measure q; reset q;` es exactamente el `measure_reset` nativo:
                // se funde en una sola operación (una medición, no dos).
                if let Some(Stmt { kind: StmtKind::Measure { q: measured, reset: reset @ false, .. }, .. }) = out.last_mut() {
                    let fixed = |a: &QArg| match &a.sel {
                        Sel::Index(Expr::Num(i)) => Some((a.name.clone(), *i)),
                        _ => None,
                    };
                    if fixed(measured).is_some() && fixed(measured) == fixed(&q) {
                        *reset = true;
                        return Ok(());
                    }
                }
                self.needs_reset_bit = true;
                let sink = QArg { name: RESET_BIT.into(), sel: Sel::Index(num(0.0)), pos };
                match self.whole_register(&q) {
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
                    match self.ident("`case` o `default`")?.as_str() {
                        "case" => {
                            let mut values = vec![self.expr()?];
                            while self.eat(",") {
                                values.push(self.expr()?);
                            }
                            cases.push((values, self.body()?));
                        }
                        "default" if default.is_none() => default = Some(self.body()?),
                        other => return Err(Diag::new(at, format!("dentro de `switch` se esperaba `case` o un único `default`, no `{other}`"))),
                    }
                }
                push(out, StmtKind::Switch { value, cases, default });
            }
            "def" => self.def_definition(out)?,
            // Tiempos y calibraciones: describen CÓMO se ejecuta en un chip, no
            // QUÉ hace el circuito. En una simulación sin ruido no cambian el
            // estado, así que se aceptan y se saltean.
            "delay" | "duration" | "stretch" | "defcalgrammar" => {
                while !self.is(";") && *self.peek() != T::Eof {
                    self.bump();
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
                        T::Eof => return Err(Diag::new(pos, format!("falta `}}` para cerrar el bloque `{word}`"))),
                        _ => {}
                    }
                }
            }
            "box" => {
                // Una caja sólo agrupa para el planificador de tiempos: vale su contenido.
                self.bump();
                if self.eat("[") {
                    self.expr()?;
                    self.expect("]")?;
                }
                let body = self.body()?;
                out.extend(body);
            }
            "extern" | "return" => return self.unsupported(pos, &format!("`{word}` (las subrutinas no devuelven valores)")),
            "break" | "continue" | "end" | "let" | "opaque" | "complex" => return self.unsupported(pos, &format!("`{word}`")),
            _ if self.defs.contains_key(&word) => {
                // Llamada a una subrutina: `nombre(arg, arg, …);`, clásicos y qubits mezclados.
                self.bump();
                let signature = self.defs[&word].clone();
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
                // `c = measure q;` o `c[i] = measure q[j];`
                let c = self.carg()?;
                self.expect("=")?;
                if !self.is_id("measure") {
                    // `c = 5;` / `c[0] = 1;`: asignación clásica en ejecución.
                    let index = match &c.sel {
                        Sel::All => None,
                        Sel::Index(i) => Some(i.clone()),
                        Sel::Range(..) => return self.unsupported(pos, "asignar a un rango de bits"),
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
                    _ => return Err(Diag::new(pos, format!("después de `{word}` se esperaba una asignación"))),
                };
                self.expect(";")?;
                push(out, StmtKind::Assign { name: word, index, value });
            }
            _ => self.gate_call(out)?,
        }
        Ok(())
    }

    fn declare(&mut self, out: &mut Vec<Stmt>, pos: Pos, quantum: bool, name: String, size: Option<Expr>) {
        let one = size.clone().unwrap_or(num(1.0));
        let kind = if quantum {
            self.qregs.insert(name.clone(), size);
            StmtKind::QReg { name, size: one }
        } else {
            self.cregs.insert(name.clone(), size);
            StmtKind::CReg { name, size: one }
        };
        out.push(Stmt { kind, pos });
    }

    /// Referencia a un bit o registro clásico (misma forma que un operando cuántico).
    fn carg(&mut self) -> PResult<QArg> {
        let formals = self.formals.take();
        let c = self.qarg();
        self.formals = formals;
        c
    }

    /// Extensiones del IDE. Los pragmas ajenos se ignoran, como manda el estándar.
    fn pragma(&mut self, text: &str, pos: Pos, out: &mut Vec<Stmt>) -> PResult<()> {
        let Some(rest) = text.strip_prefix("qr2").filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)) else { return Ok(()) };
        let rest = rest.trim();
        let (command, arg) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(c, a)| (c, a.trim()));
        let quoted = |s: &str| -> PResult<String> {
            let inner = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).ok_or_else(|| Diag::new(pos, "se esperaba un texto entre comillas"))?;
            Ok(inner.replace("\\n", "\n").replace("\\\"", "\"").replace("\\\\", "\\"))
        };
        match command {
            "breakpoint" => out.push(Stmt { kind: StmtKind::Breakpoint(quoted(arg)?), pos }),
            "ui" => {
                let (name, file) = arg.split_once(char::is_whitespace).ok_or_else(|| Diag::new(pos, "uso: `// @qr2 ui nombre \"archivo.html\"`"))?;
                out.push(Stmt { kind: StmtKind::Ui { name: name.to_string(), source: UiSource::File(quoted(file.trim())?), source_pos: pos }, pos });
            }
            "default" => {
                let parsed = arg.split_once(char::is_whitespace).and_then(|(name, v)| Some((name, v.trim().parse::<f64>().ok()?)));
                let (name, value) = parsed.ok_or_else(|| Diag::new(pos, "uso: `// @qr2 default nombre 1.5` (antes del `input` correspondiente)"))?;
                self.defaults.insert(name.to_string(), value);
            }
            other => return Err(Diag::new(pos, format!("directiva `@qr2 {other}` desconocida (disponibles: breakpoint, ui, default)"))),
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
        // El elaborador decide: si la condición se conoce al compilar elige una
        // rama; si depende de una medición, es un salto en ejecución.
        out.push(Stmt { kind: StmtKind::If { cond, body, otherwise }, pos });
        Ok(())
    }

    /// Una condición: un bit suelto (`c[0]`) equivale a `c[0] == 1`.
    fn cond_term(&mut self) -> PResult<Expr> {
        let pos = self.pos();
        let e = self.expr()?;
        Ok(if self.classical_ref(&e) { bin(e, "==", num(1.0), pos) } else { e })
    }

    /// ¿`e` nombra un bit o registro clásico?
    fn classical_ref(&self, e: &Expr) -> bool {
        match e {
            Expr::Ident(name, _) | Expr::Index(name, _, _) => self.cregs.contains_key(name),
            _ => false,
        }
    }

    /// `def nombre(qubit a, qubit[n] r, int k) { … }`
    fn def_definition(&mut self, out: &mut Vec<Stmt>) -> PResult<()> {
        let pos = self.pos();
        self.bump();
        let name = self.ident("el nombre de la subrutina")?;
        self.expect("(")?;
        let (mut params, mut qargs, mut signature) = (Vec::new(), Vec::new(), Vec::new());
        while !self.is(")") {
            let kind = self.ident("el tipo del argumento")?;
            if self.eat("[") {
                self.expr()?;
                self.expect("]")?;
            }
            let arg = self.ident("el nombre del argumento")?;
            match kind.as_str() {
                "qubit" => {
                    qargs.push(arg);
                    signature.push(true);
                }
                "int" | "uint" | "float" | "angle" | "bool" | "const" => {
                    params.push(arg);
                    signature.push(false);
                }
                other => return self.unsupported(pos, &format!("un argumento de tipo `{other}` en un `def`")),
            }
            if !self.eat(",") {
                break;
            }
        }
        self.expect(")")?;
        if self.is("->") {
            return self.unsupported(pos, "un `def` que devuelve un valor");
        }
        // Se registra antes de leer el cuerpo: así el error por recursión lo da
        // el compilador, con un mensaje claro.
        self.defs.insert(name.clone(), signature);
        let body = self.body()?;
        out.push(Stmt { kind: StmtKind::Def { name, params, qargs, body }, pos });
        Ok(())
    }

    fn for_stmt(&mut self, out: &mut Vec<Stmt>) -> PResult<()> {
        let pos = self.pos();
        self.bump();
        // `for uint i in …` o `for uint[8] i in …`: el tipo es opcional para nosotros.
        if matches!(self.peek_at(1), T::Id(_) | T::Sym("[")) && !matches!(self.peek_at(1), T::Id(w) if w == "in") {
            self.bump();
            if self.eat("[") {
                self.expr()?;
                self.expect("]")?;
            }
        }
        let var = self.ident("la variable del `for`")?;
        self.expect_id("in")?;
        if self.eat("{") {
            // Conjunto discreto: una copia del cuerpo por valor.
            let mut values = Vec::new();
            while !self.is("}") {
                values.push(self.expr()?);
                if !self.eat(",") {
                    break;
                }
            }
            self.expect("}")?;
            let body = self.body()?;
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
        let body = self.body()?;
        let kind = match third {
            // [lo:hi] inclusivo → lo..hi+1
            None => StmtKind::For { var, lo, hi: bin(second, "+", num(1.0), pos), body },
            // [lo:paso:hi] → k en 0..cantidad, con i = lo + k·paso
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

    // ------------------------------------------------------------ compuertas
    fn gate_definition(&mut self) -> PResult<()> {
        let pos = self.pos();
        self.bump();
        let name = self.ident("el nombre de la compuerta")?;
        let mut params = Vec::new();
        if self.eat("(") {
            while !self.is(")") {
                params.push(self.ident("un parámetro")?);
                if !self.eat(",") {
                    break;
                }
            }
            self.expect(")")?;
        }
        let mut qubits = Vec::new();
        while !self.is("{") {
            qubits.push(self.ident("un qubit formal")?);
            if !self.eat(",") {
                break;
            }
        }
        if qubits.is_empty() {
            return Err(Diag::new(pos, format!("la compuerta `{name}` no declara ningún qubit")));
        }
        self.formals = Some(qubits.clone());
        let body = self.body();
        self.formals = None;
        self.gates.insert(name, GateDef { params, qubits, body: body? });
        Ok(())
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
                let e = self.expr()?;
                self.expect(")")?;
                Some(e)
            } else {
                None
            };
            self.expect("@")?;
            mods.push(match (word.as_str(), arg) {
                ("inv", None) => Modifier::Inv,
                ("pow", Some(k)) => Modifier::Pow(k),
                ("ctrl" | "negctrl", arg) => {
                    let n = match arg {
                        None => 1,
                        Some(Expr::Num(v)) if v >= 1.0 && v.fract() == 0.0 => v as usize,
                        Some(_) => return Err(Diag::new(pos, format!("`{word}(n)` espera un entero literal >= 1"))),
                    };
                    Modifier::Ctrl { n, negated: word == "negctrl" }
                }
                _ => return Err(Diag::new(pos, format!("uso incorrecto del modificador `{word}`"))),
            });
        }
    }

    /// `[modificadores @] nombre[(params)] operandos;`
    fn gate_call(&mut self, out: &mut Vec<Stmt>) -> PResult<()> {
        let pos = self.pos();
        let mods = self.modifiers()?;
        let name = self.ident("una compuerta")?;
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

        // Broadcast: `h q;` o `cx a, b;` con registros enteros = una aplicación por índice.
        let mut broadcast: Option<(String, Expr)> = None;
        for i in 0..args.len() {
            if let Some(size) = self.whole_register(&args[i]) {
                let var = match &broadcast {
                    Some((var, _)) => var.clone(),
                    None => {
                        let var = self.fresh("b");
                        broadcast = Some((var.clone(), size));
                        var
                    }
                };
                args[i].sel = Sel::Index(Expr::Ident(var, pos));
            }
        }

        // Cada `ctrl(n) @` se queda con los primeros n operandos que resten.
        let wanted: usize = mods.iter().map(|m| if let Modifier::Ctrl { n, .. } = m { *n } else { 0 }).sum();
        if wanted > args.len() {
            return Err(Diag::new(pos, format!("los modificadores piden {wanted} qubit(s) de control y sólo hay {} operando(s)", args.len())));
        }
        let mut rest = args.split_off(wanted);
        if rest.is_empty() && name != "gphase" {
            return Err(Diag::new(pos, format!("`{name}` se quedó sin qubits: revisá los operandos y los de control que piden los modificadores")));
        }
        let mut controls = args.into_iter();

        let mut stmts = if name == "gphase" && self.formals.is_none() {
            // Fase global: sin controles no se observa; controlada es una fase sobre el control.
            if params.len() != 1 || !rest.is_empty() {
                return Err(Diag::new(pos, "`gphase(γ)` espera un parámetro y ningún qubit"));
            }
            if mods.iter().any(|m| !matches!(m, Modifier::Ctrl { negated: false, .. })) {
                return self.unsupported(pos, "`gphase` con `inv`, `pow` o `negctrl`");
            }
            let mut all: Vec<QArg> = controls.by_ref().collect();
            let Some(target) = all.pop() else { return Ok(()) };
            let phase = Stmt { kind: StmtKind::Gate { name: "p".into(), params, args: vec![target] }, pos };
            let stmts = if all.is_empty() { vec![phase] } else { vec![Stmt { kind: StmtKind::Ctrl { controls: all, body: vec![phase] }, pos }] };
            rest.clear();
            stmts
        } else {
            let base = self.apply(&name, params, std::mem::take(&mut rest), pos)?;
            // Los modificadores se aplican de adentro hacia afuera (el de más a la derecha primero);
            // los controles se reparten de izquierda a derecha.
            let mut groups: Vec<Vec<QArg>> = mods.iter().map(|m| if let Modifier::Ctrl { n, .. } = m { controls.by_ref().take(*n).collect() } else { Vec::new() }).collect();
            let mut stmts = base;
            for m in mods.iter().rev() {
                let group = groups.pop().unwrap_or_default();
                stmts = match m {
                    Modifier::Inv => vec![Stmt { kind: StmtKind::Inv { body: stmts }, pos }],
                    Modifier::Pow(k) => {
                        // k ≥ 0: repetir k veces; k < 0: repetir |k| veces la inversa.
                        let times = |e: Expr| Expr::Call("max".into(), vec![e, num(0.0)], pos);
                        let inverse = vec![Stmt { kind: StmtKind::Inv { body: stmts.clone() }, pos }];
                        vec![
                            Stmt { kind: StmtKind::For { var: self.fresh("p"), lo: num(0.0), hi: times(k.clone()), body: stmts }, pos },
                            Stmt { kind: StmtKind::For { var: self.fresh("p"), lo: num(0.0), hi: times(Expr::Neg(Box::new(k.clone()))), body: inverse }, pos },
                        ]
                    }
                    Modifier::Ctrl { negated, .. } => {
                        let controlled = Stmt { kind: StmtKind::Ctrl { controls: group.clone(), body: stmts }, pos };
                        if *negated {
                            // Control por |0>: X antes y después de cada control.
                            let flip = Stmt { kind: StmtKind::Gate { name: "x".into(), params: vec![], args: group }, pos };
                            vec![flip.clone(), controlled, flip]
                        } else {
                            vec![controlled]
                        }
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

    /// Una aplicación de compuerta sin modificadores → sentencias del AST.
    fn apply(&mut self, name: &str, params: Vec<Expr>, args: Vec<QArg>, pos: Pos) -> PResult<Vec<Stmt>> {
        let gate = |name: &str, params: Vec<Expr>, args: Vec<QArg>| Stmt { kind: StmtKind::Gate { name: name.to_string(), params, args }, pos };
        let ctrl = |controls: Vec<QArg>, body: Vec<Stmt>| Stmt { kind: StmtKind::Ctrl { controls, body }, pos };
        let shape = |np: usize, nq: usize| -> PResult<()> {
            if params.len() == np && args.len() == nq {
                Ok(())
            } else {
                Err(Diag::new(pos, format!("`{name}` espera {np} parámetro(s) y {nq} qubit(s); recibió {} y {}", params.len(), args.len())))
            }
        };
        // Las definiciones del usuario tienen prioridad sobre las incorporadas
        // (Qiskit suele redefinir en el archivo las que no son estándar).
        if let Some(def) = self.gates.get(name).cloned() {
            if def.params.len() != params.len() || def.qubits.len() != args.len() {
                return Err(Diag::new(
                    pos,
                    format!("`{name}` espera {} parámetro(s) y {} qubit(s); recibió {} y {}", def.params.len(), def.qubits.len(), params.len(), args.len()),
                ));
            }
            let pmap: HashMap<&str, &Expr> = def.params.iter().map(String::as_str).zip(&params).collect();
            let qmap: HashMap<&str, &QArg> = def.qubits.iter().map(String::as_str).zip(&args).collect();
            return Ok(def.body.iter().map(|s| substitute(s, &pmap, &qmap, pos)).collect());
        }
        let q = |i: usize| args[i].clone();
        Ok(match name {
            // Nativas del lenguaje: pasan tal cual (el elaborador valida su forma).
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
                    return Err(Diag::new(pos, format!("`{name}` espera 1 qubit")));
                }
                vec![]
            }
            "gphase" => {
                // Dentro de un `gate`: fase global atada a su primer qubit, para que
                // un `ctrl @` externo la convierta en fase relativa (como debe ser).
                shape(1, 0)?;
                let first = self.formals.as_ref().and_then(|f| f.first()).cloned().unwrap_or_default();
                vec![gate("gphase", params, vec![QArg { name: first, sel: Sel::All, pos }])]
            }
            "ch" | "csx" | "crx" | "cry" | "crz" | "cu3" => {
                shape(usize::from(name.starts_with("cr")) + 3 * usize::from(name == "cu3"), 2)?;
                let inner = if name == "cu3" { "u" } else { &name[1..] };
                vec![ctrl(vec![q(0)], vec![gate(inner, params, vec![q(1)])])]
            }
            "cu" => {
                // cu(θ, φ, λ, γ): U controlada más una fase γ sobre el control.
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
            "rzz" | "rxx" => {
                shape(1, 2)?;
                let core = vec![gate("cx", vec![], vec![q(0), q(1)]), gate("rz", params, vec![q(1)]), gate("cx", vec![], vec![q(0), q(1)])];
                if name == "rxx" {
                    // XX = (H⊗H) · ZZ · (H⊗H)
                    let hh = [gate("h", vec![], vec![q(0)]), gate("h", vec![], vec![q(1)])];
                    hh.iter().cloned().chain(core).chain(hh.iter().cloned()).collect()
                } else {
                    core
                }
            }
            _ => return Err(Diag::new(pos, format!("compuerta `{name}` no definida: no es estándar ni hay un `gate {name} …` antes de usarla"))),
        })
    }
}

/// Copia `s` reemplazando parámetros y qubits formales por los reales.
fn substitute(s: &Stmt, pmap: &HashMap<&str, &Expr>, qmap: &HashMap<&str, &QArg>, pos: Pos) -> Stmt {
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
        StmtKind::For { var, lo, hi, body } => StmtKind::For { var: var.clone(), lo: e(lo), hi: e(hi), body: block(body) },
        StmtKind::If { cond, body, otherwise } => StmtKind::If { cond: e(cond), body: block(body), otherwise: otherwise.as_deref().map(block) },
        StmtKind::Let { name, value } => StmtKind::Let { name: name.clone(), value: e(value) },
        other => other.clone(),
    };
    // La posición es la del *uso*: los errores y el resaltado apuntan a la llamada.
    Stmt { kind, pos }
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
// Exportador: Program → OpenQASM 3
// ═════════════════════════════════════════════════════════════════════════

const RESERVED: &[&str] = &[
    "input", "output", "bit", "qubit", "gate", "measure", "reset", "if", "else", "for", "while", "in", "int", "uint", "float", "angle", "bool", "const", "let",
    "def", "pi", "tau", "euler", "ctrl", "negctrl", "inv", "pow", "barrier", "delay", "box", "end", "U", "gphase", "include", "pragma", "true", "false",
    // Compuertas de stdgates.inc: comparten espacio de nombres con las variables.
    "p", "x", "y", "z", "h", "s", "sdg", "t", "tdg", "sx", "rx", "ry", "rz", "cx", "cy", "cz", "cp", "crx", "cry", "crz", "ch", "swap", "ccx", "cswap", "cu",
    "CX", "phase", "cphase", "id", "u1", "u2", "u3",
];

/// Ángulo legible: múltiplos racionales de π cuando lo son, decimal exacto si no.
fn angle(x: f64) -> String {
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

/// Escribe una matriz 2×2 como compuerta estándar. Devuelve el texto (`None`
/// si es la identidad salvo fase) y la fase global `γ` que quedó afuera, que
/// sólo importa si la compuerta está controlada.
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
        // `sxdg` no está en stdgates.inc: se escribe con el modificador estándar.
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
    // Caso general: m = e^{iγ} · U(θ, φ, λ).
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

/// Escribe `program` como OpenQASM 3. El programa debe estar compilado **sin
/// fusión y con todo bajado a compuertas** (ver [`crate::export_qasm`]).
pub fn export(program: &Program) -> Result<String, String> {
    let rename = |name: &str| if RESERVED.contains(&name) { format!("{name}_") } else { name.to_string() };
    let label = |regs: &[crate::ir::Reg], i: u32| -> String {
        let r = regs.iter().find(|r| (r.start..r.start + r.size).contains(&i)).expect("índice dentro de algún registro");
        format!("{}[{}]", rename(&r.name), i - r.start)
    };
    let q = |i: u32| label(&program.qregs, i);
    let list = |qs: &[u32]| qs.iter().map(|&i| q(i)).collect::<Vec<_>>().join(", ");

    let mut out = String::from("OPENQASM 3.0;\ninclude \"stdgates.inc\";\n\n// Exportado desde oxid-qr2: circuito bajado a compuertas elementales.\n");
    for p in &program.params {
        out += &format!("// param {} = {} (valor usado al exportar)\n", p.name, p.value);
    }
    for u in &program.ui {
        if let Some(file) = &u.file {
            out += &format!("// @qr2 ui {} \"{file}\"\n", u.name);
        }
    }
    out.push('\n');
    for r in &program.qregs {
        out += &format!("qubit[{}] {};{}\n", r.size, rename(&r.name), if r.ancilla { "  // ancillas del compilador" } else { "" });
    }
    for r in &program.cregs {
        out += &format!("bit[{}] {};\n", r.size, rename(&r.name));
    }
    for v in &program.vars {
        out += &if v.array { format!("array[int[64], {}] {};\n", v.len, rename(&v.name)) } else { format!("int[64] {};\n", rename(&v.name)) };
    }
    out.push('\n');
    // Las expresiones de ejecución se escriben con los nombres ya saneados.
    let vars: Vec<crate::ir::Var> = program.vars.iter().map(|v| crate::ir::Var { name: rename(&v.name), ..v.clone() }).collect();
    let cregs: Vec<crate::ir::Reg> = program.cregs.iter().map(|r| crate::ir::Reg { name: rename(&r.name), ..r.clone() }).collect();
    // Sangría de los bloques `while` / `if` abiertos.
    let mut nest = 0usize;

    // Condición clásica → una o más comparaciones (`if` anidados).
    let conditions = |c: &Cond| -> Vec<String> {
        let whole = program.cregs.iter().find(|r| c.bits.iter().copied().eq(r.start..r.start + r.size));
        match whole {
            Some(r) if r.size > 1 => vec![format!("{} == {}", rename(&r.name), c.value)],
            // Un bit se compara con un booleano (así lo exige la especificación).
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
        // `ctrl @` / `ctrl(k) @` según la cantidad de controles.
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
                    out += &match short {
                        Some(short) => format!("{pad}{short} {};\n", list(&all)),
                        None => format!("{pad}{}{text} {};\n", ctrl(controls.len()), list(&all)),
                    };
                }
                // Fase global de una compuerta controlada = fase relativa sobre sus controles.
                if gamma.abs() > 1e-12 && !controls.is_empty() {
                    out += &format!("{pad}{}p({}) {};\n", ctrl(controls.len() - 1), angle(gamma), list(controls));
                }
            }
            OpKind::Swap { a, b, controls } => {
                let all: Vec<u32> = controls.iter().copied().chain([*a, *b]).collect();
                out += &format!("{pad}{}swap {};\n", ctrl(controls.len()), list(&all));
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
                let test = cond.as_ref().map(|c| c.text(&vars, &cregs)).unwrap_or_default();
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
                out += &format!("{pad}{} = {};\n", crate::ir::dest_text(dest, &vars, &cregs), value.text(&vars, &cregs));
            }
            OpKind::Gate2 { .. } | OpKind::GateK { .. } | OpKind::Qft { .. } | OpKind::ModMul { .. } => {
                return Err("el programa a exportar debe estar sin fusionar y bajado a compuertas elementales".into());
            }
        }
    }
    for d in (0..depth).rev() {
        out += &format!("{}}}\n", "  ".repeat(nest + d));
    }
    Ok(out)
}
