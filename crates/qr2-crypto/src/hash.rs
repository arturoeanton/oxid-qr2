//! SHA-256 y las firmas que sólo necesitan un hash.
//!
//! ## Por qué importan
//! Shor rompe las firmas de hoy (RSA, ECDSA) porque se apoyan en problemas
//! con estructura periódica. Un hash no tiene esa estructura: lo mejor que
//! puede hacer una computadora cuántica es Grover, que sólo saca la raíz
//! cuadrada del esfuerzo. De ahí sale la familia de firmas post-cuánticas
//! más conservadora, SLH-DSA (SPHINCS+, FIPS 205): su seguridad depende
//! únicamente de que el hash sea bueno.
//!
//! * **Lamport (1979)**: por cada bit del mensaje, dos secretos; se publica
//!   el hash de cada uno y firmar es revelar uno de los dos. Sirve UNA vez.
//! * **Árbol de Merkle (1979)**: muchas claves de un solo uso bajo una única
//!   raíz pública. SPHINCS+ es, a grandes rasgos, un árbol de árboles de esto.

/// Los primeros 64 primos: de ellos salen las constantes de SHA-256.
fn first_primes() -> [u32; 64] {
    let mut out = [0u32; 64];
    let (mut count, mut n) = (0, 2u32);
    while count < 64 {
        if (2..n).take_while(|d| d * d <= n).all(|d| n % d != 0) {
            out[count] = n;
            count += 1;
        }
        n += 1;
    }
    out
}

/// Primeros 32 bits de la parte fraccionaria de `x`.
fn frac32(x: f64) -> u32 {
    (x.fract() * 4294967296.0) as u32
}

/// SHA-256 (FIPS 180-4). Las constantes no se copian de una tabla: son las
/// partes fraccionarias de raíces cuadradas y cúbicas de primos, tal como
/// las define el estándar ("nothing up my sleeve"), y los tests las validan
/// contra los vectores oficiales.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let primes = first_primes();
    let k: Vec<u32> = primes.iter().map(|&p| frac32((p as f64).cbrt())).collect();
    let mut h: Vec<u32> = primes[..8].iter().map(|&p| frac32((p as f64).sqrt())).collect();

    // Relleno: un bit 1, ceros, y el largo en bits en 64 bits big-endian.
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());

    for block in msg.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v: [u32; 8] = [h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]];
        for i in 0..64 {
            let [a, b, c, d, e, f, g, hh] = v;
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(k[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g];
        }
        for (x, y) in h.iter_mut().zip(v) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.is_ascii() {
        return None;
    }
    (0..text.len() / 2).map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()).collect()
}

/// Los primeros `bits` bits del hash del mensaje: lo que realmente se firma.
pub fn digest_bits(message: &str, bits: usize) -> Vec<u8> {
    let digest = sha256(message.as_bytes());
    (0..bits).map(|i| (digest[i / 8] >> (7 - i % 8)) & 1).collect()
}

// ─────────────────────────────── Lamport ───────────────────────────────

/// Clave de un solo uso: `secret[bit][i]` y su hash `public[bit][i]`.
#[derive(Clone, Debug, PartialEq)]
pub struct LamportKey {
    pub secret: [Vec<[u8; 16]>; 2],
    pub public: [Vec<[u8; 32]>; 2],
}

pub fn lamport_keygen(bits: usize, rand: &mut dyn FnMut() -> u64) -> LamportKey {
    let mut column = || -> Vec<[u8; 16]> {
        (0..bits)
            .map(|_| {
                let mut s = [0u8; 16];
                s[..8].copy_from_slice(&rand().to_be_bytes());
                s[8..].copy_from_slice(&rand().to_be_bytes());
                s
            })
            .collect()
    };
    let secret = [column(), column()];
    let hash = |c: &Vec<[u8; 16]>| c.iter().map(|s| sha256(s)).collect();
    let public = [hash(&secret[0]), hash(&secret[1])];
    LamportKey { secret, public }
}

/// Firmar es revelar, para cada bit del resumen, el secreto de esa fila.
pub fn lamport_sign(secret: &[Vec<[u8; 16]>; 2], message: &str) -> Vec<[u8; 16]> {
    let bits = digest_bits(message, secret[0].len());
    bits.iter().enumerate().map(|(i, &b)| secret[b as usize][i]).collect()
}

/// Verificar es hashear lo revelado y compararlo con la clave pública.
/// Devuelve el resultado posición por posición.
pub fn lamport_verify(public: &[Vec<[u8; 32]>; 2], message: &str, signature: &[[u8; 16]]) -> Vec<bool> {
    let bits = digest_bits(message, public[0].len());
    bits.iter().enumerate().map(|(i, &b)| signature.get(i).is_some_and(|s| sha256(s) == public[b as usize][i])).collect()
}

// ───────────────────────────── Merkle ─────────────────────────────

fn node(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut both = [0u8; 64];
    both[..32].copy_from_slice(left);
    both[32..].copy_from_slice(right);
    sha256(&both)
}

/// Todos los niveles del árbol, de las hojas (ya hasheadas) a la raíz.
/// La cantidad de hojas debe ser potencia de dos.
pub fn merkle_levels(leaves: &[[u8; 32]]) -> Vec<Vec<[u8; 32]>> {
    let mut levels = vec![leaves.to_vec()];
    while levels.last().is_some_and(|l| l.len() > 1) {
        let next = levels.last().map(|l| l.chunks(2).map(|pair| node(&pair[0], &pair[1])).collect()).unwrap_or_default();
        levels.push(next);
    }
    levels
}

/// Camino de autenticación de la hoja `index`: el hermano en cada nivel.
pub fn merkle_path(levels: &[Vec<[u8; 32]>], index: usize) -> Vec<[u8; 32]> {
    let mut i = index;
    levels[..levels.len().saturating_sub(1)]
        .iter()
        .map(|level| {
            let sibling = level[i ^ 1];
            i /= 2;
            sibling
        })
        .collect()
}

/// Recalcula la raíz desde una hoja y su camino.
pub fn merkle_root_from_path(leaf: [u8; 32], index: usize, path: &[[u8; 32]]) -> [u8; 32] {
    let mut i = index;
    path.iter().fold(leaf, |acc, sibling| {
        let out = if i % 2 == 0 { node(&acc, sibling) } else { node(sibling, &acc) };
        i /= 2;
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_coincide_con_los_vectores_oficiales() {
        assert_eq!(to_hex(&sha256(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(to_hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        // Dos bloques (mensaje de 56 bytes): ejercita el relleno.
        assert_eq!(
            to_hex(&sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn lamport_firma_verifica_y_no_sirve_para_otro_mensaje() {
        let mut seed = 42u64;
        let mut rand = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            seed
        };
        let key = lamport_keygen(32, &mut rand);
        let signature = lamport_sign(&key.secret, "pagar 10");
        assert!(lamport_verify(&key.public, "pagar 10", &signature).iter().all(|ok| *ok));
        assert!(lamport_verify(&key.public, "pagar 99", &signature).iter().any(|ok| !*ok));
    }

    #[test]
    fn merkle_el_camino_reconstruye_la_raiz() {
        let leaves: Vec<[u8; 32]> = (0..8u8).map(|i| sha256(&[i])).collect();
        let levels = merkle_levels(&leaves);
        let root = levels.last().unwrap()[0];
        assert_eq!(levels.len(), 4);
        for i in 0..8 {
            let path = merkle_path(&levels, i);
            assert_eq!(path.len(), 3);
            assert_eq!(merkle_root_from_path(leaves[i], i, &path), root);
            assert_ne!(merkle_root_from_path(leaves[i], i ^ 1, &path), root);
        }
    }
}
