//! Traducción a las compuertas nativas de un dispositivo real ("circuito ISA").
//!
//! Una computadora cuántica superconductora no ejecuta `h` ni `cnot`. Sabe
//! hacer muy pocas cosas, y sólo entre qubits que están físicamente unidos:
//!
//! * `rz(θ)` — gratis y exacta (es un cambio de fase del reloj de control);
//! * `sx` y `x` — pulsos de microondas calibrados;
//! * `cz` — la única compuerta de dos qubits, y sólo entre vecinos del chip.
//!
//! Este módulo lleva un [`Program`] a ese vocabulario en tres pasos:
//!
//! 1. **Descomponer.** Cada compuerta controlada se reescribe con `cz` y
//!    rotaciones de un qubit (descomposición ABC de Barenco et al., 1995).
//! 2. **Ubicar y rutear.** Los qubits lógicos se ponen sobre una *fila* de
//!    qubits físicos vecinos. Si una `cz` cae entre dos que no se tocan, se
//!    acercan con `swap` (que a su vez son tres `cz`).
//! 3. **Sintetizar.** Todas las compuertas de un qubit seguidas se juntan en
//!    una sola matriz 2×2 y se emiten como `rz · sx · rz · sx · rz`.
//!
//! Es un transpilador deliberadamente simple: correcto y predecible, no
//! óptimo. Un ruteo en fila gasta más `swap` que uno que aproveche toda la
//! grilla del chip, y en hardware cada `cz` de más es ruido de más.

use crate::ir::{OpKind, Program};
use crate::math::*;
use std::f64::consts::{FRAC_PI_2, PI};
use std::fmt::Write;

/// Lo que hay que saber del dispositivo: cuántos qubits y cuáles se tocan.
#[derive(Clone, Debug)]
pub struct Target {
    pub n_qubits: usize,
    /// Pares de qubits físicos unidos (en cualquier orden; `cz` es simétrica).
    pub edges: Vec<(u32, u32)>,
}

impl Target {
    /// Una fila de `n` qubits: 0 — 1 — 2 — …
    pub fn line(n: usize) -> Self {
        Target { n_qubits: n, edges: (1..n as u32).map(|i| (i - 1, i)).collect() }
    }
}

/// El circuito listo para enviar, con el costo que tuvo traducirlo.
#[derive(Clone, Debug)]
pub struct IsaCircuit {
    /// OpenQASM 3 en compuertas nativas.
    pub qasm: String,
    /// Qubits físicos usados, en el orden de la fila.
    pub physical: Vec<u32>,
    /// Compuertas de dos qubits (`cz`): lo que más ruido mete.
    pub two_qubit_gates: usize,
    /// Pulsos de un qubit (`sx`, `x`); las `rz` no cuentan, son virtuales.
    pub one_qubit_pulses: usize,
    /// `swap` que agregó el ruteo (cada uno son 3 de las `cz` de arriba).
    pub swaps: usize,
    /// Profundidad contando sólo las `cz`: cuántas capas de dos qubits hay.
    pub two_qubit_depth: usize,
    pub measurements: usize,
    /// Posición final en la fila de cada qubit lógico (tras ubicarlos y rutear).
    pub final_positions: Vec<usize>,
}

/// Ángulos de Euler ZYZ: `u = e^{iα} · Rz(β) · Ry(γ) · Rz(δ)`,
/// con `Rz(θ) = diag(e^{-iθ/2}, e^{iθ/2})`.
fn zyz(u: &Mat2) -> (f64, f64, f64, f64) {
    let det = u[0][0] * u[1][1] - u[0][1] * u[1][0];
    let alpha = det.arg() / 2.0;
    let unphase = C64::from_polar(1.0, -alpha);
    let (v00, v10, v11) = (u[0][0] * unphase, u[1][0] * unphase, u[1][1] * unphase);
    let gamma = 2.0 * v10.abs().atan2(v00.abs());
    const EPS: f64 = 1e-12;
    let (beta, delta) = if v10.abs() < EPS {
        (2.0 * v11.arg(), 0.0)
    } else if v00.abs() < EPS {
        (2.0 * v10.arg(), 0.0)
    } else {
        (v11.arg() + v10.arg(), v11.arg() - v10.arg())
    };
    (alpha, beta, gamma, delta)
}

fn rz(theta: f64) -> Mat2 {
    [[C64::from_polar(1.0, -theta / 2.0), C64::ZERO], [C64::ZERO, C64::from_polar(1.0, theta / 2.0)]]
}

fn ry(theta: f64) -> Mat2 {
    let (s, c) = (theta / 2.0).sin_cos();
    [[C64::new(c, 0.0), C64::new(-s, 0.0)], [C64::new(s, 0.0), C64::new(c, 0.0)]]
}

/// Lleva un ángulo a `(-π, π]`.
fn wrap(theta: f64) -> f64 {
    let t = theta.rem_euclid(2.0 * PI);
    if t > PI { t - 2.0 * PI } else { t }
}

fn same_up_to_phase(a: &Mat2, b: &Mat2) -> bool {
    // a = e^{iφ}·b  ⇔  a·b† es un múltiplo de la identidad.
    let p = mat2_mul(a, &mat2_dagger(b));
    p[0][1].abs() < 1e-9 && p[1][0].abs() < 1e-9 && (p[0][0] - p[1][1]).abs() < 1e-9
}

/// Una fila de `n` qubits vecinos dentro del chip (un camino simple en el
/// grafo de acoplamientos). Búsqueda en profundidad que prefiere al vecino
/// con menos salidas libres (regla de Warnsdorff), con un tope de pasos.
fn find_line(target: &Target, n: usize) -> Option<Vec<u32>> {
    let mut adj = vec![Vec::new(); target.n_qubits];
    for &(a, b) in &target.edges {
        let (a, b) = (a as usize, b as usize);
        if a < adj.len() && b < adj.len() && a != b && !adj[a].contains(&(b as u32)) {
            adj[a].push(b as u32);
            adj[b].push(a as u32);
        }
    }
    if n == 0 || n > target.n_qubits {
        return None;
    }
    fn dfs(adj: &[Vec<u32>], used: &mut [bool], path: &mut Vec<u32>, n: usize, budget: &mut usize) -> bool {
        if path.len() == n {
            return true;
        }
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        let here = *path.last().unwrap_or(&0) as usize;
        let free = |q: u32, used: &[bool]| adj[q as usize].iter().filter(|x| !used[**x as usize]).count();
        let mut next: Vec<u32> = adj[here].iter().copied().filter(|q| !used[*q as usize]).collect();
        next.sort_by_key(|q| free(*q, used));
        for q in next {
            used[q as usize] = true;
            path.push(q);
            if dfs(adj, used, path, n, budget) {
                return true;
            }
            path.pop();
            used[q as usize] = false;
        }
        false
    }
    // Arrancar por los extremos (menos vecinos) suele dar filas más largas.
    let mut starts: Vec<u32> = (0..target.n_qubits as u32).collect();
    starts.sort_by_key(|q| adj[*q as usize].len());
    for start in starts {
        if adj[start as usize].is_empty() && n > 1 {
            continue;
        }
        let mut used = vec![false; target.n_qubits];
        used[start as usize] = true;
        let mut path = vec![start];
        let mut budget = 20_000;
        if dfs(&adj, &mut used, &mut path, n, &mut budget) {
            return Some(path);
        }
    }
    None
}

/// Estado de la traducción: la fila, dónde está cada qubit lógico y las
/// compuertas de un qubit que todavía no se emitieron.
struct Builder {
    /// `line[i]` = qubit físico en la posición `i` de la fila.
    line: Vec<u32>,
    /// `pos[l]` = posición en la fila del qubit lógico `l` (cambia con los swaps).
    pos: Vec<usize>,
    /// Matriz acumulada pendiente en cada posición de la fila.
    pending: Vec<Mat2>,
    physical_names: bool,
    /// Una instrucción por elemento (vacío = anulada).
    body: Vec<String>,
    /// Cada `cz` emitida: (línea en `body`, posiciones). Sirve para anular pares y medir la profundidad.
    czs: Vec<(usize, usize, usize)>,
    /// Índice en `czs` de la última `cz` de cada posición, si nada la siguió.
    last_cz: Vec<Option<usize>>,
    two_qubit_gates: usize,
    one_qubit_pulses: usize,
    swaps: usize,
    measurements: usize,
}

impl Builder {
    fn name(&self, i: usize) -> String {
        if self.physical_names { format!("${}", self.line[i]) } else { format!("q[{i}]") }
    }

    /// Acumula una compuerta de un qubit en la posición `i` (se aplica después de lo pendiente).
    fn push_1q(&mut self, i: usize, m: &Mat2) {
        self.pending[i] = mat2_mul(m, &self.pending[i]);
    }

    /// Emite lo pendiente en `i` como `rz · sx · rz · sx · rz` (o menos, si alcanza).
    fn flush(&mut self, i: usize) {
        let u = std::mem::replace(&mut self.pending[i], mat2_identity());
        if mat2_is_identity(&u, 1e-12) || same_up_to_phase(&u, &mat2_identity()) {
            return;
        }
        let q = self.name(i);
        self.last_cz[i] = None;
        let (_, beta, gamma, delta) = zyz(&u);
        let emit_rz = |body: &mut Vec<String>, theta: f64| {
            let t = wrap(theta);
            if t.abs() > 1e-10 {
                body.push(format!("rz({t:.12}) {q};"));
            }
        };
        const EPS: f64 = 1e-9;
        if gamma.abs() < EPS {
            // Diagonal: una sola `rz`, sin ningún pulso.
            emit_rz(&mut self.body, beta + delta);
        } else if (gamma - FRAC_PI_2).abs() < EPS {
            // Un cuarto de vuelta: alcanza un solo `sx`.
            emit_rz(&mut self.body, delta - FRAC_PI_2);
            self.body.push(format!("sx {q};"));
            emit_rz(&mut self.body, beta + FRAC_PI_2);
            self.one_qubit_pulses += 1;
        } else if (gamma - PI).abs() < EPS && wrap(delta - beta + PI).abs() < EPS {
            // Es una X (salvo fase): un solo pulso.
            self.body.push(format!("x {q};"));
            self.one_qubit_pulses += 1;
        } else {
            // Caso general: Rz(β)·Ry(γ)·Rz(δ) = Rz(β+π)·SX·Rz(γ+π)·SX·Rz(δ), salvo fase global.
            emit_rz(&mut self.body, delta);
            self.body.push(format!("sx {q};"));
            emit_rz(&mut self.body, gamma + PI);
            self.body.push(format!("sx {q};"));
            emit_rz(&mut self.body, beta + PI);
            self.one_qubit_pulses += 2;
        }
    }

    /// `cz` entre dos posiciones VECINAS de la fila.
    fn cz_adjacent(&mut self, i: usize, j: usize) {
        // Dos `cz` seguidas sobre el mismo par, sin nada en el medio, se
        // anulan (cz · cz = I). Pasa seguido: un `cnot` pegado a un `swap`.
        let idle = |m: &Mat2| same_up_to_phase(m, &mat2_identity());
        if let (Some(a), Some(b)) = (self.last_cz[i], self.last_cz[j]) {
            if a == b && idle(&self.pending[i]) && idle(&self.pending[j]) {
                self.pending[i] = mat2_identity();
                self.pending[j] = mat2_identity();
                self.body[self.czs[a].0].clear();
                self.czs[a].0 = usize::MAX;
                self.two_qubit_gates -= 1;
                self.last_cz[i] = None;
                self.last_cz[j] = None;
                return;
            }
        }
        self.flush(i);
        self.flush(j);
        self.body.push(format!("cz {}, {};", self.name(i), self.name(j)));
        self.czs.push((self.body.len() - 1, i, j));
        self.last_cz[i] = Some(self.czs.len() - 1);
        self.last_cz[j] = Some(self.czs.len() - 1);
        self.two_qubit_gates += 1;
    }

    /// `cnot` con control en `c` y blanco en `t`, vecinos: H · CZ · H sobre el blanco.
    fn cx_adjacent(&mut self, c: usize, t: usize) {
        self.push_1q(t, &gate_h());
        self.cz_adjacent(c, t);
        self.push_1q(t, &gate_h());
    }

    /// Intercambia el contenido de dos posiciones vecinas (tres `cnot`).
    fn swap_adjacent(&mut self, i: usize, j: usize) {
        self.cx_adjacent(i, j);
        self.cx_adjacent(j, i);
        self.cx_adjacent(i, j);
        for p in self.pos.iter_mut() {
            if *p == i {
                *p = j;
            } else if *p == j {
                *p = i;
            }
        }
    }

    /// Acerca los qubits lógicos `a` y `b` hasta que sean vecinos y
    /// devuelve sus posiciones. No los devuelve a su lugar: el resto del
    /// circuito sigue con la nueva ubicación.
    fn bring_together(&mut self, a: u32, b: u32) -> (usize, usize) {
        loop {
            let (pa, pb) = (self.pos[a as usize], self.pos[b as usize]);
            if pa.abs_diff(pb) == 1 {
                return (pa, pb);
            }
            let step = if pa < pb { pa + 1 } else { pa - 1 };
            self.swap_adjacent(pa, step);
            self.swaps += 1;
        }
    }

    /// `U` controlada por `c` sobre `t` (qubits lógicos).
    fn controlled(&mut self, c: u32, t: u32, u: &Mat2) {
        let (pc, pt) = self.bring_together(c, t);
        if same_up_to_phase(u, &gate_z()) && (u[0][0] - C64::ONE).abs() < 1e-9 {
            self.cz_adjacent(pc, pt);
            return;
        }
        if (u[0][1] - C64::ONE).abs() < 1e-9 && (u[1][0] - C64::ONE).abs() < 1e-9 && u[0][0].abs() < 1e-9 && u[1][1].abs() < 1e-9 {
            self.cx_adjacent(pc, pt);
            return;
        }
        // Descomposición ABC:  U = e^{iα}·A·X·B·X·C  con  A·B·C = I.
        let (alpha, beta, gamma, delta) = zyz(u);
        let c_gate = rz((delta - beta) / 2.0);
        let b_gate = mat2_mul(&ry(-gamma / 2.0), &rz(-(delta + beta) / 2.0));
        let a_gate = mat2_mul(&rz(beta), &ry(gamma / 2.0));
        self.push_1q(pt, &c_gate);
        self.cx_adjacent(pc, pt);
        self.push_1q(pt, &b_gate);
        self.cx_adjacent(pc, pt);
        self.push_1q(pt, &a_gate);
        // La fase e^{iα} sólo debe aparecer cuando el control vale 1.
        self.push_1q(pc, &[[C64::ONE, C64::ZERO], [C64::ZERO, C64::from_polar(1.0, alpha)]]);
    }
}

/// Traduce `program` a compuertas nativas sobre `target`.
///
/// El programa debe estar compilado SIN fusión y con `arity2` (todo en
/// compuertas de a lo sumo dos qubits). Con `physical_names` los qubits se
/// escriben `$7` (físicos, lo que espera el dispositivo); sin él, `q[i]`
/// sobre la fila, que es lo que usan los tests para volver a simularlo.
pub fn to_isa(program: &Program, target: &Target, physical_names: bool, require_measure: bool) -> Result<IsaCircuit, String> {
    let n = program.n_qubits;
    if n > target.n_qubits {
        return Err(format!("The program needs {n} qubits and this device has {}.", target.n_qubits));
    }
    let line = find_line(target, n).ok_or_else(|| format!("Could not find a row of {n} connected qubits on this device."))?;
    // Dónde sentar a cada qubit lógico en la fila: se prueban el orden en que
    // se declararon y uno que acerca a los que más interactúan, y queda el
    // que termina con menos compuertas de dos qubits.
    let mut best = translate(program, &line, (0..n).collect(), physical_names, require_measure)?;
    let seated = seat_by_interaction(program);
    if seated.iter().enumerate().any(|(l, p)| l != *p) {
        let other = translate(program, &line, seated, physical_names, require_measure)?;
        if (other.two_qubit_gates, other.two_qubit_depth) < (best.two_qubit_gates, best.two_qubit_depth) {
            best = other;
        }
    }
    Ok(best)
}

/// Ordena los qubits lógicos sobre la fila para que los que comparten
/// compuertas queden cerca. Voraz: arranca por el par que más interactúa y
/// va sumando, en el extremo que menos distancia agrega, al qubit con más
/// compuertas hacia los ya ubicados. Devuelve `pos[lógico] = posición`.
fn seat_by_interaction(program: &Program) -> Vec<usize> {
    let n = program.n_qubits;
    let mut w = vec![vec![0u32; n]; n];
    // Un `swap` sólo re-etiqueta: `wire[l]` dice qué lugar inicial ocupa hoy
    // el qubit lógico `l`. Lo que se sienta son esos lugares iniciales.
    let mut wire: Vec<usize> = (0..n).collect();
    for op in &program.ops {
        match &op.kind {
            OpKind::Gate { target, controls, .. } => {
                if let [c] = controls.as_slice() {
                    let (a, b) = (wire[*c as usize], wire[*target as usize]);
                    w[a][b] += 1;
                    w[b][a] += 1;
                }
            }
            OpKind::Swap { a, b, controls } if controls.is_empty() => wire.swap(*a as usize, *b as usize),
            _ => {}
        }
    }
    let mut order: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    let mut placed = vec![false; n];
    let first = (0..n).max_by_key(|a| (w[*a].iter().sum::<u32>(), std::cmp::Reverse(*a))).unwrap_or(0);
    if n > 0 {
        order.push_back(first);
        placed[first] = true;
    }
    while order.len() < n {
        // El más atado a los ya ubicados (a igualdad, el de menor índice).
        let next = (0..n).filter(|q| !placed[*q]).max_by_key(|q| (order.iter().map(|o| w[*q][*o]).sum::<u32>(), std::cmp::Reverse(*q))).expect("queda alguno");
        // Costo de sentarlo en cada extremo: peso × distancia a cada ubicado.
        let cost = |front: bool| -> u64 { order.iter().enumerate().map(|(i, o)| w[next][*o] as u64 * if front { i as u64 + 1 } else { (order.len() - i) as u64 }).sum() };
        if cost(true) < cost(false) {
            order.push_front(next);
        } else {
            order.push_back(next);
        }
        placed[next] = true;
    }
    let mut pos = vec![0; n];
    for (i, l) in order.iter().enumerate() {
        pos[*l] = i;
    }
    pos
}

fn translate(program: &Program, line: &[u32], seats: Vec<usize>, physical_names: bool, require_measure: bool) -> Result<IsaCircuit, String> {
    let n = program.n_qubits;
    let mut b = Builder {
        line: line.to_vec(),
        pos: seats,
        pending: vec![mat2_identity(); n],
        physical_names,
        body: Vec::new(),
        czs: Vec::new(),
        last_cz: vec![None; n],
        two_qubit_gates: 0,
        one_qubit_pulses: 0,
        swaps: 0,
        measurements: 0,
    };
    for op in &program.ops {
        if op.cond.is_some() {
            return Err(format!("Line {}: this program decides while it runs (`if` on a measured bit). Sending run-time decisions to hardware is not supported yet.", op.line));
        }
        match &op.kind {
            OpKind::Breakpoint { .. } => {}
            OpKind::Flow { .. } | OpKind::Assign { .. } => {
                return Err(format!("Line {}: this program uses run-time control flow (`while`, `if`, `int`). Sending that to hardware is not supported yet.", op.line));
            }
            OpKind::Gate { m, target: t, controls, .. } => match controls.as_slice() {
                [] => {
                    let p = b.pos[*t as usize];
                    b.push_1q(p, m);
                }
                [c] => b.controlled(*c, *t, m),
                _ => return Err(format!("Line {}: internal error, a gate with {} controls reached the hardware translator.", op.line, controls.len())),
            },
            OpKind::Swap { a, b: other, controls } if controls.is_empty() => {
                // Un `swap` no necesita compuertas: alcanza con anotar que los
                // dos qubits lógicos cambiaron de lugar. Todo lo que sigue (y
                // las mediciones) ya usa la ubicación nueva.
                b.pos.swap(*a as usize, *other as usize);
            }
            OpKind::Measure { q, c, reset } => {
                let p = b.pos[*q as usize];
                b.flush(p);
                let name = b.name(p);
                b.last_cz[p] = None;
                b.body.push(format!("c[{c}] = measure {name};"));
                if *reset {
                    b.body.push(format!("reset {name};"));
                }
                b.measurements += 1;
            }
            _ => return Err(format!("Line {}: this operation cannot be translated to hardware gates.", op.line)),
        }
    }
    if b.measurements == 0 {
        if require_measure {
            return Err("The program measures nothing. Add a `measure` so the device has something to return.".into());
        }
        // Sin mediciones (tests): emitir lo pendiente para que el estado final sea el mismo.
        for i in 0..n {
            b.flush(i);
        }
    }
    let mut qasm = String::from("OPENQASM 3.0;\ninclude \"stdgates.inc\";\n");
    if !physical_names {
        let _ = writeln!(qasm, "qubit[{n}] q;");
    }
    if program.n_clbits > 0 {
        let _ = writeln!(qasm, "bit[{}] c;", program.n_clbits);
    }
    for line in b.body.iter().filter(|l| !l.is_empty()) {
        qasm.push_str(line);
        qasm.push('\n');
    }
    // Profundidad en capas de `cz`, sobre las que quedaron.
    let mut layer = vec![0usize; n];
    for &(alive, i, j) in &b.czs {
        if alive != usize::MAX {
            let depth = layer[i].max(layer[j]) + 1;
            layer[i] = depth;
            layer[j] = depth;
        }
    }
    Ok(IsaCircuit {
        qasm,
        physical: b.line.clone(),
        two_qubit_gates: b.two_qubit_gates,
        one_qubit_pulses: b.one_qubit_pulses,
        swaps: b.swaps,
        two_qubit_depth: layer.iter().copied().max().unwrap_or(0),
        measurements: b.measurements,
        final_positions: b.pos.clone(),
    })
}

/// Posición final (en la fila) de cada qubit lógico tras el ruteo. Sólo la
/// necesitan los tests, que comparan estados sin medir.
pub fn final_positions(program: &Program, target: &Target) -> Option<Vec<usize>> {
    to_isa(program, target, false, false).ok().map(|isa| isa.final_positions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zyz_reconstruye_cualquier_unitaria() {
        for (i, u) in [gate_h(), gate_x(), gate_y(), gate_z(), gate_sx(), gate_rx(0.37), gate_ry(-2.1), gate_phase(1.3), gate_u(0.4, 1.9, -0.8), gate_u(PI, 0.3, 0.2)].iter().enumerate() {
            let (alpha, beta, gamma, delta) = zyz(u);
            let back = mat2_mul(&rz(beta), &mat2_mul(&ry(gamma), &rz(delta)));
            let phase = C64::from_polar(1.0, alpha);
            for r in 0..2 {
                for c in 0..2 {
                    assert!((back[r][c] * phase - u[r][c]).abs() < 1e-9, "matriz {i}, elemento ({r},{c})");
                }
            }
        }
    }

    #[test]
    fn encuentra_una_fila_en_un_chip_hexagonal() {
        // Un anillo de 12 con dos "puentes": parecido a una celda heavy-hex.
        let mut edges: Vec<(u32, u32)> = (0..12).map(|i| (i, (i + 1) % 12)).collect();
        edges.extend([(0, 12), (12, 13), (6, 14)]);
        let target = Target { n_qubits: 15, edges: edges.clone() };
        let line = find_line(&target, 12).expect("hay un camino de 12");
        assert_eq!(line.len(), 12);
        for w in line.windows(2) {
            assert!(edges.iter().any(|&(a, b)| (a, b) == (w[0], w[1]) || (b, a) == (w[0], w[1])), "{w:?} no son vecinos");
        }
        assert!(find_line(&Target::line(3), 4).is_none());
    }

    /// Ubicar bien los qubits y no gastar compuertas en los `swap` baja la
    /// cuenta de `cz` (lo que más ruido mete) en circuitos típicos.
    #[test]
    fn ubicar_y_reetiquetar_ahorra_compuertas() {
        use crate::{compile, CompileOptions, Fusion};
        let opts = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
        let star = format!("qreg q[8]; creg c[8]; h q[0]; {} measure q -> c;", (1..8).map(|i| format!("cnot q[0], q[{i}];")).collect::<String>());
        let cases = [
            ("GHZ en estrella, 8 qubits", star.as_str()),
            ("QFT de 6 qubits", "qreg q[6]; creg c[6]; x q[0]; qft q; measure q -> c;"),
            ("pares lejanos", "qreg q[6]; creg c[6]; h q; cnot q[0], q[5]; cnot q[0], q[5]; cz q[1], q[4]; cnot q[5], q[0]; measure q -> c;"),
            ("swap explícito", "qreg q[5]; creg c[5]; h q[0]; swap q[0], q[4]; cnot q[4], q[3]; measure q -> c;"),
        ];
        for (name, src) in cases {
            let program = compile(src, &opts).unwrap();
            let n = program.n_qubits;
            let line: Vec<u32> = (0..n as u32).collect();
            let plain = translate(&program, &line, (0..n).collect(), true, true).unwrap();
            let best = to_isa(&program, &Target::line(n), true, true).unwrap();
            println!("{name}: {} cz en el orden declarado, {} cz elegidas ({} swaps)", plain.two_qubit_gates, best.two_qubit_gates, best.swaps);
            assert!(best.two_qubit_gates <= plain.two_qubit_gates, "{name}: elegir nunca empeora");
        }
        // El `swap` explícito no cuesta ninguna compuerta: sólo la `cnot` que sigue.
        let free = to_isa(&compile(cases[3].1, &opts).unwrap(), &Target::line(5), true, true).unwrap();
        assert_eq!(free.two_qubit_gates, 1);
        // Dos pares lejanos que interactúan: sentados juntos, ningún swap.
        let far = to_isa(&compile(cases[2].1, &opts).unwrap(), &Target::line(6), true, true).unwrap();
        assert_eq!((far.two_qubit_gates, far.swaps), (2, 0));
    }

    /// Chips de formas incómodas: lo traducido sólo usa acoplamientos que
    /// existen, y cuando no hay lugar se dice con un mensaje, no con un pánico.
    #[test]
    fn chips_de_formas_raras() {
        use crate::{compile, CompileOptions, Fusion};
        let opts = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
        let program = |n: usize| {
            let toffoli = if n >= 3 { format!("ccx q[0], q[1], q[{}];", n - 1) } else { String::new() };
            let src = format!("qreg q[{n}]; creg c[{n}]; h q; cnot q[0], q[{}]; {toffoli} qft q; measure q -> c;", n - 1);
            compile(&src, &opts).unwrap()
        };
        let grid = |w: u32, h: u32| {
            let mut e = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    if x + 1 < w { e.push((y * w + x, y * w + x + 1)); }
                    if y + 1 < h { e.push((y * w + x, (y + 1) * w + x)); }
                }
            }
            Target { n_qubits: (w * h) as usize, edges: e }
        };
        // (nombre, chip, qubits pedidos, ¿tiene que entrar?)
        let cases: Vec<(&str, Target, usize, bool)> = vec![
            ("anillo", Target { n_qubits: 8, edges: (0..8).map(|i| (i, (i + 1) % 8)).collect() }, 8, true),
            ("estrella", Target { n_qubits: 6, edges: (1..6).map(|i| (0, i)).collect() }, 3, true),
            ("estrella sin fila larga", Target { n_qubits: 6, edges: (1..6).map(|i| (0, i)).collect() }, 4, false),
            ("T", Target { n_qubits: 7, edges: vec![(0, 1), (1, 2), (2, 3), (3, 4), (2, 5), (5, 6)] }, 5, true),
            ("grilla 4x4 entera", grid(4, 4), 16, true),
            ("grilla 3x5", grid(3, 5), 11, true),
            ("dos islas", Target { n_qubits: 8, edges: vec![(0, 1), (1, 2), (4, 5), (5, 6), (6, 7)] }, 4, true),
            ("dos islas chicas", Target { n_qubits: 8, edges: vec![(0, 1), (1, 2), (4, 5), (5, 6), (6, 7)] }, 5, false),
            ("aristas repetidas e invertidas", Target { n_qubits: 4, edges: vec![(1, 0), (0, 1), (2, 1), (1, 2), (3, 2), (2, 2), (9, 1)] }, 4, true),
            ("sin acoplamientos", Target { n_qubits: 5, edges: vec![] }, 2, false),
            ("numeración salteada", Target { n_qubits: 40, edges: vec![(31, 7), (7, 22), (22, 3), (3, 39)] }, 5, true),
        ];
        for (name, target, n, fits) in cases {
            let out = to_isa(&program(n), &target, true, true);
            if !fits {
                assert!(out.unwrap_err().contains("row of"), "{name}: debía rechazarse con un mensaje claro");
                continue;
            }
            let isa = out.unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(isa.physical.len(), n, "{name}");
            let mut seen = isa.physical.clone();
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen.len(), n, "{name}: qubits físicos repetidos");
            let joined = |a: u32, b: u32| target.edges.iter().any(|&(x, y)| (x, y) == (a, b) || (y, x) == (a, b));
            let mut czs = 0;
            for line in isa.qasm.lines().filter(|l| l.starts_with("cz ")) {
                let q: Vec<u32> = line.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap()).collect();
                assert!(joined(q[0], q[1]), "{name}: `{line}` usa un acoplamiento que no existe");
                czs += 1;
            }
            assert_eq!(czs, isa.two_qubit_gates, "{name}: el conteo no coincide con el circuito");
            assert_eq!(isa.measurements, n, "{name}");
        }
        // Un solo qubit entra en cualquier lado, incluso sin acoplamientos.
        let one = compile("qreg q[1]; creg c[1]; h q[0]; measure q -> c;", &opts).unwrap();
        assert!(to_isa(&one, &Target { n_qubits: 3, edges: vec![] }, true, true).is_ok());
    }
}
