//! La mitad **clásica** del algoritmo de Shor: de una medición a los factores.
//!
//! ## El problema
//! El circuito cuántico estima la fase de la unitaria `U|x> = |a·x mod N>`.
//! Sus autovalores son `e^{2πi·s/r}` donde `r` es el **período** (orden) de
//! `a` módulo `N`: el menor `r > 0` con `a^r ≡ 1 (mod N)`. Medir el registro
//! de fase de `m` bits da un entero `y` tal que
//!
//! ```text
//!        y / 2^m  ≈  s / r        (s al azar entre 0 y r−1)
//! ```
//!
//! No vemos `r`: vemos una fracción binaria *cercana* a un múltiplo de `1/r`.
//!
//! ## Fracciones continuas al rescate
//! Todo racional se escribe `a0 + 1/(a1 + 1/(a2 + …))`. Truncar esa torre da
//! los *convergentes* `p_k/q_k`: las mejores aproximaciones racionales con
//! denominador chico. Teorema (Legendre): si `|y/2^m − s/r| < 1/(2r²)`,
//! entonces `s/r` **es** uno de los convergentes de `y/2^m`. Con `m = 2·bits(N)`
//! la QFT garantiza esa cercanía con probabilidad alta, así que basta recorrer
//! los convergentes con denominador `< N` y probar cuál cumple `a^q ≡ 1`.
//!
//! (Si `s` y `r` comparten un factor el convergente trae `r/gcd(s, r)`: por
//! eso también se prueban múltiplos chicos del denominador.)
//!
//! ## Del período a los factores
//! Si `r` es par, `a^r − 1 = (a^{r/2} − 1)(a^{r/2} + 1) ≡ 0 (mod N)`. Salvo el
//! caso trivial `a^{r/2} ≡ −1`, ninguno de los dos factores es múltiplo de `N`
//! pero su producto sí: cada uno comparte un primo con `N`, y
//! `gcd(a^{r/2} ± 1, N)` los revela.

use qr2_lang::math::{gcd, pow_mod};

/// Cocientes parciales `[a0; a1, a2, …]` de `num/den` (algoritmo de Euclides).
pub fn continued_fraction(mut num: u64, mut den: u64) -> Vec<u64> {
    let mut out = Vec::new();
    while den != 0 {
        out.push(num / den);
        (num, den) = (den, num % den);
    }
    out
}

/// Convergentes `p_k/q_k` con `q_k <= max_den`, por la recurrencia
/// `p_k = a_k·p_{k−1} + p_{k−2}`, `q_k = a_k·q_{k−1} + q_{k−2}`.
pub fn convergents(quotients: &[u64], max_den: u64) -> Vec<(u64, u64)> {
    let (mut p0, mut q0, mut p1, mut q1) = (1u128, 0u128, quotients.first().copied().unwrap_or(0) as u128, 1u128);
    let mut out = vec![];
    if !quotients.is_empty() {
        out.push((p1 as u64, q1 as u64));
    }
    for &a in quotients.iter().skip(1) {
        let (p2, q2) = (a as u128 * p1 + p0, a as u128 * q1 + q0);
        if q2 > max_den as u128 {
            break;
        }
        out.push((p2 as u64, q2 as u64));
        (p0, q0, p1, q1) = (p1, q1, p2, q2);
    }
    out
}

/// Orden multiplicativo por fuerza bruta: lo que Shor evita. `O(r)` pasos, y
/// `r` puede ser del tamaño de `N` (exponencial en la cantidad de bits).
pub fn classical_order(a: u64, n: u64) -> Option<u64> {
    if gcd(a, n) != 1 {
        return None;
    }
    let (mut x, mut r) = (a % n, 1u64);
    while x != 1 {
        x = qr2_lang::math::mul_mod(x, a, n);
        r += 1;
    }
    Some(r)
}

/// Reduce un exponente `big` con `a^big ≡ 1` al orden exacto, quitando
/// factores primos mientras la congruencia se mantenga.
fn reduce_to_order(a: u64, mut big: u64, n: u64) -> u64 {
    let mut rest = big;
    let mut f = 2;
    while f * f <= rest {
        if rest % f == 0 {
            while rest % f == 0 {
                rest /= f;
            }
            while big % f == 0 && pow_mod(a, big / f, n) == 1 {
                big /= f;
            }
        }
        f += 1;
    }
    if rest > 1 && big % rest == 0 && pow_mod(a, big / rest, n) == 1 {
        big /= rest;
    }
    big
}

/// Traza completa del post-procesamiento de **una** medición (para mostrarla paso a paso).
#[derive(Clone, Debug, PartialEq)]
pub struct PeriodAttempt {
    pub y: u64,
    pub m_bits: u32,
    /// Cocientes parciales de `y / 2^m`.
    pub quotients: Vec<u64>,
    /// Convergentes `(s, r)` con `r < N`.
    pub convergents: Vec<(u64, u64)>,
    /// Convergente que funcionó y multiplicador aplicado a su denominador.
    pub hit: Option<((u64, u64), u64)>,
    /// Período hallado (`a^r ≡ 1 mod N`, ya reducido al orden exacto).
    pub period: Option<u64>,
}

///
/// Fuera de rango (`m_bits > 63`, que no entra en un `u64`, o `n < 2`) no hay
/// nada que calcular: devuelve un intento vacío en lugar de desbordar.
pub fn period_from_measurement(y: u64, m_bits: u32, a: u64, n: u64) -> PeriodAttempt {
    if m_bits > 63 || n < 2 {
        return PeriodAttempt { y, m_bits, quotients: Vec::new(), convergents: Vec::new(), hit: None, period: None };
    }
    let quotients = continued_fraction(y, 1u64 << m_bits);
    let convs = convergents(&quotients, n - 1);
    let mut attempt = PeriodAttempt { y, m_bits, quotients, convergents: convs.clone(), hit: None, period: None };
    if y == 0 {
        return attempt; // s = 0: la medición no aporta información
    }
    for &(s, r) in &convs {
        if r < 2 {
            continue;
        }
        for k in 1..=32u64 {
            let cand = k * r;
            if cand >= n {
                break;
            }
            if pow_mod(a, cand, n) == 1 {
                attempt.hit = Some(((s, r), k));
                attempt.period = Some(reduce_to_order(a, cand, n));
                return attempt;
            }
        }
    }
    attempt
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactorOutcome {
    /// `p·q = N`, con `root = a^{r/2} mod N`.
    Factors { p: u64, q: u64, root: u64 },
    /// `r` impar: no existe `a^{r/2}`; hay que elegir otra base `a`.
    OddPeriod,
    /// `a^{r/2} ≡ −1 (mod N)`: los gcd dan factores triviales; otra base.
    TrivialRoot,
}

pub fn factors_from_period(a: u64, r: u64, n: u64) -> FactorOutcome {
    if r % 2 == 1 {
        return FactorOutcome::OddPeriod;
    }
    let root = pow_mod(a, r / 2, n);
    if root == n - 1 || root == 1 {
        return FactorOutcome::TrivialRoot;
    }
    let p = gcd(root - 1, n);
    let q = gcd(root + 1, n);
    if p > 1 && p < n {
        FactorOutcome::Factors { p: p.min(n / p), q: p.max(n / p), root }
    } else if q > 1 && q < n {
        FactorOutcome::Factors { p: q.min(n / q), q: q.max(n / q), root }
    } else {
        FactorOutcome::TrivialRoot
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fracciones_continuas_de_libro() {
        // 415/93 = [4; 2, 6, 7]
        assert_eq!(continued_fraction(415, 93), vec![4, 2, 6, 7]);
        assert_eq!(convergents(&[4, 2, 6, 7], 1000), vec![(4, 1), (9, 2), (58, 13), (415, 93)]);
        // Ejemplo clásico de Shor: y = 85, 2^m = 512, N = 21 → 85/512 ≈ 1/6
        let q = continued_fraction(85, 512);
        assert!(convergents(&q, 20).contains(&(1, 6)));
    }

    #[test]
    fn periodo_desde_mediciones_ideales() {
        // N = 15, a = 7, r = 4, m = 8: los picos caen en 0, 64, 128, 192.
        assert_eq!(classical_order(7, 15), Some(4));
        assert_eq!(period_from_measurement(64, 8, 7, 15).period, Some(4));
        assert_eq!(period_from_measurement(192, 8, 7, 15).period, Some(4));
        // y = 128 → 1/2: el convergente da r/2, pero probar múltiplos lo rescata.
        let at = period_from_measurement(128, 8, 7, 15);
        assert_eq!(at.period, Some(4));
        assert_eq!(at.hit, Some(((1, 2), 2)));
        assert_eq!(period_from_measurement(0, 8, 7, 15).period, None);
    }

    #[test]
    fn periodo_con_picos_no_exactos() {
        // Cuando r no divide a 2^m el pico es el entero más cercano a s·2^m/r.
        for (n, a) in [(2537u64, 2u64), (51887, 3), (64777, 5), (143, 5)] {
            let r = classical_order(a, n).unwrap();
            let m = 2 * (64 - n.leading_zeros());
            let mut ok = 0;
            for s in 1..r.min(40) {
                let y = ((s as u128 * (1u128 << m) + r as u128 / 2) / r as u128) as u64;
                if period_from_measurement(y, m, a, n).period == Some(r) {
                    ok += 1;
                }
            }
            assert!(ok * 2 >= r.min(40) - 1, "N={n}: sólo {ok} picos recuperaron r={r}");
        }
    }

    #[test]
    fn factores_desde_periodo() {
        assert_eq!(factors_from_period(7, 4, 15), FactorOutcome::Factors { p: 3, q: 5, root: 4 });
        assert_eq!(factors_from_period(14, 2, 15), FactorOutcome::TrivialRoot); // 14 ≡ −1
        assert_eq!(factors_from_period(4, 3, 21), FactorOutcome::OddPeriod); // el orden de 4 mod 21 es 3
        let r = classical_order(2, 2537).unwrap();
        if let FactorOutcome::Factors { p, q, .. } = factors_from_period(2, r, 2537) {
            assert_eq!((p, q), (43, 59));
        }
    }

    #[test]
    fn entradas_fuera_de_rango_no_desbordan() {
        // 64 bits de fase no entran en un u64, y n = 0 no tiene `n - 1`.
        for (m_bits, n) in [(64, 15), (200, 15), (8, 0), (8, 1)] {
            let at = period_from_measurement(192, m_bits, 7, n);
            assert_eq!((at.period, at.convergents.len()), (None, 0), "m_bits = {m_bits}, n = {n}");
        }
        assert_eq!(period_from_measurement(192, 8, 7, 15).period, Some(4));
        // El máximo representable sigue funcionando.
        assert_eq!(period_from_measurement(3 << 61, 63, 7, 15).period, Some(4));
    }
}
