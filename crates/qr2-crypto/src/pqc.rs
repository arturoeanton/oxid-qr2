//! Comparativa conceptual RSA vs. criptografía post-cuántica (ML-KEM).
//!
//! ## Por qué Shor rompe RSA y no rompe retículos
//! Shor es, en el fondo, un algoritmo para el **problema del subgrupo oculto
//! abeliano**: `f(x) = a^x mod N` es periódica (`f(x + r) = f(x)`) y la QFT
//! sobre el grupo cíclico `Z_{2^m}` convierte esa periodicidad en picos de
//! interferencia. Factorización (RSA), logaritmo discreto (DH, DSA) y curvas
//! elípticas (ECDH, ECDSA) comparten esa estructura periódica abeliana.
//!
//! **ML-KEM** (Kyber, FIPS 203) se apoya en *Module-LWE*: dado `A` y
//! `b = A·s + e (mod q)` con un error chico `e`, hallar `s`. El ruido `e`
//! destruye cualquier periodicidad exacta: no hay función periódica que la QFT
//! pueda "escuchar". El mejor ataque cuántico conocido es Grover sobre
//! reducción de retículos, que sólo da una mejora polinomial y se compensa
//! con parámetros apenas más grandes.

use qr2_lang::lower::beauregard_gate_count;

/// Recursos para correr Shor sobre un RSA de `bits` bits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShorEstimate {
    pub bits: u64,
    /// Qubits lógicos del circuito 100% compuertas de este simulador
    /// (Beauregard con QFT semiclásica): `2n + 3`.
    pub logical_qubits_beauregard: u64,
    /// Qubits que usa el backend híbrido (oráculo + control reciclado): `n + 1`.
    /// No es un circuito físico: sirve para simular, no para atacar.
    pub simulator_qubits_hybrid: u64,
    /// Compuertas elementales de nuestro lowering sin optimizar: `2n` multiplicaciones
    /// modulares controladas, cada una `O(n³)` ⇒ `O(n⁴)` en total.
    pub gates_beauregard: f64,
    /// Compuertas Toffoli del mejor circuito publicado (Gidney–Ekerå 2019):
    /// `0.3·n³ + 0.0005·n³·log2(n)`.
    pub toffoli_gidney_ekera: f64,
    /// Qubits lógicos de Gidney–Ekerå: `3n + 0.002·n·log2(n)`.
    pub logical_qubits_gidney_ekera: f64,
}

pub fn shor_estimate(bits: u64) -> ShorEstimate {
    let n = bits as f64;
    ShorEstimate {
        bits,
        logical_qubits_beauregard: 2 * bits + 3,
        simulator_qubits_hybrid: bits + 1,
        gates_beauregard: 2.0 * n * beauregard_gate_count(bits),
        toffoli_gidney_ekera: 0.3 * n.powi(3) + 0.0005 * n.powi(3) * n.log2(),
        logical_qubits_gidney_ekera: 3.0 * n + 0.002 * n * n.log2(),
    }
}

/// Estimaciones publicadas de qubits **físicos** (ruidosos, código de superficie)
/// para factorizar RSA-2048.
pub const RSA2048_PHYSICAL_ESTIMATES: &[(&str, &str, &str)] = &[
    ("Gidney & Ekerå (2019)", "≈ 20 millones de qubits físicos", "≈ 8 horas"),
    ("Gidney (2025)", "< 1 millón de qubits físicos", "< 1 semana"),
];

/// Parámetros de un esquema de encapsulamiento de clave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KemParams {
    pub name: &'static str,
    pub problem: &'static str,
    pub public_key_bytes: u32,
    pub ciphertext_bytes: u32,
    /// Bits de seguridad clásica aproximados.
    pub classical_security_bits: u32,
    /// ¿Caería ante una computadora cuántica grande y tolerante a fallos?
    /// (No es su estado actual: hoy ninguno de estos esquemas está roto.)
    pub vulnerable_to_shor: bool,
    /// Cómo se lo atacaría con una computadora cuántica.
    pub quantum_attack: &'static str,
    /// Qué máquina haría falta según las estimaciones publicadas.
    pub quantum_cost: &'static str,
}

pub const KEM_TABLE: &[KemParams] = &[
    KemParams {
        name: "RSA-2048",
        problem: "Factorización entera",
        public_key_bytes: 256,
        ciphertext_bytes: 256,
        classical_security_bits: 112,
        vulnerable_to_shor: true,
        quantum_attack: "Shor: hallar el período de a^x mod N con la QFT y sacar los factores con un mcd",
        quantum_cost: "≈ 6.200 qubits lógicos y ≈ 2,7·10⁹ Toffolis (Gidney–Ekerå 2019, fórmulas del resumen); con corrección de errores, de < 1 millón de qubits físicos durante menos de una semana (Gidney 2025) a ≈ 20 millones durante ≈ 8 horas (2019)",
    },
    KemParams {
        name: "ECDH P-256",
        problem: "Logaritmo discreto en curva elíptica",
        public_key_bytes: 65,
        ciphertext_bytes: 65,
        classical_security_bits: 128,
        vulnerable_to_shor: true,
        quantum_attack: "Shor para logaritmo discreto: hallar el período de una función sobre los puntos de la curva",
        quantum_cost: "≈ 2.330 qubits lógicos y ≈ 1,3·10¹¹ Toffolis (cotas de Roetteler et al. 2017 con n = 256: 9n + 2⌈log₂ n⌉ + 10 qubits, 448·n³·log₂ n + 4090·n³ Toffolis); en qubits físicos, del orden de millones. Cae ANTES que RSA-2048: su clave es más corta",
    },
    KemParams {
        name: "ML-KEM-512",
        problem: "Module-LWE (retículos), k = 2",
        public_key_bytes: 800,
        ciphertext_bytes: 768,
        classical_security_bits: 128,
        vulnerable_to_shor: false,
        quantum_attack: "No se conoce ninguno eficiente: los retículos no tienen un período que la QFT pueda encontrar. Grover sólo acelera la búsqueda bruta (raíz cuadrada)",
        quantum_cost: "Ninguna cantidad de qubits conocida alcanza; por eso es el estándar post-cuántico (FIPS 203)",
    },
    KemParams {
        name: "ML-KEM-768",
        problem: "Module-LWE (retículos), k = 3",
        public_key_bytes: 1184,
        ciphertext_bytes: 1088,
        classical_security_bits: 192,
        vulnerable_to_shor: false,
        quantum_attack: "No se conoce ninguno eficiente: los retículos no tienen un período que la QFT pueda encontrar. Grover sólo acelera la búsqueda bruta (raíz cuadrada)",
        quantum_cost: "Ninguna cantidad de qubits conocida alcanza; por eso es el estándar post-cuántico (FIPS 203)",
    },
    KemParams {
        name: "ML-KEM-1024",
        problem: "Module-LWE (retículos), k = 4",
        public_key_bytes: 1568,
        ciphertext_bytes: 1568,
        classical_security_bits: 256,
        vulnerable_to_shor: false,
        quantum_attack: "No se conoce ninguno eficiente: los retículos no tienen un período que la QFT pueda encontrar. Grover sólo acelera la búsqueda bruta (raíz cuadrada)",
        quantum_cost: "Ninguna cantidad de qubits conocida alcanza; por eso es el estándar post-cuántico (FIPS 203)",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extrapolacion_rsa_2048() {
        let e = shor_estimate(2048);
        assert_eq!(e.logical_qubits_beauregard, 4099);
        assert_eq!(e.simulator_qubits_hybrid, 2049);
        // Gidney–Ekerå: ~2.6·10⁹ Toffolis y ~6200 qubits lógicos.
        assert!((2.5e9..2.8e9).contains(&e.toffoli_gidney_ekera));
        assert!((6100.0..6300.0).contains(&e.logical_qubits_gidney_ekera));
        // Nuestro circuito ingenuo es O(n⁴): varios órdenes de magnitud peor.
        assert!(e.gates_beauregard > 1e13);
    }

    #[test]
    fn el_conteo_analitico_acota_al_lowering_real() {
        use qr2_lang::{compile, CompileOptions, Fusion};
        for (n, modulus, a) in [(4u64, 15u64, 7u64), (6, 35, 3), (8, 143, 5)] {
            let src = format!("qreg c[1]; qreg w[{n}]; ctrl(c[0]) mod_mul({a}, {modulus}) w;");
            let p = compile(&src, &CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
            let bound = beauregard_gate_count(n);
            let real = p.ops.len() as f64;
            assert!(real <= bound && real > 0.6 * bound, "n={n}: real {real} vs cota {bound}");
        }
    }
}

/// Costo de buscar una clave de `bits` bits probando una por una.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroverCost {
    /// log2 de las pruebas clásicas esperadas: la mitad del espacio, `2^(bits−1)`.
    pub log2_classical: f64,
    /// log2 de las iteraciones de Grover: `(π/4)·2^(bits/2)`.
    pub log2_grover: f64,
    /// log10 de los años que llevaría cada una a `rate` operaciones por segundo.
    pub log10_years_classical: f64,
    pub log10_years_grover: f64,
}

/// Grover da una ventaja **cuadrática**, no exponencial: una clave de `bits`
/// bits pasa a costar como una de `bits/2`. Además sus iteraciones van una
/// detrás de la otra: repartir el trabajo entre `M` máquinas sólo lo acelera
/// `√M` veces (Zalka, 1999), mientras que la búsqueda clásica se acelera `M`.
///
/// Los años son un piso muy optimista: cuentan una iteración como UNA
/// operación, cuando cada una es un circuito completo del cifrado con
/// corrección de errores.
pub fn grover_cost(bits: f64, rate: f64) -> GroverCost {
    let log2_classical = bits - 1.0;
    let log2_grover = bits / 2.0 + (std::f64::consts::PI / 4.0).log2();
    let seconds_per_year: f64 = 365.25 * 24.0 * 3600.0;
    let years = |log2_ops: f64| log2_ops * 2f64.log10() - rate.log10() - seconds_per_year.log10();
    GroverCost { log2_classical, log2_grover, log10_years_classical: years(log2_classical), log10_years_grover: years(log2_grover) }
}
