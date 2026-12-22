//! Conceptual comparison of RSA vs. post-quantum cryptography (ML-KEM).
//!
//! ## Why Shor breaks RSA and does not break lattices
//! Shor is, at heart, an algorithm for the **abelian hidden subgroup
//! problem**: `f(x) = a^x mod N` is periodic (`f(x + r) = f(x)`) and the QFT
//! over the cyclic group `Z_{2^m}` turns that periodicity into interference
//! peaks. Factoring (RSA), discrete logarithms (DH, DSA) and elliptic curves
//! (ECDH, ECDSA) share that abelian periodic structure.
//!
//! **ML-KEM** (Kyber, FIPS 203) rests on *Module-LWE*: given `A` and
//! `b = A·s + e (mod q)` with a small error `e`, find `s`. The noise `e`
//! destroys any exact periodicity: there is no periodic function for the QFT
//! to "listen" to. The best known quantum attack is Grover on top of lattice
//! reduction, which gives only a polynomial improvement and is offset with
//! slightly larger parameters.

use qr2_lang::lower::beauregard_gate_count;

/// Resources to run Shor on a `bits`-bit RSA modulus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShorEstimate {
    pub bits: u64,
    /// Logical qubits of this simulator's 100% gate-based circuit
    /// (Beauregard with semiclassical QFT): `2n + 3`.
    pub logical_qubits_beauregard: u64,
    /// Qubits used by the hybrid backend (oracle + recycled control): `n + 1`.
    /// This is not a physical circuit: it is for simulating, not for attacking.
    pub simulator_qubits_hybrid: u64,
    /// Elementary gates of our unoptimized lowering: `2n` controlled modular
    /// multiplications, each `O(n³)` ⇒ `O(n⁴)` in total.
    pub gates_beauregard: f64,
    /// Toffoli gates of the best published circuit (Gidney–Ekerå 2019):
    /// `0.3·n³ + 0.0005·n³·log2(n)`.
    pub toffoli_gidney_ekera: f64,
    /// Logical qubits of Gidney–Ekerå: `3n + 0.002·n·log2(n)`.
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

/// Published estimates of **physical** qubits (noisy, surface code) to
/// factor RSA-2048.
pub const RSA2048_PHYSICAL_ESTIMATES: &[(&str, &str, &str)] = &[
    ("Gidney & Ekerå (2019)", "≈ 20 million physical qubits", "≈ 8 hours"),
    ("Gidney (2025)", "< 1 million physical qubits", "< 1 week"),
];

/// Parameters of a key encapsulation scheme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KemParams {
    pub name: &'static str,
    pub problem: &'static str,
    pub public_key_bytes: u32,
    pub ciphertext_bytes: u32,
    /// Approximate bits of classical security.
    pub classical_security_bits: u32,
    /// Would it fall to a large, fault-tolerant quantum computer?
    /// (This is not its current status: today none of these schemes is broken.)
    pub vulnerable_to_shor: bool,
    /// How it would be attacked with a quantum computer.
    pub quantum_attack: &'static str,
    /// What machine would be needed according to the published estimates.
    pub quantum_cost: &'static str,
}

pub const KEM_TABLE: &[KemParams] = &[
    KemParams {
        name: "RSA-2048",
        problem: "Integer factoring",
        public_key_bytes: 256,
        ciphertext_bytes: 256,
        classical_security_bits: 112,
        vulnerable_to_shor: true,
        quantum_attack: "Shor: find the period of a^x mod N with the QFT and get the factors with a gcd",
        quantum_cost: "≈ 6,200 logical qubits and ≈ 2.7·10⁹ Toffolis (Gidney–Ekerå 2019, formulas in the abstract); with error correction, from < 1 million physical qubits for less than a week (Gidney 2025) to ≈ 20 million for ≈ 8 hours (2019)",
    },
    KemParams {
        name: "ECDH P-256",
        problem: "Elliptic-curve discrete logarithm",
        public_key_bytes: 65,
        ciphertext_bytes: 65,
        classical_security_bits: 128,
        vulnerable_to_shor: true,
        quantum_attack: "Shor for discrete logarithms: find the period of a function on the points of the curve",
        quantum_cost: "≈ 2,330 logical qubits and ≈ 1.3·10¹¹ Toffolis (bounds of Roetteler et al. 2017 with n = 256: 9n + 2⌈log₂ n⌉ + 10 qubits, 448·n³·log₂ n + 4090·n³ Toffolis); in physical qubits, of the order of millions. It falls BEFORE RSA-2048: its key is shorter",
    },
    KemParams {
        name: "ML-KEM-512",
        problem: "Module-LWE (lattices), k = 2",
        public_key_bytes: 800,
        ciphertext_bytes: 768,
        classical_security_bits: 128,
        vulnerable_to_shor: false,
        quantum_attack: "No efficient one is known: lattices have no period for the QFT to find. Grover only speeds up brute-force search (square root)",
        quantum_cost: "No known number of qubits is enough; that is why it is the post-quantum standard (FIPS 203)",
    },
    KemParams {
        name: "ML-KEM-768",
        problem: "Module-LWE (lattices), k = 3",
        public_key_bytes: 1184,
        ciphertext_bytes: 1088,
        classical_security_bits: 192,
        vulnerable_to_shor: false,
        quantum_attack: "No efficient one is known: lattices have no period for the QFT to find. Grover only speeds up brute-force search (square root)",
        quantum_cost: "No known number of qubits is enough; that is why it is the post-quantum standard (FIPS 203)",
    },
    KemParams {
        name: "ML-KEM-1024",
        problem: "Module-LWE (lattices), k = 4",
        public_key_bytes: 1568,
        ciphertext_bytes: 1568,
        classical_security_bits: 256,
        vulnerable_to_shor: false,
        quantum_attack: "No efficient one is known: lattices have no period for the QFT to find. Grover only speeds up brute-force search (square root)",
        quantum_cost: "No known number of qubits is enough; that is why it is the post-quantum standard (FIPS 203)",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rsa_2048_extrapolation() {
        let e = shor_estimate(2048);
        assert_eq!(e.logical_qubits_beauregard, 4099);
        assert_eq!(e.simulator_qubits_hybrid, 2049);
        // Gidney–Ekerå: ~2.6·10⁹ Toffolis and ~6200 logical qubits.
        assert!((2.5e9..2.8e9).contains(&e.toffoli_gidney_ekera));
        assert!((6100.0..6300.0).contains(&e.logical_qubits_gidney_ekera));
        // Our naive circuit is O(n⁴): several orders of magnitude worse.
        assert!(e.gates_beauregard > 1e13);
    }

    #[test]
    fn the_analytic_count_bounds_the_actual_lowering() {
        use qr2_lang::{compile, CompileOptions, Fusion};
        for (n, modulus, a) in [(4u64, 15u64, 7u64), (6, 35, 3), (8, 143, 5)] {
            let src = format!("qreg c[1]; qreg w[{n}]; ctrl(c[0]) mod_mul({a}, {modulus}) w;");
            let p = compile(&src, &CompileOptions { fusion: Fusion::Off, ..CompileOptions::exact() }).unwrap();
            let bound = beauregard_gate_count(n);
            let real = p.ops.len() as f64;
            assert!(real <= bound && real > 0.6 * bound, "n={n}: actual {real} vs bound {bound}");
        }
    }
}

/// Cost of searching for a `bits`-bit key by trying them one by one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroverCost {
    /// log2 of the expected classical trials: half the space, `2^(bits−1)`.
    pub log2_classical: f64,
    /// log2 of the Grover iterations: `(π/4)·2^(bits/2)`.
    pub log2_grover: f64,
    /// log10 of the years each one would take at `rate` operations per second.
    pub log10_years_classical: f64,
    pub log10_years_grover: f64,
}

/// Grover gives a **quadratic** advantage, not an exponential one: a
/// `bits`-bit key ends up costing as much as a `bits/2`-bit one. Moreover, its
/// iterations run one after another: splitting the work among `M` machines
/// only speeds it up by `√M` (Zalka, 1999), whereas classical search speeds up
/// by `M`.
///
/// The years are a very optimistic lower bound: they count one iteration as
/// ONE operation, when each is a full circuit of the cipher with error
/// correction.
pub fn grover_cost(bits: f64, rate: f64) -> GroverCost {
    let log2_classical = bits - 1.0;
    let log2_grover = bits / 2.0 + (std::f64::consts::PI / 4.0).log2();
    let seconds_per_year: f64 = 365.25 * 24.0 * 3600.0;
    let years = |log2_ops: f64| log2_ops * 2f64.log10() - rate.log10() - seconds_per_year.log10();
    GroverCost { log2_classical, log2_grover, log10_years_classical: years(log2_classical), log10_years_grover: years(log2_grover) }
}
