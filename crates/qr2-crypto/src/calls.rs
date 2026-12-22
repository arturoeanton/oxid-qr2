//! Classical toolbox callable **by name** with JSON arguments.
//!
//! The IDE knows no algorithm: when the HTML panel of a `.qr2` program needs
//! classical arithmetic (the "before" and "after" of a quantum circuit) it
//! sends `call {fn: "name", args: [...]}` over the bridge and the server
//! forwards the request to [`call`] without interpreting it. Adding a new
//! function means adding a row to [`CATALOG`] and an arm to the `match`:
//! neither the server nor the frontend changes.
//!
//! Integers travel as JSON numbers; JavaScript represents them exactly up to
//! `2^53`, more than enough for the ≤ 30-bit moduli that are simulated.

use crate::lattice::{self, Dice, Poly};
use crate::{hash, pqc, rsa, shor};
use qr2_lang::math::{gcd, mod_inv, pow_mod};
use serde_json::{json, Value};

/// `(name, signature, description)` of each available function.
pub const CATALOG: &[(&str, &str, &str)] = &[
    ("catalog", "()", "this list"),
    ("gcd", "(a, b)", "greatest common divisor"),
    ("pow_mod", "(base, exp, mod)", "modular exponentiation"),
    ("mod_inv", "(a, mod)", "modular inverse, or null if it does not exist"),
    ("is_prime", "(n)", "deterministic primality test"),
    ("bit_length", "(n)", "number of bits of n"),
    ("random_coprime", "(n)", "random base in [2, n-2] coprime with n"),
    ("multiplicative_order", "(a, n)", "order of a modulo n by brute force (classical reference)"),
    ("continued_fraction", "(num, den)", "partial quotients of num/den"),
    ("convergents", "(num, den, max_den)", "convergents [s, r] of num/den with r <= max_den"),
    ("period_from_phase", "(y, bits, a, n)", "period r of a mod n from the measured phase y/2^bits"),
    ("factors_from_period", "(a, r, n)", "factors of n using gcd(a^(r/2) ± 1, n), or the reason for the failure"),
    ("rsa_keygen", "(bits)", "toy RSA public key {n, e}, 6 to 26 bits"),
    ("rsa_encrypt", "(n, e, text)", "encrypts byte by byte: list of integers"),
    ("rsa_private_key", "(p, q, e)", "rebuilds {d, lambda} from the factors"),
    ("rsa_decrypt", "(n, d, ciphertext)", "decrypts a list of integers to text"),
    ("shor_resources", "(bits)", "estimated resources to factor a `bits`-bit modulus"),
    ("pqc_tables", "()", "published physical estimates and KEM comparison"),
    ("lwe_keygen", "(n, m, q, noise)", "toy LWE instance {q, A, s, e, b} with b = A·s + e mod q (q prime)"),
    ("lwe_encrypt", "(A, b, q, bit)", "encrypts one bit: {u, v, rows}"),
    ("lwe_decrypt", "(s, u, v, q)", "decrypts: {bit, d} with d = v − u·s mod q"),
    ("lwe_attack", "(A, b, q)", "Gaussian elimination: {s, fits, total}; only succeeds if there is no noise"),
    ("lattice_cvp", "(basis, point)", "closest vector in 2D: Babai rounding with that basis, and the true one"),
    ("mlkem_toy_keygen", "(n)", "miniature ML-KEM (k = 2, q = 3329): {n, q, A, s, e, t}"),
    ("mlkem_toy_encaps", "(A, t, bits)", "encapsulates n bits: {r, e1, e2, u, v}"),
    ("mlkem_toy_decaps", "(s, u, v)", "decapsulates: {bits, w, noise}"),
    ("sha256", "(text)", "SHA-256 in hexadecimal"),
    ("lamport_keygen", "(bits)", "one-time key {secret: [[hex]; 2], public: [[hex]; 2]}"),
    ("lamport_sign", "(secret, text)", "signs: {bits, signature}"),
    ("lamport_verify", "(public, text, signature)", "verifies: {ok, checks, bits}"),
    ("merkle_tree", "(leaves)", "Merkle tree over texts: {levels, root}"),
    ("merkle_path", "(leaves, index)", "authentication path: {leaf, path, root, ok}"),
    ("grover_cost", "(bits, ops_per_second)", "search for a `bits`-bit key: classical vs. Grover"),
];

fn int(args: &[Value], i: usize, name: &str) -> Result<u64, String> {
    let v = args.get(i).ok_or_else(|| format!("missing argument {} (`{name}`)", i + 1))?;
    v.as_u64()
        .or_else(|| v.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0 && *f < 9.007e15).map(|f| f as u64))
        .ok_or_else(|| format!("argument `{name}` must be a non-negative integer (got {v})"))
}

/// Integer in `[lo, hi]`, with an error message that names the argument.
fn int_in(args: &[Value], i: usize, name: &str, lo: u64, hi: u64) -> Result<u64, String> {
    let v = int(args, i, name)?;
    if (lo..=hi).contains(&v) {
        Ok(v)
    } else {
        Err(format!("`{name}` = {v} out of range (must be between {lo} and {hi})"))
    }
}

fn list<'a>(args: &'a [Value], i: usize, name: &str) -> Result<&'a Vec<Value>, String> {
    args.get(i).and_then(Value::as_array).ok_or_else(|| format!("argument `{name}` must be a list"))
}

/// List of integers (negatives accepted), bounded in length.
fn ints(v: &Value, name: &str, max_len: usize) -> Result<Vec<i64>, String> {
    let items = v.as_array().filter(|a| a.len() <= max_len).ok_or_else(|| format!("`{name}` must be a list of at most {max_len} integers"))?;
    items.iter().map(|x| x.as_i64().or_else(|| x.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64)).ok_or_else(|| format!("`{name}` must contain integers"))).collect()
}

fn uints(v: &Value, name: &str, max_len: usize, q: u64) -> Result<Vec<u64>, String> {
    Ok(ints(v, name, max_len)?.into_iter().map(|x| x.rem_euclid(q as i64) as u64).collect())
}

fn matrix(v: &Value, name: &str, q: u64) -> Result<Vec<Vec<u64>>, String> {
    let rows = v.as_array().filter(|a| !a.is_empty() && a.len() <= 64).ok_or_else(|| format!("`{name}` must be a matrix"))?;
    let out = rows.iter().map(|r| uints(r, name, 16, q)).collect::<Result<Vec<_>, _>>()?;
    if out.iter().any(|r| r.len() != out[0].len() || r.is_empty()) {
        return Err(format!("the rows of `{name}` must have the same length"));
    }
    Ok(out)
}

/// Vector of polynomials of the mini ML-KEM (coefficients reduced modulo q).
fn polys(v: &Value, name: &str, n: usize) -> Result<Vec<Poly>, String> {
    let items = v.as_array().filter(|a| a.len() == lattice::TOY_K).ok_or_else(|| format!("`{name}` must have {} polynomials", lattice::TOY_K))?;
    items.iter().map(|p| poly(p, name, n)).collect()
}

fn poly(v: &Value, name: &str, n: usize) -> Result<Poly, String> {
    let p: Poly = ints(v, name, 16)?.into_iter().map(|x| x.rem_euclid(lattice::KYBER_Q)).collect();
    if p.len() == n { Ok(p) } else { Err(format!("each polynomial of `{name}` must have {n} coefficients")) }
}

fn hex_list<const N: usize>(v: &Value, name: &str) -> Result<Vec<[u8; N]>, String> {
    let items = v.as_array().filter(|a| a.len() <= 64).ok_or_else(|| format!("`{name}` must be a list of at most 64 hexadecimal values"))?;
    items
        .iter()
        .map(|x| x.as_str().and_then(hash::from_hex).and_then(|b| <[u8; N]>::try_from(b).ok()).ok_or_else(|| format!("`{name}` must contain hexadecimal strings of {} digits", 2 * N)))
        .collect()
}

fn hex_pair<const N: usize>(v: &Value, name: &str) -> Result<[Vec<[u8; N]>; 2], String> {
    let pair = v.as_array().filter(|a| a.len() == 2).ok_or_else(|| format!("`{name}` must have two columns"))?;
    let (zero, one) = (hex_list(&pair[0], name)?, hex_list(&pair[1], name)?);
    if zero.len() != one.len() || zero.is_empty() {
        return Err(format!("the two columns of `{name}` must have the same length"));
    }
    Ok([zero, one])
}

fn text<'a>(args: &'a [Value], i: usize, name: &str) -> Result<&'a str, String> {
    args.get(i).and_then(Value::as_str).filter(|t| t.len() <= 256).ok_or_else(|| format!("argument `{name}` must be a text of at most 256 bytes"))
}

/// Leaves of a Merkle tree: 2, 4, 8 or 16 texts.
fn leaves(args: &[Value]) -> Result<Vec<[u8; 32]>, String> {
    let items = list(args, 0, "leaves")?;
    if !matches!(items.len(), 2 | 4 | 8 | 16) {
        return Err("`leaves` must have 2, 4, 8 or 16 texts".into());
    }
    items.iter().map(|x| x.as_str().map(|t| hash::sha256(t.as_bytes())).ok_or_else(|| "each leaf must be a text".to_string())).collect()
}

fn hexes<const N: usize>(items: &[[u8; N]]) -> Vec<String> {
    items.iter().map(|b| hash::to_hex(b)).collect()
}

/// Upper bound on the moduli: keeps 64-bit products and JavaScript integers exact.
const MAX_MOD: u64 = 1 << 31;

/// Runs the function `name`. `rand` is the host's source of randomness.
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
            // The private key is discarded on purpose: an attacker only sees (n, e).
            let (public, _private) = rsa::generate_key(bits, rand);
            json!({"n": public.n, "e": public.e, "bits": bits})
        }
        "rsa_encrypt" => {
            let key = rsa::PublicKey { n: int_in(args, 0, "n", 2, MAX_MOD)?, e: int(args, 1, "e")? };
            let text = args.get(2).and_then(Value::as_str).ok_or("argument `text` must be a string")?;
            if text.is_empty() || text.len() > 64 {
                return Err("the message must be between 1 and 64 bytes long".into());
            }
            json!(rsa::encrypt_text(&key, text)?)
        }
        "rsa_private_key" => {
            let (p, q, e) = (int_in(args, 0, "p", 2, 1 << 16)?, int_in(args, 1, "q", 2, 1 << 16)?, int(args, 2, "e")?);
            let (_, key) = rsa::key_from_factors(p, q, e).ok_or_else(|| format!("no private key exists for p = {p}, q = {q}, e = {e}"))?;
            json!({"n": key.n, "d": key.d, "lambda": key.lambda, "p": key.p, "q": key.q})
        }
        "rsa_decrypt" => {
            let (n, d) = (int_in(args, 0, "n", 2, MAX_MOD)?, int(args, 1, "d")?);
            let list = args.get(2).and_then(Value::as_array).ok_or("argument `ciphertext` must be a list of integers")?;
            let cipher = (0..list.len().min(256)).map(|i| int(list, i, "ciphertext[i]")).collect::<Result<Vec<u64>, String>>()?;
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
                return Err(format!("`q` = {q} must be prime"));
            }
            let noise = int_in(args, 3, "noise", 0, q / 4)?;
            let k = lattice::lwe_keygen(n, m, q, noise, &mut Dice(rand));
            json!({"q": k.q, "A": k.a, "s": k.s, "e": k.e, "b": k.b})
        }
        "lwe_encrypt" => {
            let q = int_in(args, 2, "q", 5, 8191)?;
            let a = matrix(args.first().unwrap_or(&Value::Null), "A", q)?;
            let b = uints(args.get(1).unwrap_or(&Value::Null), "b", 64, q)?;
            if b.len() != a.len() {
                return Err("`A` and `b` must have the same number of rows".into());
            }
            let (u, v, rows) = lattice::lwe_encrypt(&a, &b, q, int_in(args, 3, "bit", 0, 1)?, &mut Dice(rand));
            json!({"u": u, "v": v, "rows": rows})
        }
        "lwe_decrypt" => {
            let q = int_in(args, 3, "q", 5, 8191)?;
            let s = uints(args.first().unwrap_or(&Value::Null), "s", 16, q)?;
            let u = uints(args.get(1).unwrap_or(&Value::Null), "u", 16, q)?;
            if s.len() != u.len() {
                return Err("`s` and `u` must have the same length".into());
            }
            let (bit, d) = lattice::lwe_decrypt(&s, &u, int(args, 2, "v")? % q, q);
            json!({"bit": bit, "d": d})
        }
        "lwe_attack" => {
            let q = int_in(args, 2, "q", 5, 8191)?;
            if !rsa::is_prime(q) {
                return Err(format!("`q` = {q} must be prime"));
            }
            let a = matrix(args.first().unwrap_or(&Value::Null), "A", q)?;
            let b = uints(args.get(1).unwrap_or(&Value::Null), "b", 64, q)?;
            if b.len() != a.len() {
                return Err("`A` and `b` must have the same number of rows".into());
            }
            match lattice::lwe_gauss_attack(&a, &b, q) {
                Some((s, fits)) => json!({"ok": true, "s": s, "fits": fits, "total": a.len()}),
                None => json!({"ok": false, "reason": "not enough equations to solve for s"}),
            }
        }
        "lattice_cvp" => {
            let floats = |v: Option<&Value>, len: usize, name: &str| -> Result<Vec<f64>, String> {
                let out: Vec<f64> = v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).filter(|x| x.abs() <= 1e4).collect()).unwrap_or_default();
                if out.len() == len { Ok(out) } else { Err(format!("`{name}` must have {len} numbers")) }
            };
            let rows = list(args, 0, "basis")?;
            let (r0, r1) = (floats(rows.first(), 2, "basis[0]")?, floats(rows.get(1), 2, "basis[1]")?);
            let p = floats(args.get(1), 2, "point")?;
            let basis = [[r0[0], r0[1]], [r1[0], r1[1]]];
            let (coef, point) = lattice::babai_round(basis, [p[0], p[1]]).ok_or("the two basis vectors cannot be collinear")?;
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
                return Err("`bits` must have between 4 and 16 bits".into());
            }
            let rows = list(args, 0, "A")?;
            if rows.len() != lattice::TOY_K {
                return Err(format!("`A` must have {} rows", lattice::TOY_K));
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
        "sha256" => json!(hash::to_hex(&hash::sha256(text(args, 0, "text")?.as_bytes()))),
        "lamport_keygen" => {
            let key = hash::lamport_keygen(int_in(args, 0, "bits", 4, 64)? as usize, rand);
            json!({"secret": [hexes(&key.secret[0]), hexes(&key.secret[1])], "public": [hexes(&key.public[0]), hexes(&key.public[1])]})
        }
        "lamport_sign" => {
            let secret = hex_pair::<16>(args.first().unwrap_or(&Value::Null), "secret")?;
            let message = text(args, 1, "text")?;
            json!({"bits": hash::digest_bits(message, secret[0].len()), "signature": hexes(&hash::lamport_sign(&secret, message))})
        }
        "lamport_verify" => {
            let public = hex_pair::<32>(args.first().unwrap_or(&Value::Null), "public")?;
            let message = text(args, 1, "text")?;
            let signature = hex_list::<16>(args.get(2).unwrap_or(&Value::Null), "signature")?;
            let checks = hash::lamport_verify(&public, message, &signature);
            json!({"ok": checks.iter().all(|c| *c), "checks": checks, "bits": hash::digest_bits(message, public[0].len())})
        }
        "merkle_tree" => {
            let levels = hash::merkle_levels(&leaves(args)?);
            json!({"levels": levels.iter().map(|l| hexes(l)).collect::<Vec<_>>(), "root": levels.last().map(|l| hash::to_hex(&l[0]))})
        }
        "merkle_path" => {
            let hashed = leaves(args)?;
            let index = int_in(args, 1, "index", 0, hashed.len() as u64 - 1)? as usize;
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
        other => return Err(format!("unknown function `{other}` (call `catalog` to see the available ones)")),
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
    fn catalog_and_dispatch_match() {
        for (name, _, _) in CATALOG {
            // Without arguments each function answers or complains about the argument, never "unknown".
            if let Err(e) = run(name, json!([])) {
                assert!(!e.contains("unknown function"), "`{name}` is in the catalog but not in the dispatch");
            }
        }
        assert!(run("does_not_exist", json!([])).unwrap_err().contains("unknown function"));
    }

    /// Whatever a form sends, the answer is a value or a message.
    #[test]
    fn arbitrary_arguments_never_panic() {
        let mut seed = 7u64;
        let mut dice = move |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        fn value(dice: &mut impl FnMut(usize) -> usize, depth: usize) -> Value {
            let numbers = [json!(0), json!(1), json!(2), json!(3), json!(4), json!(5), json!(7), json!(8), json!(15), json!(16), json!(17), json!(21), json!(26), json!(62), json!(257), json!(8191), json!(65536), json!(1u64 << 31), json!(u64::MAX), json!(i64::MIN), json!(-1), json!(0.5), json!(1e300), json!(-1e300)];
            match dice(if depth == 0 { 9 } else { 14 }) {
                0..=6 => numbers[dice(numbers.len())].clone(),
                7 => json!(["", "a", "00", "00112233445566778899aabbccddeeff", "ñ€"][dice(5)]),
                8 => json!(null),
                _ => (0..[0, 1, 2, 2, 4, 8, 17][dice(7)]).map(|_| value(dice, depth - 1)).collect(),
            }
        }
        for round in 0..60_000 {
            let name = CATALOG[round % CATALOG.len()].0;
            let args = Value::Array((0..dice(6)).map(|_| value(&mut dice, 3)).collect());
            let _ = run(name, args);
        }
    }

    #[test]
    fn full_attack_by_name() {
        // All of Shor's post-processing on N = 15, a = 7, y = 192/256 = 3/4.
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
    fn post_quantum_by_name() {
        // LWE: encrypt and decrypt; the linear attack only wins without noise.
        let key = run("lwe_keygen", json!([4, 12, 257, 2])).unwrap();
        let ct = run("lwe_encrypt", json!([key["A"], key["b"], 257, 1])).unwrap();
        assert_eq!(run("lwe_decrypt", json!([key["s"], ct["u"], ct["v"], 257])).unwrap()["bit"], json!(1));
        assert!(run("lwe_attack", json!([key["A"], key["b"], 257])).unwrap()["fits"].as_u64().unwrap() < 12);
        let clean = run("lwe_keygen", json!([4, 12, 257, 0])).unwrap();
        assert_eq!(run("lwe_attack", json!([clean["A"], clean["b"], 257])).unwrap()["s"], clean["s"]);
        assert!(run("lwe_keygen", json!([4, 12, 256, 2])).unwrap_err().contains("prime"));

        let cvp = run("lattice_cvp", json!([[[4, 1], [-1, 4]], [5.4, 6.3]])).unwrap();
        assert_eq!(cvp["hit"], json!(true));

        // Mini ML-KEM: what goes in is what comes out.
        let kem = run("mlkem_toy_keygen", json!([8])).unwrap();
        let bits = json!([1, 0, 1, 1, 0, 0, 1, 0]);
        let c = run("mlkem_toy_encaps", json!([kem["A"], kem["t"], bits])).unwrap();
        assert_eq!(run("mlkem_toy_decaps", json!([kem["s"], c["u"], c["v"]])).unwrap()["bits"], bits);

        // Hash-based signatures.
        assert_eq!(run("sha256", json!(["abc"])).unwrap(), json!("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
        let lk = run("lamport_keygen", json!([16])).unwrap();
        let sig = run("lamport_sign", json!([lk["secret"], "hello"])).unwrap();
        assert_eq!(run("lamport_verify", json!([lk["public"], "hello", sig["signature"]])).unwrap()["ok"], json!(true));
        assert_eq!(run("lamport_verify", json!([lk["public"], "bye", sig["signature"]])).unwrap()["ok"], json!(false));
        let names = json!(["k0", "k1", "k2", "k3", "k4", "k5", "k6", "k7"]);
        let tree = run("merkle_tree", json!([names])).unwrap();
        let path = run("merkle_path", json!([names, 5])).unwrap();
        assert_eq!((path["ok"].clone(), path["root"].clone(), path["path"].as_array().unwrap().len()), (json!(true), tree["root"].clone(), 3));

        // Grover: half the bits.
        let g = run("grover_cost", json!([128, 1e6])).unwrap();
        assert!((g["log2_grover"].as_f64().unwrap() - (64.0 + (std::f64::consts::PI / 4.0).log2())).abs() < 1e-9);
        assert_eq!(g["log2_classical"], json!(127.0));
    }

    #[test]
    fn invalid_arguments_give_clear_messages() {
        assert!(run("gcd", json!([4])).unwrap_err().contains("`b`"));
        assert!(run("gcd", json!([4, -2])).unwrap_err().contains("integer"));
        assert!(run("gcd", json!([4, "six"])).unwrap_err().contains("integer"));
        assert!(run("rsa_keygen", json!([64])).unwrap_err().contains("out of range"));
        assert!(run("pow_mod", json!([2, 10, 0])).unwrap_err().contains("out of range"));
        assert_eq!(run("pow_mod", json!([2.0, 10, 1000])).unwrap(), json!(24));
        assert_eq!(run("mod_inv", json!([2, 4])).unwrap(), Value::Null);
    }
}
