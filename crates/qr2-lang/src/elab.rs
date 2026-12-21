//! Elaboración: AST → HIR.
//!
//! En esta pasada ocurre todo lo "clásico en tiempo de compilación":
//! evaluación de constantes, desenrollado de `for`, `if` estáticos, expansión
//! de los modificadores `ctrl` / `inv` / `compute-action-uncompute`, y el
//! **typechecker cuántico**.
//!
//! ## Typechecker: no-aliasing ⇒ unitariedad
//! Una compuerta controlada `ctrl(c) U t` es la unitaria
//! `|0><0|_c ⊗ I + |1><1|_c ⊗ U_t`. Si `c` y `t` fueran el mismo qubit eso deja
//! de ser un operador bien definido (para `U = X` sería `|1> → |0>` y `|0> → |0>`:
//! una función no inyectiva, es decir, *borra* información). Lo mismo si un
//! slice se usa a la vez como control y como target. Rechazarlo en compilación
//! es el equivalente cuántico del borrow checker: ningún qubit puede aparecer
//! dos veces en la misma instrucción.
//!
//! ## `compute { C } action { A } uncompute;`
//! Emite `C · A · C†`. Truco clásico de compiladores cuánticos: si todo el
//! bloque queda bajo un `ctrl(q)`, **sólo `A` necesita el control**, porque
//! con el control apagado `C · C† = I`. Las ops de `C` y `C†` se marcan con
//! `conj = true` y `ctrl` las saltea: menos compuertas multi-controladas.

use crate::ir::{Cond, Op, OpKind, Param, Reg, UiPanel};
use crate::lexer::Pos;
use crate::math::*;
use crate::parser::{Expr, QArg, Sel, Stmt, StmtKind, UiSource};
use crate::{CompileEnv, Diag};

const MAX_OPS: usize = 4_000_000;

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
}

type EResult<T> = Result<T, Diag>;

impl<'a> Elab<'a> {
    pub fn new(env: CompileEnv<'a>) -> Self {
        Elab { consts: vec![], qregs: vec![], cregs: vec![], nq: 0, nc: 0, group: 0, nesting: 0, emitted: 0, params: vec![], ui: vec![], env }
    }

    pub fn program(&mut self, stmts: &[Stmt]) -> EResult<Vec<Op>> {
        let mut out = Vec::new();
        for s in stmts {
            self.stmt(s, &mut out)?;
        }
        if let Some((name, _)) = self.env.params.iter().find(|(n, _)| !self.params.iter().any(|p| p.name == *n)) {
            return Err(Diag { line: 1, col: 1, msg: format!("se intentó inyectar `{name}`, pero el programa no declara `param {name}`") });
        }
        Ok(out)
    }

    // ------------------------------------------------------------------ util

    fn lookup(&self, name: &str) -> Option<f64> {
        self.consts.iter().rev().find(|(n, _)| n == name).map(|(_, v)| *v)
    }
    fn qreg(&self, name: &str) -> Option<&Reg> {
        self.qregs.iter().find(|r| r.name == name)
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
            return Err(Diag::new(pos, format!("{what} debe ser un entero no negativo (se obtuvo {v})")));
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
                } else if self.creg(name).is_some() {
                    return Err(Diag::new(
                        *pos,
                        format!("el registro clásico `{name}` sólo se conoce en ejecución: usalo como `if ({name} == valor) ...`"),
                    ));
                } else {
                    return Err(Diag::new(*pos, format!("constante `{name}` no definida (¿falta un `let {name} = ...;`?)")));
                }
            }
            Expr::Index(name, _, pos) => {
                return Err(Diag::new(*pos, format!("`{name}[...]` no es una expresión constante")));
            }
            Expr::Neg(a) => -self.eval(a)?,
            Expr::Bin(a, op, b, pos) => {
                let (x, y) = (self.eval(a)?, self.eval(b)?);
                let b2f = |c: bool| if c { 1.0 } else { 0.0 };
                match *op {
                    "+" => x + y,
                    "-" => x - y,
                    "*" => x * y,
                    "/" => {
                        if y == 0.0 {
                            return Err(Diag::new(*pos, "división por cero"));
                        }
                        x / y
                    }
                    "%" => {
                        if y == 0.0 {
                            return Err(Diag::new(*pos, "módulo por cero"));
                        }
                        x.rem_euclid(y)
                    }
                    "**" => x.powf(y),
                    "<<" => (self.to_int(x, *pos, "el operando de `<<`")? << self.to_int(y, *pos, "el desplazamiento")?.min(63)) as f64,
                    ">>" => (self.to_int(x, *pos, "el operando de `>>`")? >> self.to_int(y, *pos, "el desplazamiento")?.min(63)) as f64,
                    "&" => (self.to_int(x, *pos, "el operando de `&`")? & self.to_int(y, *pos, "el operando de `&`")?) as f64,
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
                // `len(reg)` recibe un registro, no un número.
                if name == "len" {
                    if let [Expr::Ident(r, _)] = args.as_slice() {
                        if let Some(reg) = self.qreg(r).or_else(|| self.creg(r)) {
                            return Ok(reg.size as f64);
                        }
                    }
                    return Err(Diag::new(*pos, "`len(reg)` espera el nombre de un registro"));
                }
                let vals: Vec<f64> = args.iter().map(|a| self.eval(a)).collect::<EResult<_>>()?;
                let arity = |n: usize| -> EResult<()> {
                    if vals.len() != n {
                        Err(Diag::new(*pos, format!("`{name}` espera {n} argumento(s) y recibió {}", vals.len())))
                    } else {
                        Ok(())
                    }
                };
                let int = |i: usize| self.to_int(vals[i], *pos, "el argumento");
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
                    "pow_mod" => {
                        arity(3)?;
                        let n = int(2)?;
                        if n == 0 {
                            return Err(Diag::new(*pos, "`pow_mod`: el módulo no puede ser 0"));
                        }
                        pow_mod(int(0)?, int(1)?, n) as f64
                    }
                    "mod_inv" => {
                        arity(2)?;
                        let (a, n) = (int(0)?, int(1)?);
                        match if n > 1 { mod_inv(a, n) } else { None } {
                            Some(v) => v as f64,
                            None => return Err(Diag::new(*pos, format!("`mod_inv({a}, {n})` no existe: gcd(a, N) != 1"))),
                        }
                    }
                    _ => return Err(Diag::new(*pos, format!("función `{name}` desconocida"))),
                }
            }
        })
    }

    /// Resuelve `q`, `q[i]` o `q[a..b]` a índices globales de qubit.
    fn resolve(&self, a: &QArg, classical: bool) -> EResult<Vec<u32>> {
        let reg = if classical { self.creg(&a.name) } else { self.qreg(&a.name) };
        let Some(reg) = reg else {
            let kind = if classical { "clásico (`creg`)" } else { "cuántico (`qreg`)" };
            let hint = if !classical && self.creg(&a.name).is_some() {
                " — existe como `creg`, pero acá hace falta un `qreg`"
            } else if classical && self.qreg(&a.name).is_some() {
                " — existe como `qreg`, pero acá hace falta un `creg`"
            } else {
                ""
            };
            return Err(Diag::new(a.pos, format!("registro {kind} `{}` no declarado{hint}", a.name)));
        };
        let (start, size) = (reg.start, reg.size as u64);
        Ok(match &a.sel {
            Sel::All => (start..start + reg.size).collect(),
            Sel::Index(e) => {
                let i = self.to_int(self.eval(e)?, a.pos, "el índice")?;
                if i >= size {
                    return Err(Diag::new(a.pos, format!("índice {i} fuera de rango: `{}` tiene {size} elemento(s)", a.name)));
                }
                vec![start + i as u32]
            }
            Sel::Range(lo, hi) => {
                let lo = self.to_int(self.eval(lo)?, a.pos, "el inicio del rango")?;
                let hi = self.to_int(self.eval(hi)?, a.pos, "el fin del rango")?;
                if lo > hi || hi > size {
                    return Err(Diag::new(a.pos, format!("rango {lo}..{hi} inválido: `{}` tiene {size} elemento(s)", a.name)));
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

    /// Typechecker: ningún qubit puede repetirse dentro de una instrucción.
    fn check_alias(&self, op: &Op, pos: Pos) -> EResult<()> {
        let qs = op.qubits();
        for (i, q) in qs.iter().enumerate() {
            if qs[..i].contains(q) {
                return Err(Diag::new(
                    pos,
                    format!(
                        "aliasing ilegal: el qubit `{}` aparece más de una vez en la misma instrucción \
                         (un qubit no puede ser a la vez control y target, ni operando repetido: violaría la unitariedad / no-clonación)",
                        self.label(*q)
                    ),
                ));
            }
        }
        Ok(())
    }

    fn push(&mut self, out: &mut Vec<Op>, kind: OpKind, pos: Pos) -> EResult<()> {
        let op = Op { kind, line: pos.line, group: self.group, cond: None, conj: false };
        self.check_alias(&op, pos)?;
        self.emitted += 1;
        if self.emitted > MAX_OPS {
            return Err(Diag::new(pos, format!("el programa desenrollado supera las {MAX_OPS} operaciones")));
        }
        out.push(op);
        Ok(())
    }

    // ------------------------------------------------------------ sentencias

    fn block(&mut self, stmts: &[Stmt]) -> EResult<Vec<Op>> {
        let scope = self.consts.len();
        self.nesting += 1;
        let mut out = Vec::new();
        let mut res = Ok(());
        for s in stmts {
            res = self.stmt(s, &mut out);
            if res.is_err() {
                break;
            }
        }
        self.nesting -= 1;
        self.consts.truncate(scope);
        res.map(|_| out)
    }

    fn stmt(&mut self, s: &Stmt, out: &mut Vec<Op>) -> EResult<()> {
        let pos = s.pos;
        match &s.kind {
            StmtKind::QReg { name, size } | StmtKind::CReg { name, size } => {
                let classical = matches!(s.kind, StmtKind::CReg { .. });
                if self.nesting > 0 {
                    return Err(Diag::new(pos, "los registros sólo pueden declararse en el nivel superior del programa"));
                }
                if self.qreg(name).is_some() || self.creg(name).is_some() || self.lookup(name).is_some() {
                    return Err(Diag::new(pos, format!("el nombre `{name}` ya está en uso")));
                }
                let size = self.to_int(self.eval(size)?, pos, "el tamaño del registro")?;
                if size == 0 || size > 4096 {
                    return Err(Diag::new(pos, format!("tamaño de registro inválido: {size}")));
                }
                if classical {
                    if self.nc as u64 + size > 64 {
                        return Err(Diag::new(pos, "el MVP soporta hasta 64 bits clásicos en total"));
                    }
                    self.cregs.push(Reg { name: name.clone(), start: self.nc, size: size as u32, ancilla: false });
                    self.nc += size as u32;
                } else {
                    self.qregs.push(Reg { name: name.clone(), start: self.nq, size: size as u32, ancilla: false });
                    self.nq += size as u32;
                }
            }
            StmtKind::Let { name, value } => {
                if self.qreg(name).is_some() || self.creg(name).is_some() {
                    return Err(Diag::new(pos, format!("`{name}` ya es un registro")));
                }
                let v = self.eval(value)?;
                self.consts.push((name.clone(), v));
            }
            StmtKind::Param { name, value } => {
                if self.nesting > 0 {
                    return Err(Diag::new(pos, "`param` sólo puede declararse en el nivel superior del programa"));
                }
                if self.params.iter().any(|p| p.name == *name) {
                    return Err(Diag::new(pos, format!("`param {name}` duplicado: cada parámetro se declara una sola vez")));
                }
                if self.qreg(name).is_some() || self.creg(name).is_some() || self.lookup(name).is_some() {
                    return Err(Diag::new(pos, format!("el nombre `{name}` ya está en uso")));
                }
                // El default siempre se evalúa (así un error en él no queda oculto por una inyección).
                let default = self.eval(value)?;
                let value = self.env.params.iter().find(|(n, _)| n == name).map_or(default, |(_, v)| *v);
                if !value.is_finite() {
                    return Err(Diag::new(pos, format!("el valor inyectado para `{name}` no es un número finito")));
                }
                self.params.push(Param { name: name.clone(), default, value, line: pos.line });
                self.consts.push((name.clone(), value));
            }
            StmtKind::Ui { name, source, source_pos } => {
                if self.nesting > 0 {
                    return Err(Diag::new(pos, "`ui` sólo puede declararse en el nivel superior del programa"));
                }
                if self.ui.iter().any(|u| u.name == *name) {
                    return Err(Diag::new(pos, format!("el panel `{name}` ya fue declarado")));
                }
                let file = match source {
                    UiSource::Inline(_) => None,
                    UiSource::File(path) => Some(path.clone()),
                };
                let html = match source {
                    UiSource::Inline(html) => html.clone(),
                    UiSource::File(path) => {
                        // Sólo rutas relativas "hacia abajo": un .qr2 no puede leer archivos arbitrarios.
                        let unsafe_path = path.starts_with('/') || path.contains('\\') || path.contains(':') || path.split('/').any(|c| c == "..");
                        if unsafe_path || !path.ends_with(".html") {
                            return Err(Diag::new(*source_pos, format!("ruta de panel inválida `{path}`: debe ser relativa, sin `..`, y terminar en .html")));
                        }
                        self.env.assets.and_then(|load| load(path)).ok_or_else(|| Diag::new(*source_pos, format!("no se encontró el archivo de panel `{path}`")))?
                    }
                };
                if html.trim().is_empty() {
                    return Err(Diag::new(*source_pos, format!("el panel `{name}` no tiene HTML (está vacío)")));
                }
                self.ui.push(UiPanel { name: name.clone(), html, file, line: pos.line });
            }
            StmtKind::For { var, lo, hi, body } => {
                let lo = self.to_int(self.eval(lo)?, pos, "el inicio del `for`")?;
                let hi = self.to_int(self.eval(hi)?, pos, "el fin del `for`")?;
                // Loop estático: se desenrolla por completo en compilación.
                for i in lo..hi {
                    self.consts.push((var.clone(), i as f64));
                    let r = self.block(body);
                    self.consts.pop();
                    out.extend(r?);
                }
            }
            StmtKind::If { cond, body } => {
                if let Some(c) = self.runtime_cond(cond)? {
                    // Condición sobre bits medidos: se resuelve en ejecución.
                    let mut ops = self.block(body)?;
                    for op in &mut ops {
                        op.cond = Some(match op.cond.take() {
                            None => c.clone(),
                            // `if` anidados: conjunción de ambas condiciones.
                            Some(inner) => {
                                let shift = c.bits.len();
                                if shift + inner.bits.len() > 64 {
                                    return Err(Diag::new(pos, "condición clásica demasiado ancha"));
                                }
                                let mut bits = c.bits.clone();
                                bits.extend(inner.bits);
                                Cond { bits, value: c.value | (inner.value << shift) }
                            }
                        });
                    }
                    out.extend(ops);
                } else if self.eval(cond)? != 0.0 {
                    out.extend(self.block(body)?);
                }
            }
            StmtKind::Ctrl { controls, body } => {
                let ctrls = self.resolve_many(controls)?;
                for (i, c) in ctrls.iter().enumerate() {
                    if ctrls[..i].contains(c) {
                        return Err(Diag::new(pos, format!("aliasing ilegal: el control `{}` está repetido", self.label(*c))));
                    }
                }
                let mut ops = self.block(body)?;
                for op in &mut ops {
                    if op.conj {
                        // compute/uncompute no necesitan control: C(U·A·U†) = U·C(A)·U†.
                        // Pero esa identidad sólo vale si U NO toca los controles:
                        // si los modificara, la acción se controlaría con otro valor.
                        if let Some(q) = op.qubits().into_iter().find(|q| ctrls.contains(q)) {
                            return Err(Diag::new(
                                Pos { line: op.line, col: pos.col },
                                format!(
                                    "aliasing ilegal: el bloque `compute` toca `{}`, que es un control del `ctrl` que lo envuelve \
                                     (el atajo compute/uncompute dejaría de ser correcto)",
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
                        OpKind::Gate2 { .. } | OpKind::GateK { .. } => unreachable!("los bloques densos sólo nacen en la fusión"),
                        OpKind::Measure { .. } => {
                            return Err(Diag::new(
                                Pos { line: op.line, col: pos.col },
                                "una medición no puede estar dentro de `ctrl`: medir no es unitario (usá `if (c == 1) ...` para control clásico)",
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
            StmtKind::Compute { compute, action } => {
                let mut c = self.block(compute)?;
                for op in &mut c {
                    if !op.is_unitary() && !matches!(op.kind, OpKind::Breakpoint { .. }) {
                        return Err(Diag::new(pos, "el bloque `compute` debe ser unitario (sin mediciones) para poder des-computarlo"));
                    }
                    op.conj = true;
                }
                let a = self.block(action)?;
                // `uncompute` = adjunta automática del bloque compute. Devuelve
                // las ancillas a |0> y deshace el entrelazamiento temporal.
                self.group += 1;
                let g = self.group;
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
                let cs = self.resolve(c, true)?;
                if qs.len() != cs.len() {
                    return Err(Diag::new(
                        pos,
                        format!("`measure`: {} qubit(s) no entran en {} bit(s) clásico(s)", qs.len(), cs.len()),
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

    /// ¿Es `creg == valor` o `creg[i] == valor`? Entonces es una condición de ejecución.
    fn runtime_cond(&self, cond: &Expr) -> EResult<Option<Cond>> {
        let Expr::Bin(lhs, "==", rhs, pos) = cond else { return Ok(None) };
        let bits: Vec<u32> = match &**lhs {
            Expr::Ident(name, _) if self.lookup(name).is_none() => match self.creg(name) {
                Some(r) => (r.start..r.start + r.size).collect(),
                None => return Ok(None),
            },
            Expr::Index(name, idx, ipos) => {
                let Some(r) = self.creg(name) else {
                    return Err(Diag::new(*ipos, format!("`{name}` no es un registro clásico")));
                };
                let i = self.to_int(self.eval(idx)?, *ipos, "el índice")?;
                if i >= r.size as u64 {
                    return Err(Diag::new(*ipos, format!("índice {i} fuera de rango en `{name}`")));
                }
                vec![r.start + i as u32]
            }
            _ => return Ok(None),
        };
        let value = self.to_int(self.eval(rhs)?, *pos, "el valor comparado")?;
        if bits.len() < 64 && value >> bits.len() != 0 {
            return Err(Diag::new(*pos, format!("el valor {value} no entra en {} bit(s): la condición nunca se cumpliría", bits.len())));
        }
        Ok(Some(Cond { bits, value }))
    }

    /// Adjunta de una secuencia: orden inverso y cada compuerta conjugada-transpuesta.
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
                OpKind::GateK { .. } => unreachable!("los bloques densos sólo nacen en la fusión"),
                OpKind::Swap { .. } => {}
                OpKind::Qft { inverse, .. } => *inverse = !*inverse,
                OpKind::ModMul { a, n, .. } => {
                    // La inversa de multiplicar por `a` es multiplicar por `a⁻¹ mod N`.
                    *a = mod_inv(*a, *n).ok_or_else(|| Diag::new(pos, "mod_mul no invertible"))?;
                }
                OpKind::Measure { .. } => {
                    return Err(Diag::new(pos, "no se puede invertir una medición: el colapso es irreversible"));
                }
                OpKind::Breakpoint { .. } => {}
            }
            out.push(op);
        }
        Ok(out)
    }

    // ------------------------------------------------------------ compuertas

    fn gate(&mut self, name: &str, params: &[Expr], args: &[QArg], pos: Pos, out: &mut Vec<Op>) -> EResult<()> {
        let p: Vec<f64> = params.iter().map(|e| self.eval(e)).collect::<EResult<_>>()?;
        let want_params = |n: usize| -> EResult<()> {
            if p.len() != n {
                Err(Diag::new(pos, format!("`{name}` espera {n} parámetro(s) entre paréntesis y recibió {}", p.len())))
            } else {
                Ok(())
            }
        };
        let want_args = |n: usize| -> EResult<()> {
            if args.len() != n {
                Err(Diag::new(pos, format!("`{name}` espera {n} operando(s) cuántico(s) y recibió {}", args.len())))
            } else {
                Ok(())
            }
        };

        // --- 1 qubit (con broadcast: `h q;` aplica H a todo el registro) ---
        let one: Option<(&'static str, Mat2)> = match name {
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
                    // Fase global e^{iγ}·I: sola no se observa, pero bajo un
                    // `ctrl` se vuelve una fase relativa (por eso existe).
                    "gphase" => ("gphase", [[C64::from_polar(1.0, p[0]), C64::ZERO], [C64::ZERO, C64::from_polar(1.0, p[0])]]),
                    _ => ("phase", gate_phase(p[0])),
                })
            }
            // Rotación general (convención OpenQASM 3): u(θ, φ, λ).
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
            // --- 2 qubits controladas: `cnot c, t;` -----------------------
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
                    return Err(Diag::new(pos, "`ccx` espera tres qubits individuales (p. ej. `ccx q[0], q[1], q[2];`)"));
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
            // --- Primitivas de alto nivel ---------------------------------
            "qft" | "iqft" | "aqft" => {
                let cutoff = if name == "aqft" {
                    want_params(1)?;
                    Some(self.to_int(p[0], pos, "el cutoff de `aqft`")?.max(1) as u32)
                } else {
                    want_params(0)?;
                    None
                };
                let qubits = self.resolve_many(args)?;
                self.push(out, OpKind::Qft { qubits, inverse: name == "iqft", cutoff, controls: vec![] }, pos)?;
            }
            "mod_mul" => {
                want_params(2)?;
                let a = self.to_int(p[0], pos, "el multiplicador `a`")?;
                let n = self.to_int(p[1], pos, "el módulo `N`")?;
                let targets = self.resolve_many(args)?;
                if n < 2 {
                    return Err(Diag::new(pos, "`mod_mul`: el módulo N debe ser >= 2"));
                }
                if targets.len() > 62 || (n - 1) >> targets.len() != 0 {
                    return Err(Diag::new(
                        pos,
                        format!("`mod_mul`: N = {n} no entra en un registro de {} qubit(s)", targets.len()),
                    ));
                }
                let a = a % n;
                if gcd(a, n) != 1 {
                    return Err(Diag::new(
                        pos,
                        format!(
                            "`mod_mul({a}, {n})` no es reversible: gcd(a, N) = {} != 1, así que x → a·x mod N no es una permutación (no sería unitaria)",
                            gcd(a, n)
                        ),
                    ));
                }
                self.push(out, OpKind::ModMul { a, n, targets, controls: vec![] }, pos)?;
            }
            _ => {
                return Err(Diag::new(
                    pos,
                    format!("compuerta o sentencia desconocida `{name}` (disponibles: h x y z s sdg t tdg sx rx ry rz phase u cnot cz cphase ccx swap qft iqft aqft mod_mul)"),
                ));
            }
        }
        Ok(())
    }

    /// Empareja dos operandos: mismo largo → de a pares; largo 1 → broadcast.
    fn pairs(&self, a: &QArg, b: &QArg, pos: Pos) -> EResult<Vec<(u32, u32)>> {
        let (qa, qb) = (self.resolve(a, false)?, self.resolve(b, false)?);
        if qa.len() == qb.len() {
            Ok(qa.into_iter().zip(qb).collect())
        } else if qa.len() == 1 {
            Ok(qb.into_iter().map(|t| (qa[0], t)).collect())
        } else if qb.len() == 1 {
            Ok(qa.into_iter().map(|c| (c, qb[0])).collect())
        } else {
            Err(Diag::new(pos, format!("operandos de tamaños incompatibles ({} y {})", qa.len(), qb.len())))
        }
    }
}
