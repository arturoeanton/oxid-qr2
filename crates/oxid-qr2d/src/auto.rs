//! The `auto` backend: looks at the compiled program and chooses the simulator.
//!
//! ## Who decides what
//! 1. **Facts.** The program is compiled without fusion and counted: qubits,
//!    gates, which of them are Clifford, modular multiplications, and an upper
//!    bound of the bond dimension an MPS would need.
//! 2. **Candidates.** Only simulators that can run it, fit in memory and lose
//!    no precision. Approximate ones appear only if nothing else fits.
//! 3. **Choice.** With one sensible candidate there is nothing to ask. With
//!    more, Jev (TypeSafe's decision model, see [`crate::ai::decide`]) chooses
//!    if the user connected it; otherwise, or if it is unsure or does not
//!    answer, the first candidate, which are sorted by what we measured.
//!
//! So a wrong answer of the model costs time, never correctness. Jev receives
//! the facts, not the program.

use crate::session::EngineSettings;
use qr2_engine::{estimate_bytes, BackendKind};
use qr2_lang::{compile_with, CompileEnv, CompileOptions, Fusion, ModMulMode, OpKind, Program};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

/// Up to here everything is instant on the CPU: not worth a question.
const SMALL: usize = 20;
/// Up to here a state vector is instant even when every run is simulated.
const TINY: usize = 8;
/// Below this probability the measured rules know better.
const SURE: f64 = 0.75;
/// Metal beats the CPU from these sizes (see BENCHMARKS.md).
const METAL_QUBITS: usize = 26;
const METAL_GATES: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    pub qubits: usize,
    pub gates: usize,
    pub non_clifford: usize,
    pub mod_muls: usize,
    /// log2 of a bond dimension that is always enough for an MPS.
    pub bond_bits: usize,
    /// Loops or branches at run time: the gates may run many times.
    pub dynamic: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub backend: &'static str,
    /// `jev` or `rules`.
    pub by: &'static str,
    pub why: String,
}

impl Choice {
    fn rules(backend: &'static str, why: impl Into<String>) -> Choice {
        Choice { backend, by: "rules", why: why.into() }
    }
    pub fn json(&self) -> Value {
        json!({"backend": self.backend, "by": self.by, "why": self.why})
    }
}

/// Upper bound of the entanglement across every cut of the line of qubits, in
/// bits: a controlled gate adds at most one, any other two-qubit gate two, and
/// a cut can never hold more than the qubits of its smaller side.
fn bond_bits(p: &Program, dynamic: bool) -> usize {
    let n = p.n_qubits;
    let mut cuts = vec![0usize; n.saturating_sub(1)];
    for op in p.ops.iter().filter(|op| op.is_unitary()) {
        let qubits = op.qubits();
        let (Some(&low), Some(&high)) = (qubits.iter().min(), qubits.iter().max()) else { continue };
        let bits = match &op.kind {
            OpKind::Gate { .. } => 1,
            OpKind::Swap { controls, .. } if controls.is_empty() => 2,
            _ => n,
        };
        for cut in &mut cuts[low as usize..high as usize] {
            *cut = cut.saturating_add(if dynamic { n } else { bits });
        }
    }
    cuts.iter().enumerate().map(|(i, &bits)| bits.min(i + 1).min(n - i - 1)).max().unwrap_or(0)
}

fn facts(p: &Program) -> Facts {
    let gates = p.ops.iter().filter(|op| op.is_unitary());
    let dynamic = p.ops.iter().any(|op| op.is_classical());
    Facts {
        qubits: p.n_qubits,
        gates: gates.clone().count(),
        non_clifford: gates.clone().filter(|op| qr2_engine::clifford_gates(&op.kind).is_none()).count(),
        mod_muls: gates.filter(|op| matches!(op.kind, OpKind::ModMul { .. })).count(),
        bond_bits: bond_bits(p, dynamic),
        dynamic,
    }
}

/// The simulators worth considering, best first, each with its reason.
/// `pairs` are the facts of the program in gates of one and two qubits.
fn candidates(f: &Facts, pairs: Option<&Facts>, settings: &EngineSettings, guard: u64, metal: bool) -> Vec<(&'static str, String)> {
    let config = crate::session::engine_config(settings);
    let fits = |kind, n| estimate_bytes(kind, n, &config) <= guard;
    let decay = settings.noise_damping > 0.0;
    let n = f.qubits;
    let mut out = Vec::new();
    if f.non_clifford == 0 && !decay {
        out.push(("clifford", "every gate is Clifford".to_string()));
    }
    let cpu = n <= 34 && fits(BackendKind::ExactSoa, n);
    // Bringing two distant qubits together takes up to two bits more on the way.
    let room = (config.chi_max.max(1)).ilog2() as usize;
    if let Some(p) = pairs.filter(|p| p.bond_bits + 2 <= room && fits(BackendKind::Mps, p.qubits)) {
        let entry = ("mps", format!("{} qubits with little entanglement (a bond of {} is enough)", n, 1u64 << p.bond_bits));
        if p.bond_bits <= 4 || !cpu { out.push(entry) }
    }
    let gpu = metal && (METAL_QUBITS..=30).contains(&n) && fits(BackendKind::Metal, n);
    let long = f.gates >= METAL_GATES || f.dynamic;
    if gpu && long {
        out.push(("metal", format!("{n} qubits and {} gates: enough work for the GPU", f.gates)));
    }
    if cpu {
        out.push(("exact", format!("{n} qubits fit in memory")));
    }
    if gpu && !long {
        out.push(("metal", format!("{n} qubits on the GPU")));
    }
    if !out.is_empty() {
        return out;
    }
    // Nothing exact fits: the least bad approximation.
    if n <= 35 && fits(BackendKind::BlockFp16, n) {
        return vec![("fp16", format!("{n} qubits only fit compressed, with a small loss of precision"))];
    }
    let few = pairs.is_some_and(|p| p.non_clifford * 5 <= p.gates);
    let name = if few && !decay { "camps" } else { "mps" };
    vec![(name, format!("{n} qubits do not fit in memory any other way. The result is approximate: check the fidelity"))]
}

fn describe(backend: &str) -> &'static str {
    match backend {
        "clifford" => "Stabilizer tableau. Only for circuits made entirely of Clifford gates; then it is the fastest one from about 20 qubits, and handles hundreds.",
        "mps" => "Matrix product state. Its cost depends on the entanglement and hardly on the number of qubits. The best choice for many qubits when the bond dimension needed is small.",
        "metal" => "Full state vector on the GPU. Faster than the CPU only from about 26 qubits, and only when the circuit has many gates (hundreds). Slower below that.",
        _ => "Full state vector on the CPU. Time and memory double with every qubit. The fastest choice for general circuits below about 26 qubits, and for short circuits a little above.",
    }
}

/// The question for Jev: the facts, and what each candidate is good for.
fn question(f: &Facts, pairs: Option<&Facts>, options: &[(&'static str, String)]) -> Value {
    let criteria: Map<String, Value> = options.iter().map(|(name, _)| (name.to_string(), json!(describe(name)))).collect();
    let mut state = json!({
        "qubits": f.qubits, "gates": f.gates, "non_clifford_gates": f.non_clifford,
        "loops_or_branches_at_run_time": f.dynamic,
    });
    if let Some(p) = pairs {
        // As text: it can have more digits than a JSON number keeps.
        state["bond_dimension_needed_at_most"] = if p.bond_bits < 40 { json!(1u64 << p.bond_bits) } else { json!(format!("2^{}", p.bond_bits)) };
    }
    json!({
        "state": state,
        "questions": {"backend": {
            "type": "choice",
            "instructions": "`state` describes a quantum circuit. All the options give an exact result. Which simulator runs it fastest?",
            "criteria": criteria,
        }},
    })
}

/// Answers already given: typing or moving a slider rarely changes the facts.
type Answers = HashMap<String, Option<(String, f64)>>;
static ANSWERS: Mutex<Option<Answers>> = Mutex::new(None);

fn answers() -> MutexGuard<'static, Option<Answers>> {
    ANSWERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Another account or model: what the previous one said does not count.
pub fn forget_answers() {
    *answers() = None;
}

fn ask_jev(body: &Value) -> Option<Result<(String, f64), String>> {
    if !crate::ai::can_decide() {
        return None;
    }
    let key = body.to_string();
    if let Some(known) = answers().as_ref().and_then(|a| a.get(&key).cloned()) {
        return Some(known.ok_or_else(|| "Jev gave no usable answer".into()));
    }
    let answer = match crate::ai::decide(body) {
        Ok(reply) => {
            let a = &reply["answers"]["backend"];
            a["choice"].as_str().map(|c| (c.to_string(), a["probabilities"][c].as_f64().unwrap_or(0.0)))
        }
        Err(text) => return Some(Err(text)),
    };
    let mut known = answers();
    let known = known.get_or_insert_with(HashMap::new);
    if known.len() >= 500 {
        known.clear();
    }
    known.insert(key, answer.clone());
    Some(answer.ok_or_else(|| "Jev gave no usable answer".into()))
}

fn settle(mut options: Vec<(&'static str, String)>, answer: Option<Result<(String, f64), String>>) -> Choice {
    let note = match answer {
        Some(Ok((name, p))) => match options.iter().position(|(o, _)| *o == name) {
            Some(i) if p >= SURE => {
                let (backend, why) = options.swap_remove(i);
                return Choice { backend, by: "jev", why: format!("{why} · chosen by Jev ({:.0} %)", p * 100.0) };
            }
            Some(_) => format!(" · Jev was not sure ({:.0} %)", p * 100.0),
            None => " · Jev gave no usable answer".into(),
        },
        Some(Err(text)) => format!(" · without Jev: {text}"),
        None => String::new(),
    };
    let (backend, why) = options.swap_remove(0);
    Choice::rules(backend, why + &note)
}

/// Chooses the simulator of a program. One that does not compile gets `exact`,
/// whose compilation will report the mistake. `model` allows asking Jev.
pub fn choose(source: &str, env: CompileEnv, settings: &EngineSettings, guard: u64, model: bool) -> Choice {
    let whole = CompileOptions { modmul: ModMulMode::Oracle, arity2: false, fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 4096 };
    let Ok(program) = compile_with(source, &whole, env) else { return Choice::rules("exact", "the default") };
    let f = facts(&program);
    if f.mod_muls > 0 {
        return Choice::rules("hybrid", "it multiplies modulo N, which this one does in a single operation");
    }
    let noisy = crate::session::noise_model(settings).is_some();
    let measures = program.ops.iter().any(|op| matches!(op.kind, OpKind::Measure { .. }));
    let repeats = noisy || measures && qr2_engine::terminal_measurements(&program).is_none();
    if f.qubits <= SMALL && f.qubits > TINY && f.non_clifford == 0 && repeats && settings.noise_damping <= 0.0 {
        // On a state vector every one of the many runs would be simulated.
        return Choice::rules("clifford", "every gate is Clifford, and each run is different");
    }
    if f.qubits <= SMALL {
        return Choice::rules("exact", format!("{} qubit{}: instant on the CPU", f.qubits, if f.qubits == 1 { "" } else { "s" }));
    }
    let pairs = compile_with(source, &CompileOptions::camps(), env).ok().map(|p| facts(&p));
    let options = candidates(&f, pairs.as_ref(), settings, guard, qr2_engine::metal_available());
    let answer = if model && options.len() > 1 { ask_jev(&question(&f, pairs.as_ref(), &options)) } else { None };
    settle(options, answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(source: &str) -> &'static str {
        choose(source, CompileEnv::default(), &EngineSettings::default(), 16 << 30, false).backend
    }

    #[test]
    fn every_kind_of_program_gets_its_simulator() {
        assert_eq!(pick("qreg q[2]; h q[0]; cnot q[0], q[1];"), "exact");
        assert_eq!(pick("qreg q[2]; this is not a program"), "exact");
        assert_eq!(pick("qreg q[200]; h q[0]; for i in 0..199 { cnot q[i], q[i + 1]; }"), "clifford");
        assert_eq!(pick("qreg q[60]; h q[0]; t q[0]; for i in 0..59 { cnot q[i], q[i + 1]; }"), "mps");
        assert_eq!(pick("qreg q[24]; for r in 0..20 { ry(0.3) q; for i in 0..23 { cnot q[i], q[i + 1]; } }"), "exact");
        // Too many for memory and too entangled to be exact.
        let deep = |n| format!("qreg q[{n}]; for r in 0..40 {{ ry(0.3) q; for i in 0..{} {{ cnot q[i], q[i + 1]; }} }}", n - 1);
        assert_eq!(choose(&deep(31), CompileEnv::default(), &EngineSettings::default(), 12 << 30, false).backend, "fp16");
        // Few qubits, but every run is different.
        let noisy = EngineSettings { noise_2q: 0.01, ..EngineSettings::default() };
        let ghz = "qreg q[12]; h q[0]; for i in 0..11 { cnot q[i], q[i + 1]; }";
        assert_eq!(pick(ghz), "exact");
        assert_eq!(choose(ghz, CompileEnv::default(), &noisy, 16 << 30, false).backend, "clifford");
        assert!(["mps", "camps"].contains(&pick(&deep(50))));
    }

    #[test]
    fn the_lessons_get_a_simulator_that_can_run_them() {
        for e in crate::examples::all() {
            let load = |path: &str| crate::examples::panel_asset(path);
            let env = CompileEnv { params: &[], assets: Some(&load) };
            let settings = EngineSettings::default();
            let c = choose(&e.source, env, &settings, 16 << 30, false);
            let kind = crate::session::parse_backend(c.backend).unwrap();
            let p = compile_with(&e.source, &crate::session::compile_options(kind, &settings), env).unwrap_or_else(|d| panic!("{} on {}: {}", e.id, c.backend, d.msg));
            assert!(estimate_bytes(kind, p.n_qubits, &crate::session::engine_config(&settings)) <= 16 << 30, "{}", e.id);
            if ["hybrid", "clifford"].contains(&e.backend.as_str()) {
                assert_eq!(c.backend, e.backend, "{}", e.id);
            }
        }
    }

    /// The bound is a promise: with it, the MPS truncates nothing.
    #[test]
    fn the_bond_bound_is_enough() {
        for seed in 0..40u64 {
            let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut next = |m: u64| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x % m };
            let mut source = String::from("qreg q[10];");
            for _ in 0..12 {
                let (a, b) = (next(10), next(9));
                let b = if b >= a { b + 1 } else { b };
                source += &format!("ry(0.{}) q[{a}]; {} q[{a}], q[{b}];", 1 + next(98), if next(4) == 0 { "swap" } else { "cnot" });
            }
            let program = qr2_lang::compile(&source, &CompileOptions::camps()).unwrap();
            let chi = 1usize << (facts(&program).bond_bits + 2);
            let config = qr2_engine::EngineConfig { chi_max: chi, ..Default::default() };
            let backend = qr2_engine::create_backend(BackendKind::Mps, 10, &config).unwrap();
            let mut machine = qr2_engine::Machine::new(std::sync::Arc::new(program), backend, Some(1));
            machine.run_to_end().unwrap();
            assert!(machine.backend.fidelity() > 0.999_999, "seed {seed}: chi {chi}, fidelity {}", machine.backend.fidelity());
        }
    }

    #[test]
    fn jev_chooses_only_when_it_is_sure_and_among_the_candidates() {
        let options = || vec![("mps", "a".to_string()), ("exact", "b".to_string())];
        assert_eq!(settle(options(), Some(Ok(("exact".into(), 0.9)))), Choice { backend: "exact", by: "jev", why: "b · chosen by Jev (90 %)".into() });
        assert_eq!(settle(options(), Some(Ok(("exact".into(), 0.6)))).backend, "mps");
        assert_eq!(settle(options(), Some(Ok(("hybrid".into(), 1.0)))).backend, "mps");
        let c = settle(options(), Some(Err("no connection".into())));
        assert!(c.backend == "mps" && c.by == "rules" && c.why.contains("no connection"));
    }

    /// What leaves the computer: numbers, never the program or its names.
    #[test]
    fn jev_never_sees_the_program() {
        let p = qr2_lang::compile("qreg secret[24]; h secret; t secret[0]; cnot secret[0], secret[1];", &CompileOptions::camps()).unwrap();
        let f = facts(&p);
        let q = question(&f, Some(&f), &candidates(&f, Some(&f), &EngineSettings::default(), 16 << 30, false));
        assert!(!q.to_string().contains("secret"));
        assert_eq!(q["state"]["qubits"], 24);
        assert_eq!(q["questions"]["backend"]["criteria"].as_object().unwrap().len(), 2);
    }
}
