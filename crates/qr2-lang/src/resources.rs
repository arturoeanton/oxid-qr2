//! Estimador de recursos para una computadora cuántica **tolerante a fallos**.
//!
//! Responde "¿qué máquina haría falta para correr este programa de verdad?".
//! Son dos pasos, y conviene no confundirlos:
//!
//! 1. **Censo** (exacto): se cuenta lo que el programa tiene, bajado a
//!    compuertas elementales. Lo caro en una máquina con corrección de
//!    errores no son las compuertas Clifford (H, S, CNOT: casi gratis) sino
//!    las **T**: cada una consume un estado mágico destilado. Por eso todo se
//!    traduce a "cuántas T".
//! 2. **Modelo** (aproximado): con el censo y una tasa de error física se
//!    estima la distancia del código de superficie, los qubits físicos y el
//!    tiempo. Es un modelo de libro, con supuestos explícitos
//!    ([`Assumptions`]); sirve para órdenes de magnitud, no para comprar
//!    hardware.

use crate::ir::{OpKind, Program};
use crate::math::{gate_h, mat2_dagger, mat2_mul, Mat2};

/// Lo que el programa tiene, contado sobre compuertas elementales.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Census {
    /// Qubits lógicos, incluidas las ancillas que agrega el compilador.
    pub logical_qubits: usize,
    /// Ancillas limpias extra para descomponer compuertas con 3+ controles.
    pub multi_control_ancillas: usize,
    pub clifford_1q: u64,
    pub clifford_2q: u64,
    /// Compuertas T / T† escritas tal cual (o equivalentes salvo Clifford).
    pub t_gates: u64,
    /// Toffolis (incluye los que salen de descomponer multi-controles).
    pub toffolis: u64,
    /// Rotaciones de ángulo arbitrario: hay que *sintetizarlas* con T.
    pub rotations: u64,
    pub measurements: u64,
    pub depth: usize,
    /// El programa tiene `while` / `if` en ejecución: cada cuerpo se contó una
    /// sola vez, así que el censo es el de UNA pasada.
    pub dynamic: bool,
}

/// Supuestos del modelo físico. Los valores por defecto son los habituales en
/// la literatura para qubits superconductores.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Assumptions {
    /// Probabilidad de error por operación física.
    pub physical_error_rate: f64,
    /// Probabilidad total de fallo que se tolera para toda la corrida.
    pub error_budget: f64,
    /// Duración de un ciclo del código de superficie, en segundos.
    pub cycle_seconds: f64,
}

impl Default for Assumptions {
    fn default() -> Self {
        Assumptions { physical_error_rate: 1e-3, error_budget: 1e-2, cycle_seconds: 1e-6 }
    }
}

/// Umbral del código de superficie y prefactor de la fórmula de error lógico.
const THRESHOLD: f64 = 1e-2;
const PREFACTOR: f64 = 0.1;
/// Una Toffoli cuesta 7 T en la descomposición estándar.
const T_PER_TOFFOLI: u64 = 7;
/// Tamaño de una fábrica de destilación, en "baldosas" de un qubit lógico.
const FACTORY_TILES_1: f64 = 12.0;
const FACTORY_TILES_2: f64 = 150.0;
/// Ciclos (en unidades de `d`) que tarda una fábrica en entregar un estado T.
const FACTORY_ROUNDS: f64 = 10.0;
/// Espacio de ruteo entre qubits lógicos, como fracción de los de datos.
const ROUTING: f64 = 0.5;

#[derive(Clone, Debug, PartialEq)]
pub struct Estimate {
    pub census: Census,
    pub assumptions: Assumptions,
    /// T por rotación sintetizada (≈ 3·log2(1/ε), Ross–Selinger).
    pub t_per_rotation: u64,
    /// T totales: escritas + 7 por Toffoli + las de sintetizar rotaciones.
    pub t_count: u64,
    /// Distancia del código de superficie (impar).
    pub code_distance: u32,
    /// Niveles de destilación 15-a-1 necesarios (0 si el programa no usa T).
    pub distillation_levels: u32,
    pub physical_qubits_data: f64,
    pub physical_qubits_factory: f64,
    pub physical_qubits: f64,
    pub runtime_seconds: f64,
    /// `false` si la tasa de error física no está por debajo del umbral:
    /// ninguna distancia alcanza y los números físicos no tienen sentido.
    pub feasible: bool,
}

// ── Clasificación de compuertas de 1 qubit ─────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
enum Class {
    Clifford,
    /// Equivale a una T salvo compuertas Clifford.
    T,
    /// Necesita `n` rotaciones de ángulo arbitrario.
    Rotations(u64),
}

const EPS: f64 = 1e-9;

fn is_multiple(angle: f64, unit: f64) -> bool {
    let k = angle / unit;
    (k - k.round()).abs() < 1e-7
}

/// ¿`U` manda Paulis a Paulis? (definición del grupo de Clifford).
fn is_clifford(m: &Mat2) -> bool {
    let dagger = mat2_dagger(m);
    let pauli = |p: &Mat2| {
        let image = mat2_mul(&mat2_mul(m, p), &dagger);
        [crate::math::gate_x(), crate::math::gate_y(), crate::math::gate_z()].iter().any(|q| {
            [1.0, -1.0].iter().any(|s| (0..2).all(|r| (0..2).all(|c| (image[r][c] - q[r][c].scale(*s)).norm_sqr() < EPS)))
        })
    };
    pauli(&crate::math::gate_x()) && pauli(&crate::math::gate_z())
}

fn classify(m: &Mat2) -> Class {
    if is_clifford(m) {
        return Class::Clifford;
    }
    // Ángulo de rotación: los autovalores son e^{±iθ/2} salvo fase global.
    let trace = m[0][0] + m[1][1];
    let theta = 2.0 * (trace.abs() / 2.0).min(1.0).acos();
    // ¿Es una rotación alrededor de un eje Z, X o Y? (una sola rotación a sintetizar)
    let diagonal = |u: &Mat2| u[0][1].norm_sqr() < EPS && u[1][0].norm_sqr() < EPS;
    let h = gate_h();
    let around_x = diagonal(&mat2_mul(&mat2_mul(&h, m), &h));
    // Rotación en Y: matriz real salvo una fase global.
    let phase = if m[0][0].abs() > 1e-6 { m[0][0] } else { m[0][1] };
    let unphase = phase.conj().scale(1.0 / phase.abs());
    let around_y = (0..2).all(|r| (0..2).all(|c| (m[r][c] * unphase).im.abs() < 1e-7));
    if diagonal(m) || around_x || around_y {
        return if is_multiple(theta, std::f64::consts::FRAC_PI_4) { Class::T } else { Class::Rotations(1) };
    }
    // Unitaria general: tres rotaciones de Euler.
    Class::Rotations(3)
}

impl Census {
    fn add_1q(&mut self, class: Class) {
        match class {
            Class::Clifford => self.clifford_1q += 1,
            Class::T => self.t_gates += 1,
            Class::Rotations(n) => self.rotations += n,
        }
    }

    /// Compuerta `m` con un control: dos CNOT y tres compuertas de 1 qubit.
    /// Para una fase controlada de ángulo φ son tres rotaciones de φ/2.
    fn add_controlled(&mut self, m: &Mat2) {
        let pauli = |p: Mat2| (0..2).all(|r| (0..2).all(|c| (m[r][c] - p[r][c]).norm_sqr() < EPS));
        if pauli(crate::math::gate_x()) || pauli(crate::math::gate_y()) || pauli(crate::math::gate_z()) {
            self.clifford_2q += 1; // CNOT, CY, CZ
            return;
        }
        self.clifford_2q += 2;
        let diagonal = m[0][1].norm_sqr() < EPS && m[1][0].norm_sqr() < EPS;
        if diagonal {
            let half = (m[1][1].arg() - m[0][0].arg()) / 2.0;
            for _ in 0..3 {
                self.add_1q(if is_multiple(half, std::f64::consts::FRAC_PI_2) {
                    Class::Clifford
                } else if is_multiple(half, std::f64::consts::FRAC_PI_4) {
                    Class::T
                } else {
                    Class::Rotations(1)
                });
            }
        } else {
            self.rotations += 3;
        }
    }

    /// `k` controles sobre una compuerta de 1 qubit.
    fn add_gate(&mut self, m: &Mat2, k: usize) {
        match k {
            0 => self.add_1q(classify(m)),
            1 => self.add_controlled(m),
            _ => {
                // Los k controles se resumen en una ancilla con una escalera
                // de Toffolis (y se deshace), y esa ancilla controla la compuerta.
                let pauli_x = (m[0][0].norm_sqr() < EPS) && (m[1][1].norm_sqr() < EPS) && (m[0][1] - m[1][0]).norm_sqr() < EPS;
                if pauli_x {
                    self.toffolis += 2 * k as u64 - 3;
                    self.multi_control_ancillas = self.multi_control_ancillas.max(k - 2);
                } else {
                    self.toffolis += 2 * (k as u64 - 1);
                    self.multi_control_ancillas = self.multi_control_ancillas.max(k - 1);
                    self.add_controlled(m);
                }
            }
        }
    }
}

/// Censo de un programa **ya bajado a compuertas** (sin fusión).
pub fn census(p: &Program) -> Result<Census, String> {
    let mut c = Census { logical_qubits: p.n_qubits, depth: p.stats.depth, ..Census::default() };
    for op in &p.ops {
        match &op.kind {
            OpKind::Gate { m, controls, .. } => c.add_gate(m, controls.len()),
            OpKind::Swap { controls, .. } => {
                // SWAP = 3 CNOT; controlado (Fredkin) = 2 CNOT + una Toffoli por nivel.
                match controls.len() {
                    0 => c.clifford_2q += 3,
                    k => {
                        c.clifford_2q += 2;
                        c.toffolis += 2 * k as u64 - 1;
                        c.multi_control_ancillas = c.multi_control_ancillas.max(k - 1);
                    }
                }
            }
            OpKind::Measure { .. } => c.measurements += 1,
            OpKind::Breakpoint { .. } => {}
            // Con control de flujo en ejecución no se sabe cuántas vueltas da
            // un bucle: el censo cuenta cada cuerpo UNA vez.
            OpKind::Flow { .. } | OpKind::Assign { .. } => c.dynamic = true,
            OpKind::Gate2 { .. } | OpKind::GateK { .. } | OpKind::Qft { .. } | OpKind::ModMul { .. } => {
                return Err("el censo necesita el programa bajado a compuertas elementales y sin fusión".into());
            }
        }
    }
    Ok(c)
}

/// Aplica el modelo de código de superficie al censo.
pub fn estimate(census: Census, a: Assumptions) -> Estimate {
    // El presupuesto de error se reparte en tres: errores lógicos, estados T
    // defectuosos y error de síntesis de las rotaciones.
    let share = a.error_budget / 3.0;
    let t_per_rotation = if census.rotations == 0 { 0 } else { (3.0 * (census.rotations as f64 / share).log2()).ceil().max(1.0) as u64 };
    let t_count = census.t_gates + T_PER_TOFFOLI * census.toffolis + t_per_rotation * census.rotations;
    let qubits = (census.logical_qubits + census.multi_control_ancillas) as f64;
    let feasible = a.physical_error_rate > 0.0 && a.physical_error_rate < THRESHOLD && a.error_budget > 0.0 && a.error_budget < 1.0;

    // Volumen lógico: cada T ocupa a todos los qubits durante ~d ciclos. Un
    // programa sin T igual tarda su profundidad.
    let steps = (t_count.max(census.depth as u64).max(1)) as f64;
    let ratio = a.physical_error_rate / THRESHOLD;
    let mut d = 3u32;
    while feasible && d < 201 && qubits * steps * d as f64 * PREFACTOR * ratio.powf((d as f64 + 1.0) / 2.0) > share {
        d += 2;
    }
    let tile = 2.0 * (d as f64).powi(2);

    // Destilación 15-a-1: de error p sale 35·p³. Se apilan niveles hasta que
    // todos los estados T juntos fallen menos que su parte del presupuesto.
    let (mut levels, mut t_error) = (0u32, a.physical_error_rate);
    while feasible && t_count > 0 && t_count as f64 * t_error > share && levels < 3 {
        t_error = 35.0 * t_error.powi(3);
        levels += 1;
    }
    let factory_tiles = match (t_count, levels) {
        (0, _) => 0.0,
        (_, 0 | 1) => FACTORY_TILES_1,
        _ => FACTORY_TILES_2,
    };

    let physical_qubits_data = qubits * (1.0 + ROUTING) * tile;
    let physical_qubits_factory = factory_tiles * tile;
    // Con una sola fábrica las T salen de a una: es lo que marca el ritmo.
    let cycles = if t_count > 0 { t_count as f64 * FACTORY_ROUNDS * d as f64 } else { census.depth.max(1) as f64 * d as f64 };
    Estimate {
        census,
        assumptions: a,
        t_per_rotation,
        t_count,
        code_distance: d,
        distillation_levels: if t_count > 0 { levels.max(1) } else { 0 },
        physical_qubits_data,
        physical_qubits_factory,
        physical_qubits: physical_qubits_data + physical_qubits_factory,
        runtime_seconds: cycles * a.cycle_seconds,
        feasible,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::*;

    #[test]
    fn clasifica_las_compuertas_conocidas() {
        for m in [gate_h(), gate_x(), gate_y(), gate_z(), gate_phase(std::f64::consts::FRAC_PI_2), gate_sx(), gate_rx(std::f64::consts::PI), mat2_identity()] {
            assert_eq!(classify(&m), Class::Clifford);
        }
        for m in [gate_phase(std::f64::consts::FRAC_PI_4), gate_phase(-std::f64::consts::FRAC_PI_4), gate_rz(std::f64::consts::FRAC_PI_4), gate_rx(std::f64::consts::FRAC_PI_4), gate_ry(3.0 * std::f64::consts::FRAC_PI_4)] {
            assert_eq!(classify(&m), Class::T);
        }
        for m in [gate_phase(0.3), gate_rx(1.0), gate_ry(0.123), gate_rz(2.0)] {
            assert_eq!(classify(&m), Class::Rotations(1));
        }
        assert_eq!(classify(&gate_u(0.3, 0.5, 0.9)), Class::Rotations(3));
    }

    #[test]
    fn un_programa_clifford_no_necesita_fabricas() {
        let c = Census { logical_qubits: 5, clifford_1q: 10, clifford_2q: 4, depth: 6, ..Census::default() };
        let e = estimate(c, Assumptions::default());
        assert_eq!((e.t_count, e.distillation_levels, e.physical_qubits_factory), (0, 0, 0.0));
        assert!(e.feasible && e.code_distance >= 3 && e.code_distance % 2 == 1);
    }

    #[test]
    fn mas_trabajo_o_peor_hardware_piden_mas_distancia() {
        let c = |t| Census { logical_qubits: 100, t_gates: t, depth: 10, ..Census::default() };
        let small = estimate(c(1_000), Assumptions::default());
        let big = estimate(c(1_000_000_000), Assumptions::default());
        assert!(big.code_distance > small.code_distance && big.physical_qubits > small.physical_qubits && big.runtime_seconds > small.runtime_seconds);
        assert!(big.distillation_levels >= small.distillation_levels);
        let noisy = estimate(c(1_000), Assumptions { physical_error_rate: 5e-3, ..Assumptions::default() });
        assert!(noisy.code_distance > small.code_distance);
        // Por encima del umbral no hay código que alcance.
        assert!(!estimate(c(1_000), Assumptions { physical_error_rate: 2e-2, ..Assumptions::default() }).feasible);
    }
}
