//! Caja de herramientas clásica invocable **por nombre** con argumentos JSON.
//!
//! El IDE no conoce ningún algoritmo: cuando el panel HTML de un programa
//! `.qr2` necesita aritmética clásica (el "antes" y el "después" de un circuito
//! cuántico) manda por el puente `call {fn: "nombre", args: [...]}` y el
//! servidor reenvía el pedido a [`call`] sin interpretarlo. Agregar una función
//! nueva es agregar una fila a [`CATALOG`] y un brazo al `match`: ni el
//! servidor ni el frontend cambian.
//!
//! Los enteros viajan como números JSON; JavaScript los representa exactos
//! hasta `2^53`, de sobra para los módulos de ≤ 30 bits que se simulan.

use crate::lattice::{self, Dice, Poly};
use crate::{hash, pqc, rsa, shor};
use qr2_lang::math::{gcd, mod_inv, pow_mod};
use serde_json::{json, Value};

/// `(nombre, firma, descripción)` de cada función disponible.
pub const CATALOG: &[(&str, &str, &str)] = &[
    ("catalog", "()", "esta lista"),
    ("gcd", "(a, b)", "máximo común divisor"),
    ("pow_mod", "(base, exp, mod)", "exponenciación modular"),
    ("mod_inv", "(a, mod)", "inverso modular, o null si no existe"),
    ("is_prime", "(n)", "test de primalidad determinista"),
    ("bit_length", "(n)", "cantidad de bits de n"),
    ("random_coprime", "(n)", "base al azar en [2, n-2] coprima con n"),
    ("multiplicative_order", "(a, n)", "orden de a módulo n por fuerza bruta (referencia clásica)"),
    ("continued_fraction", "(num, den)", "cocientes parciales de num/den"),
    ("convergents", "(num, den, max_den)", "convergentes [s, r] de num/den con r <= max_den"),
    ("period_from_phase", "(y, bits, a, n)", "período r de a mod n a partir de la fase medida y/2^bits"),
    ("factors_from_period", "(a, r, n)", "factores de n usando gcd(a^(r/2) ± 1, n), o el motivo del fallo"),
    ("rsa_keygen", "(bits)", "clave pública RSA de juguete {n, e}"),
    ("rsa_encrypt", "(n, e, texto)", "cifra byte a byte: lista de enteros"),
    ("rsa_private_key", "(p, q, e)", "reconstruye {d, lambda} desde los factores"),
    ("rsa_decrypt", "(n, d, cifrado)", "descifra una lista de enteros a texto"),
    ("shor_resources", "(bits)", "recursos estimados para factorizar un módulo de `bits` bits"),
    ("pqc_tables", "()", "estimaciones físicas publicadas y comparativa de KEMs"),
    ("lwe_keygen", "(n, m, q, ruido)", "instancia LWE de juguete {q, A, s, e, b} con b = A·s + e mod q (q primo)"),
    ("lwe_encrypt", "(A, b, q, bit)", "cifra un bit: {u, v, rows}"),
    ("lwe_decrypt", "(s, u, v, q)", "descifra: {bit, d} con d = v − u·s mod q"),
    ("lwe_attack", "(A, b, q)", "eliminación de Gauss: {s, fits, total}; sólo acierta si no hay ruido"),
    ("lattice_cvp", "(base, punto)", "vector más cercano en 2D: redondeo de Babai con esa base y el verdadero"),
    ("mlkem_toy_keygen", "(n)", "ML-KEM en miniatura (k = 2, q = 3329): {n, q, A, s, e, t}"),
    ("mlkem_toy_encaps", "(A, t, bits)", "encapsula n bits: {r, e1, e2, u, v}"),
    ("mlkem_toy_decaps", "(s, u, v)", "desencapsula: {bits, w, noise}"),
    ("sha256", "(texto)", "SHA-256 en hexadecimal"),
    ("lamport_keygen", "(bits)", "clave de un solo uso {secret: [[hex]; 2], public: [[hex]; 2]}"),
    ("lamport_sign", "(secret, texto)", "firma: {bits, signature}"),
    ("lamport_verify", "(public, texto, firma)", "verifica: {ok, checks, bits}"),
    ("merkle_tree", "(hojas)", "árbol de Merkle sobre textos: {levels, root}"),
    ("merkle_path", "(hojas, indice)", "camino de autenticación: {leaf, path, root, ok}"),
    ("grover_cost", "(bits, ops_por_segundo)", "búsqueda de una clave de `bits` bits: clásica vs. Grover"),
];

fn int(args: &[Value], i: usize, name: &str) -> Result<u64, String> {
    let v = args.get(i).ok_or_else(|| format!("falta el argumento {} (`{name}`)", i + 1))?;
    v.as_u64()
        .or_else(|| v.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0 && *f < 9.007e15).map(|f| f as u64))
        .ok_or_else(|| format!("el argumento `{name}` debe ser un entero no negativo (llegó {v})"))
}

/// Entero en `[lo, hi]`, con un mensaje de error que nombra el argumento.
fn int_in(args: &[Value], i: usize, name: &str, lo: u64, hi: u64) -> Result<u64, String> {
    let v = int(args, i, name)?;
    if (lo..=hi).contains(&v) {
        Ok(v)
    } else {
        Err(format!("`{name}` = {v} fuera de rango (debe estar entre {lo} y {hi})"))
    }
}

fn list<'a>(args: &'a [Value], i: usize, name: &str) -> Result<&'a Vec<Value>, String> {
    args.get(i).and_then(Value::as_array).ok_or_else(|| format!("el argumento `{name}` debe ser una lista"))
}

/// Lista de enteros (acepta negativos), acotada en largo.
fn ints(v: &Value, name: &str, max_len: usize) -> Result<Vec<i64>, String> {
    let items = v.as_array().filter(|a| a.len() <= max_len).ok_or_else(|| format!("`{name}` debe ser una lista de hasta {max_len} enteros"))?;
    items.iter().map(|x| x.as_i64().or_else(|| x.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64)).ok_or_else(|| format!("`{name}` debe contener enteros"))).collect()
}

fn uints(v: &Value, name: &str, max_len: usize, q: u64) -> Result<Vec<u64>, String> {
    Ok(ints(v, name, max_len)?.into_iter().map(|x| x.rem_euclid(q as i64) as u64).collect())
}

fn matrix(v: &Value, name: &str, q: u64) -> Result<Vec<Vec<u64>>, String> {
    let rows = v.as_array().filter(|a| !a.is_empty() && a.len() <= 64).ok_or_else(|| format!("`{name}` debe ser una matriz"))?;
    let out = rows.iter().map(|r| uints(r, name, 16, q)).collect::<Result<Vec<_>, _>>()?;
    if out.iter().any(|r| r.len() != out[0].len() || r.is_empty()) {
        return Err(format!("las filas de `{name}` deben tener el mismo largo"));
    }
    Ok(out)
}

/// Vector de polinomios del mini ML-KEM (coeficientes reducidos módulo q).
fn polys(v: &Value, name: &str, n: usize) -> Result<Vec<Poly>, String> {
    let items = v.as_array().filter(|a| a.len() == lattice::TOY_K).ok_or_else(|| format!("`{name}` debe tener {} polinomios", lattice::TOY_K))?;
    items.iter().map(|p| poly(p, name, n)).collect()
}

fn poly(v: &Value, name: &str, n: usize) -> Result<Poly, String> {
    let p: Poly = ints(v, name, 16)?.into_iter().map(|x| x.rem_euclid(lattice::KYBER_Q)).collect();
    if p.len() == n { Ok(p) } else { Err(format!("cada polinomio de `{name}` debe tener {n} coeficientes")) }
}

fn hex_list<const N: usize>(v: &Value, name: &str) -> Result<Vec<[u8; N]>, String> {
    let items = v.as_array().filter(|a| a.len() <= 64).ok_or_else(|| format!("`{name}` debe ser una lista de hasta 64 valores hexadecimales"))?;
    items
        .iter()
        .map(|x| x.as_str().and_then(hash::from_hex).and_then(|b| <[u8; N]>::try_from(b).ok()).ok_or_else(|| format!("`{name}` debe contener cadenas hexadecimales de {} dígitos", 2 * N)))
        .collect()
}

fn hex_pair<const N: usize>(v: &Value, name: &str) -> Result<[Vec<[u8; N]>; 2], String> {
    let pair = v.as_array().filter(|a| a.len() == 2).ok_or_else(|| format!("`{name}` debe tener dos columnas"))?;
    let (zero, one) = (hex_list(&pair[0], name)?, hex_list(&pair[1], name)?);
    if zero.len() != one.len() || zero.is_empty() {
        return Err(format!("las dos columnas de `{name}` deben tener el mismo largo"));
    }
    Ok([zero, one])
}

fn text<'a>(args: &'a [Value], i: usize, name: &str) -> Result<&'a str, String> {
    args.get(i).and_then(Value::as_str).filter(|t| t.len() <= 256).ok_or_else(|| format!("el argumento `{name}` debe ser un texto de hasta 256 bytes"))
}

/// Hojas de un árbol de Merkle: 2, 4, 8 o 16 textos.
fn leaves(args: &[Value]) -> Result<Vec<[u8; 32]>, String> {
    let items = list(args, 0, "hojas")?;
    if !matches!(items.len(), 2 | 4 | 8 | 16) {
        return Err("`hojas` debe tener 2, 4, 8 o 16 textos".into());
    }
    items.iter().map(|x| x.as_str().map(|t| hash::sha256(t.as_bytes())).ok_or_else(|| "cada hoja debe ser un texto".to_string())).collect()
}

fn hexes<const N: usize>(items: &[[u8; N]]) -> Vec<String> {
    items.iter().map(|b| hash::to_hex(b)).collect()
}

/// Tope de los módulos: mantiene exactos los productos de 64 bits y los enteros de JavaScript.
const MAX_MOD: u64 = 1 << 31;

/// Ejecuta la función `name`. `rand` es la fuente de azar del anfitrión.
pub fn call(name: &str, args: &[Value], rand: &mut dyn FnMut() -> u64) -> Result<Value, String> {
    Ok(match name {
        "catalog" => json!(CATALOG.iter().map(|(n, sig, doc)| json!({"fn": n, "args": sig, "doc": doc})).collect::<Vec<_>>()),
        "gcd" => json!(gcd(int(args, 0, "a")?, int(args, 1, "b")?)),
        "pow_mod" => json!(pow_mod(int(args, 0, "base")?, int(args, 1, "exp")?, int_in(args, 2, "mod", 1, MAX_MOD)?)),
        "mod_inv" => json!(mod_inv(int(args, 0, "a")?, int_in(args, 1, "mod", 1, MAX_MOD)?)),
        "is_prime" => json!(rsa::is_prime(int(args, 0, "n")?)),
        "bit_length" => json!(rsa::bit_length(int(args, 0, "n")?)),
        "random_coprime" => {
            let n = int_in(args, 0, "n", 5, MAX_MOD)?;
            loop {
                let a = 2 + rand() % (n - 3);
                if gcd(a, n) == 1 {
                    break json!(a);
                }
            }
        }
        "multiplicative_order" => {
            let (a, n) = (int(args, 0, "a")?, int_in(args, 1, "n", 2, 1 << 24)?);
            json!(shor::classical_order(a, n))
        }
        "continued_fraction" => json!(shor::continued_fraction(int(args, 0, "num")?, int_in(args, 1, "den", 1, u64::MAX)?)),
        "convergents" => {
            let q = shor::continued_fraction(int(args, 0, "num")?, int_in(args, 1, "den", 1, u64::MAX)?);
            json!(shor::convergents(&q, int(args, 2, "max_den")?))
        }
        "period_from_phase" => {
            let bits = int_in(args, 1, "bits", 1, 62)? as u32;
            let (y, a, n) = (int_in(args, 0, "y", 0, (1 << bits) - 1)?, int(args, 2, "a")?, int_in(args, 3, "n", 3, MAX_MOD)?);
            let at = shor::period_from_measurement(y, bits, a, n);
            json!({
                "y": at.y, "bits": at.m_bits, "quotients": at.quotients, "convergents": at.convergents,
                "hit": at.hit.map(|((s, r), k)| json!({"s": s, "r": r, "multiple": k})),
                "period": at.period,
            })
        }
        "factors_from_period" => {
            let (a, r, n) = (int(args, 0, "a")?, int_in(args, 1, "r", 1, MAX_MOD)?, int_in(args, 2, "n", 3, MAX_MOD)?);
            match shor::factors_from_period(a, r, n) {
                shor::FactorOutcome::Factors { p, q, root } => {
                    json!({"ok": true, "p": p, "q": q, "root": root, "gcd_minus": gcd(root - 1, n), "gcd_plus": gcd(root + 1, n)})
                }
                shor::FactorOutcome::OddPeriod => json!({"ok": false, "reason": "odd_period"}),
                shor::FactorOutcome::TrivialRoot => json!({"ok": false, "reason": "trivial_root", "root": pow_mod(a, r / 2, n)}),
            }
        }
        "rsa_keygen" => {
            let bits = int_in(args, 0, "bits", 6, 26)? as u32;
            // La clave privada se descarta a propósito: quien ataca sólo ve (n, e).
            let (public, _private) = rsa::generate_key(bits, rand);
            json!({"n": public.n, "e": public.e, "bits": bits})
        }
        "rsa_encrypt" => {
            let key = rsa::PublicKey { n: int_in(args, 0, "n", 2, MAX_MOD)?, e: int(args, 1, "e")? };
            let text = args.get(2).and_then(Value::as_str).ok_or("el argumento `texto` debe ser una cadena")?;
            if text.is_empty() || text.len() > 64 {
                return Err("el mensaje debe tener entre 1 y 64 bytes".into());
            }
            json!(rsa::encrypt_text(&key, text)?)
        }
        "rsa_private_key" => {
            let (p, q, e) = (int_in(args, 0, "p", 2, 1 << 16)?, int_in(args, 1, "q", 2, 1 << 16)?, int(args, 2, "e")?);
            let (_, key) = rsa::key_from_factors(p, q, e).ok_or_else(|| format!("no existe clave privada para p = {p}, q = {q}, e = {e}"))?;
            json!({"n": key.n, "d": key.d, "lambda": key.lambda, "p": key.p, "q": key.q})
        }
        "rsa_decrypt" => {
            let (n, d) = (int_in(args, 0, "n", 2, MAX_MOD)?, int(args, 1, "d")?);
            let list = args.get(2).and_then(Value::as_array).ok_or("el argumento `cifrado` debe ser una lista de enteros")?;
            let cipher = (0..list.len().min(256)).map(|i| int(list, i, "cifrado[i]")).collect::<Result<Vec<u64>, String>>()?;
            json!(rsa::decrypt_text(&rsa::PrivateKey { n, d, p: 0, q: 0, lambda: 0 }, &cipher))
        }
        "shor_resources" => {
            let e = pqc::shor_estimate(int_in(args, 0, "bits", 2, 1 << 20)?);
            json!({
                "bits": e.bits,
                "logical_qubits_gates": e.logical_qubits_beauregard,
                "simulator_qubits_oracle": e.simulator_qubits_hybrid,
                "gates": e.gates_beauregard,
                "best_known_toffoli": e.toffoli_gidney_ekera,
                "best_known_logical_qubits": e.logical_qubits_gidney_ekera,
            })
        }
        "pqc_tables" => json!({
            "physical": pqc::RSA2048_PHYSICAL_ESTIMATES.iter().map(|(who, q, t)| json!({"source": who, "qubits": q, "time": t})).collect::<Vec<_>>(),
            "kems": pqc::KEM_TABLE.iter().map(|k| json!({
                "name": k.name, "problem": k.problem, "pk": k.public_key_bytes, "ct": k.ciphertext_bytes,
                "security": k.classical_security_bits, "vulnerable": k.vulnerable_to_shor,
                "attack": k.quantum_attack, "cost": k.quantum_cost,
            })).collect::<Vec<_>>(),
        }),
        "lwe_keygen" => {
            let (n, m) = (int_in(args, 0, "n", 1, 8)? as usize, int_in(args, 1, "m", 1, 32)? as usize);
            let q = int_in(args, 2, "q", 5, 8191)?;
            if !rsa::is_prime(q) {
                return Err(format!("`q` = {q} debe ser primo"));
            }
            let noise = int_in(args, 3, "ruido", 0, q / 4)?;
            let k = lattice::lwe_keygen(n, m, q, noise, &mut Dice(rand));
            json!({"q": k.q, "A": k.a, "s": k.s, "e": k.e, "b": k.b})
        }
        "lwe_encrypt" => {
            let q = int_in(args, 2, "q", 5, 8191)?;
            let a = matrix(args.first().unwrap_or(&Value::Null), "A", q)?;
            let b = uints(args.get(1).unwrap_or(&Value::Null), "b", 64, q)?;
            if b.len() != a.len() {
                return Err("`A` y `b` deben tener la misma cantidad de filas".into());
            }
            let (u, v, rows) = lattice::lwe_encrypt(&a, &b, q, int_in(args, 3, "bit", 0, 1)?, &mut Dice(rand));
            json!({"u": u, "v": v, "rows": rows})
        }
        "lwe_decrypt" => {
            let q = int_in(args, 3, "q", 5, 8191)?;
            let s = uints(args.first().unwrap_or(&Value::Null), "s", 16, q)?;
            let u = uints(args.get(1).unwrap_or(&Value::Null), "u", 16, q)?;
            if s.len() != u.len() {
                return Err("`s` y `u` deben tener el mismo largo".into());
            }
            let (bit, d) = lattice::lwe_decrypt(&s, &u, int(args, 2, "v")? % q, q);
            json!({"bit": bit, "d": d})
        }
        "lwe_attack" => {
            let q = int_in(args, 2, "q", 5, 8191)?;
            if !rsa::is_prime(q) {
                return Err(format!("`q` = {q} debe ser primo"));
            }
            let a = matrix(args.first().unwrap_or(&Value::Null), "A", q)?;
            let b = uints(args.get(1).unwrap_or(&Value::Null), "b", 64, q)?;
            if b.len() != a.len() {
                return Err("`A` y `b` deben tener la misma cantidad de filas".into());
            }
            match lattice::lwe_gauss_attack(&a, &b, q) {
                Some((s, fits)) => json!({"ok": true, "s": s, "fits": fits, "total": a.len()}),
                None => json!({"ok": false, "reason": "las ecuaciones no alcanzan para despejar"}),
            }
        }
        "lattice_cvp" => {
            let floats = |v: Option<&Value>, len: usize, name: &str| -> Result<Vec<f64>, String> {
                let out: Vec<f64> = v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).filter(|x| x.abs() <= 1e4).collect()).unwrap_or_default();
                if out.len() == len { Ok(out) } else { Err(format!("`{name}` debe tener {len} números")) }
            };
            let rows = list(args, 0, "base")?;
            let (r0, r1) = (floats(rows.first(), 2, "base[0]")?, floats(rows.get(1), 2, "base[1]")?);
            let p = floats(args.get(1), 2, "punto")?;
            let basis = [[r0[0], r0[1]], [r1[0], r1[1]]];
            let (coef, point) = lattice::babai_round(basis, [p[0], p[1]]).ok_or("la base no puede tener sus dos vectores alineados")?;
            let closest = lattice::closest_point(basis, [p[0], p[1]], 40).unwrap_or(point);
            json!({"coef": coef, "babai": point, "closest": closest, "hit": (point[0] - closest[0]).abs() < 1e-6 && (point[1] - closest[1]).abs() < 1e-6})
        }
        "mlkem_toy_keygen" => {
            let n = int_in(args, 0, "n", 4, 16)? as usize;
            let k = lattice::toy_keygen(n, &mut Dice(rand));
            json!({"n": n, "q": lattice::KYBER_Q, "k": lattice::TOY_K, "eta": lattice::TOY_ETA, "A": k.a, "s": k.s, "e": k.e, "t": k.t})
        }
        "mlkem_toy_encaps" => {
            let bits = ints(args.get(2).unwrap_or(&Value::Null), "bits", 16)?;
            let n = bits.len();
            if !(4..=16).contains(&n) {
                return Err("`bits` debe tener entre 4 y 16 bits".into());
            }
            let rows = list(args, 0, "A")?;
            if rows.len() != lattice::TOY_K {
                return Err(format!("`A` debe tener {} filas", lattice::TOY_K));
            }
            let a = rows.iter().map(|r| polys(r, "A", n)).collect::<Result<Vec<_>, _>>()?;
            let t = polys(args.get(1).unwrap_or(&Value::Null), "t", n)?;
            let message: Vec<u8> = bits.iter().map(|b| (*b & 1) as u8).collect();
            let c = lattice::toy_encaps(&a, &t, &message, &mut Dice(rand));
            json!({"r": c.r, "e1": c.e1, "e2": c.e2, "u": c.u, "v": c.v})
        }
        "mlkem_toy_decaps" => {
            let v = ints(args.get(2).unwrap_or(&Value::Null), "v", 16)?;
            let n = v.len();
            let (s, u) = (polys(args.first().unwrap_or(&Value::Null), "s", n)?, polys(args.get(1).unwrap_or(&Value::Null), "u", n)?);
            let v: Poly = v.into_iter().map(|x| x.rem_euclid(lattice::KYBER_Q)).collect();
            let (bits, w, noise) = lattice::toy_decaps(&s, &u, &v);
            json!({"bits": bits, "w": w, "noise": noise, "threshold": lattice::KYBER_Q / 4})
        }
        "sha256" => json!(hash::to_hex(&hash::sha256(text(args, 0, "texto")?.as_bytes()))),
        "lamport_keygen" => {
            let key = hash::lamport_keygen(int_in(args, 0, "bits", 4, 64)? as usize, rand);
            json!({"secret": [hexes(&key.secret[0]), hexes(&key.secret[1])], "public": [hexes(&key.public[0]), hexes(&key.public[1])]})
        }
        "lamport_sign" => {
            let secret = hex_pair::<16>(args.first().unwrap_or(&Value::Null), "secret")?;
            let message = text(args, 1, "texto")?;
            json!({"bits": hash::digest_bits(message, secret[0].len()), "signature": hexes(&hash::lamport_sign(&secret, message))})
        }
        "lamport_verify" => {
            let public = hex_pair::<32>(args.first().unwrap_or(&Value::Null), "public")?;
            let message = text(args, 1, "texto")?;
            let signature = hex_list::<16>(args.get(2).unwrap_or(&Value::Null), "firma")?;
            let checks = hash::lamport_verify(&public, message, &signature);
            json!({"ok": checks.iter().all(|c| *c), "checks": checks, "bits": hash::digest_bits(message, public[0].len())})
        }
        "merkle_tree" => {
            let levels = hash::merkle_levels(&leaves(args)?);
            json!({"levels": levels.iter().map(|l| hexes(l)).collect::<Vec<_>>(), "root": levels.last().map(|l| hash::to_hex(&l[0]))})
        }
        "merkle_path" => {
            let hashed = leaves(args)?;
            let index = int_in(args, 1, "indice", 0, hashed.len() as u64 - 1)? as usize;
            let levels = hash::merkle_levels(&hashed);
            let path = hash::merkle_path(&levels, index);
            let root = levels.last().map(|l| l[0]).unwrap_or_default();
            json!({"leaf": hash::to_hex(&hashed[index]), "path": hexes(&path), "root": hash::to_hex(&root), "ok": hash::merkle_root_from_path(hashed[index], index, &path) == root})
        }
        "grover_cost" => {
            let bits = int_in(args, 0, "bits", 1, 4096)? as f64;
            let rate = args.get(1).and_then(Value::as_f64).filter(|r| *r > 0.0).unwrap_or(1e6);
            let g = pqc::grover_cost(bits, rate);
            json!({"bits": bits, "log2_classical": g.log2_classical, "log2_grover": g.log2_grover, "log10_years_classical": g.log10_years_classical, "log10_years_grover": g.log10_years_grover, "effective_bits": bits / 2.0})
        }
        other => return Err(format!("función desconocida `{other}` (pedí `catalog` para ver las disponibles)")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(name: &str, args: Value) -> Result<Value, String> {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        call(name, args.as_array().unwrap(), &mut || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        })
    }

    #[test]
    fn el_catalogo_y_el_despacho_coinciden() {
        for (name, _, _) in CATALOG {
            // Sin argumentos cada función responde o se queja del argumento, nunca "desconocida".
            if let Err(e) = run(name, json!([])) {
                assert!(!e.contains("desconocida"), "`{name}` está en el catálogo pero no en el despacho");
            }
        }
        assert!(run("no_existe", json!([])).unwrap_err().contains("desconocida"));
    }

    #[test]
    fn ataque_completo_por_nombre() {
        // Todo el post-procesamiento de Shor sobre N = 15, a = 7, y = 192/256 = 3/4.
        let at = run("period_from_phase", json!([192, 8, 7, 15])).unwrap();
        assert_eq!((at["period"].clone(), at["quotients"].clone()), (json!(4), json!([0, 1, 3])));
        let f = run("factors_from_period", json!([7, 4, 15])).unwrap();
        assert_eq!((f["p"].as_u64(), f["q"].as_u64()), (Some(3), Some(5)));
        assert_eq!(run("factors_from_period", json!([4, 2, 15])).unwrap()["ok"], json!(true));
        assert_eq!(run("factors_from_period", json!([14, 2, 15])).unwrap()["reason"], json!("trivial_root"));
        assert_eq!(run("factors_from_period", json!([2, 3, 7])).unwrap()["reason"], json!("odd_period"));

        let key = run("rsa_keygen", json!([16])).unwrap();
        let (n, e) = (key["n"].as_u64().unwrap(), key["e"].as_u64().unwrap());
        assert_eq!(run("bit_length", json!([n])).unwrap(), json!(16));
        let cipher = run("rsa_encrypt", json!([n, e, "QR2"])).unwrap();
        let p = (2..n).find(|p| n % p == 0).unwrap();
        let private = run("rsa_private_key", json!([p, n / p, e])).unwrap();
        assert_eq!(run("rsa_decrypt", json!([n, private["d"], cipher])).unwrap(), json!("QR2"));
        let a = run("random_coprime", json!([n])).unwrap().as_u64().unwrap();
        assert_eq!(run("gcd", json!([a, n])).unwrap(), json!(1));
    }

    #[test]
    fn post_cuantica_por_nombre() {
        // LWE: cifrar y descifrar; el ataque lineal sólo gana sin ruido.
        let key = run("lwe_keygen", json!([4, 12, 257, 2])).unwrap();
        let ct = run("lwe_encrypt", json!([key["A"], key["b"], 257, 1])).unwrap();
        assert_eq!(run("lwe_decrypt", json!([key["s"], ct["u"], ct["v"], 257])).unwrap()["bit"], json!(1));
        assert!(run("lwe_attack", json!([key["A"], key["b"], 257])).unwrap()["fits"].as_u64().unwrap() < 12);
        let clean = run("lwe_keygen", json!([4, 12, 257, 0])).unwrap();
        assert_eq!(run("lwe_attack", json!([clean["A"], clean["b"], 257])).unwrap()["s"], clean["s"]);
        assert!(run("lwe_keygen", json!([4, 12, 256, 2])).unwrap_err().contains("primo"));

        let cvp = run("lattice_cvp", json!([[[4, 1], [-1, 4]], [5.4, 6.3]])).unwrap();
        assert_eq!(cvp["hit"], json!(true));

        // Mini ML-KEM: lo que entra es lo que sale.
        let kem = run("mlkem_toy_keygen", json!([8])).unwrap();
        let bits = json!([1, 0, 1, 1, 0, 0, 1, 0]);
        let c = run("mlkem_toy_encaps", json!([kem["A"], kem["t"], bits])).unwrap();
        assert_eq!(run("mlkem_toy_decaps", json!([kem["s"], c["u"], c["v"]])).unwrap()["bits"], bits);

        // Firmas con hash.
        assert_eq!(run("sha256", json!(["abc"])).unwrap(), json!("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
        let lk = run("lamport_keygen", json!([16])).unwrap();
        let sig = run("lamport_sign", json!([lk["secret"], "hola"])).unwrap();
        assert_eq!(run("lamport_verify", json!([lk["public"], "hola", sig["signature"]])).unwrap()["ok"], json!(true));
        assert_eq!(run("lamport_verify", json!([lk["public"], "chau", sig["signature"]])).unwrap()["ok"], json!(false));
        let names = json!(["k0", "k1", "k2", "k3", "k4", "k5", "k6", "k7"]);
        let tree = run("merkle_tree", json!([names])).unwrap();
        let path = run("merkle_path", json!([names, 5])).unwrap();
        assert_eq!((path["ok"].clone(), path["root"].clone(), path["path"].as_array().unwrap().len()), (json!(true), tree["root"].clone(), 3));

        // Grover: la mitad de los bits.
        let g = run("grover_cost", json!([128, 1e6])).unwrap();
        assert!((g["log2_grover"].as_f64().unwrap() - (64.0 + (std::f64::consts::PI / 4.0).log2())).abs() < 1e-9);
        assert_eq!(g["log2_classical"], json!(127.0));
    }

    #[test]
    fn argumentos_invalidos_dan_mensajes_claros() {
        assert!(run("gcd", json!([4])).unwrap_err().contains("`b`"));
        assert!(run("gcd", json!([4, -2])).unwrap_err().contains("entero"));
        assert!(run("gcd", json!([4, "seis"])).unwrap_err().contains("entero"));
        assert!(run("rsa_keygen", json!([64])).unwrap_err().contains("fuera de rango"));
        assert!(run("pow_mod", json!([2, 10, 0])).unwrap_err().contains("fuera de rango"));
        assert_eq!(run("pow_mod", json!([2.0, 10, 1000])).unwrap(), json!(24));
        assert_eq!(run("mod_inv", json!([2, 4])).unwrap(), Value::Null);
    }
}
