//! "Textbook" RSA with small keys (8 to 32 bits): real, but breakable.
//!
//! ```text
//!   Public key   (N, e)   with N = p·q
//!   Private key  d ≡ e⁻¹ (mod λ(N)),   λ(N) = lcm(p−1, q−1)
//!   Encrypt  C = M^e mod N
//!   Decrypt  M = C^d mod N
//! ```
//!
//! All the security rests on nobody being able to find `p` and `q` knowing
//! only `N`: with them, `λ(N)` and `d` follow from an extended Euclid. Shor
//! factors `N` in polynomial time ⇒ RSA falls entirely.
//!
//! Text is encrypted byte by byte (no padding): it is for teaching, not secure.

use qr2_lang::math::{gcd, mod_inv, mul_mod, pow_mod};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublicKey {
    pub n: u64,
    pub e: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrivateKey {
    pub n: u64,
    pub d: u64,
    pub p: u64,
    pub q: u64,
    /// Carmichael function `λ(N) = lcm(p−1, q−1)`.
    pub lambda: u64,
}

/// Deterministic Miller–Rabin for `u64` (the given bases are enough for the whole range).
pub fn is_prime(n: u64) -> bool {
    if n < 2 {
        return false;
    }
    for p in [2u64, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37] {
        if n % p == 0 {
            return n == p;
        }
    }
    let (mut d, mut s) = (n - 1, 0);
    while d % 2 == 0 {
        d /= 2;
        s += 1;
    }
    'witness: for a in [2u64, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37] {
        let mut x = pow_mod(a, d, n);
        if x == 1 || x == n - 1 {
            continue;
        }
        for _ in 0..s - 1 {
            x = mul_mod(x, x, n);
            if x == n - 1 {
                continue 'witness;
            }
        }
        return false;
    }
    true
}

pub fn bit_length(n: u64) -> u32 {
    64 - n.leading_zeros()
}

/// Rebuilds the key pair from the factors: exactly what an attacker does once
/// Shor hands over `p` and `q`.
pub fn key_from_factors(p: u64, q: u64, e: u64) -> Option<(PublicKey, PrivateKey)> {
    if p < 2 || q < 2 || p == q {
        return None;
    }
    let n = p.checked_mul(q)?;
    let lambda = (p - 1) / gcd(p - 1, q - 1) * (q - 1);
    let d = mod_inv(e, lambda)?;
    Some((PublicKey { n, e }, PrivateKey { n, d, p, q, lambda }))
}

/// Chooses a valid public exponent: the classic Fermat ones if they work, or
/// the smallest odd number coprime with `λ(N)`.
pub fn choose_exponent(lambda: u64) -> Option<u64> {
    [65537u64, 257, 17, 5, 3]
        .into_iter()
        .find(|&e| e < lambda && gcd(e, lambda) == 1)
        .or_else(|| (3..lambda).step_by(2).find(|&e| gcd(e, lambda) == 1))
}

/// Generates an RSA key whose modulus has exactly `bits` bits (6 to 32).
/// `rand` is any source of uniform `u64`s.
pub fn generate_key(bits: u32, rand: &mut dyn FnMut() -> u64) -> (PublicKey, PrivateKey) {
    assert!((6..=32).contains(&bits), "supported key size: 6 to 32 bits");
    let half = bits.div_ceil(2);
    // Primes of ~bits/2 bits each (±1 bit is allowed for variety).
    let (lo, hi) = (1u64 << (half - 1).max(2).saturating_sub(1), 1u64 << (half + 1));
    fn random_prime(lo: u64, hi: u64, rand: &mut dyn FnMut() -> u64) -> u64 {
        loop {
            let c = (lo + rand() % (hi - lo)) | 1;
            if c >= 3 && is_prime(c) {
                return c;
            }
        }
    }
    loop {
        let (p, q) = (random_prime(lo, hi, rand), random_prime(lo, hi, rand));
        if p == q || bit_length(p * q) != bits {
            continue;
        }
        let lambda = (p - 1) / gcd(p - 1, q - 1) * (q - 1);
        let Some(e) = choose_exponent(lambda) else { continue };
        if let Some(pair) = key_from_factors(p.min(q), p.max(q), e) {
            return pair;
        }
    }
}

/// Encrypts each byte of the text separately: `C_i = M_i^e mod N`.
pub fn encrypt_text(key: &PublicKey, text: &str) -> Result<Vec<u64>, String> {
    text.bytes()
        .map(|m| {
            if m as u64 >= key.n {
                Err(format!("byte {m} does not fit in N = {}: use only ASCII or a larger key", key.n))
            } else {
                Ok(pow_mod(m as u64, key.e, key.n))
            }
        })
        .collect()
}

/// Decrypts: `M_i = C_i^d mod N`.
pub fn decrypt_text(key: &PrivateKey, cipher: &[u64]) -> String {
    let bytes: Vec<u8> = cipher.iter().map(|&c| pow_mod(c, key.d, key.n) as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primality() {
        let primes: Vec<u64> = (0..60).filter(|&n| is_prime(n)).collect();
        assert_eq!(primes, vec![2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59]);
        assert!(is_prime(4_294_967_291) && !is_prime(4_294_967_295) && !is_prime(51887));
    }

    #[test]
    fn round_trip() {
        let (pk, sk) = key_from_factors(43, 59, 17).unwrap();
        assert_eq!(pk.n, 2537);
        let c = encrypt_text(&pk, "QR2").unwrap();
        assert_ne!(c, vec![b'Q' as u64, b'R' as u64, b'2' as u64]);
        assert_eq!(decrypt_text(&sk, &c), "QR2");
    }

    #[test]
    fn key_generation() {
        let mut state = 12345u64;
        let mut rand = move || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            state >> 16
        };
        for bits in [8, 10, 12, 16, 20, 24] {
            for _ in 0..20 {
                let (pk, sk) = generate_key(bits, &mut rand);
                assert_eq!(bit_length(pk.n), bits);
                assert!(is_prime(sk.p) && is_prime(sk.q) && sk.p != sk.q && sk.p * sk.q == pk.n);
                assert_eq!(mul_mod(pk.e, sk.d, sk.lambda), 1);
                assert_eq!(decrypt_text(&sk, &encrypt_text(&pk, "HELLO").unwrap()), "HELLO");
            }
        }
    }
}
