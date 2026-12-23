//! **Expectation values** of a program: what IBM's Estimator primitive
//! measures, and the same numbers worked out here.
//!
//! An observable is a weighted sum of Pauli strings over the program's
//! qubits, written one per line:
//!
//! ```text
//! ZZ                     a label, one letter per qubit, qubit 0 on the RIGHT (as Qiskit)
//! 0.5 X0 X1 - Z2         letters with the qubit they act on
//! 1.2 * ZI + 0.3         a constant is the identity
//! ```
//!
//! Here each observable gets three numbers: the exact value (from the state
//! vector), the device's noise model run on the same native circuit, and that
//! model with the same corrections the device can apply. Those corrections:
//!
//! * **TREX** (readout correction): each measured qubit shrinks a Pauli's
//!   value by `1 - P(1|0) - P(0|1)`; dividing by that factor undoes it. IBM
//!   learns the factor by twirling the readouts; here it comes from the
//!   calibration.
//! * **ZNE** (zero-noise extrapolation): the circuit runs with its noise
//!   amplified (each `cz` repeated 1, 3 and 5 times, which is the same gate)
//!   and the values are extrapolated to zero noise with a straight line.

use qr2_lang::math::{gate_h, gate_phase};
use qr2_lang::{Op, OpKind, Program, Reg};
use std::collections::BTreeMap;
use std::sync::Arc;

/// At most this many observables, and terms in each.
pub const MAX_OBSERVABLES: usize = 10;
pub const MAX_TERMS: usize = 64;
/// Noise factors of the zero-noise extrapolation (as IBM's default).
pub const NOISE_FACTORS: [usize; 3] = [1, 3, 5];

/// A Pauli string: the letter (`X`, `Y`, `Z`) on each qubit it acts on, by qubit.
pub type Pauli = Vec<(u32, u8)>;

#[derive(Clone, Debug, PartialEq)]
pub struct Observable {
    /// As the user wrote it (the line).
    pub text: String,
    pub terms: Vec<(f64, Pauli)>,
}

/// Reads the observables, one per non-empty line (`#` starts a comment).
pub fn parse(text: &str, n_qubits: usize) -> Result<Vec<Observable>, String> {
    let mut out = Vec::new();
    for (k, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let at = |msg: String| format!("Observable on line {}: {msg}", k + 1);
        let mut terms: BTreeMap<Pauli, f64> = BTreeMap::new();
        // `a - b` is `a + -b`; a sign right after `e`/`E` belongs to a number (`1e-3`).
        let mut pieces = Vec::new();
        let mut current = String::new();
        let chars: Vec<char> = line.chars().collect();
        for (i, &c) in chars.iter().enumerate() {
            let exponent = i > 0 && matches!(chars[i - 1], 'e' | 'E') && i > 1 && chars[i - 2].is_ascii_digit();
            if (c == '+' || c == '-') && !exponent {
                pieces.push(std::mem::take(&mut current));
                if c == '-' {
                    current.push('-');
                }
            } else {
                current.push(c);
            }
        }
        pieces.push(current);
        for piece in pieces {
            let piece = piece.trim();
            if piece.is_empty() {
                continue;
            }
            let (sign, body) = match piece.strip_prefix('-') {
                Some(rest) => (-1.0, rest.trim()),
                None => (1.0, piece),
            };
            if body.is_empty() {
                return Err(at("a sign without a term after it".into()));
            }
            // An optional coefficient, then the Pauli string.
            let bytes = body.as_bytes();
            let split = (0..bytes.len())
                .find(|&i| {
                    let c = bytes[i];
                    let signed_exponent = matches!(c, b'+' | b'-') && i > 0 && matches!(bytes[i - 1], b'e' | b'E');
                    !(c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E') || signed_exponent)
                })
                .unwrap_or(bytes.len());
            let (number, rest) = if split > 0 && body[..split].chars().next().is_some_and(|c| c.is_ascii_digit() || c == '.') {
                // `e` followed by a letter is not an exponent: `2e` is not a number.
                let mut cut = split;
                while cut > 0 && body[..cut].parse::<f64>().is_err() {
                    cut -= 1;
                }
                if cut == 0 {
                    return Err(at(format!("`{body}` does not start with a number")));
                }
                (body[..cut].parse::<f64>().unwrap_or(1.0), body[cut..].trim())
            } else {
                (1.0, body)
            };
            let rest = rest.strip_prefix('*').map_or(rest, str::trim);
            let pauli = pauli(rest, n_qubits).map_err(at)?;
            *terms.entry(pauli).or_insert(0.0) += sign * number;
            if terms.len() > MAX_TERMS {
                return Err(at(format!("more than {MAX_TERMS} terms")));
            }
        }
        if terms.is_empty() {
            return Err(at("it has no terms".into()));
        }
        out.push(Observable { text: line.to_string(), terms: terms.into_iter().map(|(p, c)| (c, p)).collect() });
        if out.len() > MAX_OBSERVABLES {
            return Err(format!("At most {MAX_OBSERVABLES} observables at a time."));
        }
    }
    if out.is_empty() {
        return Err("Write at least one observable, such as `ZZ` or `Z0 Z1`.".into());
    }
    Ok(out)
}

/// `ZIX` (qubit 0 on the right), `X0 Z3` / `X0*Z3`, or nothing (the identity).
fn pauli(text: &str, n: usize) -> Result<Pauli, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    if text.chars().all(|c| matches!(c, 'I' | 'X' | 'Y' | 'Z')) && !text.chars().any(|c| c.is_ascii_digit()) {
        if text.len() != n {
            return Err(format!("`{text}` has {} letters and the program has {n} qubits (write one letter per qubit, qubit 0 on the right, or name the qubits: `Z0 Z1`)", text.len()));
        }
        for (i, c) in text.bytes().rev().enumerate() {
            if c != b'I' {
                out.push((i as u32, c));
            }
        }
        return Ok(out);
    }
    let compact: String = text.chars().filter(|c| !c.is_whitespace() && *c != '*').collect();
    let bytes = compact.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let letter = bytes[i];
        if !matches!(letter, b'I' | b'X' | b'Y' | b'Z') {
            return Err(format!("`{text}` is not a Pauli string: use the letters I, X, Y and Z"));
        }
        let start = i + 1;
        let mut end = start;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        let q: usize = compact[start..end].parse().map_err(|_| format!("`{text}`: each letter needs the qubit it acts on, as in `Z0 Z1`"))?;
        if q >= n {
            return Err(format!("`{text}` acts on qubit {q} and the program has {n} qubits (0 to {})", n.saturating_sub(1)));
        }
        if out.iter().any(|(p, _)| *p as usize == q) {
            return Err(format!("`{text}` names qubit {q} twice"));
        }
        if letter != b'I' {
            out.push((q as u32, letter));
        }
        i = end;
    }
    out.sort();
    Ok(out)
}

/// The program without its final measurements: what the Estimator receives.
/// It may not measure in the middle nor decide while it runs.
pub fn without_measurements(program: &Program) -> Result<Program, String> {
    let measures = program.ops.iter().filter(|o| matches!(o.kind, OpKind::Measure { .. })).count();
    if measures > 0 && qr2_engine::terminal_measurements(program).is_none() {
        return Err("Expectation values need a circuit that measures only at the end and decides nothing while it runs: its final measurements are left out, and the observables are measured instead. Choose Measured counts, where such a program is rewritten for the device, or replace the decision with a gate: `cnot q[0], q[1];` instead of `if (c[0] == 1) x q[1];`.".into());
    }
    if program.ops.iter().any(|o| o.cond.is_some() || o.is_classical()) {
        return Err("Expectation values need a circuit that decides nothing while it runs. Choose Measured counts, where such a program is rewritten for the device, or replace the decision with a gate: `cnot q[0], q[1];` instead of `if (c[0] == 1) x q[1];`.".into());
    }
    let mut out = program.clone();
    out.ops.retain(|o| !matches!(o.kind, OpKind::Measure { .. } | OpKind::Breakpoint { .. }));
    out.cregs.clear();
    out.n_clbits = 0;
    Ok(out)
}

/// Exact values from the state vector (empty for more than 20 qubits).
pub fn exact(program: &Program, observables: &[Observable]) -> Vec<f64> {
    if program.n_qubits > 20 {
        return Vec::new();
    }
    let config = qr2_engine::EngineConfig::default();
    let Ok(backend) = qr2_engine::create_backend(qr2_engine::BackendKind::ExactSoa, program.n_qubits, &config) else { return Vec::new() };
    let mut machine = qr2_engine::Machine::new(Arc::new(program.clone()), backend, Some(1));
    if qr2_engine::sized_for(program.n_qubits, || machine.run_to_end()).is_err() {
        return Vec::new();
    }
    let amps: Vec<qr2_lang::math::C64> = (0..1u64 << program.n_qubits).map(|i| machine.backend.amplitude(i)).collect();
    observables.iter().map(|o| o.terms.iter().map(|(c, p)| c * pauli_value(&amps, p)).sum()).collect()
}

/// `<ψ|P|ψ>`, with qubit `q` as bit `q` of the basis index.
fn pauli_value(amps: &[qr2_lang::math::C64], p: &Pauli) -> f64 {
    let (mut flip, mut zs, mut ys) = (0usize, 0usize, 0u32);
    for &(q, letter) in p {
        let bit = 1usize << q;
        match letter {
            b'X' => flip |= bit,
            b'Y' => {
                flip |= bit;
                zs |= bit;
                ys += 1;
            }
            _ => zs |= bit,
        }
    }
    // P|i> = i^ys · (-1)^popcount(i & zs) |i ^ flip>, with Y = i·X·Z.
    let (mut re, mut im) = (0.0, 0.0);
    for (i, a) in amps.iter().enumerate() {
        let sign = if (i & zs).count_ones() % 2 == 1 { -1.0 } else { 1.0 };
        let b = amps[i ^ flip].conj();
        re += sign * (b.re * a.re - b.im * a.im);
        im += sign * (b.re * a.im + b.im * a.re);
    }
    // Times i^ys: only the real part is wanted.
    match ys % 4 {
        0 => re,
        1 => -im,
        2 => -re,
        _ => im,
    }
}

/// Groups of terms that can be read with one setting: on each qubit, the
/// same letter or nothing. Returns each group's setting and, for each
/// observable and term, its group.
pub fn groups(observables: &[Observable], n: usize) -> (Vec<Vec<Option<u8>>>, Vec<Vec<Option<usize>>>) {
    let mut settings: Vec<Vec<Option<u8>>> = Vec::new();
    let mut which = Vec::new();
    for o in observables {
        let mut row = Vec::new();
        for (_, p) in &o.terms {
            if p.is_empty() {
                row.push(None);
                continue;
            }
            let fits = |s: &Vec<Option<u8>>| p.iter().all(|&(q, l)| s[q as usize].is_none_or(|x| x == l));
            let g = match settings.iter().position(fits) {
                Some(g) => g,
                None => {
                    settings.push(vec![None; n]);
                    settings.len() - 1
                }
            };
            for &(q, l) in p {
                settings[g][q as usize] = Some(l);
            }
            row.push(Some(g));
        }
        which.push(row);
    }
    (settings, which)
}

/// The circuit with each qubit turned so that `setting` is read as `Z`, and
/// every qubit measured into `c` (qubit `i` into `c[i]`).
pub fn measured_in(program: &Program, setting: &[Option<u8>]) -> Program {
    let mut out = program.clone();
    let template = Op { kind: OpKind::Breakpoint { msg: String::new() }, line: 0, group: u32::MAX, cond: None, conj: false, noise_on: None };
    let push = |out: &mut Program, kind: OpKind| out.ops.push(Op { kind, ..template.clone() });
    for (q, letter) in setting.iter().enumerate() {
        let q = q as u32;
        match letter {
            Some(b'X') => push(&mut out, OpKind::Gate { name: "h", m: gate_h(), target: q, controls: vec![] }),
            Some(b'Y') => {
                push(&mut out, OpKind::Gate { name: "sdg", m: gate_phase(-std::f64::consts::FRAC_PI_2), target: q, controls: vec![] });
                push(&mut out, OpKind::Gate { name: "h", m: gate_h(), target: q, controls: vec![] });
            }
            _ => {}
        }
    }
    for q in 0..program.n_qubits as u32 {
        push(&mut out, OpKind::Measure { q, c: q, reset: false });
    }
    out.n_clbits = program.n_qubits;
    out.cregs = vec![Reg { name: "c".into(), start: 0, size: program.n_qubits as u32, ancilla: false }];
    out
}

/// Mean of `P` over measured outcomes (bit strings with qubit 0 on the right).
pub fn mean_parity(counts: &BTreeMap<String, u64>, p: &Pauli) -> Option<f64> {
    let total: u64 = counts.values().sum();
    if total == 0 {
        return None;
    }
    let sum: i64 = counts
        .iter()
        .map(|(bits, n)| {
            let b = bits.as_bytes();
            let odd = p.iter().filter(|(q, _)| b.len() > *q as usize && b[b.len() - 1 - *q as usize] == b'1').count() % 2 == 1;
            if odd { -(*n as i64) } else { *n as i64 }
        })
        .sum();
    Some(sum as f64 / total as f64)
}

/// Each `cz` of a native circuit repeated `factor` times (an odd number:
/// the same gate, with `factor` times its noise).
pub fn fold(qasm: &str, factor: usize) -> String {
    qasm.lines()
        .flat_map(|line| {
            let n = if line.trim_start().starts_with("cz ") { factor } else { 1 };
            std::iter::repeat_n(line, n)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The straight line through `(factor, value)` that fits best, read at zero.
pub fn extrapolate(points: &[(f64, f64)]) -> Option<f64> {
    let n = points.len() as f64;
    if points.len() < 2 {
        return None;
    }
    let (sx, sy) = points.iter().fold((0.0, 0.0), |(a, b), (x, y)| (a + x, b + y));
    let (mx, my) = (sx / n, sy / n);
    let (num, den) = points.iter().fold((0.0, 0.0), |(a, b), (x, y)| (a + (x - mx) * (y - my), b + (x - mx) * (x - mx)));
    if den == 0.0 {
        return None;
    }
    Some(my - num / den * mx)
}

/// The observable as IBM wants it: labels as long as the device, the
/// letter of logical qubit `i` at the physical qubit `at[i]` (qubit 0 on the right).
pub fn device_terms(o: &Observable, at: &[u32], device_qubits: usize) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::new();
    for (c, p) in &o.terms {
        let mut label = vec![b'I'; device_qubits];
        for &(q, l) in p {
            label[device_qubits - 1 - at[q as usize] as usize] = l;
        }
        let key = String::from_utf8(label).unwrap_or_default();
        let before = out.get(&key).and_then(|v| v.as_f64()).unwrap_or(0.0);
        out.insert(key, serde_json::json!(before + c));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observables_are_read_in_both_ways() {
        let o = parse("ZZI\n0.5 X0 X1 - Z2 + 0.25\n# a comment\n-1.5e-1*Y0*Y2", 3).unwrap();
        assert_eq!(o.len(), 3);
        assert_eq!(o[0].terms, vec![(1.0, vec![(1, b'Z'), (2, b'Z')])]);
        assert_eq!(o[1].terms, vec![(0.25, vec![]), (0.5, vec![(0, b'X'), (1, b'X')]), (-1.0, vec![(2, b'Z')])]);
        assert_eq!(o[2].terms, vec![(-0.15, vec![(0, b'Y'), (2, b'Y')])]);
        for (text, words) in [("ZZ", "has 2 letters"), ("Z3", "qubit 3"), ("Q0", "not a Pauli"), ("Z0 Z0", "twice"), ("", "at least one"), ("2e", "not a Pauli")] {
            let e = parse(text, 3).unwrap_err();
            assert!(e.contains(words), "{text}: {e}");
        }
    }

    #[test]
    fn exact_values_of_a_bell_pair() {
        let src = "qreg q[2]; creg c[2]; h q[0]; cnot q[0], q[1]; measure q -> c;";
        let program = qr2_lang::compile(src, &qr2_lang::CompileOptions::exact()).unwrap();
        let bare = without_measurements(&program).unwrap();
        let o = parse("ZZ\nXX\nYY\nZI\n0.5 X0 X1 + 0.5", 2).unwrap();
        let v = exact(&bare, &o);
        let want = [1.0, 1.0, -1.0, 0.0, 1.0];
        assert!(v.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-6), "{v:?}");
        // Measured in each group's setting, the sampled values agree.
        let (settings, which) = groups(&o, 2);
        assert_eq!(settings.len(), 3); // ZZ/ZI, XX, YY
        for (k, obs) in o.iter().enumerate() {
            let mut value = 0.0;
            for ((c, p), g) in obs.terms.iter().zip(&which[k]) {
                value += c * match g {
                    None => 1.0,
                    Some(g) => {
                        let read = measured_in(&bare, &settings[*g]);
                        let report = qr2_engine::run_shots(&Arc::new(read), qr2_engine::BackendKind::ExactSoa, &Default::default(), None, 3, 4000, 0, 1 << 30).unwrap();
                        let counts = report.counts.into_iter().map(|(b, n)| (format!("{b:02b}"), n)).collect();
                        mean_parity(&counts, p).unwrap()
                    }
                };
            }
            assert!((value - want[k]).abs() < 0.06, "{}: {value}", obs.text);
        }
        let mid = qr2_lang::compile("qreg q[1]; creg c[1]; measure q[0] -> c[0]; h q[0];", &qr2_lang::CompileOptions::exact()).unwrap();
        assert!(without_measurements(&mid).is_err());
    }

    #[test]
    fn folding_and_extrapolation() {
        assert_eq!(fold("sx $0;\ncz $0, $1;\nrz(1) $1;", 3), "sx $0;\ncz $0, $1;\ncz $0, $1;\ncz $0, $1;\nrz(1) $1;");
        let at_zero = extrapolate(&[(1.0, 0.8), (3.0, 0.6), (5.0, 0.4)]).unwrap();
        assert!((at_zero - 0.9).abs() < 1e-12);
        let o = parse("0.5 Z0 Z1 + X1", 2).unwrap();
        let terms = device_terms(&o[0], &[4, 2], 5);
        assert_eq!(terms.get("ZIZII").and_then(|v| v.as_f64()), Some(0.5));
        assert_eq!(terms.get("IIXII").and_then(|v| v.as_f64()), Some(1.0));
    }
}
