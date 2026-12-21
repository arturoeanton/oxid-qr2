//! Lowering: HIR → compuertas elementales.
//!
//! * `qft` / `iqft` / `aqft` siempre se expanden a `H` + fases controladas + swaps.
//! * `mod_mul` tiene **dos modos**:
//!   - `Oracle`: queda como primitiva; el backend híbrido la ejecuta como una
//!     permutación exacta de índices del statevector.
//!   - `Gates`: se descompone por completo con la construcción de
//!     **Beauregard (2003)** basada en el sumador de Draper en el espacio de
//!     Fourier. Sin trucos: sólo `H`, `X`, `CNOT`, fases (multi)controladas y swaps.
//! * Con `arity2`, toda compuerta multi-controlada se reduce a compuertas de
//!   ≤ 2 qubits (lo único que un MPS sabe aplicar localmente).
//!
//! ## Sumador de Draper en una línea
//! La QFT lleva `|b>` a `Σ_k e^{2πi·b·k/M} |k>`. Multiplicar la amplitud de
//! cada `|k>` por `e^{2πi·a·k/M}` (¡sólo fases de 1 qubit, una por bit de `k`!)
//! y antitransformar deja `|b + a mod M>`. Sumar una constante clásica cuesta
//! cero qubits extra y ninguna compuerta de 2 qubits.

use crate::ir::{Op, OpKind, Reg};
use crate::math::*;
use crate::Diag;
use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModMulMode {
    /// `mod_mul` queda como oráculo reversible (backend híbrido).
    Oracle,
    /// `mod_mul` se descompone a compuertas elementales (Beauregard).
    Gates,
}

/// Emisor: hereda línea / grupo / condición clásica de la op de origen.
struct Emit<'a> {
    out: &'a mut Vec<Op>,
    src: &'a Op,
}

impl Emit<'_> {
    fn op(&mut self, kind: OpKind) {
        self.out.push(Op { kind, line: self.src.line, group: self.src.group, cond: self.src.cond.clone(), conj: false });
    }
    fn gate(&mut self, name: &'static str, m: Mat2, target: u32, controls: &[u32]) {
        self.op(OpKind::Gate { name, m, target, controls: controls.to_vec() });
    }
    /// Fase `e^{iθ}` sobre `|1>` de `target`. Las fases triviales se omiten.
    fn phase(&mut self, theta: f64, target: u32, controls: &[u32]) {
        let t = theta.rem_euclid(2.0 * PI);
        if t.abs() < 1e-14 || (t - 2.0 * PI).abs() < 1e-14 {
            return;
        }
        self.gate("phase", gate_phase(theta), target, controls);
    }
}

/// Invierte una secuencia de ops puramente unitarias de bajo nivel.
fn invert_low(ops: Vec<Op>) -> Vec<Op> {
    ops.into_iter()
        .rev()
        .map(|mut op| {
            match &mut op.kind {
                OpKind::Gate { m, .. } => *m = mat2_dagger(m),
                OpKind::Gate2 { m, .. } => **m = mat4_dagger(m),
                OpKind::Swap { .. } => {}
                _ => unreachable!("invert_low sólo recibe compuertas elementales"),
            }
            op
        })
        .collect()
}

/// QFT sobre `q` (q[0] = bit menos significativo):
/// `|x> → 2^{-m/2} Σ_k e^{2πi·x·k/2^m} |k>`.
///
/// Circuito de libro: de MSB a LSB, `H` y luego fases controladas `π/2^d`
/// por cada qubit a distancia `d` por debajo. Tras eso el bit `j` de `k` queda
/// en el qubit `m-1-j` (orden invertido); los `swap` finales lo acomodan.
/// Con `swaps = false` se omiten (el sumador de Draper compensa el orden
/// invertido gratis, eligiendo a qué qubit le aplica cada fase).
///
/// `cutoff = Some(c)` es la **QFT aproximada**: se descartan las rotaciones con
/// `d > c`, cuyo ángulo `π/2^d` es despreciable frente al ruido.
fn qft_forward(e: &mut Emit, q: &[u32], controls: &[u32], cutoff: Option<u32>, swaps: bool) {
    let m = q.len();
    for i in (0..m).rev() {
        e.gate("h", gate_h(), q[i], controls);
        for j in (0..i).rev() {
            let d = (i - j) as u32;
            if cutoff.is_some_and(|c| d > c) {
                continue;
            }
            let mut c = controls.to_vec();
            c.push(q[j]);
            e.phase(PI / (1u64 << d.min(62)) as f64, q[i], &c);
        }
    }
    if swaps {
        for i in 0..m / 2 {
            e.op(OpKind::Swap { a: q[i], b: q[m - 1 - i], controls: controls.to_vec() });
        }
    }
}

fn qft(e: &mut Emit, q: &[u32], controls: &[u32], cutoff: Option<u32>, swaps: bool, inverse: bool) {
    if !inverse {
        qft_forward(e, q, controls, cutoff, swaps);
    } else {
        let mut tmp = Vec::new();
        qft_forward(&mut Emit { out: &mut tmp, src: e.src }, q, controls, cutoff, swaps);
        e.out.extend(invert_low(tmp));
    }
}

/// `φADD(val)`: suma la constante `val` al registro `b`, que está en el
/// espacio de Fourier *sin swaps* (el bit `j` de `k` vive en `b[m-1-j]`).
fn phi_add(e: &mut Emit, b: &[u32], val: u64, controls: &[u32], subtract: bool) {
    let m = b.len();
    let modulus = 1u128 << m;
    for j in 0..m {
        // θ_j = 2π · val · 2^j / 2^m, reducido módulo 2π con aritmética entera exacta.
        let k = ((val as u128) << j) % modulus;
        if k == 0 {
            continue;
        }
        let theta = 2.0 * PI * (k as f64) / (modulus as f64);
        e.phase(if subtract { -theta } else { theta }, b[m - 1 - j], controls);
    }
}

/// Sumador modular de Beauregard: `b → (b + val) mod N`, con `b` en Fourier,
/// controlado por `controls`. Requiere `b < N` y usa 1 ancilla `flag` que
/// vuelve a `|0>`.
///
/// Idea: sumar `val`, restar `N`; si quedó negativo (MSB = 1) volver a sumar
/// `N`. El MSB se copia a `flag`, y los pasos 5–7 lo des-computan comparando
/// contra `val` (si `b+val mod N >= val` no hubo desborde).
fn phi_add_mod(e: &mut Emit, b: &[u32], flag: u32, val: u64, n: u64, controls: &[u32]) {
    let msb = *b.last().unwrap();
    phi_add(e, b, val, controls, false); // 1. b + val
    phi_add(e, b, n, &[], true); //          2. - N
    qft(e, b, &[], None, false, true); //    3. MSB → flag
    e.gate("x", gate_x(), flag, &[msb]);
    qft(e, b, &[], None, false, false);
    phi_add(e, b, n, &[flag], false); //     4. + N si fue negativo
    phi_add(e, b, val, controls, true); //   5. - val
    qft(e, b, &[], None, false, true); //    6. des-computar flag
    e.gate("x", gate_x(), msb, &[]);
    e.gate("x", gate_x(), flag, &[msb]);
    e.gate("x", gate_x(), msb, &[]);
    qft(e, b, &[], None, false, false);
    phi_add(e, b, val, controls, false); //  7. + val
}

/// `CMULT(a) mod N`: `|x>|b> → |x>|b + a·x mod N>` (suma-desplazamiento:
/// por cada bit `x_i` encendido se suma `a·2^i mod N`).
fn cmult(e: &mut Emit, x: &[u32], b: &[u32], flag: u32, a: u64, n: u64, controls: &[u32]) {
    qft(e, b, &[], None, false, false);
    for (i, &xi) in x.iter().enumerate() {
        let val = mul_mod(a, pow_mod(2, i as u64, n), n);
        let mut c = controls.to_vec();
        c.push(xi);
        phi_add_mod(e, b, flag, val, n, &c);
    }
    qft(e, b, &[], None, false, true);
}

/// **Precondición: `x < N`.** Es la que cumple Shor (el registro arranca en
/// `|1>` y nunca sale de `[0, N)`). Para una superposición que incluya estados
/// `x >= N` este circuito NO es la identidad sobre ellos: deja sucias las
/// ancillas. El backend híbrido sí los deja fijos (su oráculo es una
/// permutación explícita), así que ahí los dos backends divergen. Cubrir ese
/// caso con compuertas exige un comparador extra; se dejó afuera a propósito.
///
/// Multiplicación modular controlada in-place `|x> → |a·x mod N>`:
/// 1. `|x>|0>      → |x>|a·x>`        (CMULT(a))
/// 2. `|x>|a·x>    → |a·x>|x>`        (swap controlado)
/// 3. `|a·x>|x>    → |a·x>|x - a⁻¹·a·x> = |a·x>|0>`   (CMULT(a⁻¹) invertido)
fn mod_mul_gates(e: &mut Emit, x: &[u32], anc: &[u32], a: u64, n: u64, controls: &[u32]) {
    if a == 1 {
        return; // multiplicar por 1 es la identidad
    }
    let nb = x.len();
    let b = &anc[..nb + 1];
    let flag = anc[nb + 1];
    let a_inv = mod_inv(a, n).expect("gcd(a, N) = 1 ya fue verificado en la elaboración");
    cmult(e, x, b, flag, a, n, controls);
    for i in 0..nb {
        e.op(OpKind::Swap { a: x[i], b: b[i], controls: controls.to_vec() });
    }
    let mut tmp = Vec::new();
    cmult(&mut Emit { out: &mut tmp, src: e.src }, x, b, flag, a_inv, n, controls);
    e.out.extend(invert_low(tmp));
}

/// Compuerta multi-controlada → compuertas de ≤ 2 qubits (Barenco et al., lema 7.5):
/// `C^k(U) = C(V)[c_k→t] · C^{k-1}(X)[→c_k] · C(V†)[c_k→t] · C^{k-1}(X)[→c_k] · C^{k-1}(V)[→t]`, con `V² = U`.
/// Exponencial en `k`, pero exacta y sin ancillas: perfecta para circuitos didácticos.
fn multi_controlled(e: &mut Emit, name: &'static str, m: &Mat2, target: u32, controls: &[u32]) {
    if controls.len() <= 1 {
        e.gate(name, *m, target, controls);
        return;
    }
    let (rest, last) = controls.split_at(controls.len() - 1);
    let v = mat2_sqrt(m);
    e.gate("u", v, target, last);
    multi_controlled(e, "x", &gate_x(), last[0], rest);
    e.gate("u", mat2_dagger(&v), target, last);
    multi_controlled(e, "x", &gate_x(), last[0], rest);
    multi_controlled(e, "u", &v, target, rest);
}

pub struct LowerOutput {
    pub ops: Vec<Op>,
    /// Registro de ancillas creado por el compilador (si hizo falta).
    pub ancilla: Option<Reg>,
}

pub fn lower(hir: Vec<Op>, mode: ModMulMode, arity2: bool, n_qubits: u32) -> Result<LowerOutput, Diag> {
    // Ancillas para Beauregard: registro acumulador `b` de n+1 qubits + 1 flag.
    // Se comparten entre todos los `mod_mul` (cada uno las devuelve a |0>).
    let anc_size = if mode == ModMulMode::Gates {
        hir.iter()
            .filter_map(|op| match &op.kind {
                OpKind::ModMul { targets, a, .. } if *a != 1 => Some(targets.len() as u32 + 2),
                _ => None,
            })
            .max()
    } else {
        None
    };
    let ancilla = anc_size.map(|size| Reg { name: "anc".into(), start: n_qubits, size, ancilla: true });
    let anc: Vec<u32> = ancilla.iter().flat_map(|r| r.start..r.start + r.size).collect();

    // Pasada 1: primitivas de alto nivel → compuertas (posiblemente multi-controladas).
    let mut pass1 = Vec::with_capacity(hir.len());
    for op in &hir {
        let mut e = Emit { out: &mut pass1, src: op };
        match &op.kind {
            OpKind::Qft { qubits, inverse, cutoff, controls } => qft(&mut e, qubits, controls, *cutoff, true, *inverse),
            OpKind::ModMul { a, n, targets, controls } if mode == ModMulMode::Gates => {
                mod_mul_gates(&mut e, targets, &anc, *a, *n, controls)
            }
            _ => pass1.push(op.clone()),
        }
    }
    if !arity2 {
        return Ok(LowerOutput { ops: pass1, ancilla });
    }

    // Pasada 2 (MPS): todo a ≤ 2 qubits.
    let mut pass2 = Vec::with_capacity(pass1.len());
    for op in &pass1 {
        let mut e = Emit { out: &mut pass2, src: op };
        match &op.kind {
            OpKind::Gate { name, m, target, controls } if controls.len() > 1 => {
                multi_controlled(&mut e, name, m, *target, controls)
            }
            OpKind::Swap { a, b, controls } if !controls.is_empty() => {
                // Fredkin: CSWAP(c; a, b) = CX(b→a) · C^{k+1}X(c, a → b) · CX(b→a)
                e.gate("x", gate_x(), *a, &[*b]);
                let mut c = controls.clone();
                c.push(*a);
                multi_controlled(&mut e, "x", &gate_x(), *b, &c);
                e.gate("x", gate_x(), *a, &[*b]);
            }
            OpKind::ModMul { .. } => {
                return Err(Diag { line: op.line, col: 1, msg: "este backend no soporta `mod_mul` como oráculo".into() });
            }
            _ => pass2.push(op.clone()),
        }
    }
    Ok(LowerOutput { ops: pass2, ancilla })
}

/// Cantidad exacta de compuertas que emite el lowering `Gates` para un
/// `mod_mul` controlado genérico sobre `n` bits (cota superior: asume que
/// ninguna fase es trivial). Sirve para extrapolar el costo de Shor a RSA-2048.
pub fn beauregard_gate_count(n: u64) -> f64 {
    let n = n as f64;
    let m = n + 1.0; // tamaño del acumulador
    let qft = m + m * (m - 1.0) / 2.0;
    let add_mod = 5.0 * m + 4.0 * qft + 5.0;
    let cmult = n * add_mod + 2.0 * qft;
    2.0 * cmult + n
}
