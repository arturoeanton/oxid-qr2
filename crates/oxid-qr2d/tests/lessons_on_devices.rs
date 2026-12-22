//! Which lessons can be sent to each provider, and whether what is sent keeps
//! the lesson's ideal result. Every lesson is translated for the practice
//! copies `fake_kingston` (IBM) and `fake_forte` (IonQ), without sending
//! anything. To print the tables:
//!
//! ```text
//! ALL_LESSONS=1 cargo test --release -p oxid-qr2d --test lessons_on_devices -- --nocapture
//! cargo test --release -p oxid-qr2d --test lessons_on_devices -- --ignored --nocapture
//! ```
//!
//! Without `ALL_LESSONS=1`, lesson 11 is not translated for IBM (see
//! [`SLOW_ON_IBM`]). The second line also simulates each lesson on both practice copies, with
//! their noise (it takes a few minutes).

use oxid_qr2d::{examples, ibm, ionq};
use qr2_lang::device::{decides, defer, measure_everything, measures_a_bit_twice, unroll, ForDevice};
use qr2_lang::{compile_with, CompileEnv, CompileOptions, Fusion, Program};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// What is left out on each provider, and why: only what does not fit.
const IBM_LEAVES_OUT: [&str; 1] = ["06b_clifford_200_qubits"];
const IONQ_LEAVES_OUT: [&str; 3] = ["06_mps_60_qubits", "06b_clifford_200_qubits", "11_rsa_vault"];
/// Its translation for an IBM chip takes about a minute and a half (14-bit Shor:
/// more than two million two-qubit gates): it goes to IBM, but it is checked
/// only when asked, with `ALL_LESSONS=1`.
const SLOW_ON_IBM: &str = "11_rsa_vault";

fn short(error: &str) -> String {
    let first = error.split(". ").next().unwrap_or(error);
    first.chars().take(110).collect()
}

#[test]
fn lessons_on_practice_copies() {
    let mut rows = Vec::new();
    let (mut on_ibm, mut on_ionq) = (0, 0);
    let lessons = examples::all();
    for lesson in &lessons {
        if lesson.id == SLOW_ON_IBM && std::env::var_os("ALL_LESSONS").is_none() {
            rows.push(format!("| {} | (skipped: ALL_LESSONS=1 to include it) | |", lesson.id));
            continue;
        }
        let ibm = ibm::prepare(&lesson.source, &[], "fake_kingston", false, true);
        let ionq = ionq::prepare(&lesson.source, &[], "fake_forte");
        on_ibm += ibm.is_ok() as usize;
        on_ionq += ionq.is_ok() as usize;
        for (r, out, who) in [(&ibm, &IBM_LEAVES_OUT[..], "IBM"), (&ionq, &IONQ_LEAVES_OUT[..], "IonQ")] {
            match r {
                Ok(_) => assert!(!out.contains(&lesson.id.as_str()), "{} now goes to {who}: take it off the list", lesson.id),
                Err(e) => {
                    assert!(out.contains(&lesson.id.as_str()), "{} no longer goes to {who}: {e}", lesson.id);
                    assert!(e.contains("qubits"), "{} is left out of {who} for something other than its size: {e}", lesson.id);
                }
            }
        }
        let cell = |r: &Result<serde_json::Value, String>| match r {
            Ok(v) if v["rewrites"].as_array().is_some_and(|a| !a.is_empty()) => format!("yes, rewritten (+{} qubits)", v["extra_qubits"]),
            Ok(_) => "yes".to_string(),
            Err(e) => format!("no: {}", short(e)),
        };
        rows.push(format!("| {} | {} | {} |", lesson.id, cell(&ibm), cell(&ionq)));
    }
    println!("| Lesson | IBM fake_kingston | IonQ fake_forte |\n|---|---|---|\n{}", rows.join("\n"));
    println!("IBM {on_ibm}/{n}, IonQ {on_ionq}/{n}", n = lessons.len());
}

/// The program compiled as the dialog compiles it for a device.
fn for_hardware(source: &str) -> Program {
    let panel = |_: &str| Some("<!-- not sent -->".to_string());
    let options = CompileOptions { arity2: true, fusion: Fusion::Off, fuse_max_qubits: 0, max_qubits: 127, ..CompileOptions::exact() };
    let mut program = compile_with(source, &options, CompileEnv { params: &[], assets: Some(&panel) }).unwrap();
    measure_everything(&mut program);
    program
}

/// Exact up to 22 qubits; beyond, with matrix product states (the circuits
/// that keep measured values in many qubits entangle few of them at a time).
fn counts(program: &Program, shots: u64, seed: u64) -> BTreeMap<u64, u64> {
    let kind = if program.n_qubits <= 22 { qr2_engine::BackendKind::ExactSoa } else { qr2_engine::BackendKind::Mps };
    qr2_engine::run_shots(&Arc::new(program.clone()), kind, &qr2_engine::EngineConfig::default(), None, seed, shots, 0, 1 << 31).unwrap().counts
}

fn spread(want: &BTreeMap<u64, u64>, got: &BTreeMap<u64, u64>, shots: u64) -> f64 {
    let keys: BTreeSet<u64> = want.keys().chain(got.keys()).copied().collect();
    keys.iter().map(|k| (*want.get(k).unwrap_or(&0) as f64 - *got.get(k).unwrap_or(&0) as f64).abs()).sum::<f64>() / (2.0 * shots as f64)
}

/// The rewritten circuit of every lesson that needs one, simulated without
/// noise and read back, gives the lesson's own distribution.
#[test]
fn rewritten_lessons_keep_their_ideal_result() {
    let shots = 3000;
    let mut rows = Vec::new();
    for lesson in examples::all() {
        if IONQ_LEAVES_OUT.contains(&lesson.id.as_str()) {
            continue;
        }
        let program = for_hardware(&lesson.source);
        if !(decides(&program) || measures_a_bit_twice(&program)) {
            continue;
        }
        let want = counts(&program, shots, 3);
        // How far two samples of the lesson itself already are: with many
        // outcomes, a few thousand runs leave some distance even with no change.
        let own = spread(&want, &counts(&program, shots, 5), shots);
        let allowed = (2.0 * own).max(0.05);
        let read = |fd: &ForDevice| {
            let mut out = BTreeMap::new();
            // Another seed: the same distribution, not the same draws.
            for (bits, n) in counts(&fd.program, shots, 4) {
                *out.entry(fd.readout.program_bits(bits)).or_insert(0) += n;
            }
            out
        };
        let unrolled = unroll(&program).unwrap_or_else(|e| panic!("{}: {e}", lesson.id));
        let d1 = spread(&want, &read(&unrolled), shots);
        assert!(d1 < allowed, "{}: written out, the distribution moves by {d1} (the lesson against itself: {own})", lesson.id);
        let deferred = defer(unrolled).unwrap();
        let d2 = spread(&want, &read(&deferred), shots);
        assert!(d2 < allowed, "{}: with controlled gates, the distribution moves by {d2} (the lesson against itself: {own})", lesson.id);
        rows.push(format!("| {} | {own:.3} | {d1:.3} | {d2:.3} | {} |", lesson.id, deferred.extra_qubits));
    }
    println!("| Lesson | Distance, lesson against itself | Written out | Controlled gates | Qubits added |\n|---|---|---|---|---|\n{}", rows.join("\n"));
}

/// Each lesson simulated on both practice copies, with their noise: the ideal
/// result kept with the job is the lesson's own, and the model agrees with it
/// as far as the noise lets it.
#[test]
#[ignore = "a few minutes: run it by hand"]
fn lessons_on_practice_copies_with_noise() {
    let dir = std::env::temp_dir().join(format!("oxid-qr2-lessons-{}", std::process::id()));
    std::env::set_var("OXID_QR2_CONFIG_DIR", &dir);
    let mut rows = Vec::new();
    for lesson in examples::all() {
        let agreement = |job: Result<serde_json::Value, String>| match job {
            Ok(j) => j["model_fidelity"].as_f64().map_or("no model".to_string(), |f| format!("{:.1} %", 100.0 * f)),
            Err(e) => format!("no: {}", short(&e)),
        };
        let ibm = if IBM_LEAVES_OUT.contains(&lesson.id.as_str()) { "-".into() } else {
            agreement(ibm::submit_with_ticket(&lesson.source, &[], "fake_kingston", 1000, 60, Default::default(), &lesson.id, true, "t-ibm", "", None))
        };
        let ionq = if IONQ_LEAVES_OUT.contains(&lesson.id.as_str()) { "-".into() } else {
            agreement(ionq::submit(&lesson.source, &[], "fake_forte", 1000, &lesson.id, true, "t-ionq"))
        };
        rows.push(format!("| {} | {ibm} | {ionq} |", lesson.id));
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("Model with noise against the ideal result:\n| Lesson | fake_kingston | fake_forte |\n|---|---|---|\n{}", rows.join("\n"));
}
