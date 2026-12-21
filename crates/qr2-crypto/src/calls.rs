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

use crate::{pqc, rsa, shor};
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
