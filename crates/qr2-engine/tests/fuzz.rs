//! Every engine must tell the same story. Damaged programs that still compile
//! (see `qr2-lang/tests/fuzz.rs`) are executed on all the backends with the
//! same random draws: they must measure the same bits, leave the same state and
//! fail with the same errors. Going back and forward must change nothing.
//!
//!     FUZZ_ROUNDS=100000 cargo test --release -p qr2-engine --test fuzz

use qr2_engine::{create_backend, BackendKind, EngineConfig, Machine};
use qr2_lang::isa::{to_isa, Target};
use qr2_lang::math::C64;
use qr2_lang::{compile, CompileOptions, Fusion, OpKind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[path = "../../qr2-lang/tests/damage/mod.rs"]
mod damage;
use damage::{corpus, mutate, Rng};

const QUBITS: usize = 9;
const TICKS: u64 = 3000;

/// How a run ended: classical bits, variables, error, state.
struct End {
    clbits: u64,
    vars: Vec<i64>,
    error: Option<String>,
    state: Vec<C64>,
    /// x, y, z of every qubit.
    bloch: Vec<[f32; 3]>,
}

fn state(m: &mut Machine) -> Vec<C64> {
    (0..1u64 << m.program.n_qubits).map(|i| m.backend.amplitude(i)).collect()
}

fn end(m: &mut Machine, error: Option<String>) -> End {
    let bloch = m.backend.snapshot(0).qubits.iter().map(|q| [q.x, q.y, 1.0 - 2.0 * q.p1]).collect();
    End { clbits: m.clbits, vars: m.vars.clone(), error, state: state(m), bloch }
}

/// `None` = it did not finish in time (nothing to compare).
fn go(m: &mut Machine, limit: u64) -> Option<End> {
    while !m.finished() {
        if m.ticks > limit {
            return None;
        }
        if let Err(e) = m.exec_next() {
            return Some(end(m, Some(e.0)));
        }
    }
    Some(end(m, None))
}

fn differ(a: &End, b: &End, tolerance: f64, qubits: usize) -> Option<String> {
    if a.error != b.error {
        return Some(format!("errors {:?} and {:?}", a.error, b.error));
    }
    if (a.clbits, &a.vars) != (b.clbits, &b.vars) {
        return Some(format!("bits {:b} and {:b}, variables {:?} and {:?}", a.clbits, b.clbits, a.vars, b.vars));
    }
    // Ancillas added by one of the compilations end in |0>.
    let n = 1usize << qubits;
    let (mut re, mut im, mut na, mut nb) = (0.0, 0.0, 0.0, 0.0);
    for (x, y) in a.state[..n].iter().zip(&b.state[..n]) {
        re += x.re * y.re + x.im * y.im;
        im += x.re * y.im - x.im * y.re;
        na += x.re * x.re + x.im * x.im;
        nb += y.re * y.re + y.im * y.im;
    }
    let fidelity = re * re + im * im;
    let far = |(x, y): (&[f32; 3], &[f32; 3])| x.iter().zip(y).any(|(u, v)| (u - v).abs() as f64 > 10.0 * tolerance);
    if let Some(q) = a.bloch[..qubits].iter().zip(&b.bloch[..qubits]).position(far) {
        return Some(format!("qubit {q} points to {:?} and {:?}", a.bloch[q], b.bloch[q]));
    }
    ((na - 1.0).abs() > tolerance || (nb - 1.0).abs() > tolerance || fidelity < 1.0 - tolerance).then(|| format!("fidelity {fidelity:.6}, norms {na:.6} and {nb:.6}"))
}

fn attempt(src: &str, seed: u64) -> Result<bool, String> {
    let plain = CompileOptions { max_qubits: QUBITS, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let Ok(program) = compile(src, &plain) else { return Ok(false) };
    if program.ops.len() as u64 > TICKS {
        return Ok(false);
    }
    let cfg = EngineConfig { chi_max: 64, svd_cutoff: 1e-14, ..EngineConfig::default() };
    let own = program.qregs.iter().filter(|r| !r.ancilla).map(|r| r.size as usize).sum::<usize>();
    let start = |kind: BackendKind, options: &CompileOptions| -> Option<Machine> {
        let p = compile(src, options).ok()?;
        let backend = create_backend(kind, p.n_qubits, &cfg).ok()?;
        Some(Machine::new(Arc::new(p), backend, Some(seed)))
    };
    let mut reference = start(BackendKind::ExactSoa, &plain).ok_or("the reference does not start")?;
    let Some(want) = go(&mut reference, TICKS) else { return Ok(false) };

    let small = |o: CompileOptions| CompileOptions { max_qubits: QUBITS + 3, ..o };
    let rivals = [
        ("fused", BackendKind::ExactSoa, small(CompileOptions { fuse_max_qubits: 4, ..CompileOptions::exact() }), 1e-4),
        ("fused across statements", BackendKind::ExactSoa, small(CompileOptions { fuse_max_qubits: 4, fusion: Fusion::Global, ..CompileOptions::exact() }), 1e-4),
        ("hybrid", BackendKind::HybridOracle, small(CompileOptions::hybrid()), 1e-4),
        ("fp16", BackendKind::BlockFp16, small(CompileOptions::exact()), 2e-2),
        ("mps", BackendKind::Mps, small(CompileOptions::mps()), 1e-4),
        ("clifford", BackendKind::Clifford, small(CompileOptions::clifford()), 1e-4),
        ("camps", BackendKind::Camps, small(CompileOptions::camps()), 1e-4),
    ];
    for (name, kind, options, tolerance) in rivals {
        // With 11 bits per amplitude, a draw that falls next to the probability
        // can give the other outcome: that is precision, not a mistake.
        if kind == BackendKind::BlockFp16 && program.ops.iter().any(|o| matches!(o.kind, OpKind::Measure { .. })) {
            continue;
        }
        let Some(mut m) = start(kind, &options) else { continue };
        let got = go(&mut m, 100 * TICKS).ok_or(format!("{name}: it did not finish"))?;
        if kind == BackendKind::Clifford && got.error.as_deref().is_some_and(|e| e.contains("Clifford")) {
            continue;
        }
        // The tableau gives only the size of each amplitude.
        let sizes = |e: &End| End { state: e.state.iter().map(|a| C64::new(a.norm_sqr().sqrt(), 0.0)).collect(), vars: e.vars.clone(), error: e.error.clone(), bloch: e.bloch.clone(), ..*e };
        let why = if kind == BackendKind::Clifford { differ(&sizes(&want), &got, tolerance, own) } else { differ(&want, &got, tolerance, own) };
        if let Some(why) = why {
            return Err(format!("{name}: {why}"));
        }
    }

    native_agrees(src)?;

    // Back to a random moment, and forward again.
    let total = reference.ticks;
    let back = Rng(seed).next() % (total + 1);
    reference.rewind_to(back).map_err(|e| format!("rewind: {e}"))?;
    if reference.ticks != back {
        return Err(format!("rewind to {back} landed on {}", reference.ticks));
    }
    let again = go(&mut reference, TICKS).ok_or("after rewinding it did not finish")?;
    if let Some(why) = differ(&want, &again, 1e-4, own) {
        return Err(format!("rewind to {back} of {total}: {why}"));
    }
    Ok(true)
}

/// The translation to the gates of a real chip prepares the same state.
/// Measurements are taken out: only then is there a state to compare.
fn native_agrees(src: &str) -> Result<(), String> {
    let options = CompileOptions { arity2: true, max_qubits: QUBITS, fusion: Fusion::Off, fuse_max_qubits: 0, ..CompileOptions::exact() };
    let Ok(mut program) = compile(src, &options) else { return Ok(()) };
    program.ops.retain(|o| !matches!(o.kind, OpKind::Measure { .. }));
    let n = program.n_qubits;
    let Ok(isa) = to_isa(&program, &Target::line(n), false, false) else { return Ok(()) };
    let native = compile(&isa.qasm, &options).map_err(|e| format!("native: line {}: {}", e.line, e.msg))?;
    let run = |p| {
        let backend = create_backend(BackendKind::ExactSoa, n, &EngineConfig::default()).map_err(|e| e.0)?;
        let mut m = Machine::new(Arc::new(p), backend, Some(1));
        while !m.finished() {
            m.exec_next().map_err(|e| e.0)?;
        }
        Ok::<_, String>(state(&mut m))
    };
    let (want, got) = (run(program)?, run(native)?);
    let place = |i: usize| (0..n).fold(0, |v, q| v | (i >> q & 1) << isa.final_positions[q]);
    let (mut re, mut im) = (0.0, 0.0);
    for (i, x) in want.iter().enumerate() {
        let y = got[place(i)];
        re += x.re * y.re + x.im * y.im;
        im += x.re * y.im - x.im * y.re;
    }
    let fidelity = re * re + im * im;
    if fidelity < 1.0 - 1e-4 { Err(format!("native gates: fidelity {fidelity:.6}")) } else { Ok(()) }
}

#[test]
fn all_the_engines_agree_on_damaged_programs() {
    let number = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
    let (rounds, first) = (number("FUZZ_ROUNDS", 400), number("FUZZ_FROM", 0));
    let corpus = corpus();
    let (next, ran) = (AtomicU64::new(first), AtomicU64::new(0));
    let failures = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()).min(6) {
            s.spawn(|| loop {
                let seed = next.fetch_add(1, Ordering::Relaxed);
                if seed >= first + rounds {
                    return;
                }
                let src = mutate(&corpus, &mut Rng(seed));
                match std::panic::catch_unwind(|| attempt(&src, seed)).unwrap_or_else(|_| Err("panic".into())) {
                    Ok(executed) => drop(ran.fetch_add(executed as u64, Ordering::Relaxed)),
                    Err(why) => failures.lock().unwrap().push((seed, why, src)),
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    for (seed, why, src) in failures.iter().take(8) {
        println!("── seed {seed}: {why}\n{}\n", src.chars().take(1200).collect::<String>());
    }
    println!("{} of {rounds} programs ran on every engine", ran.load(Ordering::Relaxed));
    assert!(failures.is_empty(), "the engines disagree on {} programs", failures.len());
    assert!(ran.load(Ordering::Relaxed) * 20 > rounds, "almost no program ran: the test proves nothing");
}
